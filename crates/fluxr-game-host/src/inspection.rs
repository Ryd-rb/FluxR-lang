//! Strict owner-lane tools over the accepted experiment and simulation roots.
//! Pending work is an FLX-016 native ticket, polled one fixed tick at a time.
//! No device events, elapsed time, alternate game state or worker scheduler.
use super::*;
use crate::{replay, simulation};
use fluxr::tasks::{telemetry, tickets};
use serde::{Deserialize, Serialize};
use serde_json::{Value as Json, json};
use std::{collections::VecDeque, io::Write, path::PathBuf};
#[path = "inspection_capture.rs"]
mod capture;
pub use capture::CaptureStore;
#[path = "inspection_authoring.rs"]
pub mod authoring;

pub const PROTOCOL: &str = "fluxr-game-agent-tools-v1";
pub const MAX_BYTES: usize = 262_144;
pub const MAX_TICKS: usize = 128;
pub const MAX_RESULTS: usize = 64;
pub const MAX_ASSERTIONS: usize = 16;
const MAX_JOBS: usize = 8;
const JOB_BYTES: usize = 1024 * 1024;

fn error(code: &str, message: impl Into<String>) -> Fault {
    Fault::new(
        code,
        "agent_tools",
        message.into().chars().take(1024).collect::<String>(),
    )
}
fn normalized(e: Fault) -> Fault {
    let code = match e.code.as_str() {
        "foreign_world" | "authentication" | "expired_session" => "unauthorized",
        "expired_world" => "not_found",
        "busy" | "resource_limit" | "exhausted" => "capacity",
        "unsupported_provider" => "unsupported",
        _ => return e,
    };
    Fault {
        code: code.into(),
        ..e
    }
}

/// Encoding stops before allocating an unbounded JSON result.
pub fn bounded_json(value: &impl Serialize, limit: usize) -> Result<Vec<u8>> {
    struct Sink {
        bytes: Vec<u8>,
        limit: usize,
    }
    impl Write for Sink {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            if self.bytes.len().saturating_add(b.len()) > self.limit {
                return Err(std::io::Error::other("bounded response capacity"));
            }
            self.bytes.extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut sink = Sink {
        bytes: vec![],
        limit,
    };
    serde_json::to_writer(&mut sink, value)
        .map_err(|_| error("capacity", "encoded output bound"))?;
    Ok(sink.bytes)
}
fn json_bounded(value: &impl Serialize) -> Result<Json> {
    serde_json::from_slice(&bounded_json(value, MAX_BYTES / 2)?)
        .map_err(|_| error("invalid_argument", "encoding"))
}
fn valid_name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 96
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-.".contains(&b))
}
fn canonical(pin: &WorldPin) -> Result<()> {
    // Reuse FLX-001/016's exact decimal-counter reader; no lossy JSON numbers.
    let _: tasks::WorldPin = serde_json::from_slice(&bounded_json(pin, 65_536)?)
        .map_err(|_| error("invalid_argument", "invalid committed identity"))?;
    Ok(())
}
fn matches(pin: &WorldPin, expected: &WorldPin) -> Result<()> {
    if pin == expected {
        Ok(())
    } else {
        Err(error("stale", "committed world identity changed"))
    }
}
fn context(pin: &WorldPin, id: &str) -> Result<tasks::Context> {
    Ok(tasks::Context {
        world: serde_json::from_slice(&bounded_json(pin, 65_536)?)
            .map_err(|_| error("invalid_argument", "world context"))?,
        task: tasks::TaskPin {
            task_id: id.into(),
            task_generation: 0,
            step_sequence: 0,
        },
    })
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub protocol: String,
    pub request_id: String,
    pub operation: Operation,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Operation {
    Capabilities {},
    Spawn {
        project: String,
        seed: u64,
    },
    Fork {
        expected: WorldPin,
    },
    Pause {
        expected: WorldPin,
        paused: bool,
    },
    Input {
        expected: WorldPin,
        tick: String,
        input: InputSnapshot,
    },
    Step {
        expected: WorldPin,
        ticks: usize,
    },
    Replay {
        expected: WorldPin,
        trace: replay::Trace,
    },
    Inspect {
        expected: WorldPin,
        query: Query,
    },
    Observe {
        world: WorldPin,
    },
    Assert {
        expected: WorldPin,
        checks: Vec<Check>,
    },
    Capture {
        expected: WorldPin,
        name: String,
        width: u32,
        height: u32,
    },
    Grant {
        expected: WorldPin,
        grantee: String,
        mutation: bool,
    },
    Poll {
        ticket: u64,
    },
    Cancel {
        ticket: u64,
    },
    Release {
        ticket: u64,
    },
    Destroy {
        expected: WorldPin,
    },
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Query {
    pub kind: QueryKind,
    pub path: Vec<usize>,
    pub offset: usize,
    pub limit: usize,
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QueryKind {
    State,
    Scene,
    Entities,
    Tasks,
    Metrics,
    Logs,
    Diagnostics,
    Provenance,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Check {
    pub path: Vec<usize>,
    pub equals: Value,
}
#[derive(Serialize)]
pub struct Response {
    pub protocol: &'static str,
    pub request_id: String,
    pub outcome: &'static str,
    pub result: Option<Json>,
    pub error: Option<Fault>,
}
#[derive(Clone)]
pub struct Project {
    pub manifest: PathBuf,
    pub checkpoint_schema: Option<Schema>,
    /// Explicit inherited FLX-019 qualification gate; never inferred by tools.
    pub conformance_checkpoints: bool,
}
struct Grant {
    client: Client,
    mutation: bool,
}
struct Entry {
    world: World,
    owner: Client,
    grants: Vec<Grant>,
    input: BTreeMap<u64, InputSnapshot>,
    telemetry: telemetry::Recorder,
}
struct OwnerClock(Arc<AtomicU64>);
impl telemetry::Clock for OwnerClock {
    fn domain(&self) -> &str {
        "fluxr-agent-owner-ns-v1"
    }
    fn now_ns(&self) -> Option<u64> {
        Some(self.0.load(Ordering::Relaxed))
    }
}
#[derive(Serialize)]
struct Tick {
    world: WorldPin,
    semantic_hash: String,
    cues: crate::presentation::CueReceipt,
}
struct Job {
    client: Client,
    world_key: String,
    context: tasks::Context,
    generation: u64,
    expected: WorldPin,
    start: u64,
    inputs: Vec<InputSnapshot>,
    capture: Option<capture::Request>,
    render_sequence: Option<u64>,
    projection_pending: bool,
    capture_target: Option<macroquad::texture::RenderTarget>,
    ticks: Vec<Tick>,
    fault: Option<Fault>,
    artifact: Option<Json>,
}

/// The trusted transport retains Client capabilities and calls handle on the
/// native owner lane. IDs in JSON select only this adapter's authorized roots.
pub struct Tools<'a> {
    authoring: authoring::Retained,
    manager: &'a Manager,
    projects: BTreeMap<String, Project>,
    clients: BTreeMap<String, Client>,
    worlds: BTreeMap<String, Entry>,
    jobs: BTreeMap<u64, Job>,
    ready: VecDeque<u64>,
    tickets: tickets::Tickets,
    clock: Arc<AtomicU64>,
    captures: Option<CaptureStore>,
    rendering: bool,
    render_ready: bool,
    presentation_sequence: u64,
    sequence: u64,
}
impl<'a> Tools<'a> {
    pub fn new(
        manager: &'a Manager,
        projects: BTreeMap<String, Project>,
        captures: Option<CaptureStore>,
        rendering: bool,
    ) -> Result<Self> {
        if projects.len() > 64
            || projects.keys().any(|k| !valid_name(k))
            || (rendering && captures.is_none())
        {
            return Err(error("invalid_argument", "trusted tool configuration"));
        }
        let mut quotas = manager.budget.task_admission.clone();
        quotas.tickets = quotas.tickets.min(MAX_JOBS);
        quotas.tickets_per_world = 1; // conflicting controls serialize at admission
        Ok(Self {
            authoring: authoring::Retained::default(),
            manager,
            projects,
            clients: BTreeMap::new(),
            worlds: BTreeMap::new(),
            jobs: BTreeMap::new(),
            ready: VecDeque::new(),
            tickets: tickets::Tickets::new(quotas),
            clock: Arc::new(AtomicU64::new(0)),
            captures,
            rendering,
            render_ready: false,
            presentation_sequence: 0,
            sequence: 0,
        })
    }
    pub fn connect(&mut self, client: &Client) -> Result<String> {
        self.manager.client(client).map_err(normalized)?;
        if let Some((id, _)) = self
            .clients
            .iter()
            .find(|(_, c)| Arc::ptr_eq(&c.0, &client.0))
        {
            return Ok(id.clone());
        }
        if self.clients.len() >= 16 {
            return Err(error("capacity", "connected client bound"));
        }
        self.sequence = self
            .sequence
            .checked_add(1)
            .ok_or_else(|| error("capacity", "client IDs"))?;
        let id = format!("client_{}", self.sequence);
        self.clients.insert(id.clone(), client.clone());
        Ok(id)
    }
    pub fn capabilities(&self) -> Json {
        json!({"protocol":PROTOCOL,"schema":serde_json::from_str::<Json>(include_str!("../../../schemas/game-agent-tools-v1.json")).expect("tool schema"),
            "limits":{"request_bytes":MAX_BYTES,"response_bytes":MAX_BYTES,"ticks":MAX_TICKS,"results":MAX_RESULTS,"assertions":MAX_ASSERTIONS,"tickets":MAX_JOBS,"input_ticks":MAX_TICKS,"captures":4,"capture_bytes":capture::MAX_STORAGE},
            "clock":"fixed 60 Hz recorded input only; explicit resume permits tool steps and does not sample devices",
            "capture_available":self.rendering && self.render_ready,"capture_dimensions":"bounded offscreen OpenGL target; maximum 1920x1080; native ticket byte quotas apply",
            "capture_reservation":{"fixed_bytes":JOB_BYTES,"bytes_per_pixel":20},
            "isolation":"authenticated same-process logical worlds; cooperative owner lane",
            "fork":"inherits FLX-019 provider qualification; unsupported providers remain unsupported",
            "legacy_app_frame":"unchanged next-frame adapter; not deterministic tools",
            "projects":self.projects.keys().collect::<Vec<_>>()})
    }
    fn time(&self, now: u64) -> u64 {
        self.clock.fetch_max(now, Ordering::Relaxed).max(now)
    }
    /// Trusted native owner acknowledgement, after its first completed real
    /// presentation boundary. This is deliberately unavailable on the wire.
    /// A newly created window's unpresented framebuffer is not a capture source.
    pub fn acknowledge_render_boundary(&mut self) -> Result<()> {
        if !self.rendering {
            return Err(error("unsupported", "headless renderer"));
        }
        self.presentation_sequence = self
            .presentation_sequence
            .checked_add(1)
            .ok_or_else(|| error("capacity", "presentation sequence exhausted"))?;
        self.render_ready = true;
        Ok(())
    }
    /// Transfer lifecycle ownership of an existing accepted experiment to this
    /// tools adapter. The caller must hold its actual authenticated owner cap.
    pub fn adopt(&mut self, client: &Client, world: World) -> Result<Json> {
        self.manager.authorize(client, &world).map_err(normalized)?;
        if self.worlds.len() >= 64 {
            return Err(error("capacity", "world adapter bound"));
        }
        let pin = self
            .manager
            .inspect(client, &world)
            .map_err(normalized)?
            .world;
        if self.worlds.contains_key(&Self::key(&pin)) {
            return Err(error("invalid_argument", "world already adopted"));
        }
        self.insert(client.clone(), world)
    }
    fn key(pin: &WorldPin) -> String {
        format!("{}/{}", pin.session_id, pin.world_id)
    }
    fn entry(&self, client: &Client, pin: &WorldPin, mutation: bool) -> Result<&Entry> {
        canonical(pin)?;
        self.manager.client(client).map_err(normalized)?;
        let entry = self
            .worlds
            .get(&Self::key(pin))
            .ok_or_else(|| error("not_found", "unknown tool world"))?;
        let owner = Arc::ptr_eq(&entry.owner.0, &client.0);
        if !owner
            && !entry
                .grants
                .iter()
                .any(|g| Arc::ptr_eq(&g.client.0, &client.0) && (!mutation || g.mutation))
        {
            return Err(error(
                "unauthorized",
                "private experiment requires an owner grant",
            ));
        }
        self.manager
            .authorize(&entry.owner, &entry.world)
            .map_err(normalized)?;
        Ok(entry)
    }
    fn idle(&self, key: &str) -> Result<()> {
        if self
            .ready
            .iter()
            .any(|id| self.jobs.get(id).is_some_and(|j| j.world_key == key))
        {
            Err(error(
                "capacity",
                "world has a pending simulation/capture control",
            ))
        } else {
            Ok(())
        }
    }
    fn insert(&mut self, owner: Client, world: World) -> Result<Json> {
        let observation = self.manager.inspect(&owner, &world).map_err(normalized)?;
        let pin = observation.world;
        let telemetry = telemetry::Recorder::new(
            Box::new(OwnerClock(self.clock.clone())),
            crate::native_identity(),
            64,
            1,
        )
        .map_err(|e| error("capacity", e))?;
        self.worlds.insert(
            Self::key(&pin),
            Entry {
                world,
                owner,
                grants: vec![],
                input: BTreeMap::new(),
                telemetry,
            },
        );
        Ok(json!({"world":pin,"paused":true}))
    }
    /// Strict decoding directly into typed variants rejects duplicate/unknown
    /// fields as well as overlong lines before authorization or side effects.
    pub fn handle(&mut self, client: &Client, bytes: &[u8], now: u64) -> Response {
        self.time(now);
        let parsed = if bytes.len() > MAX_BYTES {
            Err(error("capacity", "request byte bound"))
        } else {
            serde_json::from_slice::<Request>(bytes)
                .map_err(|e| error("invalid_argument", e.to_string()))
        };
        let mut id = String::new();
        let result = parsed.and_then(|request| {
            if request.protocol != PROTOCOL || !valid_name(&request.request_id) {
                return Err(error("invalid_argument", "protocol or request_id"));
            }
            id = request.request_id.clone();
            // A request ID is a correlation ID, never a retry token. Mutating
            // retries require the full old pin and therefore conflict.
            self.execute(client, request.operation, now)
        });
        match result {
            Ok(result) => Response {
                protocol: PROTOCOL,
                request_id: id,
                outcome: "ok",
                result: Some(result),
                error: None,
            },
            Err(e) => Response {
                protocol: PROTOCOL,
                request_id: id,
                outcome: "error",
                result: None,
                error: Some(normalized(e)),
            },
        }
    }
    pub fn execute(&mut self, client: &Client, operation: Operation, now: u64) -> Result<Json> {
        (|| {
            self.manager.client(client)?;
            // Compact typed callers' spare capacities and enforce the same byte
            // bound as JSON ingress before reserving any world resources.
            let operation: Operation =
                serde_json::from_slice(&bounded_json(&operation, MAX_BYTES)?)
                    .map_err(|e| error("invalid_argument", e.to_string()))?;
            let pin = match &operation {
                Operation::Fork { expected }
                | Operation::Pause { expected, .. }
                | Operation::Input { expected, .. }
                | Operation::Step { expected, .. }
                | Operation::Replay { expected, .. }
                | Operation::Inspect { expected, .. }
                | Operation::Assert { expected, .. }
                | Operation::Capture { expected, .. }
                | Operation::Grant { expected, .. } => Some(expected),
                // Recovery and physical cleanup use bounded retained identities
                // and remain available after observation output exhaustion.
                _ => None,
            };
            // Reserve a complete bounded reply before any control can commit.
            // Read floods consume the same FLX-020 lifetime output budget.
            let output = pin
                .map(|pin| {
                    let entry = self.entry(client, pin, false)?;
                    Output::reserve(
                        &entry.world,
                        MAX_BYTES as u64,
                        self.manager.budget.output_bytes,
                    )
                })
                .transpose()?;
            let result = self.execute_inner(client, operation, now)?;
            if let Some(output) = output {
                output.finish(bounded_json(&result, MAX_BYTES)?.len() as u64)?;
            }
            Ok(result)
        })()
        .map_err(normalized)
    }
    fn execute_inner(&mut self, client: &Client, operation: Operation, now: u64) -> Result<Json> {
        let now = self.time(now);
        self.manager.client(client).map_err(normalized)?;
        match operation {
            Operation::Capabilities {} => Ok(self.capabilities()),
            Operation::Spawn { project, seed } => {
                if seed == 0 {
                    return Err(error("invalid_argument", "seed must be nonzero"));
                }
                if self.worlds.len() >= 64 {
                    return Err(error("capacity", "world adapter bound"));
                }
                let p = self
                    .projects
                    .get(&project)
                    .ok_or_else(|| error("not_found", "project not allowlisted"))?;
                let world = self
                    .manager
                    .create(client, &p.manifest, seed)
                    .map_err(normalized)?;
                if let Some(schema) = &p.checkpoint_schema {
                    if let Err(e) = self.manager.configure_checkpoints(
                        client,
                        &world,
                        schema.clone(),
                        BTreeMap::new(),
                        p.conformance_checkpoints,
                    ) {
                        let _ = self.manager.destroy(client, &world);
                        return Err(normalized(e));
                    }
                }
                self.insert(client.clone(), world)
            }
            Operation::Fork { expected } => {
                let e = self.entry(client, &expected, true)?;
                if !Arc::ptr_eq(&client.0, &e.owner.0) {
                    return Err(error("unauthorized", "only owner forks world"));
                }
                self.idle(&Self::key(&expected))?;
                let owned = try_lock(&e.world.0.owned)?;
                matches(owned.coordinator.game.world.pin(), &expected)?;
                drop(owned);
                // Owner lane: checkpoint and fork cannot interleave with another
                // tool request. Manager retains the qualified native providers.
                let checkpoint = self
                    .manager
                    .checkpoint(&e.owner, &e.world)
                    .map_err(normalized)?;
                let world = self
                    .manager
                    .fork(&e.owner, &checkpoint)
                    .map_err(normalized)?;
                self.insert(e.owner.clone(), world)
            }
            Operation::Pause { expected, paused } => {
                let e = self.entry(client, &expected, true)?;
                self.idle(&Self::key(&expected))?;
                let mut owned = try_lock(&e.world.0.owned)?;
                matches(owned.coordinator.game.world.pin(), &expected)?;
                // Pause is an acknowledged committed boundary, including a
                // freshness revision so a delayed pre-pause command cannot win.
                bump(&mut owned.coordinator)?;
                e.world.0.paused.store(paused, Ordering::Release);
                self.manager.update(&e.world, &owned.coordinator)?;
                Ok(json!({"world":owned.coordinator.game.world.pin(),"paused":paused}))
            }
            Operation::Input {
                expected,
                tick,
                input,
            } => {
                let e = self.entry(client, &expected, true)?;
                self.idle(&Self::key(&expected))?;
                let mut owned = try_lock(&e.world.0.owned)?;
                matches(owned.coordinator.game.world.pin(), &expected)?;
                let n = tick
                    .parse::<u64>()
                    .ok()
                    .filter(|n| n.to_string() == tick)
                    .ok_or_else(|| error("invalid_argument", "canonical input tick"))?;
                if n <= owned.coordinator.game.world.tick
                    || n > owned
                        .coordinator
                        .game
                        .world
                        .tick
                        .saturating_add(MAX_TICKS as u64)
                {
                    return Err(error(
                        "invalid_argument",
                        "input must target one of the next 128 ticks",
                    ));
                }
                if e.input.len() >= MAX_TICKS || e.input.contains_key(&n) {
                    return Err(error(
                        "capacity",
                        "input queue full or tick already assigned",
                    ));
                }
                validate_input_shape(&input)?;
                bump(&mut owned.coordinator)?;
                let pin = owned.coordinator.game.world.pin().clone();
                self.manager.update(&e.world, &owned.coordinator)?;
                drop(owned);
                self.worlds
                    .get_mut(&Self::key(&expected))
                    .unwrap()
                    .input
                    .insert(n, input);
                Ok(json!({"world":pin,"acknowledged_input_tick":tick}))
            }
            Operation::Step { expected, ticks } => {
                if ticks == 0 || ticks > MAX_TICKS {
                    return Err(error("invalid_argument", "ticks must be 1..128"));
                }
                let e = self.entry(client, &expected, true)?;
                let owned = try_lock(&e.world.0.owned)?;
                matches(owned.coordinator.game.world.pin(), &expected)?;
                let world = &owned.coordinator.game.world;
                if world.tick.checked_add(ticks as u64).is_none() {
                    return Err(error("capacity", "tick overflow"));
                }
                let mut previous = world.input.clone();
                let inputs = (1..=ticks)
                    .map(|offset| {
                        let input = e
                            .input
                            .get(&(world.tick + offset as u64))
                            .cloned()
                            .unwrap_or_else(|| previous.held_only());
                        previous = input.clone();
                        input
                    })
                    .collect();
                drop(owned);
                self.submit(client, expected, inputs, None, now)
            }
            Operation::Replay { expected, trace } => {
                if trace.inputs.is_empty() || trace.inputs.len() > MAX_TICKS {
                    return Err(error("invalid_argument", "trace ticks must be 1..128"));
                }
                let e = self.entry(client, &expected, true)?;
                let owned = try_lock(&e.world.0.owned)?;
                matches(owned.coordinator.game.world.pin(), &expected)?;
                if owned.coordinator.game.world.tick != 0 || !e.input.is_empty() {
                    return Err(error(
                        "invalid_argument",
                        "replay requires initial world and empty input queue",
                    ));
                }
                let provenance =
                    replay::Provenance::for_game(&owned.coordinator.game, Configuration::default());
                trace
                    .validate(&provenance)
                    .map_err(|e| error("invalid_argument", e.message))?;
                drop(owned);
                self.submit(client, expected, trace.inputs, None, now)
            }
            Operation::Inspect { expected, query } => self.query(client, &expected, query),
            Operation::Observe { world } => {
                let e = self.entry(client, &world, false)?;
                let owned = try_lock(&e.world.0.owned)?;
                Ok(
                    json!({"world":owned.coordinator.game.world.pin(),"paused":e.world.0.paused.load(Ordering::Acquire)}),
                )
            }
            Operation::Assert { expected, checks } => {
                if checks.is_empty()
                    || checks.len() > MAX_ASSERTIONS
                    || checks.iter().any(|c| c.path.len() > 24)
                {
                    return Err(error("invalid_argument", "assertion count/path bound"));
                }
                let e = self.entry(client, &expected, false)?;
                let owned = try_lock(&e.world.0.owned)?;
                matches(owned.coordinator.game.world.pin(), &expected)?;
                let state = owned.coordinator.game.world.state();
                let outcomes: Vec<_> = checks
                    .iter()
                    .map(|c| select(state, &c.path).map(|value| value == &c.equals))
                    .collect::<Result<_>>()?;
                Ok(json!({"world":expected,"passed":outcomes.iter().all(|v| *v),"checks":outcomes}))
            }
            Operation::Capture {
                expected,
                name,
                width,
                height,
            } => {
                let e = self.entry(client, &expected, true)?;
                let owned = try_lock(&e.world.0.owned)?;
                matches(owned.coordinator.game.world.pin(), &expected)?;
                drop(owned);
                // Request admission is independent of image contents.
                let request = capture::Request::validate(name, width, height)?;
                if !self.rendering {
                    return Err(error(
                        "unsupported",
                        "screenshot unavailable on headless-only instance",
                    ));
                }
                self.captures.as_ref().unwrap().admit(&request)?;
                if !self.render_ready {
                    return Err(error(
                        "unsupported",
                        "native owner has not acknowledged its first presentation boundary",
                    ));
                }
                self.submit(client, expected, vec![], Some(request), now)
            }
            Operation::Grant {
                expected,
                grantee,
                mutation,
            } => {
                let target = self
                    .clients
                    .get(&grantee)
                    .cloned()
                    .ok_or_else(|| error("not_found", "unknown connected grantee"))?;
                self.manager.client(&target).map_err(normalized)?;
                let e = self.entry(client, &expected, true)?;
                if !Arc::ptr_eq(&client.0, &e.owner.0) {
                    return Err(error("unauthorized", "only owner issues grants"));
                }
                let owned = try_lock(&e.world.0.owned)?;
                matches(owned.coordinator.game.world.pin(), &expected)?;
                drop(owned);
                let e = self.worlds.get_mut(&Self::key(&expected)).unwrap();
                e.grants.retain(|g| !Arc::ptr_eq(&g.client.0, &target.0));
                if e.grants.len() >= 16 {
                    return Err(error("capacity", "grant bound"));
                }
                e.grants.push(Grant {
                    client: target,
                    mutation,
                });
                Ok(json!({"world":expected,"grantee":grantee,"mutation":mutation}))
            }
            Operation::Poll { ticket } => self.poll(client, ticket, now),
            Operation::Cancel { ticket } => {
                self.job_owner(client, ticket)?;
                self.tickets
                    .cancel(client.principal(), ticket)
                    .map_err(|e| error(e, "ticket cancellation"))?;
                // Every quantum is synchronous on the owner lane. Between polls
                // no invocation is in flight, so physical stop is known now.
                self.tickets
                    .stopped(client.principal(), ticket)
                    .map_err(|e| error(e, "ticket stopped"))?;
                self.ready.retain(|id| *id != ticket);
                self.poll(client, ticket, now)
            }
            Operation::Release { ticket } => {
                self.job_owner(client, ticket)?;
                if self.jobs[&ticket].capture.is_some()
                    && self.jobs[&ticket]
                        .render_sequence
                        .is_some_and(|sequence| self.presentation_sequence <= sequence)
                {
                    return Err(error(
                        "capacity",
                        "capture device retirement awaits the native frame boundary",
                    ));
                }
                self.tickets
                    .release(client.principal(), ticket)
                    .map_err(|e| error(e, "ticket release"))?;
                let job = self.jobs.remove(&ticket).unwrap();
                Ok(json!({"released":ticket,"world":job.expected}))
            }
            Operation::Destroy { expected } => {
                let e = self.entry(client, &expected, true)?;
                if !Arc::ptr_eq(&client.0, &e.owner.0) {
                    return Err(error("unauthorized", "only owner destroys world"));
                }
                self.idle(&Self::key(&expected))?;
                let owned = try_lock(&e.world.0.owned)?;
                matches(owned.coordinator.game.world.pin(), &expected)?;
                drop(owned);
                self.manager.destroy(client, &e.world).map_err(normalized)?;
                self.worlds.remove(&Self::key(&expected));
                Ok(json!({"world":expected,"destroyed":true}))
            }
        }
    }

    fn submit(
        &mut self,
        client: &Client,
        expected: WorldPin,
        inputs: Vec<InputSnapshot>,
        capture: Option<capture::Request>,
        now: u64,
    ) -> Result<Json> {
        let e = self.entry(client, &expected, true)?;
        self.idle(&Self::key(&expected))?;
        if self.jobs.len() >= MAX_JOBS {
            return Err(error(
                "capacity",
                "retained ticket bound; release terminal tickets",
            ));
        }
        let owned = try_lock(&e.world.0.owned)?;
        matches(owned.coordinator.game.world.pin(), &expected)?;
        let world = &owned.coordinator.game.world;
        let mut held = world.input.held;
        let mut cursor = world.event_cursor;
        if inputs.len() as u64 * owned.coordinator.game.limits.instructions
            > simulation::MAX_REQUEST_WORK
            || inputs.len() as u64 * owned.coordinator.game.limits.cells as u64
                > simulation::MAX_REQUEST_WORK
        {
            return Err(error("capacity", "aggregate simulation work bound"));
        }
        for input in &inputs {
            cursor = input
                .validate(held, cursor)
                .map_err(|e| error("invalid_argument", e.message))?;
            held = input.held;
        }
        let start = world.tick;
        let pin_bytes = bounded_json(&expected, 65_536)?.len();
        if (pin_bytes + 256)
            .saturating_mul(inputs.len() + 2)
            .saturating_add(4096)
            > MAX_BYTES / 2
        {
            return Err(error("capacity", "retained tick identity output bound"));
        }
        if start.checked_add(inputs.len() as u64).is_none() {
            return Err(error("capacity", "tick overflow"));
        }
        let context = context(&expected, "agent_tool")?;
        drop(owned);
        let deadline = now
            .checked_add(60_000_000_000)
            .ok_or_else(|| error("invalid_argument", "deadline overflow"))?;
        // Includes retained GPU color/depth, CPU readback and encoder workspace.
        // Terminal tickets conservatively retain this charge until release.
        let reservation = capture.as_ref().map_or(JOB_BYTES, |r| {
            JOB_BYTES + r.width as usize * r.height as usize * 20
        });
        let ticket = self
            .tickets
            .start(
                client.principal(),
                context.clone(),
                now,
                deadline,
                reservation,
                tickets::Cancellation::Cooperative,
                if capture.is_some() {
                    tickets::Effect::NonIdempotent
                } else {
                    tickets::Effect::Idempotent
                },
            )
            .map_err(|e| error(e, "native ticket admission"))?;
        let id = ticket.id;
        self.jobs.insert(
            id,
            Job {
                client: client.clone(),
                world_key: Self::key(&expected),
                context,
                generation: ticket.generation,
                expected: expected.clone(),
                start,
                inputs,
                capture,
                render_sequence: None,
                projection_pending: false,
                capture_target: None,
                ticks: vec![],
                fault: None,
                artifact: None,
            },
        );
        self.ready.push_back(id);
        Ok(json!({"ticket":id,"world":expected,"status":"pending","completed_ticks":0}))
    }
    fn job_owner(&self, client: &Client, id: u64) -> Result<()> {
        let j = self
            .jobs
            .get(&id)
            .ok_or_else(|| error("not_found", "unknown ticket"))?;
        if !Arc::ptr_eq(&client.0, &j.client.0) {
            return Err(error("unauthorized", "private ticket"));
        }
        Ok(())
    }
    fn poll(&mut self, client: &Client, id: u64, now: u64) -> Result<Json> {
        self.job_owner(client, id)?;
        let t = self
            .tickets
            .poll(client.principal(), id, now)
            .map_err(|e| error(e, "ticket poll"))?;
        let j = &self.jobs[&id];
        json_bounded(
            &json!({"ticket":id,"status":format!("{:?}",t.state).to_lowercase(),"requested_ticks":j.inputs.len(),
            "completed_ticks":j.ticks.len(),"start_tick_exclusive":j.start.to_string(),"last_committed_tick":j.expected.tick,
            "world":j.expected,"ticks":j.ticks,"fault":j.fault,"artifact":j.artifact,
            "awaiting_asset_projection":t.state == tickets::State::Pending && j.projection_pending,
            "awaiting_presentation_boundary":t.state == tickets::State::Pending && j.render_sequence.is_some() && j.artifact.is_none() && j.fault.is_none(),
            "gpu_retirement_pending":j.capture.is_some() && j.render_sequence.is_some_and(|sequence| self.presentation_sequence <= sequence)}),
        )
    }
    /// Trusted owner pump: one bounded native quantum, then return to ingress.
    /// Fair ticket rotation lets a second world advance before a long replay ends.
    /// `now` belongs to one monotonic nanosecond clock (tests inject it directly).
    pub fn advance(&mut self, now: u64, effects: Option<&mut Effects>) -> bool {
        let now = self.time(now);
        let Some(id) = self.ready.pop_front() else {
            return false;
        };
        let mut j = self.jobs.remove(&id).expect("ready ticket");
        let ticket = self.tickets.poll(j.client.principal(), id, now);
        let pending = ticket
            .as_ref()
            .is_ok_and(|t| t.state == tickets::State::Pending);
        if !pending {
            let _ = self.tickets.stopped(j.client.principal(), id);
            self.jobs.insert(id, j);
            return true;
        }
        let outcome = self.quantum(&mut j, effects);
        if let Err(mut fault) = outcome {
            fault.committed = !j.ticks.is_empty();
            fault.committed_tick = j.expected.tick.parse().unwrap_or(j.start);
            j.fault = Some(normalized(fault));
        }
        let finished = j.fault.is_some()
            || j.artifact.is_some()
            || (j.capture.is_none() && j.ticks.len() == j.inputs.len());
        if finished {
            if j.render_sequence
                .is_none_or(|sequence| self.presentation_sequence > sequence)
            {
                j.capture_target = None;
            }
            let _ = self.tickets.complete(
                j.client.principal(),
                id,
                j.generation,
                &j.context,
                j.fault.is_none(),
            );
        } else {
            self.ready.push_back(id);
        }
        self.jobs.insert(id, j);
        true
    }
    fn quantum(&mut self, j: &mut Job, effects: Option<&mut Effects>) -> Result<()> {
        let e = self.entry(&j.client, &j.expected, true)?;
        let (world, owner) = (e.world.clone(), e.owner.clone());
        let mut owned = try_lock(&world.0.owned)?;
        matches(owned.coordinator.game.world.pin(), &j.expected)?;
        if let Some(request) = &j.capture {
            if j.render_sequence
                .is_some_and(|sequence| self.presentation_sequence <= sequence)
            {
                return Ok(()); // no GPU work until the actual owner frame settles
            }
            let effects = effects
                .filter(|e| e.is_rendered())
                .ok_or_else(|| error("unsupported", "render owner/context unavailable"))?;
            let draws = lock(&world.0.draws)?.clone();
            if draws.is_empty() {
                return Err(error(
                    "unsupported",
                    "no committed render intents; step the world before capture",
                ));
            }
            if j.render_sequence.is_none() {
                // The Manager's composed projection hook acquires the world
                // guard itself. Never recursively lock it during admission.
                drop(owned);
                self.captures.as_ref().unwrap().admit(request)?;
                self.manager.select_interactive(&owner, &world)?;
                // Device projection is cooperatively admitted by the same
                // owner. A pending projection consumes this ticket's bounded
                // quantum, then yields to other worlds and ingress. Its native
                // 60-second ticket deadline/cancellation still applies.
                let target = match self.manager.capture_target(
                    &owner,
                    &world,
                    &j.expected,
                    effects,
                    request.width,
                    request.height,
                ) {
                    Ok(target) => target,
                    Err(fault) if fault.code == "not_ready" => {
                        j.projection_pending = true;
                        return Ok(());
                    }
                    Err(fault) => return Err(fault),
                };
                j.projection_pending = false;
                j.capture_target = Some(target);
                // No readback/retirement boundary exists until a real target
                // was rendered. Saved presentation remains draw-only.
                j.render_sequence = Some(self.presentation_sequence);
                return Ok(());
            }
            // Hold the exact generation guard across readback. The target was
            // rendered before the acknowledged frame; do not re-present here.
            let target = j
                .capture_target
                .as_ref()
                .ok_or_else(|| error("unsupported", "capture target unavailable"))?;
            let artifact =
                self.captures
                    .as_mut()
                    .unwrap()
                    .capture(request, &j.expected, |_, _| {
                        effects.read_capture_target(target)
                    })?;
            j.artifact = Some(artifact);
            return Ok(());
        }
        let _running = self
            .manager
            .quantum(&world, self.manager.budget.checked_quantum.instructions)?;
        let output = Output::reserve(&world, JOB_BYTES as u64, self.manager.budget.output_bytes)?;
        let input = &j.inputs[j.ticks.len()];
        let receipt = owned
            .coordinator
            .simulate(Configuration::default(), |sim| {
                sim.step(std::slice::from_ref(input), &mut Effects::headless())
            })?;
        self.manager.update(&world, &owned.coordinator)?;
        j.expected = owned.coordinator.game.world.pin().clone();
        if let Some(tick) = receipt.ticks.last() {
            *lock(&world.0.draws)? = tick.draws.clone();
            j.ticks.push(Tick {
                world: tick.world.clone(),
                semantic_hash: tick.semantic_hash.clone(),
                cues: tick.cues.clone(),
            });
        }
        let result = bounded_json(&receipt, JOB_BYTES);
        output.finish(result.as_ref().map_or(JOB_BYTES, |v| v.len()) as u64)?;
        drop(owned);
        let e = self.worlds.get_mut(&j.world_key).unwrap();
        let committed = j.expected.tick.parse::<u64>().unwrap();
        e.input.retain(|tick, _| *tick > committed);
        let identity = telemetry::Identity {
            module: None,
            source_sha256: None,
            export: "agent_fixed_step".into(),
            interface_sha256: None,
            context: Some(context(&j.expected, "agent_tool")?),
        }
        .bounded()
        .map_err(|e| error("capacity", e))?;
        e.telemetry.record(
            identity,
            telemetry::Phase::StepExecution,
            telemetry::Measurement::Measured(self.clock.load(Ordering::Relaxed)),
            telemetry::Measurement::Unavailable(telemetry::Unavailable::Absent),
            if receipt.fault.is_some() {
                telemetry::Outcome::Failure
            } else {
                telemetry::Outcome::Success
            },
            None,
            None,
        );
        if let Some(fault) = receipt.fault {
            return Err(fault);
        }
        Ok(())
    }
    fn query(&self, client: &Client, expected: &WorldPin, q: Query) -> Result<Json> {
        if q.limit == 0
            || q.limit > MAX_RESULTS
            || q.path.len() > 24
            || q.offset > 65_536
            || (!matches!(q.kind, QueryKind::State) && !q.path.is_empty())
        {
            return Err(error("invalid_argument", "query pagination/path bound"));
        }
        let e = self.entry(client, expected, false)?;
        let owned = try_lock(&e.world.0.owned)?;
        let world = &owned.coordinator.game.world;
        matches(world.pin(), expected)?;
        let values = match q.kind {
            QueryKind::State => {
                let node = select(world.state(), &q.path)?;
                let children: &[Value] = match node {
                    Value::Record(v) => v,
                    Value::List(v) => v,
                    _ => std::slice::from_ref(node),
                };
                return page(expected, children, q.offset, q.limit);
            }
            QueryKind::Scene => {
                return page(expected, &*lock(&e.world.0.draws)?, q.offset, q.limit);
            }
            QueryKind::Entities => world.physics.entities(),
            QueryKind::Tasks => owned
                .coordinator
                .generation()
                .tasks
                .values()
                .map(|t| json!(&t.pin))
                .collect(),
            QueryKind::Metrics => vec![
                json!({"world":expected,"charged_instructions":e.world.0.work.load(Ordering::Relaxed),"rejected":e.world.0.rejected.load(Ordering::Relaxed),"reserved_bytes":e.world.0.reserved,"output_bytes":e.world.0.output.load(Ordering::Relaxed),"telemetry":e.telemetry.summary()}),
            ],
            QueryKind::Diagnostics => self.jobs.values()
                .filter(|j| j.world_key == Self::key(expected))
                .filter_map(|j| j.fault.as_ref().map(|fault| json!({"world":j.expected,"fault":fault,"completed_ticks":j.ticks.len()})))
                .collect(),
            QueryKind::Logs => {
                let p = e.telemetry.recent(q.offset as u64, q.limit);
                return json_bounded(&json!({"world":expected,"telemetry":p}));
            }
            QueryKind::Provenance => vec![json!(replay::Provenance::for_game(
                &owned.coordinator.game,
                Configuration::default()
            ))],
        };
        page(expected, &values, q.offset, q.limit)
    }
    /// A disconnected transport physically stops its quanta; terminal progress
    /// remains queryable if the same opaque Client reconnects. No lost commit.
    pub fn disconnect(&mut self, client: &Client, now: u64) {
        let ids: Vec<_> = self
            .jobs
            .iter()
            .filter(|(_, j)| Arc::ptr_eq(&j.client.0, &client.0))
            .map(|(id, _)| *id)
            .collect();
        for id in ids {
            let _ = self.execute(client, Operation::Cancel { ticket: id }, now);
        }
    }
}
impl Drop for Tools<'_> {
    fn drop(&mut self) {
        for e in self.worlds.values() {
            let _ = self.manager.destroy(&e.owner, &e.world);
        }
    }
}
fn bump(c: &mut Coordinator) -> Result<()> {
    c.control_boundary()
}
fn validate_input_shape(input: &InputSnapshot) -> Result<()> {
    let mut shape = input.clone();
    shape.pressed = 0;
    shape.released = 0;
    shape
        .validate(shape.held, 0)
        .map(|_| ())
        .map_err(|e| error("invalid_argument", e.message))
}
fn select<'a>(mut value: &'a Value, path: &[usize]) -> Result<&'a Value> {
    for index in path {
        value = match value {
            Value::Record(v) => v.get(*index),
            Value::List(v) => v.get(*index),
            Value::Variant(_, Some(v)) if *index == 0 => Some(v.as_ref()),
            _ => None,
        }
        .ok_or_else(|| error("not_found", "state component path"))?;
    }
    Ok(value)
}
fn page<T: Serialize>(pin: &WorldPin, values: &[T], offset: usize, limit: usize) -> Result<Json> {
    if offset > values.len() {
        return Err(error(
            "invalid_argument",
            "cursor exceeds snapshot result count",
        ));
    }
    let mut end = offset;
    let mut items = vec![];
    let mut bytes = 0;
    for value in values.iter().skip(offset).take(limit) {
        let Ok(item) = bounded_json(value, MAX_BYTES / 4) else {
            break;
        };
        if bytes + item.len() > MAX_BYTES / 4 {
            break;
        }
        bytes += item.len();
        items.push(serde_json::from_slice::<Json>(&item).expect("serialized JSON"));
        end += 1;
    }
    if end == offset && offset < values.len() {
        return Err(error(
            "capacity",
            "one component exceeds result byte bound; query a child path",
        ));
    }
    Ok(
        json!({"world":pin,"items":items,"total":values.len(),"next_offset":end,"truncated":end < values.len()}),
    )
}
