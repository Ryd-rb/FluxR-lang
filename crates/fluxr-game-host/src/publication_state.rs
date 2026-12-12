//! State transactions are children of the existing publication coordinator.
//! All fallible preparation precedes its final opaque-authority CAS.
use super::*;
use crate::{
    checkpoint::{self, Data, RestoreReceipt, RollbackMode, WorldImage},
    migration::{Cancellation, Migration, MigrationChain, Progress},
    retention::{Entry, Pressure, Retention},
    state_schema::Schema,
};
use fluxr::game_api::{Owner, ServiceLifecycle, conformance::MemoryService};
#[path = "publication_assets.rs"]
mod asset;
#[path = "publication_fork.rs"]
mod fork;
use asset::{asset_logicals, asset_revision};

const MAX_TRANSITION_BYTES: usize = 8 * 1024 * 1024;
const MAX_TRANSITION_FUEL: u64 = 4_000_000;

pub(super) struct Control {
    schema: Option<Schema>,
    task_shapes: BTreeMap<String, Schema>,
    provider: Option<MemoryService>,
    conformance_muted: bool,
    pub(super) asset_provider: Option<crate::assets::Assets>,
    pending_assets: Option<PendingAssets>,
    asset_serial: u64,
    asset_receipts: VecDeque<(String, crate::assets::Receipt)>,
    asset_retention: Option<Arc<dyn std::any::Any + Send + Sync>>,
    retained: Retention<RetainedCheckpoint>,
    preparation: Weak<()>,
    ledger: crate::presentation::EffectLedger,
    task_floors: BTreeMap<String, TaskFloor>,
    schema_bindings: BTreeMap<String, String>,
    pub(super) code_preparations: Arc<crate::retention::Permits>,
}
#[derive(Clone, Copy, Default)]
struct TaskFloor {
    generation: u64,
    sequence: u64,
    charged: u64,
    output: u64,
}
impl Control {
    pub(super) fn new(queued: usize, ledger: crate::presentation::EffectLedger) -> Self {
        Self {
            schema: None,
            task_shapes: BTreeMap::new(),
            provider: None,
            conformance_muted: false,
            asset_provider: None,
            pending_assets: None,
            asset_serial: 0,
            asset_receipts: VecDeque::new(),
            asset_retention: None,
            retained: Retention::new(4, 64 * 1024 * 1024).expect("fixed checkpoint bounds"),
            preparation: Weak::new(),
            ledger,
            task_floors: BTreeMap::new(),
            schema_bindings: BTreeMap::new(),
            code_preparations: Arc::new(crate::retention::Permits::new(queued + 1)),
        }
    }
}
pub struct RetainedCheckpoint {
    bytes: Vec<u8>,
    root: Arc<Generation>,
    assets: crate::manifest::Assets,
    limits: fluxr::structured::Limits,
    state_entities: Arc<Vec<Vec<usize>>>,
    asset_capture: Option<AssetCapture>,
}
#[derive(Clone)]
struct AssetCapture {
    snapshot: Arc<crate::assets::RetainedBindings>,
    config: crate::assets::ProviderConfig,
}
struct PendingAssets {
    id: String,
    base: WorldPin,
    provider: crate::assets::Assets,
    ticket: fluxr::game_api::Handle,
}
pub type Checkpoint = Arc<Entry<RetainedCheckpoint>>;
impl RetainedCheckpoint {
    pub(crate) fn physics_resources(&self) -> usize {
        self.root.world.physics.logical_resources.len()
    }
    pub(crate) fn asset_resources(&self) -> usize {
        self.root._assets.as_ref().map_or(0, |a| a.len())
    }
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }
}
pub struct TransitionCapture {
    capture: Capture,
    _reservation: Arc<()>,
    schema: Option<Schema>,
    task_schemas: BTreeMap<String, (String, Schema)>,
    bindings: BTreeMap<String, String>,
}
pub struct TaskMigration {
    pub migration: Migration,
    pub schema: tasks::step::StateSchema,
}
pub struct Transition {
    candidate: VersionedCandidate,
    code: Arc<CodeGeneration>,
    base: WorldPin,
    game: MigrationChain,
    tasks: BTreeMap<String, Vec<TaskMigration>>,
    bindings: BTreeMap<String, String>,
    exact_state: Option<String>,
    _reservation: Arc<()>,
}
impl Transition {
    /// State-sensitive preparation must declare its complete read revision.
    pub fn require_state_revision(mut self, revision: String) -> Self {
        self.exact_state = Some(revision);
        self
    }
}
impl TransitionCapture {
    pub fn prepare(
        self,
        source: &str,
        game: Migration,
        tasks: BTreeMap<String, TaskMigration>,
    ) -> Result<Transition> {
        self.prepare_inner(
            source,
            MigrationChain::single(game),
            tasks.into_iter().map(|(id, m)| (id, vec![m])).collect(),
            false,
        )
    }
    /// Preflight every version and publish only the final source/state pair.
    /// Task chains must follow the same schema IDs and number of steps as game.
    pub fn prepare_chain(
        self,
        source: &str,
        game: MigrationChain,
        tasks: BTreeMap<String, Vec<TaskMigration>>,
    ) -> Result<Transition> {
        self.prepare_inner(source, game, tasks, true)
    }
    fn prepare_inner(
        self,
        source: &str,
        game: MigrationChain,
        tasks: BTreeMap<String, Vec<TaskMigration>>,
        preflight: bool,
    ) -> Result<Transition> {
        let c = &self.capture;
        if source.len() > MAX_TRANSITION_BYTES
            || tasks.len() > 64
            || tasks.values().any(|steps| steps.len() != game.len())
        {
            return Err(fault("resource_limit", "transition preparation bound"));
        }
        let fuel = tasks
            .values()
            .flatten()
            .try_fold(game.reserved_instructions(), |n, t| {
                t.migration
                    .reserved_instructions()
                    .checked_mul(2)
                    .and_then(|v| n.checked_add(v))
            })
            .ok_or_else(|| fault("migration_budget", "aggregate fuel overflow"))?;
        if fuel > MAX_TRANSITION_FUEL {
            return Err(fault("migration_budget", "aggregate paused fuel policy"));
        }
        let mut bindings = self.bindings.clone();
        if preflight {
            game.steps()
                .iter()
                .chain(tasks.values().flatten().map(|t| &t.migration))
                .try_fold(0usize, |n, m| -> Result<usize> {
                    let bytes = n.saturating_add(m.retained_bytes()?);
                    if bytes > MAX_TRANSITION_BYTES {
                        return Err(fault(
                            "migration_budget",
                            "aggregate retained migration bytes",
                        ));
                    }
                    Ok(bytes)
                })?;
            if self.schema.as_ref() != Some(game.from()) || tasks.len() != self.task_schemas.len() {
                return Err(fault(
                    "state_schema",
                    "complete captured game/task schemas required",
                ));
            }
            for step in game.steps() {
                bind_schema(
                    &mut bindings,
                    format!("game/{}", step.to.id),
                    step.to.fingerprint()?,
                )?;
            }
            for (id, steps) in &tasks {
                let (export, shape) = self
                    .task_schemas
                    .get(id)
                    .ok_or_else(|| fault("state_schema", "unknown task migration"))?;
                if steps.len() != game.len() {
                    return Err(fault(
                        "state_schema",
                        "task chain must follow every game version",
                    ));
                }
                let mut from = shape;
                for (m, g) in steps.iter().zip(game.steps()) {
                    m.migration.preflight()?;
                    m.schema
                        .validate()
                        .map_err(|_| fault("state_schema", "invalid task descriptor"))?;
                    if !matches!(&m.migration.to.shape, crate::state_schema::Shape::Record(fields)
                        if fields.len() == m.schema.cells && fields.iter().all(|f|
                            matches!(f.shape, crate::state_schema::Shape::I64 | crate::state_schema::Shape::Handle(_))))
                    {
                        return Err(fault(
                            "state_schema",
                            "task migration requires matching signed-cell record",
                        ));
                    }
                    if &m.migration.from != from
                        || m.migration.from.id != g.from.id
                        || m.migration.to.id != g.to.id
                        || m.schema.id != g.to.id
                    {
                        return Err(fault("state_schema", "noncontiguous task chain"));
                    }
                    bind_schema(
                        &mut bindings,
                        format!("task/{export}/{}", m.schema.id),
                        task_binding(&m.migration.to, &m.schema)?,
                    )?;
                    from = &m.migration.to;
                }
            }
        } else {
            // Legacy single-step preparation retains its boundary validation.
            bindings.clear();
        }
        let doc = SourceDocument::parse(source).map_err(Fault::checked)?;
        if doc.has_native_items() {
            return Err(fault(
                "native_identity",
                "migration cannot introduce native extensions",
            ));
        }
        let snapshot = authoring_snapshot(&doc).map_err(Fault::checked)?;
        let candidate = c.version.prepare_replacement(snapshot);
        let runtime = c
            .staging
            .lock()
            .map_err(|_| fault("poisoned", "staging lock"))?;
        let prior = runtime.inspect("game").map_err(Fault::runtime)?;
        let info = runtime
            .stage_generation("game", prior.revision, source)
            .map_err(Fault::runtime)?;
        crate::validate_entries(&doc, &info)?;
        let old = c.code.snapshot.info().map_err(Fault::runtime)?;
        if info.host_requirements != old.host_requirements {
            return Err(fault(
                "dependency_conflict",
                "migration cannot change native service closure",
            ));
        }
        game.to().matches_type(&doc, &info.exports["game_init"].1)?;
        if game.from().id != c.base.state_schema_id || game.to().id == game.from().id {
            return Err(fault(
                "state_schema",
                "explicit schema transition requires a new schema ID",
            ));
        }
        let module = runtime.snapshot("game").map_err(Fault::runtime)?;
        let pinned = runtime
            .capture_pinned(&module.pin())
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
            snapshot: module,
            pinned,
            revision,
            owner: c.code.owner.clone(),
            source: source.into(),
            state_descriptor: crate::state_descriptor(&doc, &info.exports["game_init"].1),
            services: c.code.services.clone(),
        });
        code.prepare(c.limits)?;
        if code_bytes(&code) > c.max_bytes.min(MAX_TRANSITION_BYTES) {
            return Err(fault("resource_limit", "transition code reservation"));
        }
        Ok(Transition {
            candidate,
            code,
            base: c.base.clone(),
            game,
            tasks,
            bindings,
            exact_state: None,
            _reservation: self._reservation,
        })
    }
}
impl Coordinator {
    pub(super) fn sync_task_floors(&mut self) {
        for (id, t) in &self.tasks {
            let f = self.checkpoints.task_floors.entry(id.clone()).or_default();
            f.generation = f.generation.max(t.pin().task_generation);
            f.sequence = f.sequence.max(t.pin().step_sequence);
            f.charged = f.charged.max(t.charged_instructions());
            f.output = f.output.max(t.output_bytes());
        }
    }
    pub(super) fn admit_task_identity(&self) -> Result<()> {
        if self.checkpoints.task_floors.len() >= self.bounds.tasks {
            Err(fault("busy", "session task identity/tombstone bound"))
        } else {
            Ok(())
        }
    }
    /// One owner-reserved preparation at a time; the capability is retained by
    /// capture/plan until publication or drop. No uncounted prepared-code queue.
    pub fn transition_capture(&mut self) -> Result<TransitionCapture> {
        self.reserve()?;
        if self.checkpoints.preparation.strong_count() > 0 {
            return Err(fault("busy", "one reserved state-transition preparation"));
        }
        if self
            .retained_state_charge()
            .saturating_add(MAX_TRANSITION_BYTES * 4 + MAX_TRANSITION_FUEL as usize * 8)
            > self.bounds.retained_state_bytes
        {
            return Err(fault(
                "retention_pressure",
                "state-transition reservation exceeds reachable-state budget",
            ));
        }
        let reservation = Arc::new(());
        self.checkpoints.preparation = Arc::downgrade(&reservation);
        Ok(TransitionCapture {
            capture: self.capture(),
            _reservation: reservation,
            schema: self.checkpoints.schema.clone(),
            task_schemas: self
                .checkpoints
                .task_shapes
                .iter()
                .filter_map(|(id, shape)| {
                    self.tasks
                        .get(id)
                        .map(|t| (id.clone(), (t.export().to_string(), shape.clone())))
                })
                .collect(),
            bindings: self.checkpoints.schema_bindings.clone(),
        })
    }
    pub fn checkpoint_pressure(&self) -> Pressure {
        self.checkpoints.retained.pressure()
    }
    pub(super) fn retained_state_charge(&self) -> usize {
        self.history
            .iter()
            .filter_map(Weak::upgrade)
            .map(|g| generation_charge(&g))
            .chain(std::iter::once(generation_charge(&self.active)))
            .fold(0, usize::saturating_add)
    }
    pub(super) fn prepared_state_charge(&self) -> usize {
        if self.checkpoints.preparation.strong_count() > 0 {
            MAX_TRANSITION_BYTES * 4 + MAX_TRANSITION_FUEL as usize * 8
        } else {
            0
        }
    }
    pub fn set_checkpoint_limits(&mut self, entries: usize, bytes: usize) -> Result<()> {
        if self.checkpoints.retained.pressure().reachable_entries != 0 {
            return Err(fault(
                "busy",
                "checkpoint limits are immutable while history is reachable",
            ));
        }
        self.checkpoints.retained = Retention::new(entries, bytes)?;
        Ok(())
    }
    pub fn configure_checkpoints(
        &mut self,
        schema: Schema,
        task_shapes: BTreeMap<String, Schema>,
    ) -> Result<()> {
        self.reserve()?;
        if schema.id != self.game.world.pin.state_schema_id || task_shapes.len() != self.tasks.len()
        {
            return Err(fault("state_schema", "current game/task schema required"));
        }
        let doc = SourceDocument::parse(&self.game.code.source).map_err(Fault::checked)?;
        let info = self.game.code.snapshot.info().map_err(Fault::runtime)?;
        schema.matches_type(&doc, &info.exports["game_init"].1)?;
        schema.validate(&self.game.world.state)?;
        for (id, t) in &self.tasks {
            let shape = task_shapes
                .get(id)
                .ok_or_else(|| fault("state_schema", "task classification missing"))?;
            if shape.id != t.schema().id {
                return Err(fault("state_schema", "task schema identity"));
            }
            shape.validate(&checkpoint::task_value(&t.state().cells))?;
        }
        let mut bindings = self.checkpoints.schema_bindings.clone();
        bind_schema(
            &mut bindings,
            format!("game/{}", schema.id),
            schema.fingerprint()?,
        )?;
        for (id, shape) in &task_shapes {
            bind_schema(
                &mut bindings,
                format!("task/{}/{}", self.tasks[id].export(), shape.id),
                task_binding(shape, self.tasks[id].schema())?,
            )?;
        }
        let logicals = asset_logicals(
            self.game.semantic_assets.as_deref(),
            self.game.resource_handle().to_wire(),
        );
        schema.project_assets(&self.game.world.state, &logicals)?;
        if !self.game.world.physics.logical_resources.is_empty() {
            schema
                .validate_entity_paths(&self.game.world.state, &self.game.world.state_entities)?;
        }
        let revision = next(&self.game.world.pin.state_revision)?;
        self.game.world.resource_schema = Some(Arc::new(schema.clone()));
        self.game.world.asset_logicals = Arc::new(logicals);
        self.game.world.pin.state_revision = revision;
        self.checkpoints.schema_bindings = bindings;
        self.checkpoints.schema = Some(schema);
        self.checkpoints.task_shapes = task_shapes;
        self.refresh(self.active.memory.clone(), self.active.events.clone());
        Ok(())
    }
    fn checkpoint_capabilities(&self) -> Result<()> {
        if !self
            .game
            .services
            .lock()
            .map_err(|_| fault("poisoned", "service lock"))?
            .presentation
            .quiescent()
        {
            return Err(checkpoint::unsupported(
                "quiesce committed/pending presentation intents before capture",
            ));
        }
        if !self.game.world.physics.logical_resources.is_empty()
            && self.game.world.state_entities.is_empty()
        {
            return Err(checkpoint::unsupported(
                "nonempty physics requires explicit state_entities",
            ));
        }
        self.asset_capture()?;
        let info = self.game.code.snapshot.info().map_err(Fault::runtime)?;
        for name in info.host_requirements.keys() {
            if !crate::services::checkpoint_supported(name) {
                return Err(checkpoint::unsupported(name));
            }
        }
        Ok(())
    }
    /// Conformance-only provider, explicitly separate from production services.
    pub fn enable_conformance_checkpoints(&mut self) -> Result<()> {
        self.reserve()?;
        if self.checkpoints.provider.is_some() {
            return Err(fault("busy", "conformance provider already attached"));
        }
        self.checkpoints.provider = Some(
            MemoryService::new(
                Owner {
                    session_id: self.game.world.pin.session_id.clone(),
                    world_id: self.game.world.pin.world_id.clone(),
                    resource_generation: self
                        .game
                        .world
                        .pin
                        .resource_generation
                        .parse()
                        .map_err(|_| fault("identity", "resource generation"))?,
                },
                self.game.world.rng,
            )
            .map_err(Fault::api)?,
        );
        Ok(())
    }
    pub fn conformance_step<T>(
        &mut self,
        run: impl FnOnce(&Runtime) -> std::result::Result<T, fluxr::runtime::RuntimeError>,
    ) -> Result<T> {
        self.reserve()?;
        let revision = next(&self.game.world.pin.state_revision)?;
        let provider = self
            .checkpoints
            .provider
            .as_mut()
            .ok_or_else(|| checkpoint::unsupported("conformance-not-attached"))?;
        let step = provider.prepare_checked(run).map_err(Fault::runtime)?;
        let output = step.commit(provider).map_err(Fault::api)?;
        // Deletions consume provider resource generations too. The world floor
        // must include them before a checkpoint can request a fresh restore.
        let provider_generation = provider.owner().resource_generation;
        let current_generation = self
            .game
            .world
            .pin
            .resource_generation
            .parse::<u64>()
            .expect("host counter");
        self.game.world.pin.resource_generation =
            provider_generation.max(current_generation).to_string();
        self.game.world.pin.state_revision = revision;
        self.refresh(self.active.memory.clone(), self.active.events.clone());
        Ok(output)
    }
    pub(crate) fn mute_conformance_jobs(&mut self) -> Result<()> {
        let permissions = fluxr::game_api::descriptors()
            .into_iter()
            .filter(|d| !matches!(d.permission, "assets" | "jobs" | "audio"))
            .map(|d| d.permission.to_owned());
        if let Some(provider) = self.checkpoints.provider.as_mut() {
            provider.set_permissions(permissions).map_err(Fault::api)?;
        }
        self.checkpoints.conformance_muted = true;
        Ok(())
    }
    /// Reserve BEFORE dispatching an external effect; refusal means do not emit.
    /// A returned ID is conservatively considered irreversible even if dispatch
    /// later fails. The bounded ledger is never replaced by checkpoint contents.
    pub fn note_irreversible_effect(&mut self) -> Result<u64> {
        self.reserve()?;
        Ok(self
            .checkpoints
            .ledger
            .lock()
            .map_err(|_| fault("poisoned", "effect ledger"))?
            .reserve(1)?[0])
    }
    pub fn conformance_complete_job(
        &mut self,
        ticket: fluxr::game_api::Handle,
        expected: &WorldPin,
    ) -> Result<()> {
        self.reserve()?;
        if expected != self.game.world.pin() {
            return Err(fault("stale_result", "native completion input pin changed"));
        }
        let revision = next(&self.game.world.pin.state_revision)?;
        self.checkpoints
            .provider
            .as_mut()
            .ok_or_else(|| checkpoint::unsupported("conformance-not-attached"))?
            .complete_job(ticket)
            .map_err(Fault::api)?;
        self.game.world.pin.state_revision = revision;
        self.refresh(self.active.memory.clone(), self.active.events.clone());
        Ok(())
    }
    fn checkpoint_data(&self) -> Result<Data> {
        self.checkpoint_capabilities()?;
        let schema = self.checkpoints.schema.clone().ok_or_else(|| {
            fault(
                "state_schema",
                "configure explicit reference classification first",
            )
        })?;
        let w = &self.game.world;
        let data = Data {
            format: checkpoint::FORMAT.into(),
            native_identity: crate::native_identity(),
            schema_sha256: schema.fingerprint()?,
            schema,
            world: WorldImage {
                pin: task_world(w.pin()),
                state: w.state.clone(),
                seed: w.seed,
                rng: w.rng,
                input: w.input.clone(),
                event_cursor: w.event_cursor,
                closed: w.closed,
                configuration: w.configuration.clone(),
                empty_native: w.physics.snapshot.clone(),
            },
            tasks: self
                .tasks
                .iter()
                .map(|(id, t)| t.checkpoint().map(|i| (id.clone(), i)).map_err(task_fault))
                .collect::<Result<_>>()?,
            task_shapes: self.checkpoints.task_shapes.clone(),
            memory: self.active.memory.clone(),
            events: self.active.events.clone(),
            providers: self
                .checkpoints
                .provider
                .as_ref()
                .map(checkpoint::ProviderImage::conformance)
                .transpose()?
                .into_iter()
                .collect(),
            effect_watermark: self
                .checkpoints
                .ledger
                .lock()
                .map_err(|_| fault("poisoned", "effect ledger"))?
                .watermark(),
        };
        data.validate()?;
        let mut references = self
            .checkpoints
            .provider
            .as_ref()
            .map(MemoryService::checkpoint_handles)
            .transpose()
            .map_err(Fault::api)?
            .unwrap_or_default();
        let primitive = self.game.resource_handle().to_wire();
        references.insert(primitive, primitive);
        references.extend(
            self.game
                .world
                .physics
                .logical_resources
                .values()
                .map(|h| (*h, *h)),
        );
        if let Some(assets) = &self.game.semantic_assets {
            references.extend(assets.reference_map());
        }
        crate::replay::project_state(
            &data.world.state,
            &w.state_entities,
            &w.physics.logical_resources,
        )?;
        if !w.physics.logical_resources.is_empty() {
            data.schema
                .validate_entity_paths(&data.world.state, &w.state_entities)?;
        }
        data.schema.remap(&data.world.state, &references)?;
        for (id, t) in &data.tasks {
            data.task_shapes[id].remap(&checkpoint::task_value(&t.cells), &references)?;
            if let Some(cells) = &t.terminal {
                data.task_shapes[id].remap(&checkpoint::task_value(cells), &references)?;
            }
        }
        Ok(data)
    }
    pub fn checkpoint(&mut self) -> Result<Checkpoint> {
        self.reserve()?;
        let bytes = self.checkpoint_data()?.encode()?;
        // Conservative logical reservation: serialized state + exact retained
        // code closure + bounded VM workspace/tier allowance. Not process RSS.
        let mut codes = vec![self.active.code.clone()];
        for code in self.task_codes.values() {
            if !codes.iter().any(|c| Arc::ptr_eq(c, code)) {
                codes.push(code.clone());
            }
        }
        let code_charge = codes
            .iter()
            .map(|c| code_bytes(c))
            .fold(0, usize::saturating_add);
        let charge = bytes
            .len()
            .saturating_mul(4)
            .saturating_add(code_charge.saturating_mul(4))
            .saturating_add(self.game.limits.cells.saturating_mul(64));
        self.checkpoints.retained.insert(
            RetainedCheckpoint {
                bytes,
                root: self.active.clone(),
                assets: self.game.assets.clone(),
                limits: self.game.limits,
                state_entities: self.game.world.state_entities.clone(),
                asset_capture: self.asset_capture()?,
            },
            charge,
        )
    }
    pub fn migrate(
        &mut self,
        transition: Transition,
        cancellation: &Cancellation,
        progress: &Progress,
    ) -> Result<RestoreReceipt> {
        self.migrate_observed(transition, cancellation, progress, || {})
    }
    fn migrate_observed(
        &mut self,
        transition: Transition,
        cancellation: &Cancellation,
        progress: &Progress,
        mut version_staged: impl FnMut(),
    ) -> Result<RestoreReceipt> {
        progress.phase(1);
        let result = self.migrate_paused(transition, cancellation, progress, &mut version_staged);
        progress.phase(if result.is_ok() { 3 } else { 4 });
        result
    }
    fn migrate_paused(
        &mut self,
        t: Transition,
        cancel: &Cancellation,
        progress: &Progress,
        version_staged: &mut impl FnMut(),
    ) -> Result<RestoreReceipt> {
        self.reserve()?;
        cancel.check()?;
        let now = &self.game.world.pin;
        if t.base.session_id != now.session_id
            || t.base.world_id != now.world_id
            || t.base.code_revision != now.code_revision
            || t.base.publication_epoch != now.publication_epoch
            || t.base.asset_revision != now.asset_revision
            || t.base.resource_generation != now.resource_generation
            || t.base.abi_version != now.abi_version
            || t.base.state_schema_id != now.state_schema_id
            || t.exact_state
                .as_ref()
                .is_some_and(|r| r != &now.state_revision)
        {
            return Err(fault(
                "state_conflict",
                "prepared transition no longer matches boundary",
            ));
        }
        // Capture ACTUAL current old-schema progress under the exclusive fence.
        let mut data = self.checkpoint_data()?;
        if &data.schema != t.game.from() || t.tasks.len() != data.tasks.len() {
            return Err(fault(
                "state_schema",
                "complete game/task migration required",
            ));
        }
        progress.phase(2);
        for (index, game) in t.game.steps().iter().enumerate() {
            data.world.state = game.run(&data.world.state, cancel)?;
            data.schema = game.to.clone();
            data.schema_sha256 = data.schema.fingerprint()?;
            data.world.pin.state_schema_id = data.schema.id.clone();
            progress.advance();
            for (id, image) in &mut data.tasks {
                let m = t
                    .tasks
                    .get(id)
                    .and_then(|steps| steps.get(index))
                    .ok_or_else(|| fault("state_schema", "task migration missing"))?;
                if data.task_shapes.get(id) != Some(&m.migration.from)
                    || m.schema.id != m.migration.to.id
                    || m.schema.id != game.to.id
                {
                    return Err(fault("state_schema", "task migration schema"));
                }
                image.cells = checkpoint::task_cells(
                    m.migration
                        .run(&checkpoint::task_value(&image.cells), cancel)?,
                )?;
                if let Some(cells) = &image.terminal {
                    image.terminal = Some(checkpoint::task_cells(
                        m.migration.run(&checkpoint::task_value(cells), cancel)?,
                    )?);
                }
                image.schema = m.schema.clone();
                data.task_shapes.insert(id.clone(), m.migration.to.clone());
                progress.advance();
            }
            // Validate the coherent intermediate version, including task cell
            // counts and marked references, before a later step can discard it.
            data.validate()?;
            version_staged();
            cancel.check()?;
        }
        data.world.pin.code_revision = task_world(&WorldPin {
            code_revision: t.code.revision.clone(),
            ..self.game.world.pin.clone()
        })
        .code_revision;
        data.validate()?;
        cancel.check()?;
        self.restore_data_bound(
            data,
            t.code,
            t.candidate,
            None,
            self.asset_capture()?,
            self.game.world.state_entities.clone(),
            RollbackMode::LogicalState,
            cancel,
            t.bindings,
        )
    }
    pub fn rollback(
        &mut self,
        checkpoint: &Checkpoint,
        mode: RollbackMode,
    ) -> Result<RestoreReceipt> {
        self.restore_checkpoint_bytes(checkpoint, checkpoint.value.bytes(), mode)
    }
    /// Bytes must match the retained executable capability; arbitrary decoded
    /// code/source identities never gain publication authority.
    pub fn restore_checkpoint_bytes(
        &mut self,
        retained: &Checkpoint,
        bytes: &[u8],
        mode: RollbackMode,
    ) -> Result<RestoreReceipt> {
        self.reserve()?;
        let data = Data::decode(bytes)?;
        if bytes != retained.value.bytes() {
            return Err(fault(
                "checkpoint_identity",
                "bytes do not match retained checkpoint",
            ));
        }
        let code = retained.value.root.code.clone();
        let doc = SourceDocument::parse(&code.source).map_err(Fault::checked)?;
        let candidate = self
            .program
            .capture()
            .prepare_replacement(authoring_snapshot(&doc).map_err(Fault::checked)?);
        self.restore_data(
            data,
            code,
            candidate,
            Some(retained.value.root.clone()),
            retained.value.asset_capture.clone(),
            retained.value.state_entities.clone(),
            mode,
            &Cancellation::default(),
        )
    }
    fn restore_data(
        &mut self,
        data: Data,
        code: Arc<CodeGeneration>,
        candidate: VersionedCandidate,
        retained: Option<Arc<Generation>>,
        asset_capture: Option<AssetCapture>,
        entity_paths: Arc<Vec<Vec<usize>>>,
        mode: RollbackMode,
        cancel: &Cancellation,
    ) -> Result<RestoreReceipt> {
        self.restore_data_bound(
            data,
            code,
            candidate,
            retained,
            asset_capture,
            entity_paths,
            mode,
            cancel,
            BTreeMap::new(),
        )
    }
    fn restore_data_bound(
        &mut self,
        mut data: Data,
        code: Arc<CodeGeneration>,
        candidate: VersionedCandidate,
        retained: Option<Arc<Generation>>,
        asset_capture: Option<AssetCapture>,
        entity_paths: Arc<Vec<Vec<usize>>>,
        mode: RollbackMode,
        cancel: &Cancellation,
        extra_bindings: BTreeMap<String, String>,
    ) -> Result<RestoreReceipt> {
        data.validate()?;
        self.checkpoint_capabilities()?;
        let mut bindings = self.checkpoints.schema_bindings.clone();
        for (key, fingerprint) in extra_bindings {
            bind_schema(&mut bindings, key, fingerprint)?;
        }
        bind_schema(
            &mut bindings,
            format!("game/{}", data.schema.id),
            data.schema.fingerprint()?,
        )?;
        for (id, image) in &data.tasks {
            bind_schema(
                &mut bindings,
                format!("task/{}/{}", image.export, image.schema.id),
                task_binding(&data.task_shapes[id], &image.schema)?,
            )?;
        }
        if !self
            .codes
            .iter()
            .any(|w| w.upgrade().is_some_and(|c| Arc::ptr_eq(&c, &code)))
            && self
                .inspect()
                .retained_code_bytes
                .saturating_add(code_bytes(&code))
                > self.bounds.retained_code_bytes
        {
            return Err(fault("resource_limit", "transition retained-code budget"));
        }
        let current = &self.game.world.pin;
        if data.world.pin.session_id != current.session_id
            || data.world.pin.world_id != current.world_id
            || data.world.pin.asset_revision
                != asset_revision(
                    &self.game.assets.catalog,
                    asset_capture.as_ref().map(|a| a.snapshot.as_ref()),
                )
            || data.world.pin.abi_version != current.abi_version
            || data.world.pin.code_revision.program_snapshot != code.revision.program_snapshot
            || data
                .world
                .pin
                .code_revision
                .modules
                .iter()
                .map(|m| (&m.name, m.revision, &m.source_sha256, &m.native_digest))
                .collect::<Vec<_>>()
                != task_world(&WorldPin {
                    code_revision: code.revision.clone(),
                    ..current.clone()
                })
                .code_revision
                .modules
                .iter()
                .map(|m| (&m.name, m.revision, &m.source_sha256, &m.native_digest))
                .collect::<Vec<_>>()
        {
            return Err(fault(
                "checkpoint_identity",
                "foreign world, ABI, asset or code closure",
            ));
        }
        let ledger = self
            .checkpoints
            .ledger
            .lock()
            .map_err(|_| fault("poisoned", "effect ledger"))?;
        if data.effect_watermark > ledger.watermark() {
            return Err(fault("checkpoint_identity", "future effect watermark"));
        }
        let effects = ledger.since(data.effect_watermark)?;
        drop(ledger);
        if matches!(mode, RollbackMode::RequireReversible) && !effects.is_empty() {
            return Err(fault(
                "irreversible_effects",
                "requested rollback guarantee cannot be satisfied",
            ));
        }
        let resource_generation = next(&current.resource_generation)?;
        let mut staged_provider = data
            .providers
            .first()
            .map(|p| {
                p.restore(Owner {
                    session_id: current.session_id.clone(),
                    world_id: current.world_id.clone(),
                    resource_generation: resource_generation
                        .parse()
                        .map_err(|_| fault("identity", "resource generation"))?,
                })
            })
            .transpose()?;
        if self.checkpoints.conformance_muted {
            if let Some(p) = staged_provider.as_mut() {
                p.root
                    .set_permissions(
                        fluxr::game_api::descriptors()
                            .into_iter()
                            .filter(|d| !matches!(d.permission, "assets" | "jobs" | "audio"))
                            .map(|d| d.permission.to_owned()),
                    )
                    .map_err(Fault::api)?;
            }
        }
        if self.checkpoints.provider.is_some() != staged_provider.is_some() {
            return Err(checkpoint::unsupported("changed-provider-set"));
        }
        let mut map = staged_provider
            .as_ref()
            .map(|s| s.translation.clone())
            .unwrap_or_default();
        let primitive = self.game.resource_handle().to_wire();
        map.insert(primitive, primitive);
        let native = crate::physics::Physics::stage_restore(
            &data.world.empty_native,
            Owner {
                session_id: current.session_id.clone(),
                world_id: current.world_id.clone(),
                resource_generation: resource_generation
                    .parse()
                    .map_err(|_| fault("identity", "resource generation"))?,
            },
            crate::physics::MAX_BYTES,
        )
        .map_err(Fault::api)?;
        map.extend(native.translation.iter().map(|(a, b)| (*a, *b)));
        let mut staged_assets = asset_capture
            .as_ref()
            .map(|a| {
                a.stage(Owner {
                    session_id: current.session_id.clone(),
                    world_id: current.world_id.clone(),
                    resource_generation: resource_generation.parse().expect("host counter"),
                })
            })
            .transpose()?;
        if let Some((provider, _, _)) = &mut staged_assets {
            provider.bind_lifetime(&self.game.world.alive);
        }
        if let (Some((provider, _, _)), Some(lease)) =
            (&mut staged_assets, &self.checkpoints.asset_retention)
        {
            provider.bind_retention(lease.clone());
        }
        if let Some((_, _, translation)) = &staged_assets {
            map.extend(translation);
        }
        let mut staged_presentation = crate::presentation::Transaction::new(Owner {
            session_id: current.session_id.clone(),
            world_id: current.world_id.clone(),
            resource_generation: resource_generation.parse().expect("host counter"),
        })?;
        let staged_catalog = Arc::new(crate::presentation::Catalog::from_bindings(
            staged_assets
                .as_ref()
                .map(|(_, snapshot, _)| snapshot.as_ref()),
        )?);
        staged_presentation.configure(staged_catalog.clone());
        staged_presentation.bind_ledger(self.checkpoints.ledger.clone());
        let reissued = map.iter().filter(|(a, b)| a != b).count();
        data.world.state = data.schema.remap(&data.world.state, &map)?;
        let mut entity_translation = native.translation.clone();
        entity_translation.extend(native.translation.values().map(|h| (*h, *h)));
        crate::replay::remap_state(&mut data.world.state, &entity_paths, &entity_translation)?;
        let native_observation = Arc::new(native.world.observation().map_err(Fault::api)?);
        let mut world = self.game.world.clone_for_publication();
        world.asset_catalog = staged_catalog;
        world.physics = native_observation;
        world.state_entities = entity_paths;
        world.resource_schema = Some(Arc::new(data.schema.clone()));
        world.asset_logicals = Arc::new(asset_logicals(
            staged_assets.as_ref().map(|(_, s, _)| s.as_ref()),
            primitive,
        ));
        world.state = data.world.state;
        world.tick = data.world.pin.tick;
        world.seed = data.world.seed;
        world.rng = data.world.rng;
        world.input = data.world.input;
        world.event_cursor = data.world.event_cursor;
        world.closed = data.world.closed;
        world.configuration = data.world.configuration;
        world.pin.tick = world.tick.to_string();
        world.pin.code_revision = code.revision.clone();
        world.pin.state_schema_id = data.schema.id.clone();
        world.pin.publication_epoch = next(&current.publication_epoch)?;
        world.pin.state_revision = next(&current.state_revision)?;
        world.pin.resource_generation = resource_generation;
        world.pin.asset_revision = data.world.pin.asset_revision;
        data.schema
            .project_assets(&world.state, &world.asset_logicals)?;
        if !world.physics.logical_resources.is_empty() {
            data.schema
                .validate_entity_paths(&world.state, &world.state_entities)?;
        }
        crate::replay::project_state(
            &world.state,
            &world.state_entities,
            &world.physics.logical_resources,
        )?;
        let mut tasks = BTreeMap::new();
        let mut task_codes = BTreeMap::new();
        for (id, mut image) in data.tasks {
            let shape = data
                .task_shapes
                .get(&id)
                .ok_or_else(|| fault("state_schema", "missing task classification"))?;
            image.cells =
                checkpoint::task_cells(shape.remap(&checkpoint::task_value(&image.cells), &map)?)?;
            if let Some(cells) = image.terminal {
                image.terminal = Some(checkpoint::task_cells(
                    shape.remap(&checkpoint::task_value(&cells), &map)?,
                )?);
            }
            let task_code = retained
                .as_ref()
                .and_then(|r| r.tasks.get(&id))
                .map(|t| t.code_generation.clone())
                .unwrap_or_else(|| code.clone());
            let floor = self
                .checkpoints
                .task_floors
                .get(&id)
                .copied()
                .unwrap_or_default();
            let mut context_world = task_world(world.pin());
            context_world.code_revision = task_world(&WorldPin {
                code_revision: task_code.revision.clone(),
                ..world.pin.clone()
            })
            .code_revision;
            let task = Task::restore(
                task_code.pinned.clone(),
                context_world,
                image,
                floor.generation,
                floor.charged,
                floor.output,
                floor.sequence,
            )
            .map_err(task_fault)?;
            tasks.insert(id.clone(), task);
            task_codes.insert(id, task_code);
        }
        // Removed tasks' outstanding work is rejected by missing ID / full world
        // pins. IDs are host serials and are never restored from checkpoint data.
        let observations = observations_for(&tasks, &task_codes);
        let root = Arc::new(Generation {
            code: code.clone(),
            world: world.clone(),
            _assets: staged_assets.as_ref().map(|(_, s, _)| s.clone()),
            memory: data.memory,
            events: data.events,
            tasks: observations,
        });
        if self
            .retained_state_charge()
            .saturating_add(generation_charge(&root))
            > self.bounds.retained_state_bytes
        {
            return Err(fault(
                "retention_pressure",
                "restored root exceeds reachable-state budget",
            ));
        }
        self.history.reserve(1);
        self.codes.reserve(1);
        // Retained readers share the callback registry. Acquire their evaluation
        // lane and service root before CAS; no poisoning failure can follow it.
        let services = self.game.services.clone();
        let evaluation = services
            .lock()
            .map_err(|_| fault("poisoned", "service lock"))?
            .evaluation
            .clone();
        let _evaluation = evaluation
            .lock()
            .map_err(|_| fault("poisoned", "evaluation lane"))?;
        let mut service_root = services
            .lock()
            .map_err(|_| fault("poisoned", "service lock"))?;
        cancel.check()?;
        self.program
            .activate(candidate, world.tick)
            .map_err(|e| fault("publication_conflict", e.to_string()))?;
        // No fallible operation follows the authority CAS. Already emitted
        // external effects and the effect-ID ledger deliberately stay live.
        if let Some(s) = staged_provider {
            self.checkpoints.provider = Some(s.root);
        }
        service_root.physics = native.world;
        service_root.presentation = staged_presentation;
        service_root.rng = world.rng;
        service_root.discard_native_transaction();
        let (asset_provider, asset_bindings) = staged_assets
            .map(|(p, s, _)| (Some(p), Some(s)))
            .unwrap_or((None, None));
        self.checkpoints.asset_provider = asset_provider;
        self.game.semantic_assets = asset_bindings;
        if let Some(pending) = self.checkpoints.pending_assets.as_mut() {
            pending.provider.invalidate_requests();
        }
        self.game.code = code;
        self.game.world = world;
        self.tasks = tasks;
        self.task_codes = task_codes;
        self.checkpoints.schema = Some(data.schema);
        self.checkpoints.schema_bindings = bindings;
        self.checkpoints.task_shapes = data.task_shapes;
        self.history.push(Arc::downgrade(&self.active));
        if !self.codes.iter().any(|w| {
            w.upgrade()
                .is_some_and(|c| Arc::ptr_eq(&c, &self.game.code))
        }) {
            self.codes.push(Arc::downgrade(&self.game.code));
        }
        self.active = root;
        Ok(RestoreReceipt {
            publication_epoch: self.game.world.pin.publication_epoch.clone(),
            restored_tick: self.game.world.tick,
            handles_reissued: reissued,
            irreversible_effects_since_checkpoint: effects,
        })
    }
}
fn task_binding(shape: &Schema, descriptor: &tasks::step::StateSchema) -> Result<String> {
    let bytes = serde_json::to_vec(&(tasks::step::STEP_CODEC, shape.fingerprint()?, descriptor))
        .map_err(|_| fault("state_schema", "task descriptor encoding"))?;
    Ok(crate::digest(&bytes))
}
fn bind_schema(
    bindings: &mut BTreeMap<String, String>,
    key: String,
    fingerprint: String,
) -> Result<()> {
    if let Some(old) = bindings.get(&key) {
        if old != &fingerprint {
            return Err(fault(
                "schema_identity_conflict",
                "schema identity was already bound to another descriptor",
            ));
        }
    } else {
        if bindings.len() >= 256 {
            return Err(fault(
                "schema_identity_pressure",
                "bounded schema identity ledger full",
            ));
        }
        bindings.insert(key, fingerprint);
    }
    Ok(())
}
pub(super) fn generation_charge(g: &Generation) -> usize {
    // Both canonical native snapshots and a fixed per-root backend allowance
    // cover frozen native structures. VM cells/continuations and command roots
    // have bounded logical charges, without serializing them on each admission.
    let task_bytes = g
        .tasks
        .values()
        .map(|t| {
            (t.state.len() + t.terminal_result.as_ref().map_or(0, Vec::len)).saturating_mul(32)
                + 4096
        })
        .fold(0, usize::saturating_add);
    let control = g
        .memory
        .keys()
        .map(|k| k.len() + 128)
        .chain(g.events.iter().map(|(k, _)| k.len() + 64))
        .fold(0, usize::saturating_add);
    value_charge(&g.world.state, 0, &mut 0)
        .saturating_add(g._assets.as_ref().map_or(0, |a| a.reserved_bytes()))
        .saturating_add(task_bytes)
        .saturating_add(control)
        .saturating_add(g.world.physics.snapshot.len().saturating_mul(4))
        .saturating_add(crate::physics::MAX_BYTES * 4)
}
fn value_charge(v: &fluxr::structured::Value, depth: usize, cells: &mut usize) -> usize {
    use fluxr::structured::Value;
    *cells += 1;
    if depth > 64 || *cells > 1_000_000 {
        return usize::MAX;
    }
    let nested = match v {
        Value::Record(v) => v
            .iter()
            .map(|v| value_charge(v, depth + 1, cells))
            .fold(0, usize::saturating_add),
        Value::List(v) => v
            .iter()
            .map(|v| value_charge(v, depth + 1, cells))
            .fold(0, usize::saturating_add),
        Value::Variant(_, Some(v)) => value_charge(v, depth + 1, cells),
        _ => 0,
    };
    64usize.saturating_add(nested)
}
fn observations_for(
    tasks: &BTreeMap<String, Task>,
    codes: &BTreeMap<String, Arc<CodeGeneration>>,
) -> BTreeMap<String, TaskObservation> {
    tasks
        .iter()
        .map(|(id, t)| {
            (
                id.clone(),
                TaskObservation {
                    pin: t.pin().clone(),
                    code_pin: t.code_pin(),
                    code_revision: codes[id].revision.clone(),
                    code_generation: codes[id].clone(),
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state_schema::{Field, Shape};
    use fluxr::structured::Value;
    fn schema(id: &str, fields: Vec<(&str, Shape)>) -> Schema {
        Schema {
            id: id.into(),
            shape: Shape::Record(
                fields
                    .into_iter()
                    .map(|(name, shape)| Field {
                        name: name.into(),
                        shape,
                    })
                    .collect(),
            ),
        }
    }
    #[test]
    fn cancellation_between_versions_preserves_checkpoint_and_reservation() {
        let mut host = crate::Host::new();
        let game = host
            .load(std::path::Path::new(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/examples/state-migration/game.json"
            )))
            .unwrap();
        let mut c = Coordinator::new(game, Default::default()).unwrap();
        let old = schema(
            "counter@v1",
            vec![("progress", Shape::I64), ("roll", Shape::U64)],
        );
        let mid = schema(
            "counter@v2",
            vec![
                ("score", Shape::I64),
                ("roll", Shape::U64),
                ("bonus", Shape::I64),
            ],
        );
        let new = schema(
            "counter@v3",
            vec![
                ("score", Shape::I64),
                ("roll", Shape::U64),
                ("bonus", Shape::I64),
                ("level", Shape::I64),
            ],
        );
        c.configure_checkpoints(old.clone(), BTreeMap::new())
            .unwrap();
        assert_eq!(c.note_irreversible_effect().unwrap(), 1);
        let before = c.checkpoint().unwrap();
        // The second step traps if reached. A deterministic operator schedule
        // cancels immediately after the first coherent private version.
        let trap = include_str!("../examples/state-migration/game-migration-v3.fluxr")
            .replace("field state score", "div 1 0");
        let chain = MigrationChain::prepare(vec![
            Migration::prepare(
                include_str!("../examples/state-migration/game-migration.fluxr"),
                "migrate",
                old,
                mid.clone(),
                Default::default(),
            )
            .unwrap(),
            Migration::prepare(&trap, "migrate", mid, new, Default::default()).unwrap(),
        ])
        .unwrap();
        let transition = c
            .transition_capture()
            .unwrap()
            .prepare_chain(
                include_str!("../examples/state-migration/v3.fluxr"),
                chain,
                BTreeMap::new(),
            )
            .unwrap();
        let cancellation = Cancellation::default();
        let progress = Progress::default();
        let mut staged = 0;
        let error = c
            .migrate_observed(transition, &cancellation, &progress, || {
                staged += 1;
                cancellation.cancel();
            })
            .unwrap_err();
        assert_eq!(staged, 1);
        assert_eq!(error.code, "cancelled");
        assert_eq!(progress.inspect(), ("failed", 1));
        assert_eq!(c.checkpoint().unwrap().value.bytes(), before.value.bytes());
        assert_eq!(c.inspect().prepared_state_reservation_bytes, 0);
        assert_eq!(c.inspect().prepared_code_reservations, 0);
        assert_eq!(c.note_irreversible_effect().unwrap(), 2);
    }
    #[test]
    fn last_authority_failure_preserves_state_and_original_running_attempt() {
        let mut host = crate::Host::new();
        let game = host
            .load(std::path::Path::new(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/examples/state-migration/game.json"
            )))
            .unwrap();
        let mut c = Coordinator::new(game, Default::default()).unwrap();
        let id = c
            .admit_task(
                "step".into(),
                tasks::step::StateSchema {
                    id: "counter@v1".into(),
                    tag: 17,
                    cells: 1,
                },
                tasks::step::State {
                    schema_id: "counter@v1".into(),
                    cells: vec![0],
                },
                Default::default(),
            )
            .unwrap();
        let old = schema(
            "counter@v1",
            vec![("progress", Shape::I64), ("roll", Shape::U64)],
        );
        let new = schema(
            "counter@v2",
            vec![
                ("score", Shape::I64),
                ("roll", Shape::U64),
                ("bonus", Shape::I64),
            ],
        );
        let task_old = schema("counter@v1", vec![("progress", Shape::I64)]);
        let task_new = schema(
            "counter@v2",
            vec![("score", Shape::I64), ("bonus", Shape::I64)],
        );
        c.configure_checkpoints(
            old.clone(),
            BTreeMap::from([(id.clone(), task_old.clone())]),
        )
        .unwrap();
        let mut transition = c
            .transition_capture()
            .unwrap()
            .prepare(
                include_str!("../examples/state-migration/new.fluxr"),
                Migration::prepare(
                    include_str!("../examples/state-migration/game-migration.fluxr"),
                    "migrate",
                    old,
                    new,
                    Default::default(),
                )
                .unwrap(),
                BTreeMap::from([(
                    id.clone(),
                    TaskMigration {
                        migration: Migration::prepare(
                            include_str!("../examples/state-migration/task-migration.fluxr"),
                            "migrate",
                            task_old,
                            task_new,
                            Default::default(),
                        )
                        .unwrap(),
                        schema: tasks::step::StateSchema {
                            id: "counter@v2".into(),
                            tag: 18,
                            cells: 2,
                        },
                    },
                )]),
            )
            .unwrap();
        let foreign = VersionedProgram::new(c.program.snapshot().clone());
        transition.candidate = foreign
            .capture()
            .prepare_replacement(transition.candidate.snapshot().clone());
        let work = c
            .begin_task(&id, tasks::Input::Ready(vec![4]), Default::default())
            .unwrap();
        let before = c.generation();
        let error = c
            .migrate(transition, &Cancellation::default(), &Progress::default())
            .unwrap_err();
        assert_eq!(error.code, "publication_conflict");
        assert_eq!(c.generation().world.pin(), before.world.pin());
        assert_eq!(c.generation().world.state(), before.world.state());
        assert_eq!(c.task(&id).unwrap().lifecycle(), tasks::Lifecycle::Running);
        let commit = c.prepare_task(&id, work.execute()).unwrap();
        c.publish_task(&id, commit).unwrap();
        assert_eq!(c.task(&id).unwrap().state().cells, vec![4]);
    }

    #[test]
    fn composed_provider_final_authority_failure_keeps_native_assets_and_work() {
        use crate::assets::{Source, Status};
        use fluxr::native_runtime::asset_data::Format;
        // Build an independent actual physics/audio world; test order cannot
        // supply resources, and no device or image initialization is needed.
        let root = std::path::PathBuf::from(std::env::var_os("FLUXR_GAME_TEST_ROOT").unwrap())
            .join(format!("provider-final-cas-{}", std::process::id()));
        std::fs::create_dir_all(root.join("assets")).unwrap();
        let source = format!(
            "{}\nrec TaskState 2 schema uint cells list int\nrec TaskCommand 3 op uint id list uint value int\nrec TaskYield 2 state record TaskState commands list record TaskCommand\nenum TaskOutcome 3 Continue record TaskYield Waiting record TaskYield Done record TaskYield\npub keep 2 state record TaskState eventdata list int enum TaskOutcome ret wrap TaskOutcome Continue new TaskYield 2 state list record TaskCommand 0\n",
            include_str!("../tests/physics_script.fluxr")
        );
        std::fs::write(root.join("game.fluxr"), &source).unwrap();
        std::fs::write(
            root.join("assets/catalog.json"),
            include_bytes!("../examples/minimal/assets/catalog.json"),
        )
        .unwrap();
        let mut manifest: serde_json::Value =
            serde_json::from_str(include_str!("../examples/minimal/game.json")).unwrap();
        manifest["state_schema_id"] = "physics@v1".into();
        manifest["state_entities"] = serde_json::json!([[0]]);
        manifest["required_capabilities"] = serde_json::json!([
            "render.primitives",
            "game_entity_create",
            "game_entity_snapshot",
            "game_physics_box",
            "game_physics_capsule",
            "game_character_move"
        ]);
        std::fs::write(
            root.join("game.json"),
            serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();
        // An actual CPU audio asset uses no renderer/device and no image data.
        let mut wav = b"RIFF".to_vec();
        wav.extend(40u32.to_le_bytes());
        wav.extend(b"WAVEfmt ");
        wav.extend(16u32.to_le_bytes());
        wav.extend(3u16.to_le_bytes());
        wav.extend(1u16.to_le_bytes());
        wav.extend(44100u32.to_le_bytes());
        wav.extend((44100u32 * 4).to_le_bytes());
        wav.extend(4u16.to_le_bytes());
        wav.extend(32u16.to_le_bytes());
        wav.extend(b"data");
        wav.extend(4u32.to_le_bytes());
        wav.extend(0.1f32.to_le_bytes());
        std::fs::write(root.join("assets/cue.wav"), wav).unwrap();
        let mut host = crate::Host::new();
        let game = host.load(&root.join("game.json")).unwrap();
        let mut c = Coordinator::new(game, Default::default()).unwrap();
        let game_schema = schema(
            "physics@v1",
            vec![
                ("entity", Shape::Handle(fluxr::game_api::Kind::Entity)),
                ("steps", Shape::I64),
                ("health", Shape::I64),
                ("pickup", Shape::I64),
                (
                    "position",
                    Shape::List {
                        item: Box::new(Shape::F32),
                        max: 3,
                    },
                ),
            ],
        );
        c.configure_checkpoints(game_schema.clone(), BTreeMap::new())
            .unwrap();
        let base = c.game.world.pin.clone();
        let ticket = c
            .asset_request(
                &base,
                8,
                Source {
                    path: "cue.wav".into(),
                    format: Format::Audio,
                    clips: vec![],
                    anchors: vec![],
                    semantic: true,
                },
                Default::default(),
            )
            .unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            let receipt = c.asset_status(&ticket).unwrap();
            if receipt.status != Status::Loading {
                assert_eq!(receipt.status, Status::Ready, "{receipt:?}");
                break;
            }
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        c.asset_publish(&base, &ticket).unwrap();
        let (asset, pin) = c.asset_pin(8).unwrap();
        let entity = c.game.world.physics.logical_resources[&2];
        let id = c
            .admit_task(
                "keep".into(),
                tasks::step::StateSchema {
                    id: "physics@v1".into(),
                    tag: 17,
                    cells: 2,
                },
                tasks::step::State {
                    schema_id: "physics@v1".into(),
                    cells: vec![entity as i64, asset.to_wire() as i64],
                },
                Default::default(),
            )
            .unwrap();
        let task_schema = schema(
            "physics@v1",
            vec![
                ("entity", Shape::Handle(fluxr::game_api::Kind::Entity)),
                ("asset", Shape::Handle(fluxr::game_api::Kind::Asset)),
            ],
        );
        c.configure_checkpoints(game_schema, BTreeMap::from([(id.clone(), task_schema)]))
            .unwrap();
        let before = c.generation();
        let native_before = c
            .game
            .services
            .lock()
            .unwrap()
            .physics
            .snapshot(crate::physics::MAX_BYTES)
            .unwrap();
        let data = c.checkpoint_data().unwrap();
        let capture = c.asset_capture().unwrap();
        let doc = SourceDocument::parse(&source).unwrap();
        let foreign = VersionedProgram::new(c.program.snapshot().clone());
        let candidate = foreign
            .capture()
            .prepare_replacement(authoring_snapshot(&doc).unwrap());
        let work = c
            .begin_task(&id, tasks::Input::Ready(vec![]), Default::default())
            .unwrap();
        let error = c
            .restore_data(
                data,
                c.game.code.clone(),
                candidate,
                None,
                capture,
                c.game.world.state_entities.clone(),
                RollbackMode::LogicalState,
                &Cancellation::default(),
            )
            .unwrap_err();
        assert_eq!(error.code, "publication_conflict");
        assert_eq!(c.generation().world.pin(), before.world.pin());
        assert_eq!(
            c.game
                .services
                .lock()
                .unwrap()
                .physics
                .snapshot(crate::physics::MAX_BYTES)
                .unwrap(),
            native_before
        );
        c.validate_asset(asset).unwrap();
        assert!(pin.generation().device().is_none());
        let commit = c.prepare_task(&id, work.execute()).unwrap();
        c.publish_task(&id, commit).unwrap();
        assert_eq!(
            c.task(&id).unwrap().state().cells,
            vec![entity as i64, asset.to_wire() as i64]
        );
        let saved = c.checkpoint().unwrap();
        let ledger = c.game.services.lock().unwrap().presentation.ledger();
        assert!(Arc::ptr_eq(&ledger, &c.checkpoints.ledger));
        // Reserve conservatively as a device dispatcher does, without emitting
        // sound in this CPU test. Rollback must preserve the same shared ledger.
        assert_eq!(ledger.lock().unwrap().reserve(1).unwrap(), vec![1]);
        assert_eq!(c.note_irreversible_effect().unwrap(), 2);
        let before = c.generation().world.pin().clone();
        assert_eq!(
            c.rollback(&saved, RollbackMode::RequireReversible)
                .unwrap_err()
                .code,
            "irreversible_effects"
        );
        assert_eq!(c.generation().world.pin(), &before);
        assert_eq!(
            c.rollback(&saved, RollbackMode::LogicalState)
                .unwrap()
                .irreversible_effects_since_checkpoint,
            vec![1, 2]
        );
        let restored_ledger = c.game.services.lock().unwrap().presentation.ledger();
        assert!(Arc::ptr_eq(&ledger, &restored_ledger));
        assert_eq!(c.note_irreversible_effect().unwrap(), 3);
        let fresh = c.asset_pin(8).unwrap().0;
        let stale_ticket = {
            let mut services = c.game.services.lock().unwrap();
            services.presentation.begin().unwrap();
            let ticket = services
                .presentation
                .invoke(
                    "game_audio_play",
                    &[Value::U64(fresh.to_wire()), Value::F32(0f32.to_bits())],
                )
                .unwrap();
            ticket
        };
        assert_eq!(
            c.checkpoint().err().unwrap().code,
            "unsupported_checkpoint_capability"
        );
        c.game.services.lock().unwrap().presentation.discard();
        let saved = c.checkpoint().unwrap();
        c.rollback(&saved, RollbackMode::LogicalState).unwrap();
        let fresh = c.asset_pin(8).unwrap().0;
        let mut services = c.game.services.lock().unwrap();
        services.presentation.begin().unwrap();
        let fresh_ticket = services
            .presentation
            .invoke(
                "game_audio_play",
                &[Value::U64(fresh.to_wire()), Value::F32(0f32.to_bits())],
            )
            .unwrap();
        assert_ne!(fresh_ticket, stale_ticket);
        services.presentation.discard();
    }
}
