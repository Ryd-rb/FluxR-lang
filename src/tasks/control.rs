//! Nonblocking control owner. User execution and proposal checking own no lock.
use super::{
    admission::Quotas,
    step::{Command, CommandOp, State, StateSchema},
    *,
};
use crate::runtime::Runtime;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, VecDeque},
    sync::{Arc, Mutex},
};

pub const PROTOCOL: &str = "fluxr-task-control-v1";
pub type ControlResult<T> = std::result::Result<T, &'static str>;
pub mod counter {
    use serde::{Deserialize, Deserializer, Serializer};
    pub fn serialize<S: Serializer>(n: &u64, s: S) -> std::result::Result<S::Ok, S::Error> {
        s.serialize_str(&n.to_string())
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> std::result::Result<u64, D::Error> {
        let s = String::deserialize(d)?;
        if s.is_empty()
            || (s.len() > 1 && s.starts_with('0'))
            || !s.bytes().all(|b| b.is_ascii_digit())
        {
            return Err(serde::de::Error::custom(
                "canonical decimal counter required",
            ));
        }
        s.parse().map_err(serde::de::Error::custom)
    }
}
pub mod optional_counter {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    #[derive(Deserialize)]
    struct Number(#[serde(with = "super::counter")] u64);
    pub fn serialize<S: Serializer>(n: &Option<u64>, s: S) -> std::result::Result<S::Ok, S::Error> {
        n.map(|v| v.to_string()).serialize(s)
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(
        d: D,
    ) -> std::result::Result<Option<u64>, D::Error> {
        Ok(Option::<Number>::deserialize(d)?.map(|n| n.0))
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Blob {
    pub schema_id: String,
    pub bytes_hex: String,
}
impl Blob {
    pub fn from_state(s: &State) -> Self {
        Self {
            schema_id: s.schema_id.clone(),
            bytes_hex: s.bytes().iter().map(|b| format!("{b:02x}")).collect(),
        }
    }
    fn state(&self) -> ControlResult<State> {
        if self.bytes_hex.len() > step::MAX_BYTES * 2
            || self.bytes_hex.len() % 16 != 0
            || !self
                .bytes_hex
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err("invalid_state");
        }
        let bytes = (0..self.bytes_hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&self.bytes_hex[i..i + 2], 16).unwrap())
            .collect::<Vec<_>>();
        Ok(State {
            schema_id: self.schema_id.clone(),
            cells: bytes
                .chunks_exact(8)
                .map(|b| i64::from_le_bytes(b.try_into().unwrap()))
                .collect(),
        })
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub protocol: String,
    pub request_id: String,
    pub input: RequestContext,
    pub operation: Operation,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RequestContext {
    pub world: WorldPin,
    #[serde(deserialize_with = "required_task")]
    pub task: Option<TaskPin>,
}
fn required_task<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> std::result::Result<Option<TaskPin>, D::Error> {
    Option::<TaskPin>::deserialize(d)
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Operation {
    Submit {
        module: String,
        export: String,
        state: Blob,
        input: Vec<i64>,
    },
    Status,
    Wake {
        ticket: WakeTicket,
        payload: Vec<i64>,
    },
    Events {
        #[serde(with = "counter")]
        after: u64,
        limit: usize,
    },
    Cancel,
    Release,
}
#[derive(Clone, Debug, Serialize)]
pub struct Admission {
    pub owner: String,
    pub context: Context,
    #[serde(with = "counter")]
    pub acceptance_sequence: u64,
}
#[derive(Clone, Debug, Serialize)]
pub struct Event {
    #[serde(with = "counter")]
    pub sequence: u64,
    pub lifecycle: String,
}
#[derive(Clone, Debug, Serialize)]
pub struct Status {
    pub admission: Admission,
    pub observed: Context,
    pub task: TaskPin,
    pub lifecycle: String,
    pub execution_pending: bool,
    pub native_pending: usize,
    pub state: Blob,
    pub result: Option<Blob>,
    pub failure: Option<String>,
    pub wake: Option<WakeTicket>,
    #[serde(with = "counter")]
    pub event_cursor: u64,
}
#[derive(Clone, Debug, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Reply {
    Admitted(Admission),
    Status(Status),
    Events {
        events: Vec<Event>,
        #[serde(with = "counter")]
        oldest: u64,
        #[serde(with = "counter")]
        next: u64,
    },
    Released,
}
#[derive(Serialize)]
pub struct Response {
    pub input: Option<RequestContext>,
    pub observed: Option<RequestContext>,
    pub phase: &'static str,
    pub protocol: &'static str,
    pub request_id: String,
    pub result: Option<Reply>,
    pub error: Option<&'static str>,
}
/// One bounded latest-attempt observation for FLX-023; original checked
/// failures remain typed. It never substitutes current pins for attempted input.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AttemptOutcome {
    Committed,
    Fault,
    Cancelled,
    Stale,
}
#[derive(Clone, Debug)]
pub struct Observation {
    pub outcome: AttemptOutcome,
    pub attempt: StepAttempt,
    pub input: Context,
    pub executed: crate::runtime::ModulePin,
    pub interface_sha256: String,
    pub route: Option<crate::structured::ExecutionRoute>,
    pub failure: Option<Failure>,
}
struct Receipt {
    owner: String,
    world: String,
    raw: Vec<u8>,
    admission: Admission,
    charge: usize,
}
struct Record {
    owner: String,
    world: String,
    task: Option<Task>,
    status: Status,
    ready: bool,
    turn: u128,
    cancel: bool,
    input: Input,
    charge: usize,
    events: VecDeque<Event>,
    terminal_at: Option<u64>,
    observation: Option<Observation>,
}
#[derive(Clone)]
struct World {
    owner: String,
    pin: WorldPin,
    schema: StateSchema,
    memory: BTreeMap<String, i32>,
    busy: bool,
    charge: usize,
}
struct Inner {
    worlds: BTreeMap<String, World>,
    records: BTreeMap<String, Record>,
    receipts: BTreeMap<String, Receipt>,
    ready: VecDeque<(String, String)>,
    sequence: u64,
    turn: u128,
    now: u64,
    running: usize,
    tickets: super::tickets::Tickets,
}
#[derive(Clone)]
pub struct Control {
    runtime: Arc<Runtime>,
    quotas: Quotas,
    task_limits: TaskLimits,
    inner: Arc<Mutex<Inner>>,
}
impl Control {
    pub fn new(runtime: Arc<Runtime>, quotas: Quotas) -> ControlResult<Self> {
        Self::with_limits(runtime, quotas, TaskLimits::default())
    }
    pub fn quotas(&self) -> &Quotas {
        &self.quotas
    }
    pub fn with_limits(
        runtime: Arc<Runtime>,
        quotas: Quotas,
        task_limits: TaskLimits,
    ) -> ControlResult<Self> {
        if quotas.running > 64
            || quotas.tasks > 4096
            || quotas.request_bytes < 1024
            || quotas.running == 0
            || quotas.tasks == 0
            || quotas.events_per_task == 0
            || quotas.events_per_task > 1024
            || quotas.request_bytes > 2 * 1024 * 1024
            || quotas.request_keys > 65_536
        {
            return Err("invalid_quotas");
        }
        Ok(Self {
            runtime,
            quotas: quotas.clone(),
            task_limits,
            inner: Arc::new(Mutex::new(Inner {
                worlds: BTreeMap::new(),
                records: BTreeMap::new(),
                receipts: BTreeMap::new(),
                ready: VecDeque::new(),
                sequence: 0,
                turn: 0,
                now: 0,
                running: 0,
                tickets: super::tickets::Tickets::new(quotas),
            })),
        })
    }
    /// Trusted host bootstrap only; no client-supplied owner or schema authority.
    /// This conformance owner runs checked memory_add intents, not game services.
    pub fn register_world(
        &self,
        owner: String,
        pin: WorldPin,
        schema: StateSchema,
        memory: BTreeMap<String, i32>,
    ) -> ControlResult<()> {
        if !step::valid_id(&owner)
            || !step::valid_id(&pin.world_id)
            || memory.len() > 256
            || memory.keys().any(|k| !step::valid_id(k))
        {
            return Err("invalid_world");
        }
        schema.validate().map_err(|_| "invalid_schema")?;
        let hash = |s: &str| {
            s.len() == 64
                && s.bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        };
        if !step::valid_id(&pin.session_id)
            || pin.state_schema_id != schema.id
            || pin.abi_version != "fluxr-game-abi-v1"
            || !hash(&pin.code_revision.program_snapshot)
            || !hash(&pin.asset_revision)
            || !(1..=256).contains(&pin.code_revision.modules.len())
            || pin
                .code_revision
                .modules
                .windows(2)
                .any(|p| p[0].name >= p[1].name)
            || pin.code_revision.modules.iter().any(|m| {
                m.name.is_empty()
                    || m.name.len() > 128
                    || !m
                        .name
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"_./:-".contains(&b))
                    || !hash(&m.source_sha256)
                    || m.native_digest.as_deref().is_some_and(|s| !hash(s))
            })
        {
            return Err("invalid_world");
        }
        let charge = serde_json::to_vec(&pin).map_err(|_| "invalid_world")?.len() * 2
            + memory.len() * 128
            + 4096;
        let mut i = self.inner.lock().unwrap();
        if i.worlds.len() >= self.quotas.tasks || i.worlds.contains_key(&pin.world_id) {
            return Err("busy");
        }
        if i.worlds.values().any(|w| {
            w.pin.session_id != pin.session_id || (w.schema.id == schema.id && w.schema != schema)
        }) {
            return Err("conflict_schema");
        }
        if !self.charge_ok(&i, &owner, &pin.world_id, charge) {
            return Err("busy");
        }
        i.worlds.insert(
            pin.world_id.clone(),
            World {
                owner,
                pin,
                schema,
                memory,
                busy: false,
                charge,
            },
        );
        Ok(())
    }
    fn authorize(i: &Inner, owner: &str, world: &str) -> ControlResult<()> {
        if i.worlds.get(world).is_none_or(|w| w.owner != owner) {
            Err("unauthorized")
        } else {
            Ok(())
        }
    }
    pub fn inspect_world(
        &self,
        owner: &str,
        world: &str,
    ) -> ControlResult<(WorldPin, BTreeMap<String, i32>)> {
        let i = self.inner.lock().unwrap();
        Self::authorize(&i, owner, world)?;
        let w = &i.worlds[world];
        Ok((w.pin.clone(), w.memory.clone()))
    }
    fn record<'a>(i: &'a mut Inner, owner: &str, id: &str) -> ControlResult<&'a mut Record> {
        let r = i.records.get_mut(id).ok_or("not_found")?;
        if r.owner != owner {
            return Err("unauthorized");
        }
        Ok(r)
    }
    fn charge_ok(&self, i: &Inner, owner: &str, world: &str, extra: usize) -> bool {
        let mut total = extra as u128;
        let mut own = total;
        let mut wor = total;
        for w in i.worlds.values() {
            let n = w.charge as u128;
            total += n;
            if w.owner == owner {
                own += n;
            }
            if w.pin.world_id == world {
                wor += n;
            }
        }
        for r in i.records.values() {
            total += r.charge as u128;
            if r.owner == owner {
                own += r.charge as u128;
            }
            if r.world == world {
                wor += r.charge as u128;
            }
        }
        for r in i.receipts.values() {
            let n = r.charge as u128;
            total += n;
            if r.owner == owner {
                own += n;
            }
            if r.world == world {
                wor += n;
            }
        }
        for ticket in i.tickets.retained() {
            let n = ticket.reserved_bytes as u128;
            total += n;
            if ticket.owner == owner {
                own += n;
            }
            if ticket.context.world.world_id == world {
                wor += n;
            }
        }
        total <= self.quotas.retained_bytes as u128
            && own <= self.quotas.bytes_per_owner as u128
            && wor <= self.quotas.bytes_per_world as u128
    }
    pub fn submit(&self, owner: &str, request: &Request, raw: &[u8]) -> ControlResult<Admission> {
        if raw.len() > self.quotas.request_bytes
            || !step::valid_id(owner)
            || !step::valid_id(&request.request_id)
        {
            return Err("input_limit");
        }
        // Exact bytes are checked even for the typed embedding API.
        let decoded: Request = serde_json::from_slice(raw).map_err(|_| "invalid_request")?;
        if serde_json::to_vec(&decoded).ok() != serde_json::to_vec(request).ok()
            || request.protocol != PROTOCOL
        {
            return Err("invalid_request");
        }
        let Operation::Submit {
            module,
            export,
            state,
            input,
        } = &request.operation
        else {
            return Err("invalid_operation");
        };
        let world = &request.input.world;
        let candidate = {
            let i = self.inner.lock().unwrap();
            Self::authorize(&i, owner, &world.world_id)?;
            if let Some(r) = i.receipts.get(&request.request_id) {
                return if r.owner == owner && r.raw == raw {
                    Ok(r.admission.clone())
                } else {
                    Err("conflict_request")
                };
            }
            let w = i.worlds.get(&world.world_id).unwrap();
            if &w.pin != world || request.input.task.is_some() {
                return Err("conflict_world");
            }
            w.clone()
        };
        if export.len() > 128 || input.len() > step::MAX_BYTES / 8 {
            return Err("input_limit");
        }
        let pin = world
            .code_revision
            .modules
            .iter()
            .find(|p| &p.name == module)
            .ok_or("conflict_module")?;
        let snapshot = self
            .runtime
            .capture_pinned(pin)
            .map_err(|_| "conflict_revision")?;
        let code_bytes = snapshot
            .snapshot()
            .info()
            .map_err(|_| "invalid_task")?
            .source_bytes
            .checked_add(
                snapshot
                    .snapshot()
                    .module()
                    .encode()
                    .len()
                    .saturating_mul(16),
            )
            .ok_or("busy")?;
        let mut task = Task::new(
            snapshot,
            export.clone(),
            Context {
                world: world.clone(),
                task: TaskPin {
                    task_id: "candidate".into(),
                    task_generation: 0,
                    step_sequence: 0,
                },
            },
            candidate.schema,
            state.state()?,
            self.task_limits,
        )
        .map_err(|_| "invalid_task")?;
        let initial_state = Blob::from_state(task.state());
        // Reserve worst-case state, terminal result, status, events and one work
        // payload up front. Immutable code is bounded by the Runtime, not copied.
        let world_bytes = serde_json::to_vec(world)
            .map_err(|_| "invalid_world")?
            .len();
        let charge = 1_048_576
            + code_bytes
            + world_bytes * 8
            + self.quotas.events_per_task * 256
            + input.len() * 8;
        let receipt_charge = raw.len() + world_bytes + 4096;
        let mut i = self.inner.lock().unwrap();
        Self::authorize(&i, owner, &world.world_id)?;
        if let Some(r) = i.receipts.get(&request.request_id) {
            return if r.owner == owner && r.raw == raw {
                Ok(r.admission.clone())
            } else {
                Err("conflict_request")
            };
        }
        if i.worlds[&world.world_id].pin != *world {
            return Err("conflict_world");
        }
        if i.records.len() >= self.quotas.tasks
            || i.records.values().filter(|r| r.owner == owner).count()
                >= self.quotas.tasks_per_owner
            || i.records
                .values()
                .filter(|r| r.world == world.world_id)
                .count()
                >= self.quotas.tasks_per_world
            || i.receipts.len() >= self.quotas.request_keys
            || !self.charge_ok(&i, owner, &world.world_id, charge + receipt_charge)
        {
            return Err("busy");
        }
        let sequence = i.sequence.checked_add(1).ok_or("identity_exhausted")?;
        let next_revision = world
            .state_revision
            .checked_add(1)
            .ok_or("identity_exhausted")?;
        let mut admitted_world = world.clone();
        admitted_world.state_revision = next_revision;
        let id = format!("task_{sequence}");
        task.pin.task_id = id.clone();
        let admission = Admission {
            owner: owner.into(),
            context: Context {
                world: admitted_world,
                task: task.pin().clone(),
            },
            acceptance_sequence: sequence,
        };
        let status = Status {
            admission: admission.clone(),
            observed: admission.context.clone(),
            task: task.pin().clone(),
            lifecycle: "queued".into(),
            execution_pending: false,
            native_pending: 0,
            state: initial_state,
            result: None,
            failure: None,
            wake: None,
            event_cursor: 0,
        };
        i.records.insert(
            id,
            Record {
                owner: owner.into(),
                world: world.world_id.clone(),
                task: Some(task),
                status,
                ready: false,
                turn: 0,
                cancel: false,
                input: Input::Ready(input.clone()),
                charge,
                events: VecDeque::new(),
                terminal_at: None,
                observation: None,
            },
        );
        i.receipts.insert(
            request.request_id.clone(),
            Receipt {
                owner: owner.into(),
                world: world.world_id.clone(),
                raw: raw.to_vec(),
                admission: admission.clone(),
                charge: receipt_charge,
            },
        );
        i.sequence = sequence;
        i.worlds
            .get_mut(&world.world_id)
            .unwrap()
            .pin
            .state_revision = next_revision;
        Ok(admission)
    }
    /// Call only after delivering/flushing the immutable admission receipt.
    /// A disconnected client retries its original bytes to receive and activate it.
    pub fn acknowledge(&self, owner: &str, id: &str) -> ControlResult<()> {
        let mut i = self.inner.lock().unwrap();
        let turn = i.turn;
        let r = Self::record(&mut i, owner, id)?;
        if r.status.lifecycle == "queued" && !r.ready && !r.cancel {
            r.ready = true;
            r.turn = turn;
            let group = (r.owner.clone(), r.world.clone());
            i.turn += 1;
            if !i.ready.contains(&group) {
                i.ready.push_back(group);
            }
        }
        Ok(())
    }
    /// Authenticated host event admission. Complete generation/sequence tickets
    /// must match; stale/duplicate events do not consume the one wake slot.
    pub fn wake(&self, owner: &str, id: &str, input: Input) -> ControlResult<()> {
        let mut i = self.inner.lock().unwrap();
        let turn = i.turn;
        let r = Self::record(&mut i, owner, id)?;
        let task = r.task.as_ref().ok_or("busy")?;
        if r.ready || r.cancel || task.lifecycle() != Lifecycle::Waiting {
            return Err("stale_event");
        }
        match &input {
            Input::Event { ticket, payload }
                if task.wake() == Some(ticket) && payload.len() <= step::MAX_BYTES / 8 => {}
            _ => return Err("stale_event"),
        }
        r.input = input;
        r.ready = true;
        r.turn = turn;
        let group = (r.owner.clone(), r.world.clone());
        i.turn += 1;
        if !i.ready.contains(&group) {
            i.ready.push_back(group);
        }
        Ok(())
    }
    pub fn status(&self, owner: &str, id: &str) -> ControlResult<Status> {
        let mut i = self.inner.lock().unwrap();
        let mut status = Self::record(&mut i, owner, id)?.status.clone();
        status.observed = Context {
            world: i.worlds[&status.admission.context.world.world_id]
                .pin
                .clone(),
            task: status.task.clone(),
        };
        status.native_pending = i
            .tickets
            .retained()
            .filter(|t| {
                t.context.task.task_id == id
                    && matches!(
                        t.state,
                        super::tickets::State::Pending
                            | super::tickets::State::CancelRequested
                            | super::tickets::State::CompletionUnknown
                    )
            })
            .count();
        Ok(status)
    }
    fn event(&self, r: &mut Record, lifecycle: &str) {
        r.status.lifecycle = lifecycle.into();
        r.status.event_cursor = r.status.event_cursor.saturating_add(1);
        if r.events.len() == self.quotas.events_per_task {
            r.events.pop_front();
        }
        r.events.push_back(Event {
            sequence: r.status.event_cursor,
            lifecycle: lifecycle.into(),
        });
    }
    pub fn last_attempt(&self, owner: &str, id: &str) -> ControlResult<Option<Observation>> {
        let mut i = self.inner.lock().unwrap();
        Ok(Self::record(&mut i, owner, id)?.observation.clone())
    }
    pub fn events(&self, owner: &str, id: &str, after: u64, limit: usize) -> ControlResult<Reply> {
        if limit == 0 || limit > 64 {
            return Err("invalid_page");
        }
        let mut i = self.inner.lock().unwrap();
        let r = Self::record(&mut i, owner, id)?;
        Ok(Reply::Events {
            events: r
                .events
                .iter()
                .filter(|e| e.sequence > after)
                .take(limit)
                .cloned()
                .collect(),
            oldest: r
                .events
                .front()
                .map_or(r.status.event_cursor, |e| e.sequence),
            next: r.status.event_cursor,
        })
    }
    pub fn cancel(&self, owner: &str, id: &str, now: u64) -> ControlResult<Status> {
        let mut i = self.inner.lock().unwrap();
        i.now = i.now.max(now);
        let now = i.now;
        let record = Self::record(&mut i, owner, id)?;
        let changed = record.terminal_at.is_none() && !record.cancel;
        let world_id = record.world.clone();
        let revision = if changed {
            Some(
                i.worlds[&world_id]
                    .pin
                    .state_revision
                    .checked_add(1)
                    .ok_or("identity_exhausted")?,
            )
        } else {
            None
        };
        let r = Self::record(&mut i, owner, id)?;
        if changed {
            r.cancel = true;
            r.status.wake = None;
            r.ready = false;
            if let Some(t) = &mut r.task {
                t.cancel().map_err(|_| "generation_exhausted")?;
                r.status.task = t.pin().clone();
                r.terminal_at = Some(now);
                self.event(r, "cancelled");
            } else {
                r.status.task.task_generation = r
                    .status
                    .task
                    .task_generation
                    .checked_add(1)
                    .ok_or("generation_exhausted")?;
                self.event(r, "cancel_requested");
            }
        }
        let mut status = r.status.clone();
        if let Some(revision) = revision {
            i.worlds.get_mut(&world_id).unwrap().pin.state_revision = revision;
        }
        let tickets = i
            .tickets
            .retained()
            .filter(|t| t.context.task.task_id == id)
            .map(|t| t.id)
            .collect::<Vec<_>>();
        for ticket in tickets {
            let _ = i.tickets.cancel(owner, ticket);
        }
        status.native_pending = i
            .tickets
            .retained()
            .filter(|t| {
                t.context.task.task_id == id
                    && matches!(
                        t.state,
                        super::tickets::State::Pending
                            | super::tickets::State::CancelRequested
                            | super::tickets::State::CompletionUnknown
                    )
            })
            .count();
        status.observed = Context {
            world: i.worlds[&status.admission.context.world.world_id]
                .pin
                .clone(),
            task: status.task.clone(),
        };
        Ok(status)
    }
    pub fn release(&self, owner: &str, id: &str) -> ControlResult<()> {
        let mut i = self.inner.lock().unwrap();
        if !i.records.contains_key(id) {
            return if i
                .receipts
                .values()
                .any(|r| r.owner == owner && r.admission.context.task.task_id == id)
            {
                Ok(())
            } else {
                Err("not_found")
            };
        }
        let r = Self::record(&mut i, owner, id)?;
        if r.terminal_at.is_none() || r.status.execution_pending {
            return Err("busy");
        }
        i.records.remove(id);
        Ok(()) // Session request tombstone is deliberately retained.
    }
    pub fn expire(&self, now: u64) {
        let mut i = self.inner.lock().unwrap();
        i.now = i.now.max(now);
        let now = i.now;
        let tickets = i
            .tickets
            .retained()
            .map(|t| (t.owner.clone(), t.id))
            .collect::<Vec<_>>();
        for (owner, id) in tickets {
            let _ = i.tickets.poll(&owner, id, now);
        }
        i.records.retain(|_, r| {
            !r.terminal_at
                .is_some_and(|t| now.saturating_sub(t) >= self.quotas.terminal_ttl)
        });
        let groups = i
            .records
            .values()
            .filter(|r| r.ready)
            .map(|r| (r.owner.clone(), r.world.clone()))
            .collect::<Vec<_>>();
        i.ready.retain(|g| groups.contains(g));
    }
    /// One dispatch opportunity per owner/world then one task. Only one step per
    /// world can be in flight, preventing artificial speculative-world conflicts.
    pub fn dispatch(&self) -> Option<Dispatch> {
        let mut i = self.inner.lock().unwrap();
        if i.running >= self.quotas.running {
            return None;
        }
        let rounds = i.ready.len();
        for _ in 0..rounds {
            let group = i.ready.pop_front()?;
            let id = i
                .records
                .iter()
                .filter(|(_, r)| r.ready && r.owner == group.0 && r.world == group.1)
                .min_by_key(|(_, r)| r.turn)
                .map(|(id, _)| id.clone());
            let Some(id) = id else {
                continue;
            };
            i.ready.push_back(group.clone());
            if i.worlds[&group.1].busy || i.worlds[&group.1].pin.state_revision == u64::MAX {
                continue;
            }
            let world = i.worlds[&group.1].clone();
            let now = i.now;
            let r = i.records.get_mut(&id).unwrap();
            let mut task = r.task.take()?;
            let context = Context {
                world: world.pin,
                task: task.pin().clone(),
            };
            let work = task.begin(context.clone(), r.input.clone(), task.limits().step);
            let Ok(work) = work else {
                if let Err(failure) = work {
                    task.fault(failure);
                }
                r.status.failure = Some("step admission fault".into());
                r.task = Some(task);
                r.ready = false;
                r.terminal_at = Some(now);
                self.event(r, "fault");
                continue;
            };
            r.ready = false;
            r.input = Input::Ready(vec![]);
            r.status.execution_pending = true;
            self.event(r, "running"); // Rotate all this owner's other worlds behind other owners; labels
            // and world count cannot multiply a principal's opportunities.
            let mut other = VecDeque::new();
            let mut owned = VecDeque::new();
            while let Some(g) = i.ready.pop_front() {
                if g.0 == group.0 {
                    owned.push_back(g);
                } else {
                    other.push_back(g);
                }
            }
            other.append(&mut owned);
            i.ready = other;
            i.running += 1;
            i.worlds.get_mut(&group.1).unwrap().busy = true;
            return Some(Dispatch {
                control: self.clone(),
                id,
                task: Some(task),
                work: Some(work),
                context,
                memory: world.memory,
                settled: false,
            });
        }
        None
    }
    /// Native adapters reserve from the SAME owner/world/global byte budget.
    /// No callback runs here. A host must launch once after receiving this ticket.
    pub fn start_ticket(
        &self,
        owner: &str,
        id: &str,
        now: u64,
        deadline: u64,
        bytes: usize,
        cancellation: super::tickets::Cancellation,
        effect: super::tickets::Effect,
    ) -> ControlResult<super::tickets::Ticket> {
        let mut i = self.inner.lock().unwrap();
        i.now = i.now.max(now);
        let now = i.now;
        let status = Self::record(&mut i, owner, id)?.status.clone();
        if !matches!(status.lifecycle.as_str(), "running" | "waiting") {
            return Err("invalid_ticket_context");
        }
        let world = &status.admission.context.world.world_id;
        let reserved = bytes.checked_add(262_144).ok_or("busy")?;
        if !self.charge_ok(&i, owner, world, reserved) {
            return Err("busy");
        }
        let context = Context {
            world: i.worlds[world].pin.clone(),
            task: status.task,
        };
        i.tickets.start(
            owner,
            context,
            now,
            deadline,
            reserved,
            cancellation,
            effect,
        )
    }
    pub fn poll_ticket(
        &self,
        owner: &str,
        id: u64,
        now: u64,
    ) -> ControlResult<super::tickets::Ticket> {
        let mut i = self.inner.lock().unwrap();
        i.now = i.now.max(now);
        let now = i.now;
        i.tickets.poll(owner, id, now)
    }
    /// Replay observation must not advance deadlines or mutate ticket state.
    pub(crate) fn inspect_ticket(
        &self,
        owner: &str,
        id: u64,
    ) -> ControlResult<super::tickets::Ticket> {
        let i = self.inner.lock().unwrap();
        let ticket = i
            .tickets
            .retained()
            .find(|t| t.id == id)
            .ok_or("not_found")?;
        if ticket.owner != owner {
            return Err("unauthorized");
        }
        Ok(ticket.clone())
    }
    pub fn cancel_ticket(&self, owner: &str, id: u64) -> ControlResult<super::tickets::Ticket> {
        self.inner.lock().unwrap().tickets.cancel(owner, id)
    }
    pub fn complete_ticket(
        &self,
        owner: &str,
        id: u64,
        generation: u64,
        context: &Context,
        success: bool,
        now: u64,
    ) -> ControlResult<super::tickets::Ticket> {
        let mut i = self.inner.lock().unwrap();
        i.now = i.now.max(now);
        let now = i.now;
        // Completion validates its deadline atomically; it cannot win merely
        // because the periodic expiry loop has not observed this clock yet.
        i.tickets.poll(owner, id, now)?;
        let current = i
            .records
            .get(&context.task.task_id)
            .is_some_and(|r| !r.cancel && r.status.task == context.task)
            && i.worlds
                .get(&context.world.world_id)
                .is_some_and(|w| w.pin == context.world);
        let generation = if current { generation } else { u64::MAX };
        i.tickets.complete(owner, id, generation, context, success)
    }
    pub fn ticket_stopped(&self, owner: &str, id: u64) -> ControlResult<super::tickets::Ticket> {
        self.inner.lock().unwrap().tickets.stopped(owner, id)
    }
    pub fn release_ticket(&self, owner: &str, id: u64) -> ControlResult<()> {
        self.inner.lock().unwrap().tickets.release(owner, id)
    }
    pub fn handle(&self, owner: &str, line: &[u8], now: u64) -> Response {
        let mut response = Response {
            input: None,
            observed: None,
            phase: "decoding",
            protocol: PROTOCOL,
            request_id: String::new(),
            result: None,
            error: None,
        };
        let result = (|| {
            if line.len() > self.quotas.request_bytes || !line.ends_with(b"\n") {
                return Err("input_limit");
            }
            let r: Request = serde_json::from_slice(line).map_err(|_| "invalid_request")?;
            response.request_id = r.request_id.clone();
            response.input = Some(r.input.clone());
            response.phase = if matches!(r.operation, Operation::Submit { .. }) {
                "admission"
            } else {
                "checking"
            };
            if r.protocol != PROTOCOL || !step::valid_id(&r.request_id) {
                return Err("unsupported_protocol");
            }
            if matches!(r.operation, Operation::Submit { .. }) {
                return self.submit(owner, &r, line).map(Reply::Admitted);
            }
            let pin = r.input.task.as_ref().ok_or("missing_task")?;
            let status = self.status(owner, &pin.task_id)?;
            if status.admission.context.world.session_id != r.input.world.session_id
                || status.admission.context.world.world_id != r.input.world.world_id
            {
                return Err("conflict_world");
            }
            response.observed = Some(RequestContext {
                world: status.observed.world.clone(),
                task: Some(status.task.clone()),
            });
            match r.operation {
                Operation::Status => Ok(Reply::Status(status)),
                Operation::Wake { ticket, payload } => {
                    self.wake(owner, &pin.task_id, Input::Event { ticket, payload })?;
                    self.status(owner, &pin.task_id).map(Reply::Status)
                }
                Operation::Events { after, limit } => {
                    self.events(owner, &pin.task_id, after, limit)
                }
                Operation::Cancel => self.cancel(owner, &pin.task_id, now).map(Reply::Status),
                Operation::Release => {
                    self.release(owner, &pin.task_id)?;
                    Ok(Reply::Released)
                }
                _ => Err("invalid_operation"),
            }
        })();
        match result {
            Ok(v) => {
                match &v {
                    Reply::Admitted(a) => {
                        response.observed = Some(RequestContext {
                            world: a.context.world.clone(),
                            task: Some(a.context.task.clone()),
                        })
                    }
                    Reply::Status(s) => {
                        response.observed = Some(RequestContext {
                            world: s.observed.world.clone(),
                            task: Some(s.task.clone()),
                        })
                    }
                    _ => {}
                }
                response.result = Some(v);
            }
            Err(e) => response.error = Some(e),
        }
        response
    }
}

/// The owned worker lease is also a fake-worker seam. Dropping it settles the
/// record by cancellation; no automatic retry and no leaked worker slot.
pub struct Dispatch {
    control: Control,
    id: String,
    task: Option<Task>,
    work: Option<StepWork>,
    context: Context,
    memory: BTreeMap<String, i32>,
    settled: bool,
}
impl Dispatch {
    pub fn context(&self) -> &Context {
        &self.context
    }
    pub fn run(mut self, now: u64) {
        let proposal = self.work.take().unwrap().execute();
        self.finish(proposal, now);
    }
    pub fn execute(&mut self) -> StepProposal {
        self.work.take().expect("one invocation").execute()
    }
    pub fn finish(mut self, proposal: StepProposal, now: u64) {
        let mut observation = Observation {
            outcome: AttemptOutcome::Stale,
            attempt: proposal.attempt.clone(),
            input: proposal.context.clone(),
            executed: proposal.executed.clone(),
            interface_sha256: proposal.interface_sha256.clone(),
            route: proposal.route,
            failure: proposal.result.as_ref().err().cloned(),
        };
        let mut task = self.task.take().unwrap();
        let mut memory = self.memory.clone();
        let commit = task.prepare_commit(proposal, &self.context, |commands: &[Command]| {
            for c in commands {
                match c.op {
                    CommandOp::MemoryAdd => {
                        let n = memory
                            .get_mut(&c.logical_id)
                            .ok_or(Failure::Invalid("missing memory object"))?;
                        *n = n
                            .checked_add(c.value)
                            .ok_or(Failure::Limit("memory overflow"))?;
                    }
                    // Conformance event delivery requires the game-host outbox adapter.
                    CommandOp::EventEmit => return Err(Failure::Limit("event outbox unavailable")),
                }
            }
            Ok(memory)
        });
        let next_state = commit
            .as_ref()
            .ok()
            .and_then(|c| c.prepared.as_ref().ok())
            .and_then(|p| p.next_state.as_ref())
            .map(Blob::from_state);
        let next_result = commit
            .as_ref()
            .ok()
            .and_then(|c| c.prepared.as_ref().ok())
            .and_then(|p| p.terminal_result.as_ref())
            .map(Blob::from_state);
        observation.failure = commit
            .as_ref()
            .ok()
            .and_then(|c| c.prepared.as_ref().err())
            .cloned()
            .or(observation.failure);
        let failure = commit
            .as_ref()
            .ok()
            .and_then(|c| c.prepared.as_ref().err())
            .map(|f| f.to_string().chars().take(512).collect());
        let control = self.control.clone();
        let mut i = control.inner.lock().unwrap();
        i.now = i.now.max(now);
        let now = i.now;
        let requested_cancel = i.records[&self.id].cancel;
        let stale = i.worlds[&self.context.world.world_id].pin != self.context.world;
        let cancelled = requested_cancel || stale;
        observation.outcome = if requested_cancel {
            AttemptOutcome::Cancelled
        } else if stale || commit.is_err() {
            AttemptOutcome::Stale
        } else if commit.as_ref().is_ok_and(|c| c.prepared.is_err()) {
            AttemptOutcome::Fault
        } else {
            AttemptOutcome::Committed
        };
        if observation.outcome == AttemptOutcome::Stale && observation.failure.is_none() {
            observation.failure = Some(Failure::Stale);
        }
        let mut published = None;
        if cancelled || commit.is_err() {
            let _ = task.cancel();
        } else if let Ok(receipt) = task.publish(commit.unwrap(), &self.context) {
            published = receipt.effects;
        }
        let world = i.worlds.get_mut(&self.context.world.world_id).unwrap();
        world.busy = false;
        if let Some(next) = world.pin.state_revision.checked_add(1) {
            world.pin.state_revision = next;
            if let Some(memory) = published {
                world.memory = memory;
            }
        } else {
            let _ = task.cancel();
        }
        let turn = i.turn;
        let r = i.records.get_mut(&self.id).unwrap();
        r.status.task = task.pin().clone();
        r.observation = Some(observation);
        r.status.wake = task.wake().cloned();
        if !cancelled {
            if let Some(state) = next_state {
                r.status.state = state;
            }
            r.status.result = next_result;
            r.status.failure = failure;
        } else if !requested_cancel && stale {
            r.status.failure = Some("stale_result".into());
        }
        // Retain original checked failure in Task; wire diagnostics are bounded.

        r.status.execution_pending = false;
        let name = match task.lifecycle() {
            Lifecycle::Runnable => "runnable",
            Lifecycle::Waiting => "waiting",
            Lifecycle::Done => "done",
            Lifecycle::Fault => "fault",
            Lifecycle::Cancelled => "cancelled",
            Lifecycle::Running => "fault",
        };
        r.ready = task.lifecycle() == Lifecycle::Runnable;
        r.turn = turn;
        if matches!(
            task.lifecycle(),
            Lifecycle::Done | Lifecycle::Fault | Lifecycle::Cancelled
        ) {
            r.terminal_at = Some(now);
        }
        control.event(r, name);
        r.task = Some(task);
        let group = (r.owner.clone(), r.world.clone());
        let ready = r.ready;
        if ready {
            i.turn += 1;
        }
        if ready && !i.ready.contains(&group) {
            i.ready.push_back(group);
        }
        i.running -= 1;
        self.settled = true;
    }
}
impl Drop for Dispatch {
    fn drop(&mut self) {
        if self.settled {
            return;
        }
        let Some(mut task) = self.task.take() else {
            return;
        };
        let _ = task.cancel();
        let mut i = self.control.inner.lock().unwrap();
        let now = i.now;
        if let Some(r) = i.records.get_mut(&self.id) {
            r.status.task = task.pin().clone();
            r.status.execution_pending = false;
            r.terminal_at = Some(now);
            r.task = Some(task);
            self.control.event(r, "cancelled");
        }
        i.running -= 1;
        let world = i.worlds.get_mut(&self.context.world.world_id).unwrap();
        world.busy = false;
        if let Some(next) = world.pin.state_revision.checked_add(1) {
            world.pin.state_revision = next;
        }
    }
}
