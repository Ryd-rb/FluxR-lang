//! One process, one native window, consecutive or logically isolated worlds.
//! No compiler subprocesses or generated projects. Explicit live publication
//! uses the same generation boundary through the publication coordinator.
mod asset_workers;
pub mod assets;
pub mod author_transport;
pub mod checkpoint;
pub mod experiments;
pub use experiments::inspection;
pub mod input;
pub mod inspection_transport;
pub mod live_input;
pub mod manifest;
pub mod migration;
pub mod physics;
pub mod presentation;
pub mod publication;
#[cfg(fluxr_dev_overlay)]
pub mod overlay_controls;
pub mod replay;
pub mod retention;
mod services;
pub mod simulation;
pub mod state_schema;

use fluxr::{
    game_api::{ABI_VERSION, ApiError, Handle, Kind, Owner},
    runtime::{ModuleInfo, ModuleSnapshot, PreparedExport, Runtime, RuntimeError},
    structured::{Limits, SourceDocument, Type, Value, Workspace},
};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};

pub const HOST_PROFILE: &str = "fluxr-game-host-v1";
pub const CAPABILITIES: &[&str] = &[
    "render.primitives",
    "assets.catalog",
    "game_asset_lookup",
    "game_audio_play",
    "game_input_snapshot",
    "game_random_next",
    "game_entity_create",
    "game_entity_snapshot",
    "game_entity_move",
    "game_entity_destroy",
    "game_counter_add",
    "game_camera_set",
    "game_physics_query",
    "game_physics_box",
    "game_physics_capsule",
    "game_character_move",
    "game_character_grounded",
    "game_physics_ray",
    "game_physics_events",
    "game_physics_event_count",
];
pub type Result<T> = std::result::Result<T, Fault>;

pub fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

/// Identity of compiled native adapter sources and the generated API descriptor.
/// Checked source cannot introduce any new native item into this executable.
pub fn native_identity() -> String {
    env!("FLUXR_NATIVE_ID").to_owned()
}

pub fn capabilities() -> serde_json::Value {
    serde_json::json!({"host_version": env!("CARGO_PKG_VERSION"), "profile": HOST_PROFILE, "language_version": 1, "abi_version": ABI_VERSION, "native_identity": native_identity(), "capabilities": CAPABILITIES, "physics": physics::capabilities(), "experiments": experiments::capabilities(), "presentation": presentation::capabilities(), "authoring": author_transport::capabilities()})
}

#[derive(Clone, Debug, Serialize)]
pub struct Fault {
    pub code: String,
    pub stage: String,
    pub message: String,
    pub committed: bool,
    pub committed_tick: u64,
}
impl Fault {
    pub fn new(code: &str, stage: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            stage: stage.into(),
            message: message.into(),
            committed: false,
            committed_tick: 0,
        }
    }
    fn runtime(e: RuntimeError) -> Self {
        Self::new(&e.code, "vm", e.message)
    }
    fn checked(e: fluxr::Error) -> Self {
        Self::new("checked", "check", e.to_string())
    }
    fn api(e: ApiError) -> Self {
        Self::new(e.code(), "services", e.to_string())
    }
}
impl std::fmt::Display for Fault {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(out, "{} at {}: {}", self.code, self.stage, self.message)
    }
}
impl std::error::Error for Fault {}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModulePin {
    pub name: String,
    pub revision: String,
    pub source_sha256: String,
    pub native_digest: Option<String>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CodeRevision {
    pub program_snapshot: String,
    pub modules: Vec<ModulePin>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorldPin {
    pub session_id: String,
    pub world_id: String,
    pub code_revision: CodeRevision,
    pub publication_epoch: String,
    pub state_revision: String,
    pub tick: String,
    pub state_schema_id: String,
    pub asset_revision: String,
    pub resource_generation: String,
    pub abi_version: String,
}

/// Retains the exact runtime snapshot and authored bytes. Prepared execution
/// borrows this generation, never a later lookup by module name.
pub struct CodeGeneration {
    snapshot: ModuleSnapshot,
    pinned: fluxr::runtime::PinnedSnapshot,
    pub revision: CodeRevision,
    owner: Owner,
    pub source: String,
    pub state_descriptor: Vec<u8>,
    services: Arc<Mutex<services::Services>>,
}

/// Single-owner semantic root shared by fixed steps and safe-point publication.
pub struct WorldGeneration {
    pin: WorldPin,
    state: Value,
    tick: u64,
    alive: Arc<AtomicBool>,
    seed: u64,
    rng: u64,
    input: input::InputSnapshot,
    event_cursor: u64,
    closed: bool,
    configuration: Option<simulation::Configuration>,
    state_entities: Arc<Vec<Vec<usize>>>,
    resource_schema: Option<Arc<state_schema::Schema>>,
    asset_logicals: Arc<BTreeMap<u64, u64>>,
    asset_catalog: Arc<presentation::Catalog>,
    physics: Arc<physics::Observation>,
    writable: bool,
}
impl Clone for WorldGeneration {
    fn clone(&self) -> Self {
        Self {
            pin: self.pin.clone(),
            state: self.state.clone(),
            tick: self.tick,
            alive: self.alive.clone(),
            seed: self.seed,
            rng: self.rng,
            input: self.input.clone(),
            event_cursor: self.event_cursor,
            closed: self.closed,
            configuration: self.configuration.clone(),
            state_entities: self.state_entities.clone(),
            resource_schema: self.resource_schema.clone(),
            asset_logicals: self.asset_logicals.clone(),
            asset_catalog: self.asset_catalog.clone(),
            physics: self.physics.clone(),
            writable: false,
        }
    }
}

pub struct Game {
    pub code: Arc<CodeGeneration>,
    pub world: WorldGeneration,
    pub assets: manifest::Assets,
    semantic_assets: Option<Arc<assets::RetainedBindings>>,
    pub(crate) startup_asset_provider: Option<assets::Assets>,
    staging: Arc<Mutex<Runtime>>,
    services: Arc<Mutex<services::Services>>,
    limits: Limits,
    stopped: bool,
}

pub struct Host {
    session_id: String,
    next_world: u64,
    shutdown: bool,
    active: Option<(Weak<AtomicBool>, Weak<Mutex<services::Services>>)>,
    schemas: BTreeMap<String, String>,
}
static NEXT_HOST: AtomicU64 = AtomicU64::new(1);

impl Default for Host {
    fn default() -> Self {
        Self::new()
    }
}
impl Host {
    pub fn new() -> Self {
        let serial = NEXT_HOST
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |v| v.checked_add(1))
            .expect("host identity capacity exhausted");
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        Self {
            session_id: format!("s_{:x}_{nanos:x}_{serial:x}", std::process::id()),
            next_world: 1,
            shutdown: false,
            active: None,
            schemas: BTreeMap::new(),
        }
    }
    pub fn session_id(&self) -> &str {
        &self.session_id
    }
    pub fn shutdown(&mut self) {
        self.shutdown = true;
        if let Some((alive, services)) = self.active.take() {
            if let Some(alive) = alive.upgrade() {
                alive.store(false, Ordering::Release);
            }
            if let Some(services) = services.upgrade() {
                if let Ok(mut services) = services.lock() {
                    services.cleanup();
                }
            }
        }
    }
    pub fn load(&mut self, path: &Path) -> Result<Game> {
        self.load_seeded(path, 1)
    }
    pub fn load_seeded(&mut self, path: &Path, seed: u64) -> Result<Game> {
        self.load_seeded_with_bounds(path, seed, None)
    }
    pub(crate) fn load_seeded_bounded(
        &mut self,
        path: &Path,
        seed: u64,
        limits: Limits,
        asset_bytes: usize,
    ) -> Result<Game> {
        self.load_seeded_with_bounds(path, seed, Some((limits, asset_bytes, 0)))
    }
    pub(crate) fn load_seeded_with_asset_workspace(
        &mut self,
        path: &Path,
        seed: u64,
        limits: Limits,
        asset_bytes: usize,
        asset_import_bytes: usize,
    ) -> Result<Game> {
        self.load_seeded_with_bounds(path, seed, Some((limits, asset_bytes, asset_import_bytes)))
    }
    fn load_seeded_with_bounds(
        &mut self,
        path: &Path,
        seed: u64,
        bounds: Option<(Limits, usize, usize)>,
    ) -> Result<Game> {
        if seed == 0 {
            return Err(Fault::new(
                "seed",
                "load",
                "xorshift64 seed must be nonzero",
            ));
        }
        if self.shutdown {
            return Err(Fault::new("shutdown", "load", "host has shut down"));
        }
        if self
            .active
            .as_ref()
            .and_then(|(alive, _)| alive.upgrade())
            .is_some_and(|alive| alive.load(Ordering::Acquire))
        {
            return Err(Fault::new(
                "active_session",
                "load",
                "stop the current game before loading another; active replacement belongs to FLX-018",
            ));
        }
        let world = self.next_world;
        self.next_world = world
            .checked_add(1)
            .ok_or_else(|| Fault::new("exhausted", "load", "world identities exhausted"))?;
        // Failed admissions consume the ID too. No removed identity is reused.
        let (manifest, source, assets) = manifest::Manifest::load(path)?;
        if bounds.is_some_and(|(limits, bytes, _)| {
            manifest.frame_instructions > limits.instructions
                || manifest.frame_cells > limits.cells
                || limits.frames < 64
                || assets.catalog.len() > bytes
        }) {
            return Err(Fault::new(
                "resource_limit",
                "load",
                "manifest exceeds experiment reservation before initialization",
            ));
        }
        let doc = SourceDocument::parse_named(&manifest.source.to_string_lossy(), &source)
            .map_err(Fault::checked)?;
        if doc.has_native_items() {
            return Err(Fault::new(
                "native_identity",
                "load",
                "source contains native extensions absent from this host; build a matching native host explicitly",
            ));
        }
        let owner = Owner {
            session_id: self.session_id.clone(),
            world_id: format!("w_{world}"),
            resource_generation: 1,
        };
        let services = Arc::new(Mutex::new(services::Services::new(owner.clone(), seed)?));
        let runtime = Runtime::new();
        services::register(&runtime, &services)?;
        let info = runtime
            .install("game", None, &source)
            .map_err(Fault::runtime)?;
        validate_entries(&doc, &info)?;
        for service in info.host_requirements.keys() {
            if !manifest.required_capabilities.contains(service) {
                return Err(Fault::new(
                    "capability",
                    "load",
                    format!("service {service} must be declared in required_capabilities"),
                ));
            }
        }
        if !manifest
            .required_capabilities
            .iter()
            .any(|s| s == "render.primitives")
        {
            return Err(Fault::new(
                "capability",
                "load",
                "render.primitives must be declared",
            ));
        }
        let snapshot = runtime.snapshot("game").map_err(Fault::runtime)?;
        let pinned = runtime
            .capture_pinned(&snapshot.pin())
            .map_err(|e| Fault::runtime(e.error))?;
        let limits = Limits {
            instructions: manifest.frame_instructions,
            cells: manifest.frame_cells,
            frames: 64,
        };
        // Prepare the frame export before activation; `PreparedGame` retains it
        // across every logical step of this session.
        snapshot
            .prepare_export("game_frame")
            .map_err(Fault::runtime)?;
        let program_snapshot = publication::authoring_snapshot(&doc)
            .map_err(Fault::checked)?
            .id()
            .to_string();
        let state_descriptor = state_descriptor(&doc, &info.exports["game_init"].1);
        let descriptor_digest = digest(
            &serde_json::to_vec(&(&state_descriptor, &manifest.state_entities))
                .expect("state resource descriptor"),
        );
        if self
            .schemas
            .get(&manifest.state_schema_id)
            .is_some_and(|known| known != &descriptor_digest)
        {
            return Err(Fault::new(
                "state_schema",
                "load",
                "state schema ID is already bound to another descriptor; use a new versioned schema ID",
            ));
        }
        if self.schemas.len() >= 1024 && !self.schemas.contains_key(&manifest.state_schema_id) {
            return Err(Fault::new(
                "capacity",
                "load",
                "1024 retained schema identities exhausted",
            ));
        }
        // All manifest, ABI, capability, entry and schema admission precedes
        // checked initialization. A conflicting schema cannot execute user code.
        let init = snapshot
            .prepare_export("game_init")
            .map_err(Fault::runtime)?;
        let mut bootstrap = presentation::bootstrap(
            owner.clone(),
            &assets,
            bounds.map(|(_, retained, workspace)| (retained, workspace)),
        )?;
        let catalog = Arc::new(presentation::Catalog::from_bindings(
            bootstrap.as_ref().map(|b| b.bindings.as_ref()),
        )?);
        services
            .lock()
            .map_err(|_| Fault::new("poisoned", "load", "service lock poisoned"))?
            .presentation
            .configure(catalog.clone());
        let state = init.call(&[], &[], limits).map_err(Fault::runtime)?.value;
        let physics = services
            .lock()
            .map_err(|_| Fault::new("poisoned", "load", "service lock poisoned"))?
            .finish_initialization()?;
        replay::project_state(&state, &manifest.state_entities, &physics.logical_resources)?;
        let pin = WorldPin {
            session_id: owner.session_id.clone(),
            world_id: owner.world_id.clone(),
            code_revision: CodeRevision {
                program_snapshot,
                modules: vec![ModulePin {
                    name: info.name,
                    revision: info.revision.to_string(),
                    source_sha256: info.source_sha256,
                    native_digest: info.native_digest,
                }],
            },
            publication_epoch: "0".into(),
            state_revision: "0".into(),
            tick: "0".into(),
            state_schema_id: manifest.state_schema_id,
            asset_revision: bootstrap.as_ref().map_or_else(
                || digest(&assets.catalog),
                |b| {
                    digest(
                        &serde_json::to_vec(&(
                            digest(&assets.catalog),
                            b.bindings.semantic_revision(),
                        ))
                        .expect("asset manifest"),
                    )
                },
            ),
            resource_generation: physics.resource_generation.to_string(),
            abi_version: ABI_VERSION.into(),
        };
        let alive = Arc::new(AtomicBool::new(true));
        if let Some(b) = bootstrap.as_mut() {
            b.provider.bind_lifetime(&alive);
        }
        self.active = Some((Arc::downgrade(&alive), Arc::downgrade(&services)));
        self.schemas
            .insert(pin.state_schema_id.clone(), descriptor_digest);
        let rng = services.lock().expect("host-owned services").rng;
        Ok(Game {
            code: Arc::new(CodeGeneration {
                snapshot,
                pinned,
                revision: pin.code_revision.clone(),
                owner,
                source,
                state_descriptor,
                services: services.clone(),
            }),
            world: WorldGeneration {
                pin,
                state,
                tick: 0,
                alive,
                seed,
                rng,
                input: input::InputSnapshot::default(),
                event_cursor: 0,
                closed: false,
                configuration: None,
                state_entities: Arc::new(manifest.state_entities),
                resource_schema: None,
                asset_logicals: Arc::new(
                    bootstrap
                        .as_ref()
                        .map(|b| b.bindings.logical_handles())
                        .unwrap_or_default(),
                ),
                asset_catalog: catalog,
                physics,
                writable: true,
            },
            assets,
            semantic_assets: bootstrap.as_ref().map(|b| b.bindings.clone()),
            startup_asset_provider: bootstrap.map(|b| b.provider),
            staging: Arc::new(Mutex::new(runtime)),
            services,
            limits,
            stopped: false,
        })
    }
}

fn validate_entries(doc: &SourceDocument, info: &ModuleInfo) -> Result<()> {
    let bad = || {
        Fault::new(
            "entry_signature",
            "load",
            "expected game_init() -> State and game_frame(State) -> Frame {state: State, draws: list enum Draw, close: bool}; no module inputs",
        )
    };
    let init = info.exports.get("game_init").ok_or_else(bad)?;
    let frame = info.exports.get("game_frame").ok_or_else(bad)?;
    if !init.0.is_empty()
        || frame.0 != [init.1.clone()]
        || frame.1 != Type::Record("Frame".into())
        || !info.inputs.is_empty()
    {
        return Err(bad());
    }
    let record = doc
        .source
        .records
        .iter()
        .find(|r| r.name == "Frame")
        .ok_or_else(bad)?;
    if record
        .fields
        .iter()
        .map(|b| (&*b.name, b.ty.clone()))
        .collect::<Vec<_>>()
        != [
            ("state", init.1.clone()),
            ("draws", Type::List(Box::new(Type::Enum("Draw".into())))),
            ("close", Type::Bool),
        ]
    {
        return Err(bad());
    }
    Ok(())
}

fn state_descriptor(doc: &SourceDocument, state: &Type) -> Vec<u8> {
    // Retain exactly the reachable state type graph. Adding an unrelated render
    // declaration is a checked-source edit, not an implicit state-schema change.
    let mut pending = vec![state.clone()];
    let mut seen = BTreeSet::new();
    let mut records = BTreeMap::new();
    let mut enums = BTreeMap::new();
    while let Some(ty) = pending.pop() {
        match ty {
            Type::List(element) => pending.push(*element),
            Type::Record(name) if seen.insert((false, name.clone())) => {
                let record = doc
                    .source
                    .records
                    .iter()
                    .find(|r| r.name == name)
                    .expect("checked record");
                pending.extend(record.fields.iter().map(|b| b.ty.clone()));
                records.insert(name, record);
            }
            Type::Enum(name) if seen.insert((true, name.clone())) => {
                let enumeration = doc
                    .source
                    .enums
                    .iter()
                    .find(|e| e.name == name)
                    .expect("checked enum");
                pending.extend(
                    enumeration
                        .variants
                        .iter()
                        .filter_map(|v| v.payload.clone()),
                );
                enums.insert(name, enumeration);
            }
            _ => (),
        }
    }
    serde_json::to_vec(&(state, records, enums)).expect("serializable checked types")
}

pub struct PreparedGame<'a> {
    frame: PreparedExport<'a>,
    init: PreparedExport<'a>,
    limits: Limits,
    workspace: Workspace,
    code_pin: ModulePin,
    owner: Owner,
    services: Arc<Mutex<services::Services>>,
}
pub struct CandidateFrame {
    state: Value,
    pub draws: Arc<Vec<Value>>,
    pub close: bool,
    pub(crate) cues: Vec<presentation::Cue>,
    base: WorldPin,
    rng: u64,
    input: input::InputSnapshot,
    event_cursor: u64,
    physics: physics::PreparedPhysics,
    observation: Arc<physics::Observation>,
    services: Arc<Mutex<services::Services>>,
}
impl CodeGeneration {
    pub fn prepare(&self, limits: Limits) -> Result<PreparedGame<'_>> {
        Ok(PreparedGame {
            init: self
                .snapshot
                .prepare_export("game_init")
                .map_err(Fault::runtime)?,
            frame: self
                .snapshot
                .prepare_export("game_frame")
                .map_err(Fault::runtime)?,
            limits,
            workspace: Workspace::default(),
            code_pin: {
                let pin = self.snapshot.pin();
                ModulePin {
                    name: pin.name,
                    revision: pin.revision.to_string(),
                    source_sha256: pin.source_sha256,
                    native_digest: pin.native_digest,
                }
            },
            owner: self.owner.clone(),
            services: self.services.clone(),
        })
    }
}
impl PreparedGame<'_> {
    pub fn evaluate(&mut self, world: &WorldGeneration) -> Result<CandidateFrame> {
        self.evaluate_input(world, None)
    }
    pub(crate) fn evaluate_input(
        &mut self,
        world: &WorldGeneration,
        input: Option<([f32; 4], input::InputSnapshot)>,
    ) -> Result<CandidateFrame> {
        if !world.alive.load(Ordering::Acquire) {
            return Err(Fault::new("stopped", "vm", "session has stopped"));
        }
        if world.pin.code_revision.modules.as_slice() != std::slice::from_ref(&self.code_pin)
            || world.pin.session_id != self.owner.session_id
            || world.pin.world_id != self.owner.world_id
        {
            return Err(Fault::new(
                "code_identity",
                "vm",
                "prepared export belongs to a different generation",
            ));
        }
        let gate = self
            .services
            .lock()
            .map_err(|_| Fault::new("poisoned", "vm", "service lock poisoned"))?
            .evaluation
            .clone();
        let _evaluation = gate
            .lock()
            .map_err(|_| Fault::new("poisoned", "vm", "evaluation lock poisoned"))?;
        self.services
            .lock()
            .map_err(|_| Fault::new("poisoned", "vm", "service lock poisoned"))?
            .begin_evaluation(world, input)?;
        let result = self.evaluate_staged(world);
        if result.is_err() {
            self.services
                .lock()
                .map_err(|_| Fault::new("poisoned", "vm", "service lock poisoned"))?
                .discard_native_transaction();
        }
        result
    }
    fn evaluate_staged(&mut self, world: &WorldGeneration) -> Result<CandidateFrame> {
        let value = self
            .frame
            .call_with(
                &[],
                std::slice::from_ref(&world.state),
                self.limits,
                &mut self.workspace,
            )
            .map_err(|e| {
                let mut fault = Fault::runtime(e);
                fault.committed_tick = world.tick;
                fault
            })?
            .value;
        let Value::Record(fields) = value else {
            return Err(Fault::new("frame", "decode", "expected Frame record"));
        };
        let [state, Value::List(draws), Value::Bool(close)] = fields.as_ref() else {
            return Err(Fault::new("frame", "decode", "invalid Frame fields"));
        };
        let mut services = self
            .services
            .lock()
            .map_err(|_| Fault::new("poisoned", "vm", "service lock poisoned"))?;
        let (physics, observation) = services.finish_tick()?;
        let cues = services.presentation.finish();
        replay::project_state(state, &world.state_entities, &observation.logical_resources)?;
        Ok(CandidateFrame {
            state: state.clone(),
            draws: draws.clone(),
            close: *close,
            cues,
            base: world.pin.clone(),
            rng: services.rng,
            input: services.input_snapshot.clone(),
            event_cursor: services
                .input_snapshot
                .events
                .last()
                .map_or(world.event_cursor, |e| e.sequence),
            physics,
            observation,
            services: self.services.clone(),
        })
    }
}
impl WorldGeneration {
    pub fn physics(&self) -> &physics::Observation {
        &self.physics
    }
    pub(crate) fn clone_for_publication(&self) -> Self {
        let mut world = self.clone();
        world.writable = true;
        world
    }
    pub fn tick(&self) -> u64 {
        self.tick
    }
    pub fn pin(&self) -> &WorldPin {
        &self.pin
    }
    pub fn state(&self) -> &Value {
        &self.state
    }
    /// Admission tokens must be obtained before this single-owner root update.
    /// The caller dispatches them after commit, once, without reevaluation.
    pub fn commit(&mut self, candidate: CandidateFrame) -> Result<bool> {
        if !self.writable {
            return Err(Fault::new(
                "permission",
                "commit",
                "retained world observations cannot publish native state",
            ));
        }
        if !self.alive.load(Ordering::Acquire) {
            return Err(Fault::new("stopped", "commit", "session has stopped"));
        }
        if candidate.base != self.pin {
            return Err(Fault::new(
                "stale_result",
                "commit",
                "candidate was computed from a different world generation",
            ));
        }
        let next = self
            .tick
            .checked_add(1)
            .ok_or_else(|| Fault::new("exhausted", "commit", "tick exhausted"))?;
        let revision = self
            .pin
            .state_revision
            .parse::<u64>()
            .ok()
            .and_then(|v| v.checked_add(1))
            .ok_or_else(|| Fault::new("exhausted", "commit", "state revision exhausted"))?;
        if let Some(schema) = &self.resource_schema {
            schema.project_assets(&candidate.state, &self.asset_logicals)?;
            if !candidate.observation.logical_resources.is_empty() {
                schema.validate_entity_paths(&candidate.state, &self.state_entities)?;
            }
        }
        let mut services = candidate
            .services
            .lock()
            .map_err(|_| Fault::new("poisoned", "commit", "service lock poisoned"))?;
        services
            .physics
            .commit(candidate.physics)
            .map_err(Fault::api)?;
        self.physics = candidate.observation;
        self.pin.resource_generation = self
            .pin
            .resource_generation
            .parse::<u64>()
            .expect("host counter")
            .max(self.physics.resource_generation)
            .to_string();
        self.state = candidate.state;
        self.rng = candidate.rng;
        self.input = candidate.input;
        self.event_cursor = candidate.event_cursor;
        self.closed = candidate.close;
        self.tick = next;
        self.pin.tick = next.to_string();
        self.pin.state_revision = revision.to_string();
        services
            .presentation
            .commit(self.pin.clone(), candidate.cues);
        Ok(candidate.close)
    }
}
impl Game {
    /// Bind an already-ready immutable semantic asset set before fixed-step admission.
    /// Live semantic replacement requires a new world/patch through FLX-018.
    pub fn admit_assets(&mut self, assets: &mut assets::Assets) -> Result<()> {
        if assets.owner() != &self.code.owner {
            return Err(Fault::new(
                "game_foreign_world",
                "assets",
                "asset owner differs from game",
            ));
        }
        if self.world.configuration.is_some() || self.world.tick != 0 || self.stopped {
            return Err(Fault::new(
                "asset_precondition",
                "assets",
                "asset provenance must be fixed before simulation",
            ));
        }
        let retained = assets.retain_bindings(assets::PinReason::World)?;
        let catalog = Arc::new(presentation::Catalog::from_bindings(Some(&retained))?);
        let state_revision = self
            .world
            .pin
            .state_revision
            .parse::<u64>()
            .ok()
            .and_then(|v| v.checked_add(1))
            .ok_or_else(|| Fault::new("exhausted", "assets", "state revision exhausted"))?;
        let resource_generation = self
            .world
            .pin
            .resource_generation
            .parse::<u64>()
            .ok()
            .and_then(|n| n.checked_add(1))
            .ok_or_else(|| Fault::new("exhausted", "assets", "resource generation exhausted"))?;
        let mut services = self
            .services
            .lock()
            .map_err(|_| Fault::new("poisoned", "assets", "service lock poisoned"))?;
        let imported_revision = assets.freeze_semantic()?;
        services.presentation.configure(catalog.clone());
        self.world.asset_catalog = catalog;
        let revision = digest(
            &serde_json::to_vec(&(digest(&self.assets.catalog), imported_revision)).unwrap(),
        );
        self.semantic_assets = Some(Arc::new(retained));
        let mut logicals = self
            .semantic_assets
            .as_ref()
            .expect("admitted bindings")
            .logical_handles();
        logicals.insert(services.primitive.to_wire(), 0);
        self.world.asset_logicals = Arc::new(logicals);
        self.world.pin.asset_revision = revision;
        self.world.pin.state_revision = state_revision.to_string();
        self.world.pin.resource_generation = resource_generation.to_string();
        Ok(())
    }
    pub fn asset_owner(&self) -> &Owner {
        &self.code.owner
    }

    pub fn limits(&self) -> Limits {
        self.limits
    }
    pub fn begin_step(&self, input: [f32; 4]) -> Result<()> {
        if self.stopped || !self.world.alive.load(Ordering::Acquire) {
            return Err(Fault::new("stopped", "input", "session has stopped"));
        }
        self.services
            .lock()
            .map_err(|_| Fault::new("poisoned", "input", "service lock poisoned"))?
            .begin_generation(
                input,
                self.world.rng,
                self.world
                    .pin
                    .resource_generation
                    .parse()
                    .expect("host counter"),
            )
    }
    pub fn resource_handle(&self) -> Handle {
        self.services.lock().expect("host-owned services").primitive
    }
    pub fn retained_resource_bytes(&self) -> usize {
        self.services
            .lock()
            .expect("host-owned services")
            .resources
            .retained_bytes()
    }
    pub fn validate_resource(&self, handle: Handle) -> Result<()> {
        self.services
            .lock()
            .map_err(|_| Fault::new("poisoned", "services", "service lock poisoned"))?
            .resources
            .get(handle, Kind::Asset)
            .map(|_| ())
            .map_err(Fault::api)
    }
    pub fn stop(&mut self) {
        if !self.stopped {
            self.world.alive.store(false, Ordering::Release);
            if let Ok(mut services) = self.services.lock() {
                services.cleanup();
            }
            self.semantic_assets = None;
            if let Some(mut provider) = self.startup_asset_provider.take() {
                provider.close();
            }
            self.stopped = true;
        }
    }
}
impl Drop for Game {
    fn drop(&mut self) {
        self.stop();
    }
}
impl Drop for Host {
    fn drop(&mut self) {
        self.shutdown();
    }
}
