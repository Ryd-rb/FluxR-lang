//! Opt-in host-driven tiering for immutable FluxR 1 module revisions.
//!
//! The host supplies measured costs and an authoritative pin, serializes
//! replacement with invocation entry, and explicitly drives preparation. There
//! are no background threads or work queues. One owned pending slot includes
//! completed but unpublished code. Compilation is synchronous and cancellation
//! is checked before and after it; it cannot interrupt a running compiler.
//! Activation occurs only at a checked invocation boundary. Existing module
//! entry points and their defaults are unchanged.
use super::diagnostics::DiagnosticCode;
use super::{Attribution, Error, FallbackReason, Limits, Module, Value, Workspace};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::Instant;

/// Maximum configurable retained emitted machine-code budget (16 MiB).
/// This excludes compiler scratch, mapping slack and unwind metadata. It is not
/// an operating-system memory quota. A zero budget forbids preparation.
pub const MAX_TIER_CODE_BYTES: usize = 16 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct TierPin {
    pub generation: u64,
    pub revision: u64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TierMode {
    Portable,
    Eager,
    Adaptive,
}

/// Measurements must describe this exact pin, export, workload and host.
/// `warm_ns` is native successful-call cost. `fallback_ns` is the additional
/// expected per-call cost of declines and portable replay; `contention_ns` is
/// expected per-call background contention. Both contributions must include
/// their measured frequency. Alternatively `warm_ns` may be a measured mixed
/// native/fallback cost with `fallback_ns = 0`; never charge declines twice.
/// No costs or expected lifetime are inferred here.
#[derive(Clone, Debug)]
pub struct TierCosts {
    pub pin: TierPin,
    pub export: String,
    pub portable_ns: u64,
    pub warm_ns: u64,
    pub fallback_ns: u64,
    pub contention_ns: u64,
    pub preparation_ns: u64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TierEstimate {
    pub net_savings_per_call_ns: u64,
    pub predicted_savings_ns: u128,
    /// First remaining-call count predicting strictly positive net benefit.
    pub break_even_calls: u128,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TierReason {
    PortableMode,
    Active,
    Pending,
    AlreadyAttempted,
    CostsPinMismatch,
    CostsExportMismatch,
    NonPositiveSavings,
    BelowBreakEven,
    CodeBudget,
    Queued,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TierDecision {
    pub reason: TierReason,
    pub estimate: Option<TierEstimate>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrepareStatus {
    NoPending,
    Ready,
    Failed,
    Cancelled,
    Stale,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PrepareOutcome {
    pub status: PrepareStatus,
    pub elapsed_ns: u64,
    pub code_bytes: usize,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TierResources {
    pub active_code_bytes: usize,
    pub pending_code_bytes: usize,
    /// Queued compilation reserves all remaining emitted-code capacity. Once
    /// completed, only the actual held code is reserved. Stale code still counts.
    pub pending_reserved_bytes: usize,
    pub max_code_bytes: usize,
    pub has_pending: bool,
    pub ready: bool,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TierStats {
    pub preparations_started: u64,
    pub preparations_failed: u64,
    pub stale_completions: u64,
    pub cancelled_preparations: u64,
    pub activations: u64,
    pub discarded_code_bytes: u64,
    pub preparation_ns: u128,
    /// Preparation that failed, was cancelled, superseded or explicitly dropped.
    /// Time of still-held completed work remains pending until its disposition.
    pub wasted_preparation_ns: u128,
}

struct Candidate {
    #[cfg(all(
        feature = "typed-jit",
        target_arch = "x86_64",
        any(target_os = "windows", all(target_os = "linux", target_env = "gnu"))
    ))]
    native: super::typed_jit::Native,
}
impl Candidate {
    fn compile(_module: &Module, _function: usize, _cap: usize) -> Option<Self> {
        #[cfg(all(
            feature = "typed-jit",
            target_arch = "x86_64",
            any(target_os = "windows", all(target_os = "linux", target_env = "gnu"))
        ))]
        {
            return super::typed_jit::Native::compile_bounded(_module, _function, _cap)
                .map(|native| Self { native });
        }
        #[cfg(not(all(
            feature = "typed-jit",
            target_arch = "x86_64",
            any(target_os = "windows", all(target_os = "linux", target_env = "gnu"))
        )))]
        None
    }
    fn code_bytes(&self) -> usize {
        #[cfg(all(
            feature = "typed-jit",
            target_arch = "x86_64",
            any(target_os = "windows", all(target_os = "linux", target_env = "gnu"))
        ))]
        {
            return self.native.code_bytes();
        }
        #[cfg(not(all(
            feature = "typed-jit",
            target_arch = "x86_64",
            any(target_os = "windows", all(target_os = "linux", target_env = "gnu"))
        )))]
        0
    }
}
enum PendingState {
    Queued,
    Ready(Candidate),
    Failed,
}
struct Pending {
    epoch: u64,
    cap: usize,
    elapsed_ns: u64,
    cancelled: bool,
    state: PendingState,
}
impl Pending {
    fn code_bytes(&self) -> usize {
        match &self.state {
            PendingState::Ready(code) => code.code_bytes(),
            _ => 0,
        }
    }
}

/// A single serialized host owner. No candidate can escape its bounded slot;
/// supersession retains the old pending allocation until explicit discard or
/// invocation-boundary retirement. Borrowed invocation code cannot be replaced.
pub struct TieredCall {
    module: Arc<Module>,
    export: String,
    pin: TierPin,
    mode: TierMode,
    max_code_bytes: usize,
    epoch: u64,
    attempted: bool,
    active: Option<Candidate>,
    pending: Option<Pending>,
    stats: TierStats,
}
impl TieredCall {
    pub fn new(
        module: Arc<Module>,
        export: &str,
        pin: TierPin,
        mode: TierMode,
        max_code_bytes: usize,
    ) -> Result<Self, Error> {
        if max_code_bytes > MAX_TIER_CODE_BYTES {
            return Err(super::error("tier code budget exceeds maximum"));
        }
        module.prepare_call_portable(export)?;
        Ok(Self {
            module,
            export: export.into(),
            pin,
            mode,
            max_code_bytes,
            epoch: 0,
            attempted: false,
            active: None,
            pending: None,
            stats: TierStats::default(),
        })
    }

    /// Pins must increase lexicographically, including when source bytes repeat.
    /// Validation failure changes neither target nor retained preparation.
    pub fn replace(
        &mut self,
        module: Arc<Module>,
        export: &str,
        pin: TierPin,
    ) -> Result<(), Error> {
        if pin <= self.pin {
            return Err(super::error("tier pin must increase"));
        }
        module.prepare_call_portable(export)?;
        let epoch = self
            .epoch
            .checked_add(1)
            .ok_or_else(|| super::error("tier epoch overflow"))?;
        self.retire_active();
        self.module = module;
        self.export = export.into();
        self.pin = pin;
        self.epoch = epoch;
        self.attempted = false;
        Ok(())
    }
    pub fn set_mode(&mut self, mode: TierMode) {
        if self.mode != mode {
            self.mode = mode;
            // Cancel logically without releasing physically held pending code.
            if let Some(pending) = &mut self.pending {
                pending.cancelled = true;
            }
            self.attempted = false;
            if mode == TierMode::Portable {
                self.retire_active();
            }
        }
    }
    pub fn consider(&mut self, costs: &TierCosts, expected_remaining: u64) -> TierDecision {
        let decision = |reason, estimate| TierDecision { reason, estimate };
        if self.mode == TierMode::Portable {
            return decision(TierReason::PortableMode, None);
        }
        if costs.pin != self.pin {
            return decision(TierReason::CostsPinMismatch, None);
        }
        if costs.export != self.export {
            return decision(TierReason::CostsExportMismatch, None);
        }
        if self.active.is_some() {
            return decision(TierReason::Active, None);
        }
        if self.pending.is_some() {
            return decision(TierReason::Pending, None);
        }
        if self.attempted {
            return decision(TierReason::AlreadyAttempted, None);
        }
        let warm = u128::from(costs.warm_ns)
            + u128::from(costs.fallback_ns)
            + u128::from(costs.contention_ns);
        let savings = u128::from(costs.portable_ns)
            .checked_sub(warm)
            .filter(|n| *n > 0);
        let estimate = savings.map(|savings| TierEstimate {
            net_savings_per_call_ns: savings as u64,
            predicted_savings_ns: u128::from(expected_remaining) * savings,
            break_even_calls: u128::from(costs.preparation_ns) / savings + 1,
        });
        if self.mode == TierMode::Adaptive {
            let Some(estimate) = estimate else {
                return decision(TierReason::NonPositiveSavings, None);
            };
            if estimate.predicted_savings_ns <= u128::from(costs.preparation_ns) {
                return decision(TierReason::BelowBreakEven, Some(estimate));
            }
        }
        let cap = self.max_code_bytes - self.active.as_ref().map_or(0, Candidate::code_bytes);
        if cap == 0 {
            return decision(TierReason::CodeBudget, estimate);
        }
        self.pending = Some(Pending {
            epoch: self.epoch,
            cap,
            elapsed_ns: 0,
            cancelled: false,
            state: PendingState::Queued,
        });
        self.attempted = true;
        decision(TierReason::Queued, estimate)
    }

    /// Synchronously prepare the owned slot. It remains unpublished on return.
    /// Backend absence, unsupported code, compiler rejection and over-cap output
    /// all report Failed; no fallback secretly invokes the module native cache.
    pub fn prepare_pending(&mut self, cancel: &AtomicBool) -> PrepareOutcome {
        let Some(pending) = &mut self.pending else {
            return PrepareOutcome {
                status: PrepareStatus::NoPending,
                elapsed_ns: 0,
                code_bytes: 0,
            };
        };
        if pending.epoch != self.epoch {
            return PrepareOutcome {
                status: PrepareStatus::Stale,
                elapsed_ns: pending.elapsed_ns,
                code_bytes: pending.code_bytes(),
            };
        }
        if pending.cancelled || cancel.load(Ordering::Acquire) {
            pending.cancelled = true;
            return PrepareOutcome {
                status: PrepareStatus::Cancelled,
                elapsed_ns: pending.elapsed_ns,
                code_bytes: pending.code_bytes(),
            };
        }
        if matches!(pending.state, PendingState::Queued) {
            self.stats.preparations_started += 1;
            let start = Instant::now();
            let function = self.module.exports[&self.export];
            let candidate = Candidate::compile(&self.module, function, pending.cap);
            pending.elapsed_ns = start.elapsed().as_nanos().min(u128::from(u64::MAX)) as u64;
            self.stats.preparation_ns += u128::from(pending.elapsed_ns);
            pending.state = match candidate {
                Some(candidate) => PendingState::Ready(candidate),
                None => {
                    self.stats.preparations_failed += 1;
                    PendingState::Failed
                }
            };
            pending.cancelled = cancel.load(Ordering::Acquire);
        }
        PrepareOutcome {
            status: if pending.cancelled {
                PrepareStatus::Cancelled
            } else if matches!(pending.state, PendingState::Ready(_)) {
                PrepareStatus::Ready
            } else {
                PrepareStatus::Failed
            },
            elapsed_ns: pending.elapsed_ns,
            code_bytes: pending.code_bytes(),
        }
    }

    /// Deterministic host-provider failure injection before compiler entry.
    /// Never replaces or loses an already completed owned code allocation.
    pub fn fail_pending(&mut self) -> bool {
        if let Some(pending) = &mut self.pending {
            if matches!(pending.state, PendingState::Queued) {
                pending.state = PendingState::Failed;
                self.stats.preparations_failed += 1;
                return true;
            }
        }
        false
    }
    pub fn discard_pending(&mut self) {
        if let Some(pending) = self.pending.take() {
            if pending.epoch != self.epoch && matches!(pending.state, PendingState::Ready(_)) {
                self.stats.stale_completions += 1;
            }
            if pending.cancelled {
                self.stats.cancelled_preparations += 1;
            }
            self.stats.discarded_code_bytes = self
                .stats
                .discarded_code_bytes
                .saturating_add(pending.code_bytes() as u64);
            self.stats.wasted_preparation_ns += u128::from(pending.elapsed_ns);
        }
    }
    fn retire_active(&mut self) {
        if let Some(active) = self.active.take() {
            self.stats.discarded_code_bytes = self
                .stats
                .discarded_code_bytes
                .saturating_add(active.code_bytes() as u64);
        }
    }
    pub fn resources(&self) -> TierResources {
        TierResources {
            active_code_bytes: self.active.as_ref().map_or(0, Candidate::code_bytes),
            pending_code_bytes: self.pending.as_ref().map_or(0, Pending::code_bytes),
            pending_reserved_bytes: self.pending.as_ref().map_or(0, |p| {
                if matches!(p.state, PendingState::Queued) {
                    p.cap
                } else {
                    p.code_bytes()
                }
            }),
            max_code_bytes: self.max_code_bytes,
            has_pending: self.pending.is_some(),
            ready: self
                .pending
                .as_ref()
                .is_some_and(|p| matches!(p.state, PendingState::Ready(_))),
        }
    }
    pub fn stats(&self) -> TierStats {
        self.stats
    }

    /// Checks pin, then cooperative entry cancellation, before retiring or
    /// activating code. A rejected invocation leaves pending resources owned.
    /// Native declines use the original portable evaluator and diagnostics.
    pub fn run_with(
        &mut self,
        inputs: &[Value],
        arguments: &[Value],
        limits: Limits,
        current_pin: TierPin,
        cancel: &AtomicBool,
        workspace: &mut Workspace,
    ) -> (Result<Value, Error>, Attribution) {
        let rejection = if current_pin != self.pin {
            Some("tier pin changed")
        } else if cancel.load(Ordering::Acquire) {
            Some("tier call cancelled")
        } else {
            None
        };
        if let Some(message) = rejection {
            let mut attribution = Attribution::portable(FallbackReason::InvocationRejected);
            attribution.route = None;
            return (
                Err(Error::coded(DiagnosticCode::Check, message)),
                attribution,
            );
        }
        let function = self.module.exports[&self.export];
        if inputs.len() != self.module.interface.inputs.len()
            || arguments.len() != self.module.code[function].params.len()
        {
            return self
                .module
                .prepare_call_portable(&self.export)
                .expect("validated export")
                .run_with_attribution(inputs, arguments, limits, workspace);
        }
        if self.pending.as_ref().is_some_and(|p| {
            p.epoch != self.epoch
                || p.cancelled
                || self.mode == TierMode::Portable
                || matches!(p.state, PendingState::Failed)
        }) {
            self.discard_pending();
        }
        if self
            .pending
            .as_ref()
            .is_some_and(|p| matches!(p.state, PendingState::Ready(_)))
        {
            let pending = self.pending.take().expect("checked pending");
            if let PendingState::Ready(candidate) = pending.state {
                self.retire_active();
                self.active = Some(candidate);
                self.stats.activations += 1;
            }
        }
        // Both normal portable operation and native failure replay use this
        // pre-resolved oracle; even a previously cached module stays portable.
        let prepared = self
            .module
            .prepare_call_portable(&self.export)
            .expect("validated export");
        #[cfg(all(
            feature = "typed-jit",
            target_arch = "x86_64",
            any(target_os = "windows", all(target_os = "linux", target_env = "gnu"))
        ))]
        let prepared = if let Some(candidate) = &self.active {
            prepared.with_detached_native(&candidate.native)
        } else {
            prepared
        };
        prepared.run_with_attribution(inputs, arguments, limits, workspace)
    }
}
