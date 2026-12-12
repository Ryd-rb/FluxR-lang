//! Host-only detached preparation over one immutable admitted source. These
//! handles are not wire capabilities and never execute or persist a program.
use super::*;
use std::sync::{
    Weak,
    atomic::{AtomicBool, Ordering},
};

pub const MAX_SPECULATIVE_SESSIONS: usize = 8;
pub const MAX_SPECULATIVE_TICKS: u64 = 256;

pub(super) struct Lease {
    authority: Arc<()>,
    pub(super) owner: u64,
    deadline: u64,
    pub(super) cancel: Cancellation,
    retained: AtomicBool,
}

/// An immutable source pin. Readers can outlive publication and disposal. As
/// with other host captures, the host budgets independently retained readers.
#[derive(Clone)]
pub struct SpeculativeReader {
    source: Arc<CurrentSource>,
    base: Base,
}
impl SpeculativeReader {
    pub fn source(&self) -> &str {
        self.source.original_source()
    }
    pub fn base(&self) -> &Base {
        &self.base
    }
}

struct WorkingState {
    source: Arc<CurrentSource>,
    draft: Option<(CurrentDraft, CurrentContext)>,
    prepared: Option<PreparedEdit>,
}

/// One exclusively owned detached branch with one draft/context/candidate.
/// Immutable source is shared; mutable checker state and prepared caches are
/// private. No authority or grants can be added by a branch.
///
/// Deadlines use the parent's cooperating monotonic host tick, not wall time.
/// Expiry signals cancellation. An in-flight operation keeps its reservation
/// until it returns, or the branch is dropped; a timeout cannot free live work.
pub struct SpeculativeSession {
    lease: Arc<Lease>,
    base: Base,
    state: Option<WorkingState>,
}
impl SpeculativeSession {
    pub fn base(&self) -> &Base {
        &self.base
    }
    /// May be cloned and signalled by another host thread. Cancellation is
    /// terminal and releases retained state at the next operation boundary.
    pub fn cancellation(&self) -> Cancellation {
        self.lease.cancel.clone()
    }
    pub fn cancel(&mut self) {
        self.lease.cancel.cancel();
        self.release();
    }
    fn release(&mut self) {
        // Publish reclamation only after dropping every retained draft/cache.
        self.state = None;
        self.lease.retained.store(false, Ordering::Release);
    }
    fn with_state<T>(
        &mut self,
        operation: impl FnOnce(&mut WorkingState, &Cancellation) -> Result<T>,
    ) -> Result<T> {
        if self.lease.cancel.is_cancelled() {
            self.release();
            return Err(error(
                "cancelled",
                "speculative session cancelled or expired",
            ));
        }
        let state = self
            .state
            .as_mut()
            .ok_or_else(|| error("ownership", "speculative session disposed"))?;
        let result = operation(state, &self.lease.cancel);
        if self.lease.cancel.is_cancelled() {
            self.release();
            return Err(error(
                "cancelled",
                "speculative session cancelled or expired",
            ));
        }
        result
    }
    pub fn pin_source(&mut self) -> Result<SpeculativeReader> {
        let base = self.base.clone();
        self.with_state(|state, _| {
            Ok(SpeculativeReader {
                source: state.source.clone(),
                base,
            })
        })
    }
    pub fn begin(&mut self, declaration: &DeclarationKey) -> Result<Counter> {
        self.with_state(|state, cancel| {
            if state.draft.is_some() {
                return Err(error(
                    "resource_limit",
                    "speculative session already has a draft",
                ));
            }
            let draft = state
                .source
                .begin(std::slice::from_ref(declaration), cancel)
                .map_err(checked)?;
            let context = draft
                .context(
                    draft.binding(),
                    declaration,
                    &[],
                    QueryLimits::default(),
                    cancel,
                )
                .map_err(checked)?;
            let generation = Counter(draft.binding().generation);
            state.draft = Some((draft, context));
            Ok(generation)
        })
    }
    pub fn edit(&mut self, generation: Counter, edit: &StructureEdit) -> Result<Counter> {
        self.with_state(|state, cancel| {
            let (draft, context) = draft_at(state, generation)?;
            if draft.unresolved_count() == 0 {
                return Err(error(
                    "stale_generation",
                    "filled draft context is no longer editable",
                ));
            }
            let bytes = match edit {
                StructureEdit::Node(before, after) => before.len().saturating_add(after.len()),
                StructureEdit::Insert(_, _, text)
                | StructureEdit::Body(text)
                | StructureEdit::Implementation(text) => text.len(),
                StructureEdit::Block(_, statements) => {
                    if statements.len() > 4096 {
                        return Err(error(
                            "resource_limit",
                            "structural edit has too many statements",
                        ));
                    }
                    statements
                        .iter()
                        .fold(0usize, |n, s| n.saturating_add(s.len()))
                }
                StructureEdit::Delete(..) => 0,
            };
            if bytes > MAX_SOURCE_BYTES {
                return Err(error(
                    "resource_limit",
                    "structural edit exceeds source byte limit",
                ));
            }
            let next = edit.apply(draft, context, cancel).map_err(checked)?;
            let generation = Counter(next.binding().generation);
            state.draft.as_mut().expect("draft checked").0 = next;
            state.prepared = None;
            Ok(generation)
        })
    }
    pub fn check(&mut self, generation: Counter) -> Result<()> {
        self.with_state(|state, cancel| {
            let (draft, _) = draft_at(state, generation)?;
            if state.prepared.is_none() {
                state.prepared = Some(prepare_draft(&state.source, draft, cancel)?);
            }
            Ok(())
        })
    }
    /// Copy the already checked candidate source. Never checks or publishes
    /// implicitly, and never exposes a sibling's candidate cache.
    pub fn preview(&mut self) -> Result<String> {
        self.with_state(|state, _| {
            state
                .prepared
                .as_ref()
                .map(|p| p.source().to_owned())
                .ok_or_else(|| error("unchecked", "check the candidate before preview"))
        })
    }
}
fn draft_at(state: &WorkingState, generation: Counter) -> Result<&(CurrentDraft, CurrentContext)> {
    let draft = state
        .draft
        .as_ref()
        .ok_or_else(|| error("ownership", "no speculative draft"))?;
    if draft.0.binding().generation != generation.0 {
        return Err(error(
            "stale_generation",
            "speculative draft generation changed",
        ));
    }
    Ok(draft)
}
impl Drop for SpeculativeSession {
    fn drop(&mut self) {
        self.cancel();
    }
}

impl EditSession {
    pub fn pin_source(&self) -> SpeculativeReader {
        SpeculativeReader {
            source: self.source.clone(),
            base: self.base(),
        }
    }
    /// Advance the cooperating host clock, signal expired work and return the
    /// number of retained reservations, including cancelled work still alive.
    pub fn speculative_reservations(&mut self, now: u64) -> Result<usize> {
        if now < self.speculative_tick {
            return Err(error(
                "invalid_request",
                "speculative host tick moved backwards",
            ));
        }
        self.speculative_tick = now;
        self.speculative.retain(|weak| {
            let Some(lease) = weak.upgrade() else {
                return false;
            };
            if now >= lease.deadline {
                lease.cancel.cancel();
            }
            lease.retained.load(Ordering::Acquire)
        });
        Ok(self.speculative.len())
    }
    pub fn fork(&mut self, client: &EditClient, now: u64, ttl: u64) -> Result<SpeculativeSession> {
        if !self.owns(client) {
            return Err(error(
                "ownership",
                "client belongs to another or closed session",
            ));
        }
        if ttl == 0 || ttl > MAX_SPECULATIVE_TICKS {
            return Err(error(
                "resource_limit",
                "speculative lifetime outside bounded host ticks",
            ));
        }
        let deadline = now
            .checked_add(ttl)
            .ok_or_else(|| error("resource_limit", "speculative deadline overflow"))?;
        if self.speculative_reservations(now)? >= MAX_SPECULATIVE_SESSIONS {
            return Err(error("resource_limit", "speculative session limit reached"));
        }
        let lease = Arc::new(Lease {
            authority: self.authority.clone(),
            owner: client.id,
            deadline,
            cancel: Cancellation::default(),
            retained: AtomicBool::new(true),
        });
        self.speculative.push(Arc::downgrade(&lease));
        Ok(SpeculativeSession {
            lease,
            base: self.base(),
            state: Some(WorkingState {
                source: self.source.clone(),
                draft: None,
                prepared: None,
            }),
        })
    }
    pub fn promote(
        &mut self,
        client: &EditClient,
        branch: &mut SpeculativeSession,
        expected: &Base,
        now: u64,
    ) -> Result<Base> {
        // Foreign clients must not expire, cancel or consume another owner.
        if !self.owns(client)
            || !Arc::ptr_eq(&self.authority, &branch.lease.authority)
            || branch.lease.owner != client.id
        {
            return Err(error(
                "ownership",
                "speculative session belongs to another owner",
            ));
        }
        self.speculative_reservations(now)?;
        if branch.lease.cancel.is_cancelled() {
            branch.cancel();
            return Err(error(
                "cancelled",
                "speculative session cancelled or expired",
            ));
        }
        if expected != branch.base() || *expected != self.base() {
            return Err(error(
                "stale_base",
                "speculative source digest or publication epoch changed",
            ));
        }
        let state = branch
            .state
            .as_mut()
            .ok_or_else(|| error("ownership", "speculative session disposed"))?;
        let prepared = state
            .prepared
            .take()
            .ok_or_else(|| error("unchecked", "check the candidate before promotion"))?;
        let result = self.publish_prepared(prepared, now, &branch.lease.cancel);
        if result.is_ok() || branch.lease.cancel.is_cancelled() {
            branch.cancel();
        }
        result?;
        Ok(self.base())
    }
}
impl Drop for EditSession {
    fn drop(&mut self) {
        for lease in self.speculative.iter().filter_map(Weak::upgrade) {
            lease.cancel.cancel();
        }
    }
}
