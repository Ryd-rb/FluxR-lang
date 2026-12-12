//! Bounded, revision-pinned explicit task steps. No stacks or continuations are
//! retained. A coordinator owns Task and publishes staged effects with it.
pub mod admission;
pub mod checkpoint;
pub mod control;
pub mod replay;
pub mod step;
pub mod telemetry;
pub mod tickets;
pub mod transport;

use crate::runtime::{ModulePin, PinnedSnapshot};
use crate::structured::{ExecutionRoute, Limits, Value, Workspace};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::sync::Arc;
use step::{Command, State, StateSchema, StepResult, WakeCondition};

pub type Result<T> = std::result::Result<T, Failure>;
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Failure {
    /// Retains the original checked error and its diagnostic, not just Display.
    Checked(Arc<crate::Error>),
    Invalid(&'static str),
    Limit(&'static str),
    Stale,
    NotRunnable,
}
impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Checked(e) => e.fmt(f),
            _ => write!(f, "{self:?}"),
        }
    }
}
impl std::error::Error for Failure {}

// Native representations of FLX-001 Context/WorldPin/TaskPin. Task-control
// adapters encode counters as canonical decimal strings, not JSON numbers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CodeRevision {
    pub program_snapshot: String,
    pub modules: Vec<ModulePin>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorldPin {
    pub session_id: String,
    pub world_id: String,
    pub code_revision: CodeRevision,
    #[serde(with = "control::counter")]
    pub publication_epoch: u64,
    #[serde(with = "control::counter")]
    pub state_revision: u64,
    #[serde(with = "control::counter")]
    pub tick: u64,
    pub state_schema_id: String,
    pub asset_revision: String,
    #[serde(with = "control::counter")]
    pub resource_generation: u64,
    pub abi_version: String,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskPin {
    pub task_id: String,
    #[serde(with = "control::counter")]
    pub task_generation: u64,
    #[serde(with = "control::counter")]
    pub step_sequence: u64,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Context {
    pub world: WorldPin,
    pub task: TaskPin,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskLimits {
    pub step: Limits,
    pub max_steps: u64,
    /// Conservative lifetime work charge: the entire admitted quantum is
    /// charged BEFORE execution, including traps and discarded proposals.
    pub max_instructions: u64,
    pub max_state_bytes: usize,
    pub max_input_bytes: usize,
    pub max_output_bytes: u64,
}
impl Default for TaskLimits {
    fn default() -> Self {
        Self {
            step: Limits::default(),
            max_steps: 10_000,
            max_instructions: 500_000_000,
            max_state_bytes: step::MAX_BYTES,
            max_input_bytes: step::MAX_BYTES,
            max_output_bytes: 16 * 1024 * 1024,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lifecycle {
    Runnable,
    Running,
    Waiting,
    Done,
    Fault,
    Cancelled,
}

/// One pending wake per task; no unbounded event history or event queue.
/// selector may name an event or a cooperative service ticket. Only admitted
/// host events may carry this value; possession is not authorization.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WakeTicket {
    pub session_id: String,
    pub world_id: String,
    pub task: TaskPin,
    pub condition: WakeCondition,
}
#[derive(Clone, Debug)]
pub enum Input {
    Ready(Vec<i64>),
    Event {
        ticket: WakeTicket,
        payload: Vec<i64>,
    },
    Tick {
        tick: u64,
    },
}

pub struct Task {
    snapshot: PinnedSnapshot,
    export: String,
    interface_sha256: String,
    schema: StateSchema,
    binding: WorldPin,
    pin: TaskPin,
    state: State,
    terminal_result: Option<State>,
    lifecycle: Lifecycle,
    failure: Option<Failure>,
    wake: Option<WakeTicket>,
    running: Option<Context>,
    limits: TaskLimits,
    charged_instructions: u64,
    output_bytes: u64,
}
impl Task {
    /// Admission transfers the already captured FLX-015 handle. No registry
    /// lookup and no user execution. Session schema/ID uniqueness is host-owned.
    pub fn new(
        snapshot: PinnedSnapshot,
        export: String,
        context: Context,
        schema: StateSchema,
        state: State,
        limits: TaskLimits,
    ) -> Result<Self> {
        schema.validate()?;
        schema.check(&state, limits.max_state_bytes)?;
        snapshot
            .snapshot()
            .admit_limits(limits.step)
            .map_err(|_| Failure::Invalid("step exceeds retained runtime ceilings"))?;
        let module = snapshot.snapshot().module();
        let info = snapshot
            .snapshot()
            .info()
            .map_err(|_| Failure::Invalid("snapshot interface"))?;
        if !info.inputs.is_empty() || !info.exports.contains_key(&export) {
            return Err(Failure::Invalid("task export or inputs"));
        }
        // Gameplay entries may use owner-lane services in the same immutable
        // module. Only the task's complete reachable closure must be pure.
        if !module
            .export_host_requirements(&export)
            .map_err(|e| Failure::Checked(Arc::new(e)))?
            .is_empty()
            || snapshot.pin().native_digest.is_some()
        {
            return Err(Failure::Invalid(
                "tasks require checked code with returned command intents",
            ));
        }
        let w = &context.world;
        let hash = |s: &str| {
            s.len() == 64
                && s.bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        };
        if !step::valid_id(&w.session_id)
            || !step::valid_id(&w.world_id)
            || !step::valid_id(&context.task.task_id)
            || context.task.step_sequence != 0
            || !hash(&w.code_revision.program_snapshot)
            || !hash(&w.asset_revision)
            || !(1..=256).contains(&w.code_revision.modules.len())
            || w.code_revision.modules.iter().any(|pin| {
                pin.name.is_empty()
                    || pin.name.len() > 128
                    || !pin
                        .name
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"_./:-".contains(&b))
                    || !hash(&pin.source_sha256)
                    || pin.native_digest.as_deref().is_some_and(|s| !hash(s))
            })
            || w.code_revision
                .modules
                .windows(2)
                .any(|p| p[0].name >= p[1].name)
            || !w.code_revision.modules.contains(&snapshot.pin())
            || w.state_schema_id != schema.id
            || w.abi_version != "fluxr-game-abi-v1"
        {
            return Err(Failure::Invalid("task context"));
        }
        if limits.max_state_bytes > step::MAX_BYTES
            || limits.max_input_bytes > step::MAX_BYTES
            || limits.step.instructions == 0
            || limits.step.instructions > 50_000_000
            || limits.step.cells == 0
            || limits.step.cells > 1_000_000
            || limits.step.frames == 0
            || limits.step.frames > 256
        {
            return Err(Failure::Invalid("task limits"));
        }
        // Conservatively code-bound interface identity: the canonical module
        // includes record/enum layouts absent from ModuleInfo's signatures.
        let interface_sha256 = format!(
            "{:x}",
            Sha256::digest(
                serde_json::to_vec(&(
                    step::STEP_CODEC,
                    &schema.id,
                    schema.tag,
                    schema.cells,
                    &info.inputs,
                    &info.exports,
                    module.encode(),
                ))
                .map_err(|_| Failure::Invalid("interface encoding"))?
            )
        );
        Ok(Self {
            snapshot,
            export,
            interface_sha256,
            schema,
            binding: context.world,
            pin: context.task,
            state,
            terminal_result: None,
            lifecycle: Lifecycle::Runnable,
            failure: None,
            wake: None,
            running: None,
            limits,
            charged_instructions: 0,
            output_bytes: 0,
        })
    }
    pub fn pin(&self) -> &TaskPin {
        &self.pin
    }
    pub fn code_pin(&self) -> ModulePin {
        self.snapshot.pin()
    }
    pub fn interface_sha256(&self) -> &str {
        &self.interface_sha256
    }
    pub fn export(&self) -> &str {
        &self.export
    }
    pub fn schema(&self) -> &StateSchema {
        &self.schema
    }
    pub fn state(&self) -> &State {
        &self.state
    }
    pub fn terminal_result(&self) -> Option<&State> {
        self.terminal_result.as_ref()
    }
    pub fn lifecycle(&self) -> Lifecycle {
        self.lifecycle
    }
    pub fn failure(&self) -> Option<&Failure> {
        self.failure.as_ref()
    }
    pub fn wake(&self) -> Option<&WakeTicket> {
        self.wake.as_ref()
    }
    pub fn charged_instructions(&self) -> u64 {
        self.charged_instructions
    }
    pub fn output_bytes(&self) -> u64 {
        self.output_bytes
    }
    pub fn limits(&self) -> TaskLimits {
        self.limits
    }
    fn terminal(&self) -> bool {
        matches!(
            self.lifecycle,
            Lifecycle::Done | Lifecycle::Fault | Lifecycle::Cancelled
        )
    }
    fn fault(&mut self, failure: Failure) -> Failure {
        self.lifecycle = Lifecycle::Fault;
        self.failure = Some(failure.clone());
        self.running = None;
        self.wake = None;
        failure
    }
    fn bound_context(&self, c: &Context) -> bool {
        let mut binding = self.binding.clone();
        binding.state_revision = c.world.state_revision;
        binding.tick = c.world.tick;
        c.task == self.pin && binding == c.world
    }
    /// Coordinator boundary. On successful begin there is at most one worker.
    /// Invalid/stale wake submissions do not change the task or consume events.
    /// Aggregate exhaustion faults before another invocation can start.
    pub fn begin(&mut self, context: Context, input: Input, quantum: Limits) -> Result<StepWork> {
        if self.terminal() || self.lifecycle == Lifecycle::Running {
            return Err(Failure::NotRunnable);
        }
        if !self.bound_context(&context) {
            return Err(Failure::Stale);
        }
        let payload = match (&self.lifecycle, input) {
            (Lifecycle::Runnable, Input::Ready(v)) => v,
            (Lifecycle::Waiting, Input::Event { ticket, payload })
                if self.wake.as_ref() == Some(&ticket) =>
            {
                payload
            }
            (Lifecycle::Waiting, Input::Tick { tick })
                if tick == context.world.tick
                    && self
                        .wake
                        .as_ref()
                        .and_then(|w| w.condition.deadline_tick)
                        .is_some_and(|d| tick >= d) =>
            {
                vec![]
            }
            _ => return Err(Failure::Stale),
        };
        if payload.len().saturating_mul(8) > self.limits.max_input_bytes {
            return Err(Failure::Limit("input bytes"));
        }
        if quantum.instructions == 0
            || quantum.instructions > self.limits.step.instructions
            || quantum.cells == 0
            || quantum.cells > self.limits.step.cells
            || quantum.frames == 0
            || quantum.frames > self.limits.step.frames
        {
            return Err(Failure::Invalid("scheduling quantum"));
        }
        if self.pin.step_sequence >= self.limits.max_steps || self.pin.step_sequence == u64::MAX {
            return Err(self.fault(Failure::Limit("committed steps")));
        }
        let Some(charged) = self
            .charged_instructions
            .checked_add(quantum.instructions)
            .filter(|n| *n <= self.limits.max_instructions)
        else {
            return Err(self.fault(Failure::Limit("lifetime instructions")));
        };
        let state = self.schema.value(&self.state)?;
        let input = Value::List(Arc::new(payload.into_iter().map(Value::I64).collect()));
        self.charged_instructions = charged;
        self.lifecycle = Lifecycle::Running;
        self.running = Some(context.clone());
        Ok(StepWork {
            snapshot: self.snapshot.clone(),
            attempt: StepAttempt {
                export: self.export.clone(),
                // The worker computes provenance outside coordinator locks.
                arguments_sha256: String::new(),
                limits: quantum,
            },
            context,
            state,
            input,
            interface_sha256: self.interface_sha256.clone(),
        })
    }
    /// Cancellation is linearized by the same exclusive coordinator owner.
    /// Running checked work may finish but all its proposals become stale.
    /// Returns false for an immutable terminal outcome (completion won).
    pub fn cancel(&mut self) -> Result<bool> {
        if self.terminal() {
            return Ok(false);
        }
        self.pin.task_generation = self
            .pin
            .task_generation
            .checked_add(1)
            .ok_or(Failure::Limit("task generation"))?;
        self.lifecycle = Lifecycle::Cancelled;
        self.running = None;
        self.wake = None;
        Ok(true)
    }
    fn current_attempt(&self, context: &Context) -> bool {
        self.lifecycle == Lifecycle::Running
            && self.running.as_ref() == Some(context)
            && self.pin == context.task
    }
    /// Outside the publication lock: validate the entire result, then let the
    /// host validate preconditions and reserve/stage ALL effects. The callback
    /// must return an owned private root/reservation, with no live effects.
    /// Failure stages a separate terminal control transaction retaining state.
    pub fn prepare_commit<T>(
        &self,
        proposal: StepProposal,
        observed: &Context,
        stage: impl FnOnce(&[Command]) -> Result<T>,
    ) -> Result<StepCommit<T>> {
        if proposal.context != *observed
            || !self.current_attempt(observed)
            || proposal.executed != self.code_pin()
        {
            return Err(Failure::Stale);
        }
        let prepared = proposal
            .result
            .and_then(|value| step::decode(&value, &self.schema, self.limits.max_state_bytes))
            .and_then(|result| {
                if matches!(&result, StepResult::Waiting { event, .. }
                    if event.deadline_tick.is_some_and(|d| d <= observed.world.tick))
                {
                    return Err(Failure::Invalid(
                        "wake deadline must be a future simulation tick",
                    ));
                }
                let output_bytes = self
                    .output_bytes
                    .checked_add(result.output_bytes() as u64)
                    .filter(|n| *n <= self.limits.max_output_bytes)
                    .ok_or(Failure::Limit("output bytes"))?;
                let effects = stage(result.commands())?;
                // Reserve all record/receipt ownership before publication.
                // publish only moves these roots; it does not clone payloads.
                let (next_state, terminal_result, lifecycle, wake) = match &result {
                    StepResult::Continue { next_state, .. } => {
                        (Some(next_state.clone()), None, Lifecycle::Runnable, None)
                    }
                    StepResult::Waiting {
                        next_state, event, ..
                    } => {
                        let mut pin = self.pin.clone();
                        pin.step_sequence += 1; // checked by begin
                        (
                            Some(next_state.clone()),
                            None,
                            Lifecycle::Waiting,
                            Some(WakeTicket {
                                session_id: self.binding.session_id.clone(),
                                world_id: self.binding.world_id.clone(),
                                task: pin,
                                condition: event.clone(),
                            }),
                        )
                    }
                    StepResult::Done { result, .. } => {
                        (None, Some(result.clone()), Lifecycle::Done, None)
                    }
                };
                Ok(PreparedStep {
                    returned: result,
                    effects,
                    output_bytes,
                    next_state,
                    terminal_result,
                    lifecycle,
                    wake,
                })
            });
        Ok(StepCommit {
            attempt: proposal.attempt,
            context: proposal.context,
            executed: proposal.executed,
            route: proposal.route,
            interface_sha256: proposal.interface_sha256,
            prepared,
        })
    }
    /// Under the exclusive world coordinator: recheck the complete captured
    /// Context and cancellation, then transfer this record and staged effects
    /// into ONE world root. This function invokes no callbacks or external I/O.
    pub fn publish<T>(
        &mut self,
        commit: StepCommit<T>,
        observed: &Context,
    ) -> Result<StepReceipt<T>> {
        if commit.context != *observed || !self.current_attempt(observed) {
            return Err(Failure::Stale);
        }
        let mut receipt = StepReceipt {
            attempt: commit.attempt,
            input: commit.context,
            executed: commit.executed,
            interface_sha256: commit.interface_sha256,
            route: commit.route,
            returned: None,
            effects: None,
            failure: None,
        };
        match commit.prepared {
            Err(error) => {
                self.fault(error.clone());
                receipt.failure = Some(error);
            }
            Ok(prepared) => {
                self.pin.step_sequence += 1; // begin checked non-wrapping admission
                self.output_bytes = prepared.output_bytes;
                self.running = None;
                self.wake = prepared.wake;
                if let Some(state) = prepared.next_state {
                    self.state = state;
                }
                self.terminal_result = prepared.terminal_result;
                self.lifecycle = prepared.lifecycle;
                receipt.returned = Some(prepared.returned);
                receipt.effects = Some(prepared.effects);
            }
        }
        Ok(receipt)
    }
}

/// Send this bounded owned work to FLX-016's worker lane; dropping a work item
/// requires coordinator cancellation, never an implicit retry of Running.
pub struct StepWork {
    snapshot: PinnedSnapshot,
    attempt: StepAttempt,
    context: Context,
    state: Value,
    input: Value,
    interface_sha256: String,
}
impl StepWork {
    pub fn execute(self) -> StepProposal {
        self.execute_in(None)
    }
    /// Same bounded work item, with owner-local observations. Disabled tracing
    /// does not read a clock or retain context/event payloads.
    pub fn execute_observed(self, recorder: &mut telemetry::Recorder) -> StepProposal {
        if !recorder.enabled() {
            return self.execute();
        }
        self.execute_in(Some(recorder))
    }
    fn execute_in(mut self, mut recorder: Option<&mut telemetry::Recorder>) -> StepProposal {
        use telemetry::{DiagnosticRef, Identity, Outcome, Phase};
        let identity = recorder.as_ref().and_then(|_| {
            Identity {
                module: Some(self.snapshot.pin()),
                source_sha256: None,
                export: self.attempt.export.clone(),
                interface_sha256: Some(self.interface_sha256.clone()),
                context: Some(self.context.clone()),
            }
            .bounded()
            .ok()
        });
        // Fixed integer state/input serialization belongs to the worker lane,
        // never the status/cancel coordinator's lock. Hash before user code.
        match serde_json::to_vec(&(&self.state, &self.input)) {
            Ok(bytes) => self.attempt.arguments_sha256 = format!("{:x}", Sha256::digest(bytes)),
            Err(_) => {
                return StepProposal {
                    attempt: self.attempt,
                    context: self.context,
                    executed: self.snapshot.pin(),
                    route: None,
                    interface_sha256: self.interface_sha256,
                    result: Err(Failure::Invalid("argument encoding")),
                };
            }
        }
        let module = self.snapshot.snapshot().module();
        // Resolve locally, borrow for this invocation only. No self references,
        // mutable AOT binding or registry name lookup. Host opcodes were rejected.
        let executed = self.snapshot.pin();
        let mut route = None;
        if identity.is_none() {
            if let Some(r) = recorder.as_deref_mut() {
                r.reject_payload();
                r.reject_payload();
            }
        }
        let start = recorder.as_ref().and_then(|r| r.stamp());
        let prepared = module.prepare_call(&self.attempt.export);
        if let (Some(r), Some(id)) = (recorder.as_deref_mut(), identity.as_ref()) {
            r.finish(
                Arc::clone(id),
                Phase::Preparation,
                start,
                if prepared.is_ok() {
                    Outcome::Success
                } else {
                    Outcome::Failure
                },
                None,
                prepared.as_ref().err().and_then(DiagnosticRef::checked),
            );
        }
        let start = recorder.as_ref().and_then(|r| r.stamp());
        let mut attribution = None;
        let result = prepared.and_then(|prepared| {
            let arguments = [self.state, self.input];
            let (value, actual) = if recorder.is_some() {
                prepared.run_with_observation(
                    &[],
                    &arguments,
                    self.attempt.limits,
                    &mut Workspace::default(),
                )
            } else {
                prepared.run_with_attribution(
                    &[],
                    &arguments,
                    self.attempt.limits,
                    &mut Workspace::default(),
                )
            };
            // Preserve the released receipt's Portable attribution on pre-entry
            // shape rejection; the richer event distinguishes a null witness.
            route = Some(actual.route.unwrap_or(ExecutionRoute::Portable));
            attribution = Some(actual);
            value
        });
        if let (Some(r), Some(id)) = (recorder, identity) {
            r.finish(
                id,
                Phase::StepExecution,
                start,
                if result.is_ok() {
                    Outcome::Success
                } else {
                    Outcome::Failure
                },
                attribution,
                result.as_ref().err().and_then(DiagnosticRef::checked),
            );
        }
        let result = result.map_err(|e| Failure::Checked(Arc::new(e)));
        StepProposal {
            attempt: self.attempt,
            context: self.context,
            executed,
            route,
            interface_sha256: self.interface_sha256,
            result,
        }
    }
}
pub struct StepProposal {
    attempt: StepAttempt,
    context: Context,
    executed: ModulePin,
    route: Option<ExecutionRoute>,
    interface_sha256: String,
    result: Result<Value>,
}
pub struct StepCommit<T> {
    attempt: StepAttempt,
    context: Context,
    executed: ModulePin,
    route: Option<ExecutionRoute>,
    interface_sha256: String,
    prepared: Result<PreparedStep<T>>,
}
struct PreparedStep<T> {
    returned: StepResult,
    effects: T,
    output_bytes: u64,
    next_state: Option<State>,
    terminal_result: Option<State>,
    lifecycle: Lifecycle,
    wake: Option<WakeTicket>,
}
pub struct StepReceipt<T> {
    pub attempt: StepAttempt,
    pub input: Context,
    pub executed: ModulePin,
    pub interface_sha256: String,
    pub route: Option<ExecutionRoute>,
    pub returned: Option<StepResult>,
    /// Owned staged root, to be published in the same exclusive transaction.
    pub effects: Option<T>,
    pub failure: Option<Failure>,
}

#[derive(Clone, Debug)]
pub struct StepAttempt {
    pub export: String,
    /// SHA-256 of serde_json's encoding of the exact (state, input) Value pair.
    /// Receipt provenance only, not a released artifact or transport encoding.
    pub arguments_sha256: String,
    pub limits: Limits,
}
