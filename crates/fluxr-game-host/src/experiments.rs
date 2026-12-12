//! Trusted-broker, same-process logical isolation. No caller-supplied world ID
//! selects a service registry. Native extensions remain trusted process code.
#[path = "experiment_broker.rs"]
pub mod broker;
#[path = "inspection.rs"]
pub mod inspection;
pub mod trials;
use crate::{
    Fault, Host, Result, WorldPin,
    checkpoint::RollbackMode,
    input::InputSnapshot,
    publication::{self, Bounds, Coordinator},
    simulation::{Configuration, Effects, StepReceipt},
    state_schema::Schema,
};
use fluxr::{
    structured::{Limits, Value},
    tasks::{
        self,
        admission::Quotas,
        step::{State, StateSchema},
    },
};
use serde::Serialize;
use std::{
    collections::BTreeMap,
    path::Path,
    sync::{
        Arc, Mutex, MutexGuard, Weak,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

fn fault(code: &str, message: &str) -> Fault {
    Fault::new(code, "experiments", message)
}
pub fn capabilities() -> serde_json::Value {
    serde_json::json!({"contract":"fluxr-experiments-v1", "isolation":"same-process checked-world logical isolation",
        "authenticated_broker":true,"native_fault_sandbox":false,"owner_lane":"native asset/device pins remain on their owner thread",
        "private_effects":"muted_recorded","interactive_world":"explicit selection",
        "fork_providers":{"flx-013-conformance":true,"production_physics_world":true,"production_assets_world":true},
        "production_provider_profile":"pinned Rapier plus semantic CPU mesh/audio; device/playback/texture state excluded",
        "native_jobs":1,"per_world_gpu_uploads":0})
}
fn lock<T>(m: &Mutex<T>) -> Result<MutexGuard<'_, T>> {
    m.lock()
        .map_err(|_| fault("poisoned", "host lock poisoned"))
}
fn try_lock<T>(m: &Mutex<T>) -> Result<MutexGuard<'_, T>> {
    m.try_lock()
        .map_err(|_| fault("busy", "world owner is executing a bounded operation"))
}
fn charge(counter: &AtomicU64, amount: u64, max: u64) -> Result<()> {
    counter
        .try_update(Ordering::AcqRel, Ordering::Acquire, |v| {
            v.checked_add(amount).filter(|n| *n <= max)
        })
        .map(|_| ())
        .map_err(|_| fault("resource_limit", "world lifetime budget exhausted"))
}

/// Conservative reservations, not allocator/RSS telemetry. A world reserves its
/// full allowance before source admission; retained capabilities keep it charged
/// after destroy. FLX-016 task/owner/world admission dimensions are reused.
#[derive(Clone, Debug)]
pub struct Budget {
    pub worlds: usize,
    pub worlds_per_agent: usize,
    pub sessions: usize,
    pub task_admission: Quotas,
    pub quanta_per_agent: usize,
    pub quanta_per_world: usize,
    pub coordinator: Bounds,
    pub checked_quantum: Limits,
    pub lifetime_instructions: u64,
    pub revisions: u64,
    pub output_bytes: u64,
    pub checkpoints: usize,
    pub checkpoint_bytes: usize,
    pub native_jobs: usize,
    pub asset_bytes: usize,
    /// Private source/decode workspace; committed CPU pins charge state roots.
    pub asset_import_bytes: usize,
    pub gpu_bytes: usize,
    pub global_reserved_bytes: usize,
    pub bytes_per_agent: usize,
    pub session_ttl: Duration,
    pub world_ttl: Duration,
}
impl Default for Budget {
    fn default() -> Self {
        Self {
            worlds: 8,
            worlds_per_agent: 2,
            sessions: 16,
            task_admission: Quotas {
                tasks: 64,
                tasks_per_owner: 16,
                tasks_per_world: 8,
                running: 4,
                ..Quotas::default()
            },
            quanta_per_agent: 2,
            quanta_per_world: 2,
            coordinator: Bounds {
                queued: 2,
                tasks: 8,
                retained_code_bytes: 4 * 1024 * 1024,
                retained_state_bytes: 128 * 1024 * 1024,
                ..Bounds::default()
            },
            checked_quantum: Limits {
                instructions: 100_000,
                cells: 65_536,
                frames: 64,
            },
            lifetime_instructions: 100_000_000,
            revisions: 128,
            output_bytes: 64 * 1024 * 1024,
            checkpoints: 2,
            checkpoint_bytes: 16 * 1024 * 1024,
            // One authenticated, private CPU-asset preparation; no VM job route.
            native_jobs: 1,
            asset_bytes: 4 * 1024 * 1024,
            asset_import_bytes: 80 * 1024 * 1024,
            gpu_bytes: 0,
            global_reserved_bytes: 3 * 1024 * 1024 * 1024,
            bytes_per_agent: 768 * 1024 * 1024,
            session_ttl: Duration::from_secs(3600),
            world_ttl: Duration::from_secs(1800),
        }
    }
}
impl Budget {
    pub fn world_reservation(&self) -> usize {
        self.coordinator
            .retained_state_bytes
            .saturating_add(
                self.coordinator
                    .retained_code_bytes
                    .saturating_mul(self.coordinator.queued + 2)
                    .saturating_mul(4),
            )
            .saturating_add(self.checkpoint_bytes)
            .saturating_add(self.asset_bytes)
            .saturating_add(self.native_jobs.saturating_mul(self.asset_import_bytes))
            .saturating_add(self.output_bytes.min(usize::MAX as u64) as usize)
            .saturating_add(self.checked_quantum.cells.saturating_mul(128))
            .saturating_add(crate::physics::MAX_BYTES * 8)
    }
    fn validate(&self) -> Result<()> {
        if self.worlds == 0
            || self.worlds > 64
            || self.worlds_per_agent == 0
            || self.sessions == 0
            || self.sessions > 256
            || self.coordinator.queued == 0
            || self.coordinator.queued > 64
            || self.coordinator.tasks > self.task_admission.tasks_per_world
            || self.task_admission.running == 0
            || self.quanta_per_agent == 0
            || self.quanta_per_world == 0
            || self.checked_quantum.instructions == 0
            || self.checked_quantum.instructions > 1_000_000
            || self.checked_quantum.cells == 0
            || self.checked_quantum.cells > 65_536
            || self.checked_quantum.frames == 0
            || self.checked_quantum.frames > 64
            || self.native_jobs > 1
            || self.gpu_bytes != 0
            || self.checkpoints == 0
            || self.checkpoints > 64
            || self.revisions == 0
            || self.lifetime_instructions < self.checked_quantum.instructions
            || self.session_ttl.is_zero()
            || self.world_ttl.is_zero()
            || self.session_ttl > Duration::from_secs(86_400)
            || self.world_ttl > Duration::from_secs(86_400)
            || self.world_reservation() > self.global_reserved_bytes
            || self.world_reservation() > self.bytes_per_agent
        {
            return Err(fault("bounds", "invalid experiment reservations"));
        }
        Ok(())
    }
}

struct Session {
    manager: Arc<()>,
    principal: String,
    expires: Instant,
    active: AtomicBool,
}
/// Issued only after the trusted broker authenticates a configured principal.
/// Tokens are opaque local capabilities, not serialized IDs or bearer strings.
#[derive(Clone)]
pub struct Client(Arc<Session>);
impl Client {
    pub fn principal(&self) -> &str {
        &self.0.principal
    }
}

struct Owned {
    coordinator: Coordinator,
    _host: Host,
}
struct Root {
    life: Arc<Lifetime>,
    owned: Mutex<Owned>,
}
impl std::ops::Deref for Root {
    type Target = Lifetime;
    fn deref(&self) -> &Lifetime {
        &self.life
    }
}
struct Lifetime {
    manager: Arc<()>,
    session: Arc<Session>,
    alive: Arc<AtomicBool>,
    expires: Instant,
    paused: AtomicBool,
    rejected: AtomicU64,
    work: AtomicU64,
    revisions: AtomicU64,
    output: AtomicU64,
    outstanding: Arc<AtomicU64>,
    agent_outstanding: Arc<AtomicU64>,
    cached: Mutex<Observation>,
    reserved: usize,
    tasks: usize,
    draws: Mutex<Arc<Vec<Value>>>,
}
/// A capability to one world. Cloning keeps its reservation, including after
/// destroy; safe Rust callers cannot manufacture it from a world/session ID.
#[derive(Clone)]
pub struct World(Arc<Root>);
fn tracked<T>(world: &World, result: Result<T>) -> Result<T> {
    if result.is_err() {
        world.0.rejected.fetch_add(1, Ordering::Relaxed);
    }
    result
}

#[derive(Clone, Debug, Serialize)]
pub struct Observation {
    pub world: WorldPin,
    pub state: Value,
    pub rng: u64,
    pub tasks: Vec<tasks::TaskPin>,
    pub memory: BTreeMap<String, i64>,
    pub alive: bool,
    pub paused: bool,
    pub rejected: u64,
    pub charged_instructions: u64,
    pub output_bytes: u64,
    pub outstanding_quanta: u64,
    pub agent_outstanding_quanta: u64,
    pub reserved_bytes: usize,
    pub effects: &'static str,
}
#[derive(Debug, Serialize)]
pub struct Pressure {
    pub worlds: usize,
    pub reserved_bytes: usize,
    pub reserved_tasks: usize,
    pub outstanding_quanta: u64,
    pub rejected: u64,
}
#[derive(Debug, Serialize)]
pub struct ProviderRetention {
    pub retained_state_bytes: usize,
    pub retained_generations: usize,
    pub state_limit_bytes: usize,
}
struct Registry {
    worlds: Vec<Weak<Lifetime>>,
    sessions: Vec<Weak<Session>>,
}
pub struct Manager {
    identity: Arc<()>,
    credentials: BTreeMap<String, String>,
    budget: Budget,
    registry: Mutex<Registry>,
    running: Arc<AtomicU64>,
    agent_quanta: BTreeMap<String, Arc<AtomicU64>>,
    rejected: AtomicU64,
    interactive: Mutex<Option<Weak<Lifetime>>>,
}
#[derive(Clone, Copy, Debug)]
pub enum ForkProvider {
    QualifiedCheckpoint,
    ProductionPhysics,
    ProductionAssets,
}
fn observe(c: &Coordinator, reserved: usize) -> Observation {
    let g = c.generation();
    Observation {
        world: g.world.pin().clone(),
        state: g.world.state().clone(),
        rng: g.world.rng,
        tasks: g.tasks.values().map(|t| t.pin.clone()).collect(),
        memory: g.memory.clone(),
        alive: true,
        paused: true,
        rejected: 0,
        charged_instructions: 0,
        output_bytes: 0,
        outstanding_quanta: 0,
        agent_outstanding_quanta: 0,
        reserved_bytes: reserved,
        effects: "muted_recorded",
    }
}

impl Manager {
    /// Configure credentials through a trusted transport/broker. The map is
    /// bounded and stores digests only. Never pass script-chosen principal IDs
    /// to an authenticated method without first obtaining this capability.
    pub fn new(credentials: BTreeMap<String, Vec<u8>>, budget: Budget) -> Result<Self> {
        budget.validate()?;
        if credentials.is_empty()
            || credentials.len() > 64
            || credentials.iter().any(|(p, s)| {
                p.is_empty()
                    || p.len() > 96
                    || !p
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"_./:-".contains(&b))
                    || s.len() < 16
                    || s.len() > 256
            })
        {
            return Err(fault(
                "authentication",
                "bounded principals and credentials required",
            ));
        }
        Ok(Self {
            identity: Arc::new(()),
            agent_quanta: credentials
                .keys()
                .map(|p| (p.clone(), Arc::new(AtomicU64::new(0))))
                .collect(),
            credentials: credentials
                .into_iter()
                .map(|(p, s)| (p, crate::digest(&s)))
                .collect(),
            budget,
            registry: Mutex::new(Registry {
                worlds: vec![],
                sessions: vec![],
            }),
            running: Arc::new(AtomicU64::new(0)),
            rejected: AtomicU64::new(0),
            interactive: Mutex::new(None),
        })
    }
    pub fn authenticate(&self, principal: &str, credential: &[u8]) -> Result<Client> {
        if principal.len() > 96 || !(16..=256).contains(&credential.len()) {
            return Err(fault("authentication", "credential request bound"));
        }
        let expected = self.credentials.get(principal);
        let actual = crate::digest(credential);
        // Fixed-length digest comparison; authorization is possession of the
        // resulting opaque capability, never knowledge of a principal name.
        if expected.is_none_or(|e| {
            e.bytes()
                .zip(actual.bytes())
                .fold(0u8, |d, (a, b)| d | (a ^ b))
                != 0
        }) {
            return Err(fault("authentication", "invalid credentials"));
        }
        let mut r = lock(&self.registry)?;
        r.sessions.retain(|s| s.strong_count() > 0);
        if r.sessions.len() >= self.budget.sessions {
            return Err(fault("resource_limit", "session capacity"));
        }
        let session = Arc::new(Session {
            manager: self.identity.clone(),
            principal: principal.into(),
            expires: Instant::now() + self.budget.session_ttl,
            active: AtomicBool::new(true),
        });
        r.sessions.push(Arc::downgrade(&session));
        Ok(Client(session))
    }
    fn client(&self, client: &Client) -> Result<()> {
        if !Arc::ptr_eq(&self.identity, &client.0.manager) {
            return Err(fault("authentication", "foreign broker"));
        }
        if !client.0.active.load(Ordering::Acquire) || Instant::now() >= client.0.expires {
            return Err(fault("expired_session", "session expired or revoked"));
        }
        Ok(())
    }
    fn authorize(&self, client: &Client, world: &World) -> Result<()> {
        let result = (|| {
            self.client(client)?;
            if !Arc::ptr_eq(&world.0.manager, &self.identity)
                || !Arc::ptr_eq(&client.0, &world.0.session)
            {
                return Err(fault(
                    "foreign_world",
                    "world is owned by another authenticated session",
                ));
            }
            if Instant::now() >= world.0.expires {
                world.0.alive.store(false, Ordering::Release);
            }
            if !world.0.alive.load(Ordering::Acquire) {
                return Err(fault("expired_world", "world destroyed or expired"));
            }
            Ok(())
        })();
        if result.is_err() {
            world.0.rejected.fetch_add(1, Ordering::Relaxed);
        }
        result
    }
    fn admit(
        &self,
        client: &Client,
        build: impl FnOnce() -> Result<(Host, Coordinator)>,
    ) -> Result<World> {
        self.client(client)?;
        // Admission serializes source loading, but never holds the global lock
        // while a world executes. Reservations include in-flight/retired roots.
        let mut r = lock(&self.registry)?;
        r.worlds.retain(|w| w.strong_count() > 0);
        let roots: Vec<_> = r.worlds.iter().filter_map(Weak::upgrade).collect();
        let own: Vec<_> = roots
            .iter()
            .filter(|w| w.session.principal == client.0.principal)
            .collect();
        let reserved = self.budget.world_reservation();
        if roots.len() >= self.budget.worlds
            || own.len() >= self.budget.worlds_per_agent
            || roots
                .iter()
                .map(|w| w.reserved)
                .sum::<usize>()
                .saturating_add(reserved)
                > self.budget.global_reserved_bytes
            || own
                .iter()
                .map(|w| w.reserved)
                .sum::<usize>()
                .saturating_add(reserved)
                > self.budget.bytes_per_agent
            || roots
                .iter()
                .map(|w| w.tasks)
                .sum::<usize>()
                .saturating_add(self.budget.coordinator.tasks)
                > self.budget.task_admission.tasks
            || own
                .iter()
                .map(|w| w.tasks)
                .sum::<usize>()
                .saturating_add(self.budget.coordinator.tasks)
                > self.budget.task_admission.tasks_per_owner
        {
            self.rejected.fetch_add(1, Ordering::Relaxed);
            return Err(fault(
                "resource_limit",
                "global/agent world reservation exhausted",
            ));
        }
        let (host, mut c) = build().map_err(|e| {
            self.rejected.fetch_add(1, Ordering::Relaxed);
            e
        })?;
        if c.game.limits.instructions > self.budget.checked_quantum.instructions
            || c.game.limits.cells > self.budget.checked_quantum.cells
            || c.game.limits.frames > self.budget.checked_quantum.frames
            || c.game.assets.catalog.len() > self.budget.asset_bytes
        {
            return Err(fault(
                "resource_limit",
                "game exceeds world quantum/asset reservation",
            ));
        }
        c.set_checkpoint_limits(self.budget.checkpoints, self.budget.checkpoint_bytes)?;
        c.mute_conformance_jobs()?;
        let cached = observe(&c, reserved);
        let life = Arc::new(Lifetime {
            manager: self.identity.clone(),
            session: client.0.clone(),
            alive: c.game.world.alive.clone(),
            expires: Instant::now() + self.budget.world_ttl,
            paused: AtomicBool::new(true),
            rejected: AtomicU64::new(0),
            work: AtomicU64::new(self.budget.checked_quantum.instructions),
            revisions: AtomicU64::new(0),
            output: AtomicU64::new(0),
            outstanding: Arc::new(AtomicU64::new(0)),
            agent_outstanding: self.agent_quanta[&client.0.principal].clone(),
            cached: Mutex::new(cached),
            reserved,
            tasks: self.budget.coordinator.tasks,
            draws: Mutex::new(Arc::new(vec![])),
        });
        c.bind_asset_retention(life.clone());
        r.worlds.push(Arc::downgrade(&life));
        let root = Arc::new(Root {
            life,
            owned: Mutex::new(Owned {
                coordinator: c,
                _host: host,
            }),
        });
        Ok(World(root))
    }
    pub fn create(&self, client: &Client, manifest: &Path, seed: u64) -> Result<World> {
        self.admit(client, || {
            let _running = Running::reserve(vec![
                (
                    self.running.clone(),
                    self.budget.task_admission.running as u64,
                ),
                (
                    self.agent_quanta[&client.0.principal].clone(),
                    self.budget.quanta_per_agent as u64,
                ),
            ])?;
            let mut host = Host::new();
            // Validate the same manifest/source read before its initializer;
            // never precheck a file then reread it under a different allowance.
            let game = if self.budget.native_jobs == 0 {
                host.load_seeded_bounded(
                    manifest,
                    seed,
                    self.budget.checked_quantum,
                    self.budget.asset_bytes,
                )?
            } else {
                host.load_seeded_with_asset_workspace(
                    manifest,
                    seed,
                    self.budget.checked_quantum,
                    self.budget.asset_bytes,
                    self.budget.asset_import_bytes,
                )?
            };
            Ok((
                host,
                Coordinator::new(game, self.budget.coordinator.clone())?,
            ))
        })
    }
    fn update(&self, world: &World, c: &Coordinator) -> Result<()> {
        *lock(&world.0.cached)? = observe(c, world.0.reserved);
        Ok(())
    }
    pub fn inspect(&self, client: &Client, world: &World) -> Result<Observation> {
        self.authorize(client, world)?;
        let mut view = lock(&world.0.cached)?.clone();
        view.alive = world.0.alive.load(Ordering::Acquire);
        view.paused = world.0.paused.load(Ordering::Acquire);
        view.rejected = world.0.rejected.load(Ordering::Relaxed);
        view.charged_instructions = world.0.work.load(Ordering::Relaxed);
        view.output_bytes = world.0.output.load(Ordering::Relaxed);
        view.outstanding_quanta = world.0.outstanding.load(Ordering::Relaxed);
        view.agent_outstanding_quanta = world.0.agent_outstanding.load(Ordering::Relaxed);
        // One bounded response reservation, including rejection of floods.
        let bytes = serde_json::to_vec(&view)
            .map_err(|_| fault("output", "observation encoding"))?
            .len();
        tracked(
            world,
            charge(&world.0.output, bytes as u64, self.budget.output_bytes),
        )?;
        Ok(view)
    }
    pub fn pause(&self, client: &Client, world: &World, paused: bool) -> Result<()> {
        self.authorize(client, world)?;
        world.0.paused.store(paused, Ordering::Release);
        Ok(())
    }
    pub fn destroy(&self, client: &Client, world: &World) -> Result<()> {
        self.authorize(client, world)?;
        // Linearization is the same alive flag checked by existing frame commit.
        // Cooperative work and retained handles remain charged until dropped.
        world.0.alive.store(false, Ordering::Release);
        world.0.paused.store(true, Ordering::Release);
        if let Ok(mut owned) = world.0.owned.try_lock() {
            owned.coordinator.game.stop();
        }
        Ok(())
    }
    pub fn revoke(&self, client: &Client) -> Result<()> {
        self.client(client)?;
        client.0.active.store(false, Ordering::Release);
        self.reap()
    }
    /// Called by the host control pump, without waiting for world execution.
    pub fn reap(&self) -> Result<()> {
        let mut r = lock(&self.registry)?;
        r.worlds.retain(|w| w.strong_count() > 0);
        for root in r.worlds.iter().filter_map(Weak::upgrade) {
            if Instant::now() >= root.expires
                || Instant::now() >= root.session.expires
                || !root.session.active.load(Ordering::Acquire)
            {
                root.alive.store(false, Ordering::Release);
            }
        }
        Ok(())
    }
    pub fn pressure(&self) -> Result<Pressure> {
        let mut r = lock(&self.registry)?;
        r.worlds.retain(|w| w.strong_count() > 0);
        let roots: Vec<_> = r.worlds.iter().filter_map(Weak::upgrade).collect();
        Ok(Pressure {
            worlds: roots.len(),
            reserved_bytes: roots.iter().map(|w| w.reserved).sum(),
            reserved_tasks: roots.iter().map(|w| w.tasks).sum(),
            outstanding_quanta: self.running.load(Ordering::Acquire),
            rejected: self.rejected.load(Ordering::Relaxed),
        })
    }
    fn quantum(&self, world: &World, fuel: u64) -> Result<Running> {
        if let Err(e) = charge(&world.0.work, fuel, self.budget.lifetime_instructions) {
            world.0.rejected.fetch_add(1, Ordering::Relaxed);
            return Err(e);
        }
        tracked(
            world,
            Running::reserve(vec![
                (
                    self.running.clone(),
                    self.budget.task_admission.running as u64,
                ),
                (
                    world.0.agent_outstanding.clone(),
                    self.budget.quanta_per_agent as u64,
                ),
                (
                    world.0.outstanding.clone(),
                    self.budget.quanta_per_world as u64,
                ),
            ]),
        )
    }
    pub fn step(
        &self,
        client: &Client,
        world: &World,
        input: &[InputSnapshot],
    ) -> Result<StepReceipt> {
        self.authorize(client, world)?;
        if world.0.paused.load(Ordering::Acquire) {
            return Err(fault("paused", "run world explicitly before stepping"));
        }
        let fuel = self.step_fuel(input)?;
        let mut owned = try_lock(&world.0.owned)?;
        self.step_owned(world, input, fuel, &mut owned)
    }
    fn step_fuel(&self, input: &[InputSnapshot]) -> Result<u64> {
        if input.is_empty() || input.len() > crate::simulation::MAX_STEP_TICKS {
            return Err(fault("resource_limit", "tick request bound"));
        }
        self.budget
            .checked_quantum
            .instructions
            .checked_mul(input.len() as u64)
            .filter(|n| *n <= crate::simulation::MAX_REQUEST_WORK)
            .ok_or_else(|| fault("resource_limit", "tick quantum bound"))
    }
    fn step_owned(
        &self,
        world: &World,
        input: &[InputSnapshot],
        fuel: u64,
        owned: &mut Owned,
    ) -> Result<StepReceipt> {
        let _running = self.quantum(world, fuel)?;
        // Reserve the bounded wire result before simulation can commit. Refund
        // unused capacity; an output flood cannot cause unreported commits.
        let output = Output::reserve(
            world,
            self.budget
                .checked_quantum
                .cells
                .saturating_mul(256)
                .saturating_add(65_536)
                .saturating_mul(input.len()) as u64,
            self.budget.output_bytes,
        )?;
        let result = owned
            .coordinator
            .simulate(Configuration::default(), |sim| {
                sim.step(input, &mut Effects::headless())
            })?;
        self.update(world, &owned.coordinator)?;
        if let Some(tick) = result.ticks.last() {
            *lock(&world.0.draws)? = tick.draws.clone();
        }
        // Draws are recorded and validated, never dispatched to external sinks.
        let size = serde_json::to_vec(&result)
            .map_err(|_| fault("output", "receipt encoding"))?
            .len();
        if let Err(mut error) = output.finish(size as u64) {
            error.committed = result.completed_ticks > 0;
            error.committed_tick = result.last_committed_tick;
            return Err(error);
        }
        Ok(result)
    }
    pub fn reset(&self, client: &Client, world: &World) -> Result<()> {
        self.authorize(client, world)?;
        let mut owned = try_lock(&world.0.owned)?;
        let _running = self.quantum(world, self.budget.checked_quantum.instructions)?;
        owned
            .coordinator
            .simulate(Configuration::default(), |sim| sim.reset())??;
        *lock(&world.0.draws)? = Arc::new(vec![]);
        self.update(world, &owned.coordinator)
    }
    pub fn configure_checkpoints(
        &self,
        client: &Client,
        world: &World,
        schema: Schema,
        tasks: BTreeMap<String, Schema>,
        conformance: bool,
    ) -> Result<()> {
        self.authorize(client, world)?;
        let mut owned = try_lock(&world.0.owned)?;
        owned.coordinator.configure_checkpoints(schema, tasks)?;
        if conformance {
            owned.coordinator.enable_conformance_checkpoints()?;
            owned.coordinator.mute_conformance_jobs()?;
        }
        self.update(world, &owned.coordinator)?;
        Ok(())
    }
    pub fn checkpoint(&self, client: &Client, world: &World) -> Result<Checkpoint> {
        self.authorize(client, world)?;
        let mut owned = try_lock(&world.0.owned)?;
        let checkpoint = tracked(world, owned.coordinator.checkpoint())?;
        Ok(Checkpoint {
            world: world.clone(),
            base: owned.coordinator.game.world.pin().clone(),
            checkpoint,
        })
    }
    /// Authenticated private preparation. The bound full pin is rechecked at
    /// publication; asynchronous completion never modifies committed aliases.
    pub fn semantic_asset_request(
        &self,
        client: &Client,
        world: &World,
        expected: &WorldPin,
        asset_id: u64,
        source: crate::assets::Source,
    ) -> Result<String> {
        self.authorize(client, world)?;
        if self.budget.native_jobs == 0 {
            return Err(crate::checkpoint::unsupported(
                "native asset preparation disabled by world budget",
            ));
        }
        let mut owned = try_lock(&world.0.owned)?;
        if owned.coordinator.game.world.pin() != expected {
            return Err(fault("state_conflict", "asset request input pin changed"));
        }
        charge(&world.0.revisions, 1, self.budget.revisions)?;
        let _running = self.quantum(world, self.budget.checked_quantum.instructions)?;
        let source_bytes = (self.budget.asset_import_bytes / 5).min(32 << 20);
        let cpu_bytes = self.budget.asset_import_bytes.saturating_sub(source_bytes);
        let budget = crate::assets::Budget {
            total: fluxr::native_runtime::asset_data::Charge {
                source: source_bytes,
                cpu: cpu_bytes,
                device: 0,
            },
            per_asset: fluxr::native_runtime::asset_data::Charge {
                source: source_bytes,
                // Leave aggregate room for the imported current bindings.
                cpu: cpu_bytes / 4 * 3,
                device: 0,
            },
            tickets: 32,
            workers: 1,
            queue: 1,
            uploads: 1,
            upload_bytes: 0,
        };
        tracked(
            world,
            owned
                .coordinator
                .asset_request(expected, asset_id, source, budget),
        )
    }
    /// Read-only with respect to the world. Completion collection affects only
    /// the private candidate; the returned receipt is not a publication token.
    pub fn semantic_asset_status(
        &self,
        client: &Client,
        world: &World,
        ticket: &str,
    ) -> Result<crate::assets::Receipt> {
        self.authorize(client, world)?;
        charge(&world.0.output, 16 * 1024, self.budget.output_bytes)?;
        tracked(
            world,
            try_lock(&world.0.owned)?.coordinator.asset_status(ticket),
        )
    }
    pub fn semantic_asset_cancel(
        &self,
        client: &Client,
        world: &World,
        ticket: &str,
    ) -> Result<()> {
        self.authorize(client, world)?;
        tracked(
            world,
            try_lock(&world.0.owned)?.coordinator.asset_cancel(ticket),
        )
    }
    pub fn semantic_asset_publish(
        &self,
        client: &Client,
        world: &World,
        expected: &WorldPin,
        ticket: &str,
    ) -> Result<WorldPin> {
        self.authorize(client, world)?;
        let mut owned = try_lock(&world.0.owned)?;
        // Fence the inspection cache BEFORE the coordinator's publication CAS.
        // Readers cannot combine old intents with the newly committed pin.
        let mut draws = lock(&world.0.draws)?;
        let mut cached = lock(&world.0.cached)?;
        let empty = Arc::new(vec![]);
        let pin = tracked(world, owned.coordinator.asset_publish(expected, ticket))?;
        *draws = empty;
        *cached = observe(&owned.coordinator, world.0.reserved);
        Ok(pin)
    }
    pub fn semantic_asset_binding(
        &self,
        client: &Client,
        world: &World,
        asset_id: u64,
    ) -> Result<(fluxr::game_api::Handle, crate::assets::Pin)> {
        self.authorize(client, world)?;
        try_lock(&world.0.owned)?.coordinator.asset_pin(asset_id)
    }
    pub fn provider_retention(&self, client: &Client, world: &World) -> Result<ProviderRetention> {
        self.authorize(client, world)?;
        let owned = try_lock(&world.0.owned)?;
        let inspection = owned.coordinator.inspect();
        Ok(ProviderRetention {
            retained_state_bytes: inspection.retained_state_bytes,
            retained_generations: inspection.retained_generations,
            state_limit_bytes: self.budget.coordinator.retained_state_bytes,
        })
    }
    pub fn validate_semantic_asset(
        &self,
        client: &Client,
        world: &World,
        handle: fluxr::game_api::Handle,
    ) -> Result<()> {
        self.authorize(client, world)?;
        try_lock(&world.0.owned)?.coordinator.validate_asset(handle)
    }
    /// Exact-pin, read-only view of the last committed intents. Asset/code/state
    /// publication must clear this cache before exposing its new observation.
    pub fn committed_scene(
        &self,
        client: &Client,
        world: &World,
        expected: &WorldPin,
    ) -> Result<Arc<Vec<Value>>> {
        self.authorize(client, world)?;
        let owned = try_lock(&world.0.owned)?;
        if owned.coordinator.game.world.pin() != expected {
            return Err(fault("state_conflict", "scene input pin changed"));
        }
        Ok(lock(&world.0.draws)?.clone())
    }
    pub fn fork(&self, client: &Client, checkpoint: &Checkpoint) -> Result<World> {
        self.fork_with_provider(client, checkpoint, ForkProvider::QualifiedCheckpoint)
    }
    pub fn fork_with_provider(
        &self,
        client: &Client,
        checkpoint: &Checkpoint,
        provider: ForkProvider,
    ) -> Result<World> {
        self.authorize(client, &checkpoint.world)?;
        match provider {
            ForkProvider::QualifiedCheckpoint => (),
            ForkProvider::ProductionPhysics => {
                if checkpoint.checkpoint.value.physics_resources() == 0 {
                    return Err(crate::checkpoint::unsupported(
                        "empty production physics profile",
                    ));
                }
            }
            ForkProvider::ProductionAssets => {
                if checkpoint.checkpoint.value.asset_resources() == 0 {
                    return Err(crate::checkpoint::unsupported(
                        "empty production asset profile",
                    ));
                }
            }
        }
        self.admit(client, || {
            Coordinator::fork_checkpoint(&checkpoint.checkpoint, self.budget.coordinator.clone())
        })
    }
    pub fn rollback(&self, client: &Client, world: &World, checkpoint: &Checkpoint) -> Result<()> {
        self.authorize(client, world)?;
        if !Arc::ptr_eq(&world.0, &checkpoint.world.0) {
            return Err(fault("foreign_world", "foreign checkpoint"));
        }
        let mut owned = try_lock(&world.0.owned)?;
        let mut draws = lock(&world.0.draws)?;
        let mut cached = lock(&world.0.cached)?;
        let empty = Arc::new(vec![]);
        owned
            .coordinator
            .rollback(&checkpoint.checkpoint, RollbackMode::LogicalState)?;
        *draws = empty;
        *cached = observe(&owned.coordinator, world.0.reserved);
        Ok(())
    }
    /// State transitions retain FLX-019 preparation, classification and CAS.
    pub fn transition_capture(&self, client: &Client, world: &World) -> Result<StateDraft> {
        self.authorize(client, world)?;
        charge(&world.0.revisions, 1, self.budget.revisions)?;
        let capture = try_lock(&world.0.owned)?.coordinator.transition_capture()?;
        Ok(StateDraft {
            life: world.0.life.clone(),
            capture,
        })
    }
    pub fn migrate(
        &self,
        client: &Client,
        world: &World,
        proposal: StateProposal,
        cancellation: &crate::migration::Cancellation,
        progress: &crate::migration::Progress,
    ) -> Result<crate::checkpoint::RestoreReceipt> {
        self.authorize(client, world)?;
        if !Arc::ptr_eq(&world.0.life, &proposal.life) {
            return Err(fault("foreign_world", "foreign state proposal"));
        }
        let _running = self.quantum(world, 4_000_000)?;
        let mut owned = try_lock(&world.0.owned)?;
        let mut draws = lock(&world.0.draws)?;
        let mut cached = lock(&world.0.cached)?;
        let empty = Arc::new(vec![]);
        let receipt = owned
            .coordinator
            .migrate(proposal.transition, cancellation, progress)?;
        *draws = empty;
        *cached = observe(&owned.coordinator, world.0.reserved);
        Ok(receipt)
    }
    /// An owner grants only proposal authority, never the mutable registry or
    /// arbitrary shared-state overwrite. Grant is bound to this exact session.
    pub fn grant_proposals(
        &self,
        owner: &Client,
        world: &World,
        grantee: &Client,
    ) -> Result<ProposalTarget> {
        self.authorize(owner, world)?;
        self.client(grantee)?;
        Ok(ProposalTarget {
            world: world.clone(),
            grantee: grantee.clone(),
        })
    }
    pub fn capture(&self, client: &Client, target: &ProposalTarget) -> Result<Draft> {
        self.client(client)?;
        if !Arc::ptr_eq(&client.0, &target.grantee.0) {
            return Err(fault("foreign_world", "foreign proposal grant"));
        }
        self.authorize(&Client(target.world.0.session.clone()), &target.world)?;
        let capture = try_lock(&target.world.0.owned)?.coordinator.capture();
        charge(&target.world.0.revisions, 1, self.budget.revisions)?;
        Ok(Draft {
            target: target.clone(),
            capture,
        })
    }
    pub fn promote(&self, client: &Client, proposal: Proposal) -> Result<publication::Decision> {
        self.client(client)?;
        if !Arc::ptr_eq(&client.0, &proposal.target.grantee.0) {
            return Err(fault("foreign_world", "foreign proposal"));
        }
        let world = &proposal.target.world;
        self.authorize(&Client(world.0.session.clone()), world)?;
        let mut owned = try_lock(&world.0.owned)?;
        owned.coordinator.queue(proposal.patch)?;
        let decision = owned
            .coordinator
            .activate_next()
            .ok_or_else(|| fault("missing", "proposal queue"))?;
        if decision.accepted {
            // These intents belong to the previous code generation. A fresh
            // committed tick must produce a scene for the new observation pin.
            *lock(&world.0.draws)? = Arc::new(vec![]);
        }
        self.update(world, &owned.coordinator)?;
        Ok(decision)
    }
    pub fn admit_task(
        &self,
        client: &Client,
        world: &World,
        export: String,
        schema: StateSchema,
        state: State,
    ) -> Result<String> {
        self.authorize(client, world)?;
        let mut owned = try_lock(&world.0.owned)?;
        let limits = tasks::TaskLimits {
            step: self.budget.checked_quantum,
            max_instructions: self.budget.lifetime_instructions,
            max_output_bytes: self.budget.output_bytes,
            ..tasks::TaskLimits::default()
        };
        let id = tracked(
            world,
            owned.coordinator.admit_task(export, schema, state, limits),
        )?;
        self.update(world, &owned.coordinator)?;
        Ok(id)
    }
    pub fn begin_task(
        &self,
        client: &Client,
        world: &World,
        id: &str,
        input: tasks::Input,
    ) -> Result<Work> {
        self.authorize(client, world)?;
        let mut owned = try_lock(&world.0.owned)?;
        // Aggregate lifetime charge includes discarded and trapped attempts.
        let running = self.quantum(world, self.budget.checked_quantum.instructions)?;
        let work = tracked(
            world,
            owned
                .coordinator
                .begin_task(id, input, self.budget.checked_quantum),
        )?;
        self.update(world, &owned.coordinator)?;
        Ok(Work {
            life: world.0.life.clone(),
            id: id.into(),
            work,
            _running: running,
        })
    }
    pub fn finish_task(&self, client: &Client, world: &World, result: WorkResult) -> Result<bool> {
        self.authorize(client, world)?;
        if !Arc::ptr_eq(&world.0.life, &result.life) {
            world.0.rejected.fetch_add(1, Ordering::Relaxed);
            return Err(fault("foreign_world", "foreign task result"));
        }
        let mut owned = try_lock(&world.0.owned)?;
        let commit = tracked(
            world,
            owned.coordinator.prepare_task(&result.id, result.proposal),
        )?;
        let receipt = tracked(world, owned.coordinator.publish_task(&result.id, commit))?;
        self.update(world, &owned.coordinator)?;
        Ok(receipt.failure.is_none())
    }
    pub fn cancel_task(&self, client: &Client, world: &World, id: &str) -> Result<()> {
        self.authorize(client, world)?;
        let mut owned = try_lock(&world.0.owned)?;
        owned.coordinator.cancel_task(id)?;
        self.update(world, &owned.coordinator)
    }
    pub fn select_interactive(&self, client: &Client, world: &World) -> Result<()> {
        self.authorize(client, world)?;
        *lock(&self.interactive)? = Some(Arc::downgrade(&world.0.life));
        Ok(())
    }
    /// Only the selected world's owner may supply the renderer sink. Audio,
    /// network and file output are unavailable through the experiment API.
    pub fn present(&self, client: &Client, world: &World, effects: &mut Effects) -> Result<()> {
        self.authorize(client, world)?;
        if !lock(&self.interactive)?
            .as_ref()
            .and_then(Weak::upgrade)
            .is_some_and(|r| Arc::ptr_eq(&r, &world.0.life))
        {
            return Err(fault(
                "effect_route",
                "select the interactive world explicitly",
            ));
        }
        let owned = try_lock(&world.0.owned)?;
        if !effects.prepare_provider_generation(owned.coordinator.generation())? {
            return Err(fault("not_ready", "device asset projection pending"));
        }
        let draws = lock(&world.0.draws)?.clone();
        effects.present_recorded(&draws)?;
        Ok(())
    }
    pub(crate) fn capture_target(
        &self,
        client: &Client,
        world: &World,
        expected: &WorldPin,
        effects: &mut Effects,
        width: u32,
        height: u32,
    ) -> Result<macroquad::texture::RenderTarget> {
        self.authorize(client, world)?;
        if !lock(&self.interactive)?
            .as_ref()
            .and_then(Weak::upgrade)
            .is_some_and(|r| Arc::ptr_eq(&r, &world.0.life))
        {
            return Err(fault(
                "effect_route",
                "select the interactive world explicitly",
            ));
        }
        // Inspection drops its prior guard before entering here. Recheck the
        // original full pin while owning this guard, before any projection or
        // render admission can consume the scene.
        let owned = try_lock(&world.0.owned)?;
        if owned.coordinator.game.world.pin() != expected {
            return Err(fault(
                "state_conflict",
                "capture input pin changed before projection",
            ));
        }
        if !effects.prepare_provider_generation(owned.coordinator.generation())? {
            return Err(fault("not_ready", "device asset projection pending"));
        }
        let draws = lock(&world.0.draws)?.clone();
        effects.render_capture_target(&draws, width, height)
    }
    /// Qualified conformance hook for exported downstream fixtures. This API
    /// never claims to cover production physics or asset service bodies.
    pub fn conformance_step<T>(
        &self,
        client: &Client,
        world: &World,
        run: impl FnOnce(
            &fluxr::runtime::Runtime,
        ) -> std::result::Result<T, fluxr::runtime::RuntimeError>,
    ) -> Result<T> {
        self.authorize(client, world)?;
        let mut owned = try_lock(&world.0.owned)?;
        let result = owned.coordinator.conformance_step(run)?;
        self.update(world, &owned.coordinator)?;
        Ok(result)
    }
}
struct Running(Vec<Arc<AtomicU64>>);
impl Running {
    fn reserve(counters: Vec<(Arc<AtomicU64>, u64)>) -> Result<Self> {
        let mut permit = Self(vec![]);
        for (counter, max) in counters {
            charge(&counter, 1, max)?;
            permit.0.push(counter);
        }
        Ok(permit)
    }
}
impl Drop for Running {
    fn drop(&mut self) {
        for counter in &self.0 {
            counter.fetch_sub(1, Ordering::AcqRel);
        }
    }
}
struct Output {
    world: World,
    reserved: u64,
}
impl Output {
    fn reserve(world: &World, bytes: u64, max: u64) -> Result<Self> {
        tracked(world, charge(&world.0.output, bytes, max))?;
        Ok(Self {
            world: world.clone(),
            reserved: bytes,
        })
    }
    fn finish(mut self, bytes: u64) -> Result<()> {
        if bytes > self.reserved {
            return Err(fault("output", "bounded result reservation exceeded"));
        }
        self.world
            .0
            .output
            .fetch_sub(self.reserved - bytes, Ordering::AcqRel);
        self.reserved = 0;
        Ok(())
    }
}
impl Drop for Output {
    fn drop(&mut self) {
        self.world
            .0
            .output
            .fetch_sub(self.reserved, Ordering::AcqRel);
    }
}
pub struct Checkpoint {
    world: World,
    base: WorldPin,
    checkpoint: publication::Checkpoint,
}
impl Checkpoint {
    pub fn bytes(&self) -> &[u8] {
        self.checkpoint.value.bytes()
    }
}
#[derive(Clone)]
pub struct ProposalTarget {
    world: World,
    grantee: Client,
}
pub struct Draft {
    target: ProposalTarget,
    capture: publication::Capture,
}
impl Draft {
    pub fn base(&self) -> &WorldPin {
        self.capture.pin()
    }
    /// Bounded checking on the worker; no Rust compiler or shared mutation.
    pub fn prepare(
        self,
        request: publication::PrepareRequest,
        compiler: [u8; 32],
    ) -> Result<Proposal> {
        let patch = self.capture.prepare_request(request, compiler)?;
        Ok(Proposal {
            target: self.target,
            patch,
        })
    }
}
pub struct Proposal {
    target: ProposalTarget,
    patch: publication::PreparedPatch,
}
pub struct Work {
    life: Arc<Lifetime>,
    id: String,
    work: tasks::StepWork,
    _running: Running,
}
impl Work {
    pub fn execute(self) -> WorkResult {
        WorkResult {
            life: self.life,
            id: self.id,
            proposal: self.work.execute(),
            _running: self._running,
        }
    }
}
pub struct WorkResult {
    life: Arc<Lifetime>,
    id: String,
    proposal: tasks::StepProposal,
    _running: Running,
}
pub struct StateDraft {
    life: Arc<Lifetime>,
    capture: publication::TransitionCapture,
}
pub struct StateProposal {
    life: Arc<Lifetime>,
    transition: publication::Transition,
}
impl StateDraft {
    pub fn prepare(
        self,
        source: &str,
        game: crate::migration::Migration,
        tasks: BTreeMap<String, publication::TaskMigration>,
    ) -> Result<StateProposal> {
        Ok(StateProposal {
            life: self.life,
            transition: self.capture.prepare(source, game, tasks)?,
        })
    }
}
impl Drop for Manager {
    fn drop(&mut self) {
        if let Ok(registry) = self.registry.lock() {
            for world in registry.worlds.iter().filter_map(Weak::upgrade) {
                world.alive.store(false, Ordering::Release);
            }
        }
    }
}

#[cfg(test)]
mod projection_tests {
    use super::*;
    #[test]
    fn capture_rechecks_the_original_full_pin_before_device_admission() {
        // The standalone example requests more cells than this experiment
        // profile. Retain an external fixture with the admitted cell limit.
        let root = std::path::PathBuf::from(std::env::var_os("FLUXR_GAME_TEST_ROOT").unwrap())
            .join(format!("capture-pin-{}", std::process::id()));
        std::fs::create_dir_all(root.join("assets")).unwrap();
        std::fs::write(
            root.join("game.fluxr"),
            include_bytes!("../examples/minimal/game.fluxr"),
        )
        .unwrap();
        std::fs::write(
            root.join("assets/catalog.json"),
            include_bytes!("../examples/minimal/assets/catalog.json"),
        )
        .unwrap();
        let mut manifest: serde_json::Value =
            serde_json::from_slice(include_bytes!("../examples/minimal/game.json")).unwrap();
        manifest["frame_cells"] = 8192.into();
        std::fs::write(
            root.join("game.json"),
            serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();
        let m = Manager::new(
            BTreeMap::from([("owner".into(), b"production-owner-key".to_vec())]),
            Budget::default(),
        )
        .unwrap();
        let a = m.authenticate("owner", b"production-owner-key").unwrap();
        let w = m.create(&a, &root.join("game.json"), 17).unwrap();
        let old = m.inspect(&a, &w).unwrap().world;
        m.pause(&a, &w, false).unwrap();
        m.step(&a, &w, &[Default::default()]).unwrap();
        m.select_interactive(&a, &w).unwrap();
        let current = m.inspect(&a, &w).unwrap().world;
        let mut effects = Effects::headless();
        // No capture/render/image operation runs: stale admission must precede
        // the headless renderer's unsupported-device check.
        assert_eq!(
            m.capture_target(&a, &w, &old, &mut effects, 1, 1)
                .err()
                .unwrap()
                .code,
            "state_conflict"
        );
        assert_eq!(m.inspect(&a, &w).unwrap().world, current);
    }
}
