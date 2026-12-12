//! Opt-in continuous publication for a private core runtime. This is separate
//! from game-host state migration and the released control protocols.
use super::*;

/// Bounds cover admitted source plus canonical code bytes and immutable state
/// payloads, including staging and rollback readers. They are logical charges,
/// not a process-heap limit: compiler scratch, VM workspace, allocator overhead,
/// host callback captures/allocations and caller-owned results are excluded.
/// Native bodies are frozen by preparing pure exports before admission.
/// Mapping slack, unwind metadata and native compiler scratch are excluded.
/// Compiler and VM hard bounds apply.
#[derive(Clone, Debug)]
pub struct HandoffConfig {
    pub max_generations: usize,
    pub max_code_bytes: usize,
    pub max_state_bytes: usize,
    pub max_calls: usize,
    pub drain_timeout: Duration,
}
impl Default for HandoffConfig {
    fn default() -> Self {
        Self {
            max_generations: 8,
            max_code_bytes: 32 * 1024 * 1024,
            max_state_bytes: 32 * 1024 * 1024,
            max_calls: 64,
            drain_timeout: Duration::from_secs(30),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HandoffStatus {
    pub retained_generations: usize,
    pub staged_generations: usize,
    pub accounted_code_bytes: usize,
    pub state_bytes: usize,
    pub in_flight: usize,
    pub native_code_bytes: usize,
    /// Retired generations whose logical drain deadline has passed. These
    /// remain charged while a reader or physical callback still holds them.
    pub expired_generations: usize,
}

struct Generation {
    snapshot: ModuleSnapshot,
    candidate: PreparedModule,
    state: Arc<[u8]>,
    code_bytes: usize,
    native_bytes: usize,
}
struct Retained {
    generation: Arc<Generation>,
    retired_at: Option<Instant>,
    calls: usize,
}
#[derive(Default)]
struct Ledger {
    generations: Vec<Retained>,
    staging: bool,
    staged_code: usize,
    staged_state: usize,
    staged_native: usize,
    calls: usize,
}
struct Owner {
    runtime: Runtime,
    config: HandoffConfig,
    ledger: Mutex<Ledger>,
}

/// Owns its Runtime exclusively. No raw runtime, snapshot, module, prepared
/// call or mutable state can escape admission and retirement accounting.
#[derive(Clone)]
pub struct ContinuousRuntime(Arc<Owner>);

/// One isolated candidate. Dropping it releases its staging reservation. A
/// publication consumes it on success or failure; stale candidates never run.
pub struct StagedGeneration {
    owner: Arc<Owner>,
    name: String,
    expected: Option<ModulePin>,
    candidate: Option<PreparedModule>,
    state: Arc<[u8]>,
    code_bytes: usize,
    native_bytes: usize,
    reserved: bool,
}
impl Drop for StagedGeneration {
    fn drop(&mut self) {
        if self.reserved {
            // Destroy owned candidate/state before reopening admission.
            self.candidate.take();
            self.state = Arc::from([]);
            if let Ok(mut ledger) = self.owner.ledger.lock() {
                ledger.staging = false;
                ledger.staged_code = 0;
                ledger.staged_state = 0;
                ledger.staged_native = 0;
            }
        }
    }
}

/// A retained generation and its immutable application state. Clones retain
/// the same charge. A pin cannot escape as an unaccounted ModuleSnapshot.
#[derive(Clone)]
pub struct GenerationPin {
    owner: Arc<Owner>,
    generation: Arc<Generation>,
}
impl GenerationPin {
    pub fn pin(&self) -> ModulePin {
        self.generation.snapshot.pin()
    }
    pub fn state(&self) -> &[u8] {
        &self.generation.state
    }
    /// Synchronous physical work. A logical drain timeout blocks new calls on
    /// retired pins, but never interrupts or releases an entered host callback.
    /// Host callbacks must enforce their own I/O deadlines. No effect is retried.
    pub fn call(
        &self,
        export: &str,
        inputs: &[Value],
        arguments: &[Value],
        limits: Limits,
    ) -> PinnedCallReceipt {
        let pin = self.pin();
        let mut receipt = PinnedCallReceipt {
            requested: pin.clone(),
            observed: Some(pin.clone()),
            executed: None,
            phase: "admission".into(),
            result: None,
            error: None,
        };
        let entered = (|| {
            self.generation.snapshot.admit_limits(limits)?;
            if !self
                .generation
                .snapshot
                .module()
                .export_signatures()
                .contains_key(export)
            {
                return Err(RuntimeError::new(
                    "not_found",
                    format!("unknown export {export}"),
                ));
            }
            let mut ledger = self.owner.ledger.lock().map_err(|_| poisoned())?;
            if ledger.calls >= self.owner.config.max_calls {
                return Err(pressure("physical call capacity reached"));
            }
            let retained = ledger
                .generations
                .iter_mut()
                .find(|g| Arc::ptr_eq(&g.generation, &self.generation))
                .ok_or_else(|| RuntimeError::new("not_found", "generation is not retained"))?;
            if retained
                .retired_at
                .is_some_and(|at| at.elapsed() >= self.owner.config.drain_timeout)
            {
                return Err(RuntimeError::new(
                    "drain_timeout",
                    "retired generation rejects new calls",
                ));
            }
            retained.calls += 1;
            ledger.calls += 1;
            Ok(PhysicalCall(self))
        })();
        let _physical = match entered {
            Ok(guard) => guard,
            Err(error) => {
                receipt.error = Some(error);
                return receipt;
            }
        };
        PinnedSnapshot(self.generation.snapshot.clone()).call(export, inputs, arguments, limits)
    }
}
struct PhysicalCall<'a>(&'a GenerationPin);
impl Drop for PhysicalCall<'_> {
    fn drop(&mut self) {
        if let Ok(mut ledger) = self.0.owner.ledger.lock() {
            if let Some(retained) = ledger
                .generations
                .iter_mut()
                .find(|g| Arc::ptr_eq(&g.generation, &self.0.generation))
            {
                retained.calls -= 1;
            }
            ledger.calls -= 1;
        }
    }
}
fn pressure(message: &str) -> RuntimeError {
    RuntimeError::new("backpressure", message)
}
fn collect_locked(ledger: &mut Ledger) {
    ledger.generations.retain(|g| {
        g.retired_at.is_none() || g.calls != 0 || Arc::strong_count(&g.generation) != 1
    });
}
fn status(ledger: &Ledger, config: &HandoffConfig) -> HandoffStatus {
    HandoffStatus {
        retained_generations: ledger.generations.len(),
        staged_generations: usize::from(ledger.staging),
        accounted_code_bytes: ledger.staged_code
            + ledger
                .generations
                .iter()
                .map(|g| g.generation.code_bytes)
                .sum::<usize>(),
        state_bytes: ledger.staged_state
            + ledger
                .generations
                .iter()
                .map(|g| g.generation.state.len())
                .sum::<usize>(),
        in_flight: ledger.calls,
        native_code_bytes: ledger.staged_native
            + ledger
                .generations
                .iter()
                .map(|g| g.generation.native_bytes)
                .sum::<usize>(),
        expired_generations: ledger
            .generations
            .iter()
            .filter(|g| {
                g.retired_at
                    .is_some_and(|at| at.elapsed() >= config.drain_timeout)
            })
            .count(),
    }
}
impl ContinuousRuntime {
    pub fn with_config(runtime: RuntimeConfig, config: HandoffConfig) -> Result<Self> {
        if config.max_generations == 0
            || config.max_generations > 4096
            || config.max_code_bytes == 0
            || config.max_code_bytes > 256 * 1024 * 1024
            || config.max_state_bytes > 256 * 1024 * 1024
            || config.max_calls == 0
            || config.max_calls > 4096
            || config.drain_timeout > Duration::from_secs(86400)
        {
            return Err(RuntimeError::new(
                "configuration",
                "invalid continuous runtime bounds",
            ));
        }
        Ok(Self(Arc::new(Owner {
            runtime: Runtime::with_config(runtime)?,
            config,
            ledger: Mutex::new(Ledger::default()),
        })))
    }
    pub fn register_host<F>(
        &self,
        name: &str,
        params: Vec<Type>,
        result: Type,
        callback: F,
    ) -> Result<()>
    where
        F: Fn(&[Value]) -> Result<Value> + Send + Sync + 'static,
    {
        self.0.runtime.register_host(name, params, result, callback)
    }
    pub fn current(&self, name: &str) -> Result<ModulePin> {
        let ledger = self.0.ledger.lock().map_err(|_| poisoned())?;
        ledger
            .generations
            .iter()
            .find(|g| g.retired_at.is_none() && g.generation.snapshot.revision.name == name)
            .map(|g| g.generation.snapshot.pin())
            .ok_or_else(|| RuntimeError::new("not_found", "module is not installed"))
    }
    pub fn capture(&self, expected: &ModulePin) -> Result<GenerationPin> {
        let ledger = self.0.ledger.lock().map_err(|_| poisoned())?;
        let generation = ledger
            .generations
            .iter()
            .find(|g| g.retired_at.is_none() && g.generation.snapshot.pin() == *expected)
            .ok_or_else(|| RuntimeError::new("conflict", "expected generation is not active"))?;
        Ok(GenerationPin {
            owner: Arc::clone(&self.0),
            generation: Arc::clone(&generation.generation),
        })
    }
    pub fn collect(&self) -> Result<HandoffStatus> {
        let mut ledger = self.0.ledger.lock().map_err(|_| poisoned())?;
        collect_locked(&mut ledger);
        Ok(status(&ledger, &self.0.config))
    }
    fn check_expected(&self, name: &str, expected: Option<&ModulePin>) -> Result<()> {
        let actual = self.0.runtime.snapshot(name);
        match (expected, actual) {
            (None, Err(error)) if error.code == "not_found" => Ok(()),
            (Some(expected), Ok(actual)) if expected.name == name && *expected == actual.pin() => {
                Ok(())
            }
            (_, Err(error)) if error.code != "not_found" => Err(error),
            _ => Err(RuntimeError::new(
                "conflict",
                "expected generation is not active",
            )),
        }
    }
    pub fn prepare(
        &self,
        name: &str,
        expected: Option<ModulePin>,
        source: &str,
        state: Vec<u8>,
    ) -> Result<StagedGeneration> {
        if !valid_name(name) {
            return Err(RuntimeError::new("name", "invalid module name"));
        }
        if source.len() > self.0.runtime.config.max_source_bytes {
            return Err(RuntimeError::new(
                "source_limit",
                "source exceeds runtime limit",
            ));
        }
        // Reserve before compilation: one bounded preparation is allowed, and
        // its admitted retained bytes are included in publication backpressure.
        let mut ledger = self.0.ledger.lock().map_err(|_| poisoned())?;
        self.check_expected(name, expected.as_ref())?;
        collect_locked(&mut ledger);
        let held = status(&ledger, &self.0.config);
        if ledger.staging
            || held.retained_generations >= self.0.config.max_generations
            || source.len()
                > self
                    .0
                    .config
                    .max_code_bytes
                    .saturating_sub(held.accounted_code_bytes)
            || state.len()
                > self
                    .0
                    .config
                    .max_state_bytes
                    .saturating_sub(held.state_bytes)
        {
            return Err(pressure("staging count or byte capacity reached"));
        }
        ledger.staging = true;
        ledger.staged_code = source.len();
        ledger.staged_state = state.len();
        drop(ledger);
        // RAII reservation exists even when parsing or checking fails.
        let mut staged = StagedGeneration {
            owner: Arc::clone(&self.0),
            name: String::new(),
            expected,
            candidate: None,
            state: Arc::from([]),
            code_bytes: 0,
            native_bytes: 0,
            reserved: true,
        };
        staged.name = name.into();
        staged.state = state.into_boxed_slice().into();
        staged.candidate = Some(self.0.runtime.prepare(name, source, None)?);
        let candidate = staged.candidate.as_ref().unwrap();
        // The reservation excludes compiler scratch. Preflight canonical code
        // before any native work, then admit each eager export incrementally.
        let mut code_bytes = source.len().saturating_add(candidate.module.encode().len());
        if candidate.module.export_signatures().len() > 256 {
            return Err(pressure("continuous profile permits at most 256 exports"));
        }
        let charge = |code_bytes: usize, native_bytes: usize| -> Result<()> {
            let mut ledger = self.0.ledger.lock().map_err(|_| poisoned())?;
            let other = status(&ledger, &self.0.config).accounted_code_bytes - ledger.staged_code;
            if code_bytes > self.0.config.max_code_bytes.saturating_sub(other) {
                return Err(pressure("canonical/native code byte capacity reached"));
            }
            ledger.staged_code = code_bytes;
            ledger.staged_native = native_bytes;
            Ok(())
        };
        charge(code_bytes, 0)?;
        let mut native_bytes = 0usize;
        for export in candidate
            .module
            .export_signatures()
            .keys()
            .filter(|export| !candidate.host_exports.contains(*export))
        {
            let bytes = candidate
                .module
                .prepare_call(export)?
                .retained_native_bytes();
            native_bytes = native_bytes.saturating_add(bytes);
            code_bytes = code_bytes.saturating_add(bytes);
            charge(code_bytes, native_bytes)?;
        }
        staged.code_bytes = code_bytes;
        staged.native_bytes = native_bytes;
        Ok(staged)
    }
    pub fn publish(&self, mut staged: StagedGeneration) -> Result<ModulePin> {
        if !Arc::ptr_eq(&self.0, &staged.owner) {
            return Err(RuntimeError::new(
                "owner",
                "candidate belongs to another runtime",
            ));
        }
        let mut ledger = self.0.ledger.lock().map_err(|_| poisoned())?;
        self.check_expected(&staged.name, staged.expected.as_ref())?;
        let candidate = staged
            .candidate
            .as_ref()
            .expect("owned staged candidate")
            .clone();
        let pin = self.publish_locked(
            &mut ledger,
            &staged.name,
            staged.expected.as_ref(),
            candidate,
            Arc::clone(&staged.state),
            staged.code_bytes,
            staged.native_bytes,
        )?;
        ledger.staging = false;
        ledger.staged_code = 0;
        ledger.staged_state = 0;
        ledger.staged_native = 0;
        staged.candidate = None;
        staged.reserved = false;
        Ok(pin)
    }
    fn publish_locked(
        &self,
        ledger: &mut Ledger,
        name: &str,
        expected: Option<&ModulePin>,
        candidate: PreparedModule,
        state: Arc<[u8]>,
        code_bytes: usize,
        native_bytes: usize,
    ) -> Result<ModulePin> {
        let mut registry = self.0.runtime.state.write().map_err(|_| poisoned())?;
        let info = self.0.runtime.publish(
            &mut registry,
            name,
            expected.map(|p| p.revision),
            candidate.clone(),
            false,
        )?;
        let snapshot = ModuleSnapshot {
            revision: Arc::clone(&registry.modules[name]),
            services: Arc::clone(&self.0.runtime.services),
            config: Arc::clone(&self.0.runtime.config),
        };
        let now = Instant::now();
        for generation in &mut ledger.generations {
            if generation.retired_at.is_none()
                && generation.generation.snapshot.revision.name == name
            {
                generation.retired_at = Some(now);
            }
        }
        ledger.generations.push(Retained {
            generation: Arc::new(Generation {
                snapshot,
                candidate,
                state,
                code_bytes,
                native_bytes,
            }),
            retired_at: None,
            calls: 0,
        });
        Ok(ModulePin::from(&info))
    }
    /// Republish a validated retained body/state under a fresh revision. This
    /// never reverses effects already emitted by any generation.
    pub fn rollback(&self, expected: &ModulePin, target: &GenerationPin) -> Result<ModulePin> {
        if !Arc::ptr_eq(&self.0, &target.owner) || expected.name != target.pin().name {
            return Err(RuntimeError::new(
                "owner",
                "rollback target belongs to another owner or module",
            ));
        }
        let mut ledger = self.0.ledger.lock().map_err(|_| poisoned())?;
        self.check_expected(&expected.name, Some(expected))?;
        collect_locked(&mut ledger);
        let held = status(&ledger, &self.0.config);
        if held.retained_generations + held.staged_generations >= self.0.config.max_generations
            || target.generation.code_bytes
                > self
                    .0
                    .config
                    .max_code_bytes
                    .saturating_sub(held.accounted_code_bytes)
            || target.state().len()
                > self
                    .0
                    .config
                    .max_state_bytes
                    .saturating_sub(held.state_bytes)
        {
            return Err(pressure("rollback count or byte capacity reached"));
        }
        self.publish_locked(
            &mut ledger,
            &expected.name,
            Some(expected),
            target.generation.candidate.clone(),
            Arc::clone(&target.generation.state),
            target.generation.code_bytes,
            target.generation.native_bytes,
        )
    }
}
