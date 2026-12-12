//! Atomic, bounded batches over one checked unsigned signature.
use super::diagnostics::DiagnosticCode;
use super::{BoundU64Binary, ExecutionRoute, FallbackReason, Limits, Module, Workspace};
use crate::Error;
use std::sync::atomic::AtomicBool;

#[cfg(all(
    feature = "typed-jit",
    target_arch = "x86_64",
    any(target_os = "windows", all(target_os = "linux", target_env = "gnu"))
))]
mod simd;

#[derive(Clone, Copy)]
enum Dispatch {
    Portable,
    ScalarNative,
    Simd,
}

/// Why the opt-in AVX2 rule was declined. The checked scalar route remains usable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BatchSimdRefusal {
    NotExactUnsignedAdd,
    FeatureDisabled,
    PlatformUnsupported,
    CpuUnsupported,
    PreparationUnavailable,
    TooShort,
    LimitsInsufficient,
    NativeTrap,
    InvocationRejected,
}

/// Separate observability for a precompiled SIMD attempt. It never counts as a
/// generated-code crossing; inspect `batch` for scalar fallback and its result.
#[derive(Debug)]
pub struct BatchSimdOutcome {
    pub batch: BatchOutcome,
    /// Actual AVX2 kernel entries, including an entry that found an overflow.
    pub simd_crossings: u8,
    pub simd_refusal: Option<BatchSimdRefusal>,
}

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
    exact_add: bool,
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
            exact_add: super::fusion::exact_unsigned_add(self, scalar.prepared.function),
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
            Dispatch::ScalarNative,
        )
        .batch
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
            Dispatch::Portable,
        )
        .batch
    }

    /// Opt-in checked AVX2 addition over at least four rows. Uses the same
    /// entry controls, total reservation, private staging and source resource
    /// admission as `run_with_route`. Only exact `x + y` exports qualify.
    /// AVX2 is detected at runtime; unaligned inputs and scalar tails are valid.
    /// Successful SIMD work is classified as `PrecompiledScan`, with no JIT
    /// crossing. Overflow replays the earliest failed row privately for its
    /// exact checked error. Refusals retain the existing scalar batch route.
    /// Use `run_with_route` to force this opt-in route off.
    #[allow(clippy::too_many_arguments)]
    pub fn run_simd_with_route(
        &self,
        x: &[u64],
        y: &[u64],
        output: &mut [u64],
        limits: BatchLimits,
        current_generation: u64,
        cancel: &AtomicBool,
        workspace: &mut BatchWorkspace,
    ) -> BatchSimdOutcome {
        self.run(
            x,
            y,
            output,
            limits,
            current_generation,
            cancel,
            workspace,
            Dispatch::Simd,
        )
    }

    // Each entry supplies a constant dispatch. Specialize here so the scalar
    // APIs can return BatchOutcome directly, without copying a SIMD wrapper.
    #[inline(always)]
    fn run(
        &self,
        x: &[u64],
        y: &[u64],
        output: &mut [u64],
        limits: BatchLimits,
        current_generation: u64,
        cancel: &AtomicBool,
        workspace: &mut BatchWorkspace,
        dispatch: Dispatch,
    ) -> BatchSimdOutcome {
        let _native = !matches!(dispatch, Dispatch::Portable);
        let wants_simd = matches!(dispatch, Dispatch::Simd);
        let reject = |error| BatchSimdOutcome {
            batch: BatchOutcome {
                result: Err(BatchError { row: None, error }),
                route: ExecutionRoute::Portable,
                native_crossings: 0,
                fallback: Some(FallbackReason::InvocationRejected),
            },
            simd_crossings: 0,
            simd_refusal: wants_simd.then_some(BatchSimdRefusal::InvocationRejected),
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
            return BatchSimdOutcome {
                batch: BatchOutcome {
                    result: Ok(()),
                    route: ExecutionRoute::Portable,
                    native_crossings: 0,
                    fallback: None,
                },
                simd_crossings: 0,
                simd_refusal: None,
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
        let mut simd_crossings = 0;
        #[allow(unused_mut)]
        let mut simd_refusal = if !wants_simd {
            None
        } else if !self.exact_add {
            Some(BatchSimdRefusal::NotExactUnsignedAdd)
        } else if x.len() < 4 {
            Some(BatchSimdRefusal::TooShort)
        } else if !cfg!(feature = "typed-jit") {
            Some(BatchSimdRefusal::FeatureDisabled)
        } else if !cfg!(all(
            target_arch = "x86_64",
            any(
                target_os = "windows",
                all(target_os = "linux", target_env = "gnu")
            )
        )) {
            Some(BatchSimdRefusal::PlatformUnsupported)
        } else {
            Some(BatchSimdRefusal::PreparationUnavailable)
        };
        #[allow(unused_mut)]
        let mut first = 0;
        #[cfg(all(
            feature = "typed-jit",
            target_arch = "x86_64",
            any(target_os = "windows", all(target_os = "linux", target_env = "gnu"))
        ))]
        if wants_simd && self.exact_add && x.len() >= 4 {
            if !std::is_x86_feature_detected!("avx2") {
                simd_refusal = Some(BatchSimdRefusal::CpuUnsupported);
            } else if let Some(native) = &self.native {
                if !native.admits(limits.per_row) {
                    simd_refusal = Some(BatchSimdRefusal::LimitsInsufficient);
                } else {
                    // SAFETY: Runtime AVX2 detection precedes this entry. Shared
                    // admission and equal-length exclusive staging were checked
                    // above; the bounded kernel accepts unaligned slice starts.
                    let completed = unsafe { simd::add(x, y, staging) };
                    simd_crossings = 1;
                    if completed == x.len() {
                        output.copy_from_slice(staging);
                        outcome.route = ExecutionRoute::PrecompiledScan;
                        outcome.fallback = None;
                        return BatchSimdOutcome {
                            batch: outcome,
                            simd_crossings,
                            simd_refusal: None,
                        };
                    }
                    simd_refusal = Some(BatchSimdRefusal::NativeTrap);
                    outcome.fallback = Some(FallbackReason::InvocationDeclinedUnclassified);
                    first = completed;
                }
            }
        }
        #[cfg(all(
            feature = "typed-jit",
            target_arch = "x86_64",
            any(target_os = "windows", all(target_os = "linux", target_env = "gnu"))
        ))]
        if _native
            && simd_crossings == 0
            && let Some(native) = &self.native
        {
            outcome.fallback = Some(FallbackReason::InvocationDeclinedUnclassified);
            if let Some(completed) = native.run(x, y, staging, limits.per_row) {
                outcome.native_crossings = 1;
                if completed == x.len() {
                    output.copy_from_slice(staging);
                    outcome.route = ExecutionRoute::TypedJit;
                    outcome.fallback = None;
                    return BatchSimdOutcome {
                        batch: outcome,
                        simd_crossings,
                        simd_refusal,
                    };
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
                    return BatchSimdOutcome {
                        batch: outcome,
                        simd_crossings,
                        simd_refusal,
                    };
                }
            }
        }
        output.copy_from_slice(staging);
        BatchSimdOutcome {
            batch: outcome,
            simd_crossings,
            simd_refusal,
        }
    }
}
