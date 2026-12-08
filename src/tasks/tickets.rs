//! Reservation-only native ticket adapter. Host start/poll/cancel must be bounded
//! and nonblocking. Arbitrary synchronous callbacks are never admitted by tasks.
use super::{Context, admission::Quotas, control::ControlResult};
use std::collections::BTreeMap;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cancellation {
    Cooperative,
    NonCancellableUntilComplete,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effect {
    ReadOnly,
    Idempotent,
    NonIdempotent,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Pending,
    CancelRequested,
    CompletionUnknown,
    Completed,
    Failed,
    Cancelled,
    LateDiscarded,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ticket {
    pub id: u64,
    pub generation: u64,
    pub context: Context,
    pub deadline: u64,
    pub cancellation: Cancellation,
    pub effect: Effect,
    pub state: State,
    pub reserved_bytes: usize,
    pub owner: String,
}
/// Trusted native owner adapters may reserve cooperative jobs directly. This
/// registry owns admission/cancellation only: it never invokes a callback or
/// grants authority to a caller-supplied Context. The adapter authenticates it.
pub struct Tickets {
    quotas: Quotas,
    sequence: u64,
    records: BTreeMap<u64, Ticket>,
}
impl Tickets {
    pub fn new(quotas: Quotas) -> Self {
        Self {
            quotas,
            sequence: 0,
            records: BTreeMap::new(),
        }
    }
    /// Register BEFORE launching work. No effects are automatically retried,
    /// including when the start acknowledgement is lost. IDs are never reused.
    pub fn start(
        &mut self,
        owner: &str,
        context: Context,
        now: u64,
        deadline: u64,
        bytes: usize,
        cancellation: Cancellation,
        effect: Effect,
    ) -> ControlResult<Ticket> {
        if deadline <= now || bytes == 0 || !super::step::valid_id(owner) {
            return Err("invalid_ticket");
        }
        let owner_count = self.records.values().filter(|r| r.owner == owner).count();
        let world_count = self
            .records
            .values()
            .filter(|r| {
                r.context.world.session_id == context.world.session_id
                    && r.context.world.world_id == context.world.world_id
            })
            .count();
        let used = self
            .records
            .values()
            .map(|r| r.reserved_bytes as u128)
            .sum::<u128>();
        let own = self
            .records
            .values()
            .filter(|r| r.owner == owner)
            .map(|r| r.reserved_bytes as u128)
            .sum::<u128>();
        let world = self
            .records
            .values()
            .filter(|r| {
                r.context.world.session_id == context.world.session_id
                    && r.context.world.world_id == context.world.world_id
            })
            .map(|r| r.reserved_bytes as u128)
            .sum::<u128>();
        if self.records.len() >= self.quotas.tickets
            || owner_count >= self.quotas.tickets_per_owner
            || world_count >= self.quotas.tickets_per_world
            || used + bytes as u128 > self.quotas.retained_bytes as u128
            || own + bytes as u128 > self.quotas.bytes_per_owner as u128
            || world + bytes as u128 > self.quotas.bytes_per_world as u128
        {
            return Err("busy");
        }
        self.sequence = self.sequence.checked_add(1).ok_or("identity_exhausted")?;
        let ticket = Ticket {
            id: self.sequence,
            generation: 0,
            context,
            deadline,
            cancellation,
            effect,
            state: State::Pending,
            reserved_bytes: bytes,
            owner: owner.into(),
        };
        self.records.insert(ticket.id, ticket.clone());
        Ok(ticket)
    }
    pub(crate) fn retained(&self) -> impl Iterator<Item = &Ticket> {
        self.records.values()
    }
    fn get(&mut self, owner: &str, id: u64) -> ControlResult<&mut Ticket> {
        let r = self.records.get_mut(&id).ok_or("not_found")?;
        if r.owner != owner {
            return Err("unauthorized");
        }
        Ok(r)
    }
    pub fn poll(&mut self, owner: &str, id: u64, now: u64) -> ControlResult<Ticket> {
        let r = self.get(owner, id)?;
        if now >= r.deadline && matches!(r.state, State::Pending | State::CancelRequested) {
            r.state = State::CompletionUnknown;
            r.generation = r.generation.checked_add(1).ok_or("identity_exhausted")?;
        }
        Ok(r.clone())
    }
    pub fn cancel(&mut self, owner: &str, id: u64) -> ControlResult<Ticket> {
        let r = self.get(owner, id)?;
        if r.state == State::Pending {
            r.generation = r.generation.checked_add(1).ok_or("identity_exhausted")?;
            r.state = if r.cancellation == Cancellation::Cooperative {
                State::CancelRequested
            } else {
                State::CompletionUnknown
            };
        }
        Ok(r.clone())
    }
    /// Trusted adapter reports physical termination separately from result
    /// eligibility. Late generations settle storage but cannot wake/commit.
    pub fn complete(
        &mut self,
        owner: &str,
        id: u64,
        generation: u64,
        context: &Context,
        success: bool,
    ) -> ControlResult<Ticket> {
        let r = self.get(owner, id)?;
        if matches!(
            r.state,
            State::Completed | State::Failed | State::Cancelled | State::LateDiscarded
        ) {
            return Ok(r.clone());
        }
        r.state = if generation != r.generation
            || context != &r.context
            || r.state == State::CompletionUnknown
        {
            State::LateDiscarded
        } else if success {
            State::Completed
        } else {
            State::Failed
        };
        Ok(r.clone())
    }
    pub fn stopped(&mut self, owner: &str, id: u64) -> ControlResult<Ticket> {
        let r = self.get(owner, id)?;
        if matches!(r.state, State::CancelRequested | State::CompletionUnknown) {
            r.state = State::Cancelled;
        }
        Ok(r.clone())
    }
    pub fn release(&mut self, owner: &str, id: u64) -> ControlResult<()> {
        let r = self.get(owner, id)?;
        if matches!(
            r.state,
            State::Pending | State::CancelRequested | State::CompletionUnknown
        ) {
            return Err("busy");
        }
        self.records.remove(&id);
        Ok(())
    }
}
