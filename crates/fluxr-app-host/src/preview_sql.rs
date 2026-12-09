use anyhow::{Result, bail, ensure};
use rusqlite::{
    Connection,
    hooks::{AuthAction, AuthContext, Authorization},
};
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicU8, AtomicU32, Ordering},
    },
    time::{Duration, Instant},
};

const QUANTUM: u32 = 128;
const ACTIVE: u8 = 0;
const CANCELLED: u8 = 1;
const LIMITED: u8 = 2;
const FINISHED: u8 = 3;
pub(super) const DEFAULT_WORK: u32 = 2_000_000;
pub(super) const DEFAULT_DEADLINE: Duration = Duration::from_secs(2);

/// A cancellation handle addresses one trial even if its owner has moved on.
pub struct PreviewAttempt {
    state: AtomicU8,
    remaining: AtomicU32,
    deadline: Instant,
}

impl PreviewAttempt {
    pub fn cancel(&self) -> bool {
        self.transition(CANCELLED)
    }

    fn transition(&self, to: u8) -> bool {
        self.state
            .compare_exchange(ACTIVE, to, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }

    pub(super) fn check(&self) -> Result<()> {
        if Instant::now() >= self.deadline {
            self.transition(LIMITED);
        }
        match self.state.load(Ordering::Acquire) {
            ACTIVE => Ok(()),
            CANCELLED => bail!("cancelled: preview was cancelled"),
            LIMITED => bail!("resource_limit: preview work or deadline exceeded"),
            _ => bail!("Preview already finished"),
        }
    }

    fn charge(&self) -> Result<()> {
        if self
            .remaining
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |left| {
                left.checked_sub(QUANTUM)
            })
            .is_err()
        {
            self.transition(LIMITED);
        }
        self.check()
    }

    pub(super) fn finish(&self) -> Result<()> {
        self.check()?;
        if self.transition(FINISHED) {
            Ok(())
        } else {
            self.check()
        }
    }
}

#[derive(Clone, Default)]
pub struct PreviewControl(Arc<Mutex<Option<Arc<PreviewAttempt>>>>);
impl PreviewControl {
    pub fn active(&self) -> Option<Arc<PreviewAttempt>> {
        self.0.lock().unwrap().clone()
    }
    pub(super) fn begin(&self, work: u32, duration: Duration) -> Result<Registration> {
        let mut slot = self.0.lock().unwrap();
        ensure!(slot.is_none(), "Nested development preview");
        let attempt = Arc::new(PreviewAttempt {
            state: AtomicU8::new(ACTIVE),
            remaining: AtomicU32::new(work),
            deadline: Instant::now() + duration,
        });
        *slot = Some(attempt.clone());
        Ok(Registration {
            control: self.clone(),
            attempt,
        })
    }
}
pub(super) struct Registration {
    control: PreviewControl,
    pub(super) attempt: Arc<PreviewAttempt>,
}
impl Drop for Registration {
    fn drop(&mut self) {
        self.attempt.transition(FINISHED);
        self.control.0.lock().unwrap().take();
    }
}

/// Sole owner of the private app connection's authorizer. The ordinary policy
/// is SQLite's default. Hold the guard across prepare, reprepare and stepping,
/// then restore that policy before executing any host-owned savepoint SQL.
pub(super) struct ReadPolicy<'a>(&'a Connection);

impl<'a> ReadPolicy<'a> {
    pub(super) fn enter(db: &'a Connection, attempt: &Arc<PreviewAttempt>) -> Result<Self> {
        // Charge even very short statements that never reach a callback.
        attempt.charge()?;
        let attempt = attempt.clone();
        db.authorizer(Some(authorize));
        db.progress_handler(QUANTUM as i32, Some(move || attempt.charge().is_err()));
        Ok(Self(db))
    }
}

impl Drop for ReadPolicy<'_> {
    fn drop(&mut self) {
        self.0.progress_handler(0, None::<fn() -> bool>);
        self.0
            .authorizer(None::<fn(AuthContext<'_>) -> Authorization>);
    }
}

fn authorize(context: AuthContext<'_>) -> Authorization {
    match context.action {
        AuthAction::Select | AuthAction::Read { .. } | AuthAction::Recursive => {
            Authorization::Allow
        }
        AuthAction::Function { function_name } if read_function(function_name) => {
            Authorization::Allow
        }
        _ => Authorization::Deny,
    }
}

fn read_function(name: &str) -> bool {
    // Include the four read-only scalar functions registered by open_database.
    // A new extension or application function requires explicit review.
    matches!(
        name.to_ascii_lowercase().as_str(),
        "abs"
            | "avg"
            | "coalesce"
            | "concat"
            | "concat_ws"
            | "count"
            | "date"
            | "datetime"
            | "dense_rank"
            | "first_value"
            | "format"
            | "glob"
            | "group_concat"
            | "hex"
            | "ifnull"
            | "iif"
            | "instr"
            | "json"
            | "json_array"
            | "json_array_length"
            | "json_extract"
            | "json_group_array"
            | "json_group_object"
            | "json_insert"
            | "json_object"
            | "json_patch"
            | "json_quote"
            | "json_remove"
            | "json_replace"
            | "json_set"
            | "json_type"
            | "json_valid"
            | "julianday"
            | "lag"
            | "last_value"
            | "lead"
            | "length"
            | "like"
            | "likelihood"
            | "likely"
            | "lower"
            | "ltrim"
            | "max"
            | "min"
            | "nullif"
            | "octet_length"
            | "printf"
            | "quote"
            | "rank"
            | "replace"
            | "round"
            | "row_number"
            | "rtrim"
            | "sign"
            | "strftime"
            | "string_agg"
            | "substr"
            | "substring"
            | "sum"
            | "time"
            | "total"
            | "trim"
            | "typeof"
            | "unicode"
            | "unixepoch"
            | "unlikely"
            | "upper"
            | "->"
            | "->>"
            | "single_line"
            | "unicode_fold"
            | "unicode_words"
            | "base64_json_sizes"
    )
}
