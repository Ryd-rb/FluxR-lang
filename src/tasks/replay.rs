//! Opt-in logical schedule recording. Payloads, names, source and diagnostics
//! stay in a caller-owned local fixture; traces contain slots and commitments.
//! This reproduces coordinator decisions, never OS timing or external effects.
use super::{
    admission::Quotas,
    checkpoint::Image,
    control::{Admission, Control, ControlResult, Dispatch, Request, Status},
    step::StateSchema,
    tickets::{Cancellation, Effect, Ticket},
    *,
};
use crate::runtime::Runtime;
use std::collections::BTreeMap;

pub const VERSION: u16 = 1;
pub const MAX_SLOTS: usize = 64;
pub const MAX_EVENTS: usize = 16_384;
pub const MAX_TRACE_BYTES: usize = 94 + 53 * MAX_EVENTS;
pub const MAX_FIXTURE_BYTES: usize = 8 * 1024 * 1024;
const MAGIC: &[u8; 8] = b"FLXRPL01";
pub type Commitment = [u8; 32];
pub type Result<T> = std::result::Result<T, Error>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    Invalid(&'static str),
    InitialIdentity,
    Divergence {
        index: usize,
        expected: Commitment,
        actual: Commitment,
    },
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for Error {}

/// Slots select private fixture data; they never carry host authority.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Submit { request: u16, task: u16 },
    Acknowledge { task: u16 },
    Dispatch { lease: u16 },
    Execute { lease: u16 },
    Complete { lease: u16 },
    WorkerLost { lease: u16 },
    Cancel { task: u16 },
    Release { task: u16 },
    Expire,
    StartTicket { task: u16, ticket: u16, spec: u16 },
    PollTicket { ticket: u16 },
    CancelTicket { ticket: u16 },
    CompleteTicket { ticket: u16 },
    StopTicket { ticket: u16 },
    ReleaseTicket { ticket: u16 },
    CheckpointBegin,
    CheckpointExecute,
    CheckpointPublish,
    CheckpointSave { image: u16 },
    CheckpointRestore { image: u16 },
}
impl Action {
    fn fields(self) -> (u8, u16, u16, u64) {
        match self {
            Self::Submit { request, task } => (0, request, task, 0),
            Self::Acknowledge { task } => (1, task, 0, 0),
            Self::Dispatch { lease } => (2, lease, 0, 0),
            Self::Execute { lease } => (3, lease, 0, 0),
            Self::Complete { lease } => (4, lease, 0, 0),
            Self::WorkerLost { lease } => (5, lease, 0, 0),
            Self::Cancel { task } => (6, task, 0, 0),
            Self::Release { task } => (7, task, 0, 0),
            Self::Expire => (8, 0, 0, 0),
            Self::StartTicket { task, ticket, spec } => (9, task, ticket, spec as u64),
            Self::PollTicket { ticket } => (10, ticket, 0, 0),
            Self::CancelTicket { ticket } => (11, ticket, 0, 0),
            Self::CompleteTicket { ticket } => (12, ticket, 0, 0),
            Self::StopTicket { ticket } => (13, ticket, 0, 0),
            Self::ReleaseTicket { ticket } => (14, ticket, 0, 0),
            Self::CheckpointBegin => (15, 0, 0, 0),
            Self::CheckpointExecute => (16, 0, 0, 0),
            Self::CheckpointPublish => (17, 0, 0, 0),
            Self::CheckpointSave { image } => (18, image, 0, 0),
            Self::CheckpointRestore { image } => (19, image, 0, 0),
        }
    }
    fn from_fields(k: u8, a: u16, b: u16, n: u64) -> Result<Self> {
        if a as usize >= MAX_SLOTS || b as usize >= MAX_SLOTS || n >= MAX_SLOTS as u64 {
            return Err(Error::Invalid("slot bound"));
        }
        let out = match k {
            0 => Self::Submit {
                request: a,
                task: b,
            },
            1 => Self::Acknowledge { task: a },
            2 => Self::Dispatch { lease: a },
            3 => Self::Execute { lease: a },
            4 => Self::Complete { lease: a },
            5 => Self::WorkerLost { lease: a },
            6 => Self::Cancel { task: a },
            7 => Self::Release { task: a },
            8 => Self::Expire,
            9 => Self::StartTicket {
                task: a,
                ticket: b,
                spec: n as u16,
            },
            10 => Self::PollTicket { ticket: a },
            11 => Self::CancelTicket { ticket: a },
            12 => Self::CompleteTicket { ticket: a },
            13 => Self::StopTicket { ticket: a },
            14 => Self::ReleaseTicket { ticket: a },
            15 => Self::CheckpointBegin,
            16 => Self::CheckpointExecute,
            17 => Self::CheckpointPublish,
            18 => Self::CheckpointSave { image: a },
            19 => Self::CheckpointRestore { image: a },
            _ => return Err(Error::Invalid("action code")),
        };
        if out.fields() != (k, a, b, n) {
            return Err(Error::Invalid("noncanonical action"));
        }
        Ok(out)
    }
    fn validate(self) -> Result<()> {
        let (k, a, b, n) = self.fields();
        Self::from_fields(k, a, b, n).map(|_| ())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub clock: u64,
    pub action: Action,
    pub outcome: Commitment,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Trace {
    pub seed: u64,
    pub start: u64,
    pub initial: Commitment,
    pub events: Vec<Entry>,
}
impl Trace {
    fn validate(&self) -> Result<()> {
        if self.events.len() > MAX_EVENTS {
            return Err(Error::Invalid("event bound"));
        }
        let mut clock = self.start;
        for e in &self.events {
            if e.clock < clock {
                return Err(Error::Invalid("clock regressed"));
            }
            e.action.validate()?;
            clock = e.clock;
        }
        Ok(())
    }
    /// Fixed width little-endian v1, exact length and SHA-256 integrity footer.
    /// The footer detects damage, not malicious authorship or authorization.
    pub fn encode(&self) -> Result<Vec<u8>> {
        self.validate()?;
        let mut out = Vec::with_capacity(94 + 53 * self.events.len());
        out.extend_from_slice(MAGIC);
        out.extend_from_slice(&VERSION.to_le_bytes());
        out.extend_from_slice(&(self.events.len() as u32).to_le_bytes());
        out.extend_from_slice(&self.seed.to_le_bytes());
        out.extend_from_slice(&self.start.to_le_bytes());
        out.extend_from_slice(&self.initial);
        for e in &self.events {
            out.extend_from_slice(&e.clock.to_le_bytes());
            let (k, a, b, n) = e.action.fields();
            out.push(k);
            out.extend_from_slice(&a.to_le_bytes());
            out.extend_from_slice(&b.to_le_bytes());
            out.extend_from_slice(&n.to_le_bytes());
            out.extend_from_slice(&e.outcome);
        }
        let seal = Sha256::digest(&out);
        out.extend_from_slice(&seal);
        Ok(out)
    }
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        if !(94..=MAX_TRACE_BYTES).contains(&bytes.len()) {
            return Err(Error::Invalid("trace size"));
        }
        if &bytes[..8] != MAGIC || u16::from_le_bytes(bytes[8..10].try_into().unwrap()) != VERSION {
            return Err(Error::Invalid("trace version"));
        }
        let count = u32::from_le_bytes(bytes[10..14].try_into().unwrap()) as usize;
        if count > MAX_EVENTS || bytes.len() != 94 + 53 * count {
            return Err(Error::Invalid("trace length"));
        }
        let end = bytes.len() - 32;
        if Sha256::digest(&bytes[..end])[..] != bytes[end..] {
            return Err(Error::Invalid("trace integrity"));
        }
        let mut events = Vec::with_capacity(count);
        for e in bytes[62..end].chunks_exact(53) {
            events.push(Entry {
                clock: u64::from_le_bytes(e[..8].try_into().unwrap()),
                action: Action::from_fields(
                    e[8],
                    u16::from_le_bytes(e[9..11].try_into().unwrap()),
                    u16::from_le_bytes(e[11..13].try_into().unwrap()),
                    u64::from_le_bytes(e[13..21].try_into().unwrap()),
                )?,
                outcome: e[21..53].try_into().unwrap(),
            });
        }
        let trace = Self {
            seed: u64::from_le_bytes(bytes[14..22].try_into().unwrap()),
            start: u64::from_le_bytes(bytes[22..30].try_into().unwrap()),
            initial: bytes[30..62].try_into().unwrap(),
            events,
        };
        trace.validate()?;
        Ok(trace)
    }
}

pub struct Recorder {
    trace: Trace,
    adapter_id: u64,
}
impl Recorder {
    pub fn new(seed: u64, start: u64, adapter: &LocalAdapter) -> Result<Self> {
        Ok(Self {
            trace: Trace {
                seed,
                start,
                initial: adapter.identity(seed, start)?,
                events: vec![],
            },
            adapter_id: adapter.id,
        })
    }
    /// Bounds and clock checks precede any coordinator mutation.
    pub fn apply(
        &mut self,
        now: u64,
        action: Action,
        adapter: &mut LocalAdapter,
    ) -> Result<Commitment> {
        if adapter.id != self.adapter_id || adapter.steps != self.trace.events.len() {
            return Err(Error::Invalid("recording adapter changed"));
        }
        if self.trace.events.len() >= MAX_EVENTS {
            return Err(Error::Invalid("event bound"));
        }
        if now
            < self
                .trace
                .events
                .last()
                .map_or(self.trace.start, |e| e.clock)
        {
            return Err(Error::Invalid("clock regressed"));
        }
        let outcome = adapter.apply(now, action)?;
        self.trace.events.push(Entry {
            clock: now,
            action,
            outcome,
        });
        Ok(outcome)
    }
    pub fn finish(self) -> Trace {
        self.trace
    }
}
/// Stops at the first differing decision. Replay mutates only the supplied
/// disposable adapter, so callers must discard it after any failure.
pub fn replay(trace: &Trace, adapter: &mut LocalAdapter) -> Result<()> {
    trace.validate()?;
    if adapter.identity(trace.seed, trace.start)? != trace.initial {
        return Err(Error::InitialIdentity);
    }
    for (index, e) in trace.events.iter().enumerate() {
        let actual = adapter.apply(e.clock, e.action)?;
        if actual != e.outcome {
            return Err(Error::Divergence {
                index,
                expected: e.outcome,
                actual,
            });
        }
    }
    Ok(())
}

#[derive(Clone, Serialize)]
pub struct WorldFixture {
    pub pin: WorldPin,
    pub schema: StateSchema,
    pub memory: BTreeMap<String, i32>,
}
#[derive(Clone, Debug)]
pub struct TicketFixture {
    pub deadline_after: u64,
    pub bytes: usize,
    pub cancellation: Cancellation,
    pub effect: Effect,
}

/// Fresh isolated conformance owner. Only checked pure task execution, local
/// memory intents and reservation bookkeeping are available. No callback,
/// transport, network, filesystem effect or native worker is launched here.
/// The caller must keep Runtime revisions fixed while this adapter is in use.
pub struct LocalAdapter {
    id: u64,
    control: Control,
    owner: String,
    worlds: Vec<WorldFixture>,
    requests: Vec<(Request, Vec<u8>)>,
    specs: Vec<TicketFixture>,
    tasks: BTreeMap<u16, Admission>,
    task_requests: BTreeMap<u16, u16>,
    leases: BTreeMap<u16, Dispatch>,
    proposals: BTreeMap<u16, StepProposal>,
    tickets: BTreeMap<u16, Ticket>,
    checkpoint: Option<Task>,
    work: Option<StepWork>,
    proposal: Option<StepProposal>,
    images: BTreeMap<u16, Image>,
    initial: Commitment,
    steps: usize,
    clock: u64,
}
fn encoded<T: Serialize>(v: &T) -> Result<Vec<u8>> {
    serde_json::to_vec(v).map_err(|_| Error::Invalid("fixture encoding"))
}
fn bounded_fixture<T: Serialize>(v: &T) -> Result<Vec<u8>> {
    struct Bounded(Vec<u8>);
    impl std::io::Write for Bounded {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            if bytes.len() > MAX_FIXTURE_BYTES - self.0.len() {
                return Err(std::io::Error::other("fixture byte bound"));
            }
            self.0.extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut out = Bounded(Vec::new());
    serde_json::to_writer(&mut out, v).map_err(|_| Error::Invalid("fixture byte bound"))?;
    Ok(out.0)
}
fn digest<T: Serialize>(v: &T) -> Result<Commitment> {
    Ok(Sha256::digest(encoded(v)?).into())
}
impl LocalAdapter {
    pub fn new(
        runtime: Arc<Runtime>,
        owner: String,
        quotas: Quotas,
        limits: TaskLimits,
        worlds: Vec<WorldFixture>,
        requests: Vec<Request>,
        specs: Vec<TicketFixture>,
        checkpoint: Option<Task>,
    ) -> Result<Self> {
        if worlds.len() > MAX_SLOTS || requests.len() > MAX_SLOTS || specs.len() > MAX_SLOTS {
            return Err(Error::Invalid("fixture slot bound"));
        }
        let quota_identity = [
            quotas.tasks as u64,
            quotas.tasks_per_owner as u64,
            quotas.tasks_per_world as u64,
            quotas.running as u64,
            quotas.request_bytes as u64,
            quotas.retained_bytes as u64,
            quotas.bytes_per_owner as u64,
            quotas.bytes_per_world as u64,
            quotas.request_keys as u64,
            quotas.events_per_task as u64,
            quotas.tickets as u64,
            quotas.tickets_per_owner as u64,
            quotas.tickets_per_world as u64,
            quotas.terminal_ttl,
        ];
        let ticket_identity: Vec<_> = specs
            .iter()
            .map(|s| {
                (
                    s.deadline_after,
                    s.bytes,
                    s.cancellation as u8,
                    s.effect as u8,
                )
            })
            .collect();
        let checkpoint_identity = checkpoint
            .as_ref()
            .map(|t| t.checkpoint().map(|i| (t.binding.clone(), t.code_pin(), i)))
            .transpose()
            .map_err(|_| Error::Invalid("initial checkpoint"))?;
        let initial_bytes = bounded_fixture(&(
            VERSION,
            &owner,
            quota_identity,
            limits,
            &worlds,
            &requests,
            ticket_identity,
            checkpoint_identity,
        ))?;
        let initial = Sha256::digest(initial_bytes).into();
        let control = Control::with_limits(runtime, quotas, limits).map_err(Error::Invalid)?;
        for w in &worlds {
            control
                .register_world(
                    owner.clone(),
                    w.pin.clone(),
                    w.schema.clone(),
                    w.memory.clone(),
                )
                .map_err(Error::Invalid)?;
        }
        let requests = requests
            .into_iter()
            .map(|r| {
                let mut raw = encoded(&r)?;
                if raw.len() >= control.quotas().request_bytes {
                    return Err(Error::Invalid("request byte bound"));
                }
                raw.push(b'\n');
                Ok((r, raw))
            })
            .collect::<Result<Vec<_>>>()?;
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let id = NEXT
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
            .map_err(|_| Error::Invalid("adapter identity exhausted"))?;
        Ok(Self {
            id,
            control,
            owner,
            worlds,
            requests,
            specs,
            tasks: BTreeMap::new(),
            task_requests: BTreeMap::new(),
            leases: BTreeMap::new(),
            proposals: BTreeMap::new(),
            tickets: BTreeMap::new(),
            checkpoint,
            work: None,
            proposal: None,
            images: BTreeMap::new(),
            initial,
            steps: 0,
            clock: 0,
        })
    }
    pub fn status(&self, task: u16) -> ControlResult<Status> {
        self.control.status(&self.owner, &self.task_id(task)?)
    }
    pub fn world(&self, slot: u16) -> ControlResult<(WorldPin, BTreeMap<String, i32>)> {
        self.control.inspect_world(
            &self.owner,
            &self
                .worlds
                .get(slot as usize)
                .ok_or("missing_world_slot")?
                .pin
                .world_id,
        )
    }
    pub fn ticket_status(&self, ticket: u16) -> ControlResult<Ticket> {
        self.control
            .inspect_ticket(&self.owner, self.ticket(ticket)?.id)
    }
    pub fn admission(&self, task: u16) -> Option<&Admission> {
        self.tasks.get(&task)
    }
    pub fn checkpoint_task(&self) -> Option<&Task> {
        self.checkpoint.as_ref()
    }
    fn identity(&self, seed: u64, start: u64) -> Result<Commitment> {
        if self.steps != 0 {
            return Err(Error::Invalid("adapter already used"));
        }
        digest(&(VERSION, seed, start, self.initial))
    }
    fn task_id(&self, slot: u16) -> std::result::Result<String, &'static str> {
        self.tasks
            .get(&slot)
            .map(|a| a.context.task.task_id.clone())
            .ok_or("missing_task_slot")
    }
    fn ticket(&self, slot: u16) -> std::result::Result<Ticket, &'static str> {
        self.tickets
            .get(&slot)
            .cloned()
            .ok_or("missing_ticket_slot")
    }
    fn operation(&mut self, now: u64, action: Action) -> std::result::Result<(), &'static str> {
        match action {
            Action::Submit { request, task } => {
                let (r, raw) = self
                    .requests
                    .get(request as usize)
                    .ok_or("missing_request_slot")?;
                // Never overwrite an unrelated live logical identity.
                if self
                    .task_requests
                    .get(&task)
                    .is_some_and(|old| self.requests[*old as usize].1 != *raw)
                {
                    return Err("occupied_task_slot");
                }
                let a = self.control.submit(&self.owner, r, raw)?;
                self.tasks.insert(task, a);
                self.task_requests.insert(task, request);
            }
            Action::Acknowledge { task } => self
                .control
                .acknowledge(&self.owner, &self.task_id(task)?)?,
            Action::Dispatch { lease } => {
                if self.leases.contains_key(&lease) {
                    return Err("occupied_lease_slot");
                }
                self.leases
                    .insert(lease, self.control.dispatch().ok_or("no_dispatch")?);
            }
            Action::Execute { lease } => {
                if self.proposals.contains_key(&lease) {
                    return Err("already_executed");
                }
                let d = self.leases.get_mut(&lease).ok_or("missing_lease_slot")?;
                self.proposals.insert(lease, d.execute());
            }
            Action::Complete { lease } => {
                if !self.leases.contains_key(&lease) {
                    return Err("missing_lease_slot");
                }
                let p = self.proposals.remove(&lease).ok_or("not_executed")?;
                self.leases.remove(&lease).unwrap().finish(p, now);
            }
            Action::WorkerLost { lease } => {
                let d = self.leases.remove(&lease).ok_or("missing_lease_slot")?;
                self.proposals.remove(&lease);
                drop(d);
            }
            Action::Cancel { task } => {
                self.control
                    .cancel(&self.owner, &self.task_id(task)?, now)?;
            }
            Action::Release { task } => self.control.release(&self.owner, &self.task_id(task)?)?,
            Action::Expire => self.control.expire(now),
            Action::StartTicket { task, ticket, spec } => {
                if self.tickets.contains_key(&ticket) {
                    return Err("occupied_ticket_slot");
                }
                let s = self.specs.get(spec as usize).ok_or("missing_ticket_spec")?;
                let deadline = now
                    .checked_add(s.deadline_after)
                    .ok_or("ticket_deadline_overflow")?;
                let t = self.control.start_ticket(
                    &self.owner,
                    &self.task_id(task)?,
                    now,
                    deadline,
                    s.bytes,
                    s.cancellation,
                    s.effect,
                )?;
                self.tickets.insert(ticket, t);
            }
            Action::PollTicket { ticket } => {
                self.control
                    .poll_ticket(&self.owner, self.ticket(ticket)?.id, now)?;
            }
            Action::CancelTicket { ticket } => {
                self.control
                    .cancel_ticket(&self.owner, self.ticket(ticket)?.id)?;
            }
            Action::CompleteTicket { ticket } => {
                let t = self.ticket(ticket)?;
                self.control.complete_ticket(
                    &self.owner,
                    t.id,
                    t.generation,
                    &t.context,
                    true,
                    now,
                )?;
            }
            Action::StopTicket { ticket } => {
                self.control
                    .ticket_stopped(&self.owner, self.ticket(ticket)?.id)?;
            }
            Action::ReleaseTicket { ticket } => self
                .control
                .release_ticket(&self.owner, self.ticket(ticket)?.id)?,
            Action::CheckpointBegin => {
                if self.work.is_some() || self.proposal.is_some() {
                    return Err("checkpoint_attempt_pending");
                }
                let t = self.checkpoint.as_mut().ok_or("missing_checkpoint_task")?;
                let mut c = Context {
                    world: t.binding.clone(),
                    task: t.pin().clone(),
                };
                c.world.tick = now;
                self.work = Some(
                    t.begin(c, Input::Ready(vec![]), t.limits().step)
                        .map_err(|_| "checkpoint_begin")?,
                );
            }
            Action::CheckpointExecute => {
                if self.proposal.is_some() {
                    return Err("checkpoint_already_executed");
                }
                self.proposal = Some(self.work.take().ok_or("missing_checkpoint_work")?.execute());
            }
            Action::CheckpointPublish => {
                let p = self.proposal.take().ok_or("missing_checkpoint_proposal")?;
                let c = p.context.clone();
                let t = self.checkpoint.as_mut().ok_or("missing_checkpoint_task")?;
                // Stage no external effects. Full command validation remains in Task.
                let commit = t
                    .prepare_commit(p, &c, |_| Ok(()))
                    .map_err(|_| "checkpoint_prepare")?;
                t.publish(commit, &c).map_err(|_| "checkpoint_publish")?;
            }
            Action::CheckpointSave { image } => {
                let t = self.checkpoint.as_ref().ok_or("missing_checkpoint_task")?;
                self.images
                    .insert(image, t.checkpoint().map_err(|_| "checkpoint_save")?);
            }
            Action::CheckpointRestore { image } => {
                let t = self.checkpoint.as_ref().ok_or("missing_checkpoint_task")?;
                let image = self
                    .images
                    .get(&image)
                    .ok_or("missing_checkpoint_image")?
                    .clone();
                let restored = Task::restore(
                    t.snapshot.clone(),
                    t.binding.clone(),
                    image,
                    t.pin().task_generation,
                    t.charged_instructions(),
                    t.output_bytes(),
                    t.pin().step_sequence,
                )
                .map_err(|_| "checkpoint_restore")?;
                self.checkpoint = Some(restored);
            }
        }
        Ok(())
    }
    /// Executes one explicit decision and commits its result plus observable
    /// state. Expected control rejections are recorded, not adapter failures.
    pub fn apply(&mut self, now: u64, action: Action) -> Result<Commitment> {
        action.validate()?;
        if self.steps >= MAX_EVENTS {
            return Err(Error::Invalid("event bound"));
        }
        if now < self.clock {
            return Err(Error::Invalid("clock regressed"));
        }
        self.clock = now;
        self.steps += 1;
        let result = self.operation(now, action);
        let worlds = self
            .worlds
            .iter()
            .map(|w| self.control.inspect_world(&self.owner, &w.pin.world_id))
            .collect::<Vec<_>>();
        let tasks = self
            .tasks
            .iter()
            .map(|(slot, a)| {
                (
                    *slot,
                    self.control.status(&self.owner, &a.context.task.task_id),
                )
            })
            .collect::<Vec<_>>();
        let tickets = self
            .tickets
            .iter()
            .map(|(slot, t)| {
                let observed = self.control.inspect_ticket(&self.owner, t.id);
                (
                    *slot,
                    observed.map(|t| {
                        (
                            t.id,
                            t.generation,
                            t.context,
                            t.deadline,
                            t.state as u8,
                            t.reserved_bytes,
                            t.cancellation as u8,
                            t.effect as u8,
                        )
                    }),
                )
            })
            .collect::<Vec<_>>();
        let leases = self
            .leases
            .iter()
            .map(|(slot, d)| (*slot, d.context()))
            .collect::<Vec<_>>();
        let proposals = self
            .proposals
            .iter()
            .map(|(slot, p)| {
                (
                    *slot,
                    &p.context,
                    &p.executed,
                    &p.attempt.export,
                    &p.attempt.arguments_sha256,
                    p.attempt.limits,
                    p.result.as_ref().map_err(|e| e.to_string()),
                )
            })
            .collect::<Vec<_>>();
        let checkpoint = self.checkpoint.as_ref().map(|t| {
            (
                t.binding.clone(),
                t.pin().clone(),
                t.checkpoint().map_err(|e| e.to_string()),
                t.failure().map(ToString::to_string),
            )
        });
        let attempts = self
            .tasks
            .iter()
            .map(|(slot, a)| {
                (
                    *slot,
                    self.control
                        .last_attempt(&self.owner, &a.context.task.task_id)
                        .map(|o| {
                            o.map(|o| {
                                (
                                    o.outcome as u8,
                                    o.attempt.export,
                                    o.attempt.arguments_sha256,
                                    o.attempt.limits,
                                    o.input,
                                    o.executed,
                                    o.interface_sha256,
                                    o.route,
                                    o.failure.map(|e| e.to_string()),
                                )
                            })
                        }),
                )
            })
            .collect::<Vec<_>>();
        let checkpoint_proposal = self.proposal.as_ref().map(|p| {
            (
                &p.context,
                &p.executed,
                &p.attempt.export,
                &p.attempt.arguments_sha256,
                p.attempt.limits,
                p.result.as_ref().map_err(|e| e.to_string()),
            )
        });
        digest(&(
            now,
            action.fields(),
            result,
            worlds,
            tasks,
            tickets,
            leases,
            proposals,
            checkpoint,
            self.images.iter().collect::<Vec<_>>(),
            self.work.is_some(),
            checkpoint_proposal,
            attempts,
        ))
    }
}
