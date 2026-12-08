//! Pure checked transformations prepared without access to host callbacks.
use crate::{Fault, Result, state_schema::Schema};
use fluxr::{
    runtime::{PinnedSnapshot, Runtime},
    structured::{Limits, SourceDocument, Value},
};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

#[derive(Clone, Default)]
pub struct Cancellation(Arc<AtomicBool>);
impl Cancellation {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Release);
    }
    pub fn check(&self) -> Result<()> {
        if self.0.load(Ordering::Acquire) {
            Err(Fault::new("cancelled", "migration", "migration cancelled"))
        } else {
            Ok(())
        }
    }
}
pub struct Migration {
    snapshot: PinnedSnapshot,
    export: String,
    pub from: Schema,
    pub to: Schema,
    limits: Limits,
}
impl Migration {
    pub fn reserved_instructions(&self) -> u64 {
        self.limits.instructions
    }
    pub fn prepare(
        source: &str,
        export: &str,
        from: Schema,
        to: Schema,
        limits: Limits,
    ) -> Result<Self> {
        from.fingerprint()?;
        to.fingerprint()?;
        if source.len() > 1024 * 1024
            || limits.instructions == 0
            || limits.instructions > 1_000_000
            || limits.cells == 0
            || limits.cells > 65_536
            || limits.frames == 0
            || limits.frames > 64
        {
            return Err(Fault::new(
                "migration_budget",
                "migration",
                "bounded paused policy exceeded",
            ));
        }
        let doc = SourceDocument::parse(source).map_err(Fault::checked)?;
        if doc.has_native_items() {
            return Err(Fault::new(
                "migration_purity",
                "migration",
                "native extensions forbidden",
            ));
        }
        let runtime = Runtime::new();
        let info = runtime
            .install("migration", None, source)
            .map_err(Fault::runtime)?;
        if !info.inputs.is_empty()
            || !info.host_requirements.is_empty()
            || !info.exports.contains_key(export)
        {
            return Err(Fault::new(
                "migration_purity",
                "migration",
                "migration must be a pure checked export",
            ));
        }
        let snapshot = runtime
            .capture_pinned(&runtime.snapshot("migration").map_err(Fault::runtime)?.pin())
            .map_err(|e| Fault::runtime(e.error))?;
        Ok(Self {
            snapshot,
            export: export.into(),
            from,
            to,
            limits,
        })
    }
    pub fn run(&self, value: &Value, cancellation: &Cancellation) -> Result<Value> {
        cancellation.check()?;
        self.from.validate(value)?;
        // The first checked trap (including fuel exhaustion) is returned intact.
        let result = self
            .snapshot
            .snapshot()
            .prepare_export(&self.export)
            .map_err(Fault::runtime)?
            .call(&[], &[value.clone()], self.limits)
            .map_err(Fault::runtime)?
            .value;
        cancellation.check()?;
        self.to.validate(&result)?;
        Ok(result)
    }
}

/// Share with an operator before entering the exclusive paused operation.
/// Cancellation is cooperative between bounded checked calls; fuel bounds each
/// call. No unbounded VM interruption or wall-clock deadline is claimed.
#[derive(Clone, Default)]
pub struct Progress(Arc<ProgressInner>);
#[derive(Default)]
struct ProgressInner {
    phase: std::sync::atomic::AtomicUsize,
    completed: std::sync::atomic::AtomicUsize,
}
impl Progress {
    pub fn inspect(&self) -> (&'static str, usize) {
        let phase = match self.0.phase.load(Ordering::Acquire) {
            0 => "prepared",
            1 => "paused",
            2 => "migrating",
            3 => "committed",
            _ => "failed",
        };
        (phase, self.0.completed.load(Ordering::Acquire))
    }
    pub(crate) fn phase(&self, n: usize) {
        self.0.phase.store(n, Ordering::Release);
    }
    pub(crate) fn advance(&self) {
        self.0.completed.fetch_add(1, Ordering::AcqRel);
    }
}
