//! Single-owner world transaction boundary. Preparation handles are Send-able;
//! publication requires exclusive ownership, never a Runtime name lookup.
#[path = "publication_state.rs"]
mod state;
use crate::{
    CodeGeneration, CodeRevision, Fault, Game, ModulePin, Result, WorldGeneration, WorldPin,
};
use fluxr::{
    collaboration::{
        Mode, Snapshot, Target, VersionedCandidate, VersionedProgram, VersionedSnapshot,
    },
    runtime::Runtime,
    structured::{
        SourceDocument,
        authoring::{
            Cancellation,
            current::{CurrentSource, PreparedEdit, SourcePins},
        },
    },
    tasks::{self, Context, StepCommit, StepProposal, StepReceipt, StepWork, Task, TaskPin},
};
use serde::{Deserialize, Serialize};
pub use state::{Checkpoint, RetainedCheckpoint, TaskMigration, Transition, TransitionCapture};
use std::{
    collections::{BTreeMap, VecDeque},
    sync::{Arc, Mutex, Weak},
    time::Instant,
};

pub(crate) fn authoring_snapshot(
    doc: &SourceDocument,
) -> std::result::Result<Snapshot, fluxr::Error> {
    Snapshot::new(
        doc.source.clone(),
        doc.source
            .functions
            .iter()
            .map(|f| Target {
                id: match &f.receiver {
                    Some(r) => format!("{r}::{}", f.name),
                    None => f.name.clone(),
                },
                function: f.name.clone(),
                receiver: f.receiver.clone(),
                mode: Mode::Exclusive,
            })
            .collect(),
    )
}
fn fault(code: &str, message: impl Into<String>) -> Fault {
    Fault::new(code, "publication", message)
}
fn next(n: &str) -> Result<String> {
    n.parse::<u64>()
        .ok()
        .and_then(|v| v.checked_add(1))
        .map(|n| n.to_string())
        .ok_or_else(|| fault("exhausted", "world counter exhausted"))
}
fn task_fault(e: tasks::Failure) -> Fault {
    fault("task", e.to_string())
}

/// A retained observation owns the entire closure, explicit state and asset pins.
/// Keep this handle through an operation; acquiring another is a new observation.
pub struct Generation {
    pub code: Arc<CodeGeneration>,
    pub world: WorldGeneration,
    _assets: Option<Arc<crate::assets::RetainedBindings>>,
    pub memory: BTreeMap<String, i64>,
    pub events: Vec<(String, i32)>,
    pub tasks: BTreeMap<String, TaskObservation>,
}
#[derive(Clone, Serialize)]
pub struct TaskObservation {
    pub pin: TaskPin,
    pub code_pin: fluxr::runtime::ModulePin,
    pub code_revision: CodeRevision,
    /// Historical tasks retain their actual code, including after publication.
    #[serde(skip)]
    pub code_generation: Arc<CodeGeneration>,
    pub export: String,
    pub interface_sha256: String,
    pub state_schema_id: String,
    pub lifecycle: &'static str,
    pub state: Vec<i64>,
    pub terminal_result: Option<Vec<i64>>,
}
impl Generation {
    pub(crate) fn assets(&self) -> Option<&crate::assets::RetainedBindings> {
        self._assets.as_deref()
    }
    pub fn task_world(&self) -> tasks::WorldPin {
        task_world(self.world.pin())
    }
}
fn task_world(p: &WorldPin) -> tasks::WorldPin {
    // Host-issued canonical counters and exact FLX-015 pins; no new revision IDs.
    tasks::WorldPin {
        session_id: p.session_id.clone(),
        world_id: p.world_id.clone(),
        code_revision: tasks::CodeRevision {
            program_snapshot: p.code_revision.program_snapshot.clone(),
            modules: p
                .code_revision
                .modules
                .iter()
                .map(|m| fluxr::runtime::ModulePin {
                    name: m.name.clone(),
                    revision: m.revision.parse().expect("host counter"),
                    source_sha256: m.source_sha256.clone(),
                    native_digest: m.native_digest.clone(),
                })
                .collect(),
        },
        publication_epoch: p.publication_epoch.parse().expect("host counter"),
        state_revision: p.state_revision.parse().expect("host counter"),
        tick: p.tick.parse().expect("host counter"),
        state_schema_id: p.state_schema_id.clone(),
        asset_revision: p.asset_revision.clone(),
        resource_generation: p.resource_generation.parse().expect("host counter"),
        abi_version: p.abi_version.clone(),
    }
}

#[derive(Clone, Debug)]
pub struct Bounds {
    pub queued: usize,
    pub retained_generations: usize,
    /// Source + canonical module + descriptor bytes, not allocator/RSS telemetry.
    pub retained_code_bytes: usize,
    /// Reachable current/retired state roots, frozen native snapshots and staged
    /// migration workspace reservations. Separate from checkpoint-cache quota.
    pub retained_state_bytes: usize,
    pub tasks: usize,
    pub audit: usize,
}
impl Default for Bounds {
    fn default() -> Self {
        Self {
            queued: 4,
            retained_generations: 8,
            retained_code_bytes: 32 * 1024 * 1024,
            retained_state_bytes: 256 * 1024 * 1024,
            tasks: 64,
            audit: 64,
        }
    }
}
#[derive(Clone, Debug)]
pub enum StatePolicy {
    Independent,
    ExactRevision(String),
}

/// Local bounded host protocol. Serialized requests carry no activation
/// capability: only Capture::prepare_request can produce an opaque patch.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BodyEdit {
    pub receiver: Option<String>,
    pub name: String,
    pub tail: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PrepareRequest {
    pub edits: Vec<BodyEdit>,
    /// Omit for a state-independent code edit; supply the actual read revision.
    pub state_revision: Option<String>,
}
#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum ControlRequest {
    Inspect {},
    ActivateNext {},
    RejectNext { reason: String },
}

/// Captured on the owner thread; expensive parsing/linking happens via prepare
/// on a worker without borrowing the live coordinator or its world.
#[derive(Clone)]
pub struct Capture {
    version: VersionedSnapshot,
    base: WorldPin,
    code: Arc<CodeGeneration>,
    staging: Arc<Mutex<Runtime>>,
    limits: fluxr::structured::Limits,
    max_bytes: usize,
    preparations: Arc<crate::retention::Permits>,
}
fn check_preview_cancel(cancel: &Cancellation) -> Result<()> {
    if cancel.is_cancelled() {
        Err(fault("cancelled", "Preview cancelled"))
    } else {
        Ok(())
    }
}
impl Capture {
    pub fn prepare_request(
        &self,
        request: PrepareRequest,
        compiler: [u8; 32],
    ) -> Result<PreparedPatch> {
        self.prepare_request_cancellable(request, compiler, &Cancellation::default())
    }
    pub fn prepare_request_cancellable(
        &self,
        request: PrepareRequest,
        compiler: [u8; 32],
        cancel: &Cancellation,
    ) -> Result<PreparedPatch> {
        self.prepare_with_checkpoint(request, compiler, cancel, || {})
    }
    fn prepare_with_checkpoint(
        &self,
        request: PrepareRequest,
        compiler: [u8; 32],
        cancel: &Cancellation,
        source_opened: impl FnOnce(),
    ) -> Result<PreparedPatch> {
        check_preview_cancel(cancel)?;
        let reservation = self.preparations.reserve()?;
        let started = Instant::now();
        use fluxr::{collaboration::DeclarationKey, structured::authoring::QueryLimits};
        if request.edits.is_empty()
            || request.edits.len() > 512
            || request.edits.iter().map(|e| e.tail.len()).sum::<usize>() > 8 * 1024 * 1024
        {
            return Err(fault("resource_limit", "edit request bound"));
        }
        let source = self.open_source_cancellable(compiler, cancel)?;
        source_opened();
        check_preview_cancel(cancel)?;
        let mut proposals = vec![];
        for (i, edit) in request.edits.into_iter().enumerate() {
            let key = DeclarationKey {
                receiver: edit.receiver,
                name: edit.name,
            };
            let draft = source
                .begin(&[key.clone()], cancel)
                .map_err(|e| fault("edit", e.to_string()))?;
            let ticket = draft
                .context(draft.binding(), &key, &[], QueryLimits::default(), cancel)
                .map_err(|e| fault("edit", e.to_string()))?;
            proposals.push(
                draft
                    .replace_body(&ticket, &edit.tail, cancel)
                    .and_then(|d| d.finish(&format!("edit_{i}"), cancel))
                    .map_err(|e| fault("edit", e.to_string()))?,
            );
        }
        let edit = source
            .prepare(&proposals, cancel)
            .map_err(|e| fault("edit", e.to_string()))?;
        check_preview_cancel(cancel)?;
        let mut patch = self.prepare_reserved(
            edit,
            request
                .state_revision
                .map_or(StatePolicy::Independent, StatePolicy::ExactRevision),
            reservation,
        )?;
        check_preview_cancel(cancel)?;
        patch.preparation_ns = started.elapsed().as_nanos().to_string();
        patch.preparation_scope = "structural_and_runtime_candidate";
        Ok(patch)
    }
    pub fn pin(&self) -> &WorldPin {
        &self.base
    }
    pub fn open_source(&self, compiler: [u8; 32]) -> Result<CurrentSource> {
        self.open_source_cancellable(compiler, &Cancellation::default())
    }
    fn open_source_cancellable(
        &self,
        compiler: [u8; 32],
        cancel: &Cancellation,
    ) -> Result<CurrentSource> {
        check_preview_cancel(cancel)?;
        let doc = SourceDocument::parse(&self.code.source).map_err(Fault::checked)?;
        let pins = SourcePins::from_document(&doc, self.version.version().epoch, compiler)
            .map_err(|e| fault("edit", e.to_string()))?;
        CurrentSource::open(self.version.clone(), &self.code.source, &pins, cancel)
            .map_err(|e| fault("edit", e.to_string()))
    }
    pub fn prepare(&self, edit: PreparedEdit, state: StatePolicy) -> Result<PreparedPatch> {
        self.prepare_reserved(edit, state, self.preparations.reserve()?)
    }
    fn prepare_reserved(
        &self,
        edit: PreparedEdit,
        state: StatePolicy,
        reservation: Arc<()>,
    ) -> Result<PreparedPatch> {
        let started = Instant::now();
        if matches!(&state, StatePolicy::ExactRevision(r) if r != &self.base.state_revision) {
            return Err(fault(
                "state_conflict",
                "state reads must identify the captured revision",
            ));
        }
        let (candidate, source, report) = edit.into_parts();
        if candidate.base() != self.version.version()
            || report.accepted.is_empty()
            || !report.rejected.is_empty()
        {
            return Err(fault(
                "edit_conflict",
                "candidate must be a complete accepted structural composition",
            ));
        }
        let doc = SourceDocument::parse(&source).map_err(Fault::checked)?;
        if doc.has_native_items() {
            return Err(fault("native_identity", "native host rebuild required"));
        }
        // This private registry is a staging namespace, never the active world.
        // Keep Runtime's issued revisions, including rejected preparations/ABA.
        let runtime = self
            .staging
            .lock()
            .map_err(|_| fault("poisoned", "staging lock"))?;
        let prior = runtime.inspect("game").map_err(Fault::runtime)?;
        let info = runtime
            .stage_generation("game", prior.revision, &source)
            .map_err(Fault::runtime)?;
        crate::validate_entries(&doc, &info)?;
        let descriptor = crate::state_descriptor(&doc, &info.exports["game_init"].1);
        let old = self.code.snapshot.info().map_err(Fault::runtime)?;
        if descriptor != self.code.state_descriptor
            || old.exports != info.exports
            || old.host_requirements != info.host_requirements
        {
            return Err(fault(
                "interface",
                "code-only patch changes state, entries or service closure",
            ));
        }
        let snapshot = runtime.snapshot("game").map_err(Fault::runtime)?;
        let pinned = runtime
            .capture_pinned(&snapshot.pin())
            .map_err(|e| Fault::runtime(e.error))?;
        let revision = CodeRevision {
            program_snapshot: candidate.snapshot().id().to_string(),
            modules: vec![ModulePin {
                name: info.name,
                revision: info.revision.to_string(),
                source_sha256: info.source_sha256,
                native_digest: info.native_digest,
            }],
        };
        let code = Arc::new(CodeGeneration {
            snapshot,
            pinned,
            revision: revision.clone(),
            owner: self.code.owner.clone(),
            source: source.to_string(),
            state_descriptor: descriptor,
            services: self.code.services.clone(),
        });
        // Resolve both entry points and warm any tier now, never in a tick.
        code.prepare(self.limits)?;
        let bytes = code_bytes(&code);
        if bytes > self.max_bytes {
            return Err(fault(
                "resource_limit",
                "prepared closure exceeds code reservation",
            ));
        }
        Ok(PreparedPatch {
            _reservation: reservation,
            candidate,
            code,
            base: self.base.clone(),
            state,
            revision,
            accepted_edits: report.accepted,
            bytes,
            preparation_ns: started.elapsed().as_nanos().to_string(),
            preparation_scope: "runtime_candidate",
        })
    }
}
fn code_bytes(code: &CodeGeneration) -> usize {
    code.source.len() + code.state_descriptor.len() + code.snapshot.module().encode().len()
}
pub struct PreparedPatch {
    _reservation: Arc<()>,
    candidate: VersionedCandidate,
    code: Arc<CodeGeneration>,
    base: WorldPin,
    state: StatePolicy,
    revision: CodeRevision,
    accepted_edits: Vec<String>,
    bytes: usize,
    preparation_ns: String,
    preparation_scope: &'static str,
}
#[derive(Clone, Debug, Serialize)]
pub struct Decision {
    pub candidate_id: String,
    pub accepted: bool,
    pub conflict: Option<String>,
    pub message: String,
    pub expected: WorldPin,
    pub observed: WorldPin,
    pub accepted_edits: Vec<String>,
    pub rejected_edits: Vec<String>,
    pub publication_epoch: String,
    /// Boundary after this committed tick; next tick uses the new code.
    pub activation_tick: String,
    pub preparation_ns: String,
    pub preparation_scope: &'static str,
    pub publication_ns: String,
}
#[derive(Serialize)]
pub struct Inspection {
    pub world: WorldPin,
    pub queued: usize,
    pub retained_generations: usize,
    pub retained_code_bytes: usize,
    pub retained_state_bytes: usize,
    pub prepared_code_reservations: usize,
    pub prepared_code_reservation_bytes: usize,
    pub prepared_state_reservation_bytes: usize,
    pub checkpoint_pressure: crate::retention::Pressure,
    pub accepted: u64,
    pub rejected: u64,
    pub last_decision: Option<Decision>,
}

pub struct Coordinator {
    checkpoints: state::Control,
    pub(crate) game: Game,
    program: VersionedProgram,
    active: Arc<Generation>,
    history: Vec<Weak<Generation>>,
    codes: Vec<Weak<CodeGeneration>>,
    queue: VecDeque<(String, PreparedPatch)>,
    audit: VecDeque<Decision>,
    tasks: BTreeMap<String, Task>,
    task_codes: BTreeMap<String, Arc<CodeGeneration>>,
    bounds: Bounds,
    serial: u64,
    accepted: u64,
    rejected: u64,
}
#[cfg(fluxr_dev_overlay)]
pub(crate) struct OverlayCode {
    code: Arc<CodeGeneration>,
    snapshot: Snapshot,
}
#[cfg(fluxr_dev_overlay)]
pub fn overlay_snapshot(
    pin: &WorldPin,
) -> std::result::Result<fluxr::dev_overlay::HostSnapshot, String> {
    use fluxr::dev_overlay::{HostSnapshot, protocol::*};
    let [module] = pin.code_revision.modules.as_slice() else {
        return Err("Expected one admitted game module".into());
    };
    let generation = next_counter(
        pin.publication_epoch
            .parse::<u64>()
            .map_err(|e| e.to_string())?,
    )?;
    Ok(HostSnapshot {
        code: CodePin {
            generation,
            source_sha256: module.source_sha256.clone(),
            native_digest: module
                .native_digest
                .clone()
                .unwrap_or_else(|| sha256(b"fluxr-native-bindings-v1\0")),
            compiler_sha256: sha256(env!("FLUXR_RUNTIME_ID").as_bytes()),
        },
        state_revision: Some(pin.state_revision.clone()),
        module: None,
        presentation: None,
        format: PayloadFormat::GameEdit,
    })
}
impl Coordinator {
    /// Opaque retained checked code plus its original authoring snapshot.
    #[cfg(fluxr_dev_overlay)]
    pub(crate) fn overlay_retain_code(&self) -> OverlayCode {
        OverlayCode {
            code: self.game.code.clone(),
            snapshot: self.program.snapshot().clone(),
        }
    }
    /// Restore the admitted code closure on the actual current logical state.
    /// No source parsing, fabricated compiler identity, or historical state copy.
    #[cfg(fluxr_dev_overlay)]
    pub(crate) fn overlay_restore_code(
        &mut self,
        retained: &OverlayCode,
        effects: &mut crate::simulation::Effects,
    ) -> Result<Arc<Vec<fluxr::structured::Value>>> {
        if retained.code.owner != self.game.code.owner
            || retained.code.state_descriptor != self.game.code.state_descriptor
        {
            return Err(fault(
                "interface",
                "Retained code belongs to a different owner/state interface",
            ));
        }
        let candidate = self
            .program
            .capture()
            .prepare_replacement(retained.snapshot.clone());
        let patch = PreparedPatch {
            _reservation: self.checkpoints.code_preparations.reserve()?,
            candidate,
            code: retained.code.clone(),
            base: self.game.world.pin.clone(),
            state: StatePolicy::Independent,
            revision: retained.code.revision.clone(),
            accepted_edits: vec!["restore_retained_code".into()],
            bytes: code_bytes(&retained.code),
            preparation_ns: "0".into(),
            preparation_scope: "retained_checked_code",
        };
        self.admit_interactive_patch(patch, effects, &Cancellation::default())
    }
    /// Explicit paused stepping holds current axes/actions/buttons, with no new
    /// input edges, relative motion or events. The input is retained for replay.
    #[cfg(fluxr_dev_overlay)]
    pub(crate) fn overlay_fixed_input(&self) -> crate::input::InputSnapshot {
        let mut input = self.game.world.input.clone();
        input.pressed = 0;
        input.released = 0;
        input.motion = [0; 2];
        input.events.clear();
        input
    }
    #[cfg(fluxr_dev_overlay)]
    pub(crate) fn overlay_has_pending_publication(&self) -> bool {
        !self.queue.is_empty()
    }
    /// Trial-evaluate on a captured world. Keep the draw list for paused presentation
    /// and discard the trial state, RNG and staged service commands.
    #[cfg(fluxr_dev_overlay)]
    pub fn interactive_preview(
        &mut self,
        request: PrepareRequest,
        compiler: [u8; 32],
        effects: &mut crate::simulation::Effects,
    ) -> Result<Arc<Vec<fluxr::structured::Value>>> {
        let patch = self.capture().prepare_request(request, compiler)?;
        self.admit_interactive_patch(patch, effects, &Cancellation::default())
    }
    #[cfg(fluxr_dev_overlay)]
    pub fn admit_interactive_patch(
        &mut self,
        patch: PreparedPatch,
        effects: &mut crate::simulation::Effects,
        cancel: &Cancellation,
    ) -> Result<Arc<Vec<fluxr::structured::Value>>> {
        self.admit_at_boundary(patch, effects, cancel, || {})
    }
    #[cfg(fluxr_dev_overlay)]
    fn admit_at_boundary(
        &mut self,
        patch: PreparedPatch,
        effects: &mut crate::simulation::Effects,
        cancel: &Cancellation,
        queued: impl FnOnce(),
    ) -> Result<Arc<Vec<fluxr::structured::Value>>> {
        check_preview_cancel(cancel)?;
        if !self.queue.is_empty() {
            return Err(fault("busy", "another publication is pending"));
        }
        let live = self.game.world.pin();
        if live.session_id != patch.base.session_id
            || live.world_id != patch.base.world_id
            || live.code_revision != patch.base.code_revision
            || live.publication_epoch != patch.base.publication_epoch
        {
            return Err(fault(
                "code_conflict",
                "Preview capture no longer identifies live code",
            ));
        }
        if matches!(&patch.state,StatePolicy::ExactRevision(r) if r!=&live.state_revision) {
            return Err(fault("state_conflict", "Preview captured an earlier state"));
        }

        let mut world = self.game.world.clone();
        world.pin.code_revision = patch.revision.clone();
        let preview = patch.code.prepare(self.game.limits)?.evaluate(&world)?;
        effects.admit_preview(&preview.draws)?;
        check_preview_cancel(cancel)?;
        self.queue(patch)?;
        queued();
        if cancel.is_cancelled() {
            self.reject_next("Preview cancelled at activation");
            return Err(fault("cancelled", "Preview cancelled at activation"));
        }
        let decision = self
            .activate_next()
            .ok_or_else(|| fault("preview", "empty queue"))?;
        if !decision.accepted {
            return Err(fault("preview", decision.message));
        }
        Ok(preview.draws)
    }
    #[cfg(fluxr_dev_overlay)]
    pub async fn interactive_segment<T>(
        &mut self,
        run: impl AsyncFnOnce(&mut crate::simulation::Simulation<'_>) -> T,
    ) -> Result<T> {
        self.reserve()?;
        let mut simulation =
            crate::simulation::Simulation::new(&mut self.game, Default::default())?;
        let value = run(&mut simulation).await;
        drop(simulation);
        self.refresh(self.active.memory.clone(), self.active.events.clone());
        Ok(value)
    }
    #[cfg(fluxr_dev_overlay)]
    pub fn finish_interactive(self) -> Game {
        self.game
    }
    /// A deterministic tool pause/input acknowledgement is a freshness boundary.
    /// Uses the same retained generation admission and observation publication.
    pub(crate) fn control_boundary(&mut self) -> Result<()> {
        self.reserve()?;
        self.game.world.pin.state_revision = self
            .game
            .world
            .pin
            .state_revision
            .parse::<u64>()
            .ok()
            .and_then(|n| n.checked_add(1))
            .ok_or_else(|| fault("capacity", "state revision exhausted"))?
            .to_string();
        self.refresh(self.active.memory.clone(), self.active.events.clone());
        Ok(())
    }
    /// Reuse FLX-017 cancellation and the publication root fence. No worker
    /// execution is awaited; a delayed proposal retains its old task generation.
    pub fn cancel_task(&mut self, id: &str) -> Result<()> {
        self.reserve()?;
        self.tasks
            .get_mut(id)
            .ok_or_else(|| fault("missing", "task"))?
            .cancel()
            .map_err(task_fault)?;
        self.refresh(self.active.memory.clone(), self.active.events.clone());
        Ok(())
    }
    pub fn handle(&mut self, request: ControlRequest) -> serde_json::Value {
        match request {
            ControlRequest::Inspect {} => serde_json::to_value(self.inspect()).expect("inspection"),
            ControlRequest::ActivateNext {} => {
                serde_json::json!({"decision":self.activate_next(),"world":self.game.world.pin()})
            }
            ControlRequest::RejectNext { reason } => {
                serde_json::json!({"decision":self.reject_next(&reason.chars().take(1024).collect::<String>()),"world":self.game.world.pin()})
            }
        }
    }
    pub fn new(mut game: Game, bounds: Bounds) -> Result<Self> {
        if bounds.queued == 0
            || bounds.queued > 64
            || bounds.retained_generations < 2
            || bounds.retained_generations > 64
            || bounds.tasks == 0
            || bounds.tasks > 1024
            || bounds.audit == 0
            || bounds.audit > 1024
            || bounds.retained_state_bytes == 0
        {
            return Err(fault("bounds", "invalid coordinator bounds"));
        }
        let doc = SourceDocument::parse(&game.code.source).map_err(Fault::checked)?;
        let program = VersionedProgram::new(authoring_snapshot(&doc).map_err(Fault::checked)?);
        if program.version().epoch.to_string() != game.world.pin.publication_epoch
            || program.snapshot().id().to_string() != game.world.pin.code_revision.program_snapshot
        {
            return Err(fault(
                "identity",
                "coordinator requires a fresh host generation",
            ));
        }
        let active = Arc::new(Generation {
            code: game.code.clone(),
            world: game.world.clone(),
            _assets: game.semantic_assets.clone(),
            memory: BTreeMap::new(),
            events: vec![],
            tasks: BTreeMap::new(),
        });
        let codes = vec![Arc::downgrade(&game.code)];
        if code_bytes(&game.code) > bounds.retained_code_bytes
            || state::generation_charge(&active) > bounds.retained_state_bytes
        {
            return Err(fault("resource_limit", "initial code/state reservation"));
        }
        let ledger = game
            .services
            .lock()
            .map_err(|_| fault("poisoned", "service lock"))?
            .presentation
            .ledger();
        let mut checkpoints = state::Control::new(bounds.queued, ledger);
        checkpoints.asset_provider = game.startup_asset_provider.take();
        Ok(Self {
            checkpoints,
            game,
            program,
            active,
            codes,
            history: vec![],
            queue: VecDeque::new(),
            audit: VecDeque::new(),
            tasks: BTreeMap::new(),
            task_codes: BTreeMap::new(),
            bounds,
            serial: 0,
            accepted: 0,
            rejected: 0,
        })
    }
    pub fn generation(&self) -> Arc<Generation> {
        self.active.clone()
    }
    pub fn capture(&self) -> Capture {
        Capture {
            version: self.program.capture(),
            base: self.game.world.pin.clone(),
            code: self.game.code.clone(),
            staging: self.game.staging.clone(),
            limits: self.game.limits,
            max_bytes: self.bounds.retained_code_bytes,
            preparations: self.checkpoints.code_preparations.clone(),
        }
    }
    pub fn inspect(&self) -> Inspection {
        Inspection {
            retained_state_bytes: self.retained_state_charge(),
            prepared_code_reservations: self.checkpoints.code_preparations.live(),
            prepared_code_reservation_bytes: self
                .checkpoints
                .code_preparations
                .live()
                .saturating_mul(self.bounds.retained_code_bytes),
            prepared_state_reservation_bytes: self.prepared_state_charge(),
            checkpoint_pressure: self.checkpoint_pressure(),
            world: self.game.world.pin.clone(),
            queued: self.queue.len(),
            retained_generations: self.history.iter().filter(|w| w.strong_count() > 0).count() + 1,
            retained_code_bytes: self.retained_code_charge(),
            accepted: self.accepted,
            rejected: self.rejected,
            last_decision: self.audit.back().cloned(),
        }
    }
    pub fn decisions(&self) -> &VecDeque<Decision> {
        &self.audit
    }
    fn known_code(&self, code: &Arc<CodeGeneration>) -> bool {
        let pointer = Arc::downgrade(code);
        self.codes
            .iter()
            .any(|known| known.ptr_eq(&pointer) && known.strong_count() > 0)
    }
    fn retained_code_charge(&self) -> usize {
        let mut seen = std::collections::BTreeSet::new();
        self.codes
            .iter()
            .filter_map(Weak::upgrade)
            .filter(|code| seen.insert(Arc::as_ptr(code)))
            .map(|code| code_bytes(&code))
            .fold(0, usize::saturating_add)
    }
    pub fn queue(&mut self, patch: PreparedPatch) -> Result<String> {
        if self.queue.len() >= self.bounds.queued {
            return Err(fault("busy", "candidate queue full"));
        }
        self.reserve()?;
        let retained = self.known_code(&patch.code);
        let bytes = self
            .retained_code_charge()
            .checked_add(if retained { 0 } else { patch.bytes })
            .filter(|n| *n <= self.bounds.retained_code_bytes);
        if bytes.is_none() {
            return Err(fault(
                "resource_limit",
                "retained code reservation exhausted",
            ));
        }
        self.serial = self
            .serial
            .checked_add(1)
            .ok_or_else(|| fault("exhausted", "candidate IDs"))?;
        let id = format!("patch_{}", self.serial);
        if !retained {
            self.codes.push(Arc::downgrade(&patch.code));
        }
        self.queue.push_back((id.clone(), patch));
        Ok(id)
    }
    fn reserve(&mut self) -> Result<()> {
        self.sync_task_floors();
        if self.game.stopped
            || !self
                .game
                .world
                .alive
                .load(std::sync::atomic::Ordering::Acquire)
        {
            return Err(fault("stopped", "world session has stopped"));
        }
        self.history.retain(|w| w.strong_count() > 0);
        let mut seen = std::collections::BTreeSet::new();
        self.codes
            .retain(|w| w.strong_count() > 0 && seen.insert(w.as_ptr()));
        let next_root = self
            .game
            .limits
            .cells
            .saturating_mul(64)
            .saturating_add(crate::physics::MAX_BYTES * 8)
            .saturating_add(
                self.bounds
                    .tasks
                    .saturating_mul(tasks::step::MAX_BYTES)
                    .saturating_mul(4),
            )
            .saturating_add(1024 * 1024);
        if self
            .retained_state_charge()
            .saturating_add(self.prepared_state_charge())
            .saturating_add(next_root)
            > self.bounds.retained_state_bytes
        {
            return Err(fault(
                "retention_pressure",
                "reachable state/native root reservation exhausted",
            ));
        }
        let retained = self.history.len() + 1 + usize::from(Arc::strong_count(&self.active) > 1);
        if retained > self.bounds.retained_generations {
            return Err(fault("busy", "retained generation limit"));
        }
        Ok(())
    }
    fn refresh(&mut self, memory: BTreeMap<String, i64>, events: Vec<(String, i32)>) {
        let new = Arc::new(Generation {
            code: self.game.code.clone(),
            world: self.game.world.clone(),
            _assets: self.game.semantic_assets.clone(),
            memory,
            events,
            tasks: self.observations(),
        });
        self.history.push(Arc::downgrade(&self.active));
        self.active = new;
    }
    fn observations(&self) -> BTreeMap<String, TaskObservation> {
        self.tasks
            .iter()
            .map(|(id, t)| {
                (
                    id.clone(),
                    TaskObservation {
                        pin: t.pin().clone(),
                        code_pin: t.code_pin(),
                        code_revision: self.task_codes[id].revision.clone(),
                        code_generation: self.task_codes[id].clone(),
                        export: t.export().into(),
                        interface_sha256: t.interface_sha256().into(),
                        state_schema_id: t.schema().id.clone(),
                        lifecycle: match t.lifecycle() {
                            tasks::Lifecycle::Runnable => "runnable",
                            tasks::Lifecycle::Running => "running",
                            tasks::Lifecycle::Waiting => "waiting",
                            tasks::Lifecycle::Done => "done",
                            tasks::Lifecycle::Fault => "fault",
                            tasks::Lifecycle::Cancelled => "cancelled",
                        },
                        state: t.state().cells.clone(),
                        terminal_result: t.terminal_result().map(|s| s.cells.clone()),
                    },
                )
            })
            .collect()
    }
    /// The borrow is the reversible admission fence: no tick/task admission or
    /// observation can overlap this exclusive transaction. Failure changes only
    /// bounded audit/queue state, never tasks or committed world roots.
    pub fn activate_next(&mut self) -> Option<Decision> {
        let (id, patch) = self.queue.pop_front()?;
        Some(self.decide(id, patch, None))
    }
    pub fn reject_next(&mut self, reason: &str) -> Option<Decision> {
        let (id, patch) = self.queue.pop_front()?;
        Some(self.decide(id, patch, Some(reason)))
    }
    fn decide(&mut self, id: String, patch: PreparedPatch, reject: Option<&str>) -> Decision {
        let started = Instant::now();
        let observed = self.game.world.pin.clone();
        let expected = patch.base.clone();
        let result = (|| {
            if let Some(reason) = reject {
                return Err(fault("cancelled", reason));
            }
            if self.game.stopped
                || !self
                    .game
                    .world
                    .alive
                    .load(std::sync::atomic::Ordering::Acquire)
            {
                return Err(fault("stopped", "world stopped"));
            }
            if expected.session_id != observed.session_id || expected.world_id != observed.world_id
            {
                return Err(fault("foreign_world", "candidate belongs to another world"));
            }
            if expected.code_revision != observed.code_revision
                || expected.publication_epoch != observed.publication_epoch
            {
                return Err(fault(
                    "code_conflict",
                    "base code/dependency closure or epoch changed",
                ));
            }
            if expected.asset_revision != observed.asset_revision
                || expected.resource_generation != observed.resource_generation
                || expected.state_schema_id != observed.state_schema_id
                || expected.abi_version != observed.abi_version
            {
                return Err(fault(
                    "dependency_conflict",
                    "schema, assets or ABI changed",
                ));
            }
            if matches!(&patch.state, StatePolicy::ExactRevision(r) if r != &observed.state_revision)
            {
                return Err(fault("state_conflict", "state-sensitive reads are stale"));
            }
            self.reserve()?;
            let revision = next(&observed.state_revision)?;
            // Allocate the complete observation before the last fallible CAS.
            // The state is the actual boundary state, including intervening ticks.
            let mut world = self.game.world.clone_for_publication();
            world.pin.code_revision = patch.revision.clone();
            world.pin.publication_epoch = next(&observed.publication_epoch)?;
            world.pin.state_revision = revision;
            let mut observations = self.observations();
            for (id, task) in &self.tasks {
                if !matches!(
                    task.lifecycle(),
                    tasks::Lifecycle::Done | tasks::Lifecycle::Fault | tasks::Lifecycle::Cancelled
                ) {
                    let view = observations.get_mut(id).expect("owned task observation");
                    view.pin.task_generation = view
                        .pin
                        .task_generation
                        .checked_add(1)
                        .ok_or_else(|| fault("exhausted", "task generation"))?;
                    view.lifecycle = "cancelled";
                }
            }
            let root = Arc::new(Generation {
                code: patch.code.clone(),
                world: world.clone(),
                _assets: self.game.semantic_assets.clone(),
                memory: self.active.memory.clone(),
                events: self.active.events.clone(),
                tasks: observations,
            });
            self.history.reserve(1);
            // LAST fallible operation. VersionedProgram checks opaque authority,
            // exact epoch and exhaustion, including unchanged-source publication.
            let activation = self
                .program
                .activate(patch.candidate, self.game.world.tick)
                .map_err(|e| fault("publication_conflict", e.to_string()))?;
            self.game.code = patch.code;
            debug_assert_eq!(
                activation.after.epoch,
                world
                    .pin
                    .publication_epoch
                    .parse::<u64>()
                    .expect("host epoch")
            );
            self.game.world = world;
            // cancel cannot fail for admitted generation/sequence counters (Task
            // reserves them at admission/begin). Only accepted patches invalidate.
            for task in self.tasks.values_mut() {
                let _ = task.cancel();
            }
            self.history.push(Arc::downgrade(&self.active));
            self.active = root;
            Ok(())
        })();
        let (accepted, conflict, message) = match result {
            Ok(()) => (true, None, "activated".into()),
            Err(e) => (false, Some(e.code), e.message),
        };
        if accepted {
            self.accepted = self.accepted.saturating_add(1);
        } else {
            self.rejected = self.rejected.saturating_add(1);
        }
        let decision = Decision {
            candidate_id: id,
            accepted,
            conflict,
            message,
            expected,
            observed,
            accepted_edits: if accepted {
                patch.accepted_edits.clone()
            } else {
                vec![]
            },
            rejected_edits: if accepted {
                vec![]
            } else {
                patch.accepted_edits.clone()
            },
            publication_epoch: self.game.world.pin.publication_epoch.clone(),
            activation_tick: self.game.world.pin.tick.clone(),
            preparation_ns: patch.preparation_ns,
            preparation_scope: patch.preparation_scope,
            publication_ns: started.elapsed().as_nanos().to_string(),
        };
        if self.audit.len() == self.bounds.audit {
            self.audit.pop_front();
        }
        self.audit.push_back(decision.clone());
        decision
    }
    /// Simulation::new resolves warm retained exports outside Simulation::step.
    /// Its borrow prevents publication halfway through any bounded tick batch.
    pub fn simulate<T>(
        &mut self,
        configuration: crate::simulation::Configuration,
        run: impl FnOnce(&mut crate::simulation::Simulation<'_>) -> T,
    ) -> Result<T> {
        self.reserve()?;
        let mut simulation = crate::simulation::Simulation::new(&mut self.game, configuration)?;
        let value = run(&mut simulation);
        drop(simulation);
        self.refresh(self.active.memory.clone(), self.active.events.clone());
        Ok(value)
    }
    /// Delayed frames retain their exact generation; stale/duplicate commits
    /// fail before renderer admission or any world mutation.
    pub fn commit_frame(&mut self, mut frame: crate::CandidateFrame) -> Result<bool> {
        self.reserve()?;
        if frame.base != self.game.world.pin {
            return Err(fault("stale_result", "frame generation changed"));
        }
        // This additive path is device-free. Rendered ticks use Simulation.
        let mut effects = crate::simulation::Effects::headless();
        if !effects.prepare_assets(self.game.world.pin(), self.game.semantic_assets.as_deref())? {
            return Err(fault("not_ready", "CPU asset projection pending"));
        }
        effects.present_recorded(&frame.draws)?;
        // This API has no cue delivery route. Consume reversible intents with
        // the accepted candidate; an empty committed batch is quiescent.
        frame.cues.clear();
        let close = self.game.world.commit(frame)?;
        self.refresh(self.active.memory.clone(), self.active.events.clone());
        Ok(close)
    }
    pub fn admit_task(
        &mut self,
        export: String,
        schema: tasks::step::StateSchema,
        state: tasks::step::State,
        limits: tasks::TaskLimits,
    ) -> Result<String> {
        self.reserve()?;
        self.admit_task_identity()?;
        if self.tasks.len() >= self.bounds.tasks {
            return Err(fault("busy", "task/tombstone bound"));
        }
        self.serial = self
            .serial
            .checked_add(1)
            .ok_or_else(|| fault("exhausted", "task IDs"))?;
        let id = format!("task_{}", self.serial);
        let context = Context {
            world: task_world(self.game.world.pin()),
            task: TaskPin {
                task_id: id.clone(),
                task_generation: 0,
                step_sequence: 0,
            },
        };
        let task = Task::new(
            self.game.code.pinned.clone(),
            export,
            context,
            schema,
            state,
            limits,
        )
        .map_err(task_fault)?;
        self.tasks.insert(id.clone(), task);
        self.task_codes.insert(id.clone(), self.game.code.clone());
        self.refresh(self.active.memory.clone(), self.active.events.clone());
        Ok(id)
    }
    pub fn task(&self, id: &str) -> Option<&Task> {
        self.tasks.get(id)
    }
    pub fn task_context(&self, id: &str) -> Result<Context> {
        let task = self.tasks.get(id).ok_or_else(|| fault("missing", "task"))?;
        Ok(Context {
            world: task_world(self.game.world.pin()),
            task: task.pin().clone(),
        })
    }
    pub fn begin_task(
        &mut self,
        id: &str,
        input: tasks::Input,
        limits: fluxr::structured::Limits,
    ) -> Result<StepWork> {
        self.reserve()?;
        let context = self.task_context(id)?;
        let work = self
            .tasks
            .get_mut(id)
            .unwrap()
            .begin(context, input, limits)
            .map_err(task_fault);
        self.refresh(self.active.memory.clone(), self.active.events.clone());
        work
    }
    pub fn prepare_task(
        &self,
        id: &str,
        proposal: StepProposal,
    ) -> Result<StepCommit<StagedCommands>> {
        let context = self.task_context(id)?;
        self.tasks
            .get(id)
            .unwrap()
            .prepare_commit(proposal, &context, |commands| {
                let mut memory = self.active.memory.clone();
                let mut events = self.active.events.clone();
                for command in commands {
                    match command.op {
                        tasks::step::CommandOp::MemoryAdd => {
                            let n = memory.entry(command.logical_id.clone()).or_default();
                            *n = n
                                .checked_add(command.value as i64)
                                .ok_or(tasks::Failure::Limit("memory overflow"))?;
                        }
                        tasks::step::CommandOp::EventEmit => {
                            events.push((command.logical_id.clone(), command.value))
                        }
                    }
                }
                if memory.len() > 1024 || events.len() > 1024 {
                    return Err(tasks::Failure::Limit("command storage"));
                }
                Ok(StagedCommands { memory, events })
            })
            .map_err(task_fault)
    }
    pub fn publish_task(
        &mut self,
        id: &str,
        commit: StepCommit<StagedCommands>,
    ) -> Result<StepReceipt<StagedCommands>> {
        self.reserve()?;
        let context = self.task_context(id)?;
        let revision = next(&self.game.world.pin.state_revision)?;
        let mut receipt = self
            .tasks
            .get_mut(id)
            .unwrap()
            .publish(commit, &context)
            .map_err(task_fault)?;
        // A terminal fault is a separate control-root commit, retaining prior
        // gameplay payload/effects but still advancing the world state revision.
        self.game.world.pin.state_revision = revision;
        if let Some(staged) = receipt.effects.take() {
            self.refresh(staged.memory, staged.events);
        } else {
            self.refresh(self.active.memory.clone(), self.active.events.clone());
        }
        Ok(receipt)
    }
}
pub struct StagedCommands {
    memory: BTreeMap<String, i64>,
    events: Vec<(String, i32)>,
}

#[cfg(test)]
mod tests {
    use super::*;
    fn setup() -> (crate::Host, Coordinator) {
        let mut host = crate::Host::new();
        let game = host
            .load(std::path::Path::new(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/examples/live-patch/game.json"
            )))
            .unwrap();
        (host, Coordinator::new(game, Bounds::default()).unwrap())
    }
    #[cfg(fluxr_dev_overlay)]
    #[test]
    fn cancellation_during_capture_and_at_final_activation_releases_reservations() {
        let (_host, mut c) = setup();
        let request = || PrepareRequest {
            edits: vec![BodyEdit {
                receiver: None,
                name: "gain".into(),
                tail: "ret 10".into(),
            }],
            state_revision: None,
        };
        let before = c.generation();
        let snapshot = c.capture();
        for early in [true, false] {
            let cancel = Cancellation::default();
            if early {
                cancel.cancel();
            }
            assert!(
                snapshot
                    .prepare_with_checkpoint(request(), [0; 32], &cancel, || cancel.cancel())
                    .is_err()
            );
            assert_eq!(c.inspect().prepared_code_reservations, 0);
        }
        let mut effects = crate::simulation::Effects::headless();
        for before_trial in [true, false] {
            let candidate = patch(&c);
            let cancel = Cancellation::default();
            if before_trial {
                cancel.cancel();
            }
            let result = c.admit_at_boundary(candidate, &mut effects, &cancel, || cancel.cancel());
            assert_eq!(result.unwrap_err().code, "cancelled");
            assert_eq!(c.generation().world.pin(), before.world.pin());
            assert_eq!(c.inspect().prepared_code_reservations, 0);
            assert!(c.queue.is_empty());
        }
    }

    fn patch(c: &Coordinator) -> PreparedPatch {
        c.capture()
            .prepare_request(
                PrepareRequest {
                    edits: vec![BodyEdit {
                        receiver: None,
                        name: "gain".into(),
                        tail: "ret 10".into(),
                    }],
                    state_revision: None,
                },
                sha2::Sha256::digest(crate::native_identity().as_bytes()).into(),
            )
            .unwrap()
    }
    use sha2::Digest;
    #[test]
    fn protocol_and_state_read_admission_are_explicit_and_nonmutating() {
        let (_host, mut c) = setup();
        assert!(
            serde_json::from_str::<ControlRequest>(r#"{"op":"inspect","unexpected":true}"#)
                .is_err()
        );
        assert!(
            serde_json::from_str::<ControlRequest>(r#"{"op":"activate_next","unexpected":true}"#)
                .is_err()
        );
        let before = c.generation();
        let empty = PrepareRequest {
            edits: vec![],
            state_revision: None,
        };
        assert!(c.capture().prepare_request(empty, [1; 32]).is_err());
        let wrong = PrepareRequest {
            edits: vec![BodyEdit {
                receiver: None,
                name: "gain".into(),
                tail: "ret 10".into(),
            }],
            state_revision: Some("999".into()),
        };
        assert!(c.capture().prepare_request(wrong, [1; 32]).is_err());
        let inspect = c.handle(serde_json::from_str(r#"{"op":"inspect"}"#).unwrap());
        assert_eq!(inspect["world"]["publication_epoch"], "0");
        assert!(c.activate_next().is_none());
        assert_eq!(c.generation().world.pin(), before.world.pin());
    }
    #[test]
    fn changed_asset_and_removed_recreated_module_pins_cannot_publish() {
        let (_host, mut c) = setup();
        let before = c.generation();
        let mut p = patch(&c);
        p.base.asset_revision = "0".repeat(64);
        c.queue(p).unwrap();
        assert_eq!(
            c.activate_next().unwrap().conflict.as_deref(),
            Some("dependency_conflict")
        );
        let old_pin = c.game.code.snapshot.pin();
        {
            let runtime = c.game.staging.lock().unwrap();
            let current = runtime.inspect("game").unwrap();
            runtime.remove("game", current.revision).unwrap();
            let recreated = runtime.install("game", None, &c.game.code.source).unwrap();
            assert!(recreated.revision > old_pin.revision);
            assert!(runtime.capture_pinned(&old_pin).is_err());
        }
        let mut p = patch(&c);
        p.base.code_revision.modules[0].revision =
            next(&p.base.code_revision.modules[0].revision).unwrap();
        c.queue(p).unwrap();
        assert_eq!(
            c.activate_next().unwrap().conflict.as_deref(),
            Some("code_conflict")
        );
        assert_eq!(c.generation().world.pin(), before.world.pin());
        assert_eq!(c.generation().world.state(), before.world.state());
    }
    #[test]
    fn concurrent_reader_never_switches_entry_or_helper_during_publication() {
        let (_host, mut c) = setup();
        let old = c.generation();
        // Device pins stay on their renderer owner thread. The owner retains
        // this complete root until join; the pure worker gets one code/state
        // capture from it, never independently sampled live fields.
        let code = old.code.clone();
        let world = old.world.clone();
        let (ready, started) = std::sync::mpsc::sync_channel(0);
        let (release, wait) = std::sync::mpsc::sync_channel(0);
        let reader = std::thread::spawn(move || {
            let mut prepared = code.prepare(Default::default()).unwrap();
            ready.send(()).unwrap();
            wait.recv().unwrap();
            for _ in 0..100 {
                assert_eq!(
                    prepared.evaluate(&world).unwrap().state,
                    fluxr::structured::Value::I64(3)
                );
                assert_eq!(world.pin().publication_epoch, "0");
            }
        });
        started.recv().unwrap();
        c.queue(patch(&c)).unwrap();
        assert!(c.activate_next().unwrap().accepted);
        release.send(()).unwrap();
        let current = c.generation();
        let mut prepared = current.code.prepare(Default::default()).unwrap();
        for _ in 0..100 {
            assert_eq!(
                prepared.evaluate(&current.world).unwrap().state,
                fluxr::structured::Value::I64(10)
            );
        }
        reader.join().unwrap();
    }
}
