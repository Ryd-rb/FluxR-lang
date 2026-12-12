//! Atomic, bounded batches over one checked unsigned signature.
use super::diagnostics::DiagnosticCode;
use super::{BoundU64Binary, ExecutionRoute, FallbackReason, Limits, Module, Workspace};
use crate::Error;
use std::sync::atomic::AtomicBool;

/// Maximum contiguous row count, including portable fallback.
pub const MAX_BATCH_ROWS: usize = 65_536;
/// Maximum sum of reserved per-row instruction budgets. Speculative native
/// failure can replay one row, so attempted source-instruction fuel is at most
/// twice this bound, in addition to the bounded per-row boundary work.
pub const MAX_BATCH_INSTRUCTIONS: u64 = 67_108_864;

#[derive(Clone, Copy, Debug)]
pub struct BatchLimits {
    /// Each row has an independent checked instruction/cell/frame budget.
    pub per_row: Limits,
    /// Admission reserves `rows * per_row.instructions`, not actual usage.
    /// The fixed MAX_BATCH_INSTRUCTIONS ceiling applies even above this value.
    pub total_instructions: u64,
}

impl Default for BatchLimits {
    fn default() -> Self {
        Self {
            per_row: Limits::default(),
            total_instructions: MAX_BATCH_INSTRUCTIONS,
        }
    }
}

#[derive(Debug)]
pub struct BatchError {
    /// None for entry, shape, reservation or scratch allocation rejection;
    /// otherwise the first failing zero-based row in source order.
    pub row: Option<usize>,
    pub error: Error,
}

impl std::fmt::Display for BatchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if let Some(row) = self.row {
            write!(f, "batch row {row}: ")?;
        }
        self.error.fmt(f)
    }
}

impl std::error::Error for BatchError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.error)
    }
}

#[derive(Debug)]
pub struct BatchOutcome {
    pub result: Result<(), BatchError>,
    /// Portable also covers a native decline followed by checked row replay.
    pub route: ExecutionRoute,
    /// Actual generated-code entries, not rows, preparations or replay calls.
    pub native_crossings: u8,
    pub fallback: Option<FallbackReason>,
}

/// Caller-owned private staging; no partial output can be observed through it.
/// Capacity is reused. Separate concurrent calls require separate workspaces.
#[derive(Default)]
pub struct BatchWorkspace {
    staging: Vec<u64>,
    portable: Workspace,
}

impl BatchWorkspace {
    pub fn scratch_capacity(&self) -> usize {
        self.staging.capacity()
    }
}

/// An immutable generation-pinned signature and an optional owned batch page.
/// Native eligibility is restricted to checked, one-block, call-free Plans.
/// Other pure exports keep their original bounded portable row evaluator.
pub struct BoundU64BinaryBatch<'module> {
    scalar: BoundU64Binary<'module>,
    #[cfg(all(
        feature = "typed-jit",
        target_arch = "x86_64",
        any(target_os = "windows", all(target_os = "linux", target_env = "gnu"))
    ))]
    native: Option<super::typed_jit::U64BinaryBatch>,
}

impl Module {
    /// Bind without preparing a scalar native page. Host-service exports are
    /// rejected transitively because their effects cannot be atomically staged.
    pub fn bind_u64_binary_batch(
        &self,
        export: &str,
        generation: u64,
    ) -> Result<BoundU64BinaryBatch<'_>, Error> {
        let scalar = self.bind_u64_binary_portable(export, generation)?;
        if self.export_uses_host(export) {
            return Err(Error::coded(
                DiagnosticCode::Check,
                "bound batch requires a pure export",
            ));
        }
        Ok(BoundU64BinaryBatch {
            #[cfg(all(
                feature = "typed-jit",
                target_arch = "x86_64",
                any(target_os = "windows", all(target_os = "linux", target_env = "gnu"))
            ))]
            native: super::typed_jit::U64BinaryBatch::compile(self, scalar.prepared.function),
            scalar,
        })
    }
}

impl BoundU64BinaryBatch<'_> {
    /// Emitted batch body bytes, excluding mapping slack and unwind metadata.
    /// Binding owns only this page; it does not compile a scalar entry.
    pub fn code_bytes(&self) -> usize {
        #[cfg(all(
            feature = "typed-jit",
            target_arch = "x86_64",
            any(target_os = "windows", all(target_os = "linux", target_env = "gnu"))
        ))]
        return self.native.as_ref().map_or(0, |native| native.code_bytes());
        #[cfg(not(all(
            feature = "typed-jit",
            target_arch = "x86_64",
            any(target_os = "windows", all(target_os = "linux", target_env = "gnu"))
        )))]
        0
    }

    /// Check generation, then entry cancellation, lengths and total reservation.
    /// Cancellation is sampled once, as in the bound scalar contract. A later
    /// change cannot interrupt or retroactively cancel the bounded batch.
    /// Inputs may alias each other. Rust's exclusive output borrow forbids
    /// output/input overlap. Output is copied only after every row succeeds;
    /// all failures, including failed-row replay, leave it entirely unchanged.
    /// Empty batches succeed without entering an evaluator or native code.
    pub fn run_with_route(
        &self,
        x: &[u64],
        y: &[u64],
        output: &mut [u64],
        limits: BatchLimits,
        current_generation: u64,
        cancel: &AtomicBool,
        workspace: &mut BatchWorkspace,
    ) -> BatchOutcome {
        self.run(
            x,
            y,
            output,
            limits,
            current_generation,
            cancel,
            workspace,
            true,
        )
    }

    /// Identical admission and atomic publication, with no native entry.
    pub fn run_portable_with(
        &self,
        x: &[u64],
        y: &[u64],
        output: &mut [u64],
        limits: BatchLimits,
        current_generation: u64,
        cancel: &AtomicBool,
        workspace: &mut BatchWorkspace,
    ) -> BatchOutcome {
        self.run(
            x,
            y,
            output,
            limits,
            current_generation,
            cancel,
            workspace,
            false,
        )
    }

    fn run(
        &self,
        x: &[u64],
        y: &[u64],
        output: &mut [u64],
        limits: BatchLimits,
        current_generation: u64,
        cancel: &AtomicBool,
        workspace: &mut BatchWorkspace,
        _native: bool,
    ) -> BatchOutcome {
        let reject = |error| BatchOutcome {
            result: Err(BatchError { row: None, error }),
            route: ExecutionRoute::Portable,
            native_crossings: 0,
            fallback: Some(FallbackReason::InvocationRejected),
        };
        if let Err(error) = self.scalar.check_controls(current_generation, cancel) {
            return reject(error);
        }
        if x.len() != y.len() || x.len() != output.len() {
            return reject(Error::coded(
                DiagnosticCode::TypeMismatch,
                "bound batch input and output lengths differ",
            ));
        }
        if x.len() > MAX_BATCH_ROWS
            || (x.len() as u64)
                .checked_mul(limits.per_row.instructions)
                .is_none_or(|total| total > limits.total_instructions.min(MAX_BATCH_INSTRUCTIONS))
        {
            return reject(Error::coded(
                DiagnosticCode::ResourceExhaustion,
                "bound batch total work limit exceeded",
            ));
        }
        if x.is_empty() {
            return BatchOutcome {
                result: Ok(()),
                route: ExecutionRoute::Portable,
                native_crossings: 0,
                fallback: None,
            };
        }
        let staging = &mut workspace.staging;
        if staging.len() < x.len() {
            if staging.try_reserve_exact(x.len() - staging.len()).is_err() {
                return reject(Error::coded(
                    DiagnosticCode::ResourceExhaustion,
                    "bound batch scratch allocation failed",
                ));
            }
            staging.resize(x.len(), 0);
        }
        let staging = &mut staging[..x.len()];
        #[allow(unused_mut)]
        let mut outcome = BatchOutcome {
            result: Ok(()),
            route: ExecutionRoute::Portable,
            native_crossings: 0,
            fallback: if !_native {
                None
            } else if !cfg!(feature = "typed-jit") {
                Some(FallbackReason::FeatureDisabled)
            } else if !cfg!(all(
                target_arch = "x86_64",
                any(
                    target_os = "windows",
                    all(target_os = "linux", target_env = "gnu")
                )
            )) {
                Some(FallbackReason::PlatformUnsupported)
            } else {
                Some(FallbackReason::PreparationUnavailableUnclassified)
            },
        };
        #[allow(unused_mut)]
        let mut first = 0;
        #[cfg(all(
            feature = "typed-jit",
            target_arch = "x86_64",
            any(target_os = "windows", all(target_os = "linux", target_env = "gnu"))
        ))]
        if _native && let Some(native) = &self.native {
            outcome.fallback = Some(FallbackReason::InvocationDeclinedUnclassified);
            if let Some(completed) = native.run(x, y, staging, limits.per_row) {
                outcome.native_crossings = 1;
                if completed == x.len() {
                    output.copy_from_slice(staging);
                    outcome.route = ExecutionRoute::TypedJit;
                    outcome.fallback = None;
                    return outcome;
                }
                // Native code stores only private prefixes and returns the
                // first declined row. Replay starts there, preserving exact
                // portable errors without reexecuting earlier successful rows.
                first = if completed < x.len() { completed } else { 0 };
            }
        }
        for row in first..x.len() {
            match self
                .scalar
                .run_portable(x[row], y[row], limits.per_row, &mut workspace.portable)
            {
                Ok(value) => staging[row] = value,
                Err(error) => {
                    outcome.result = Err(BatchError {
                        row: Some(row),
                        error,
                    });
                    return outcome;
                }
            }
        }
        output.copy_from_slice(staging);
        outcome
    }
}
