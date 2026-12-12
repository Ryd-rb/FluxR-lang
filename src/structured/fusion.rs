//! Opt-in full-traversal pipelines. No interstage observers are accepted.
use super::compile::{Op, Operand};
use super::diagnostics::DiagnosticCode;
use super::{
    BatchLimits, Binary, BoundU64Binary, ExecutionRoute, MAX_BATCH_INSTRUCTIONS, MAX_BATCH_ROWS,
    Module, Workspace,
};
use crate::Error;
use std::sync::atomic::AtomicBool;

/// Why the sole proven fusion rule was not used. Binding still retains the
/// original checked, stage-major portable evaluation for pure binary exports.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FusionRefusal {
    NotExactUnsignedAdd,
    FeatureDisabled,
    PlatformUnsupported,
    PreparationUnavailable,
    LimitsInsufficient,
    NativeTrap,
    ExplicitUnfused,
    InvocationRejected,
}

#[derive(Debug)]
pub struct PipelineError {
    /// Zero-based stage and row; both absent for admission/allocation failures.
    pub stage: Option<usize>,
    pub row: Option<usize>,
    pub error: Error,
}

impl std::fmt::Display for PipelineError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if let (Some(stage), Some(row)) = (self.stage, self.row) {
            write!(f, "pipeline stage {stage} row {row}: ")?;
        }
        self.error.fmt(f)
    }
}
impl std::error::Error for PipelineError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.error)
    }
}

#[derive(Debug)]
pub struct PipelineOutcome {
    pub result: Result<(), PipelineError>,
    pub route: ExecutionRoute,
    /// Actual generated-code entries, including a failed speculative entry.
    pub native_crossings: u8,
    pub fusion_refusal: Option<FusionRefusal>,
    /// Compared with full unfused evaluation; zero on replay or empty input.
    pub eliminated_materializations: u8,
    /// Eliminated intermediate u64 writes plus reads, excluding final staging.
    pub eliminated_intermediate_bytes: usize,
}

/// Private final staging is always required for atomic publication. The
/// intermediate is allocated lazily only for an unfused run or native replay.
/// Reuse retains capacity; concurrent calls require separate workspaces.
#[derive(Default)]
pub struct PipelineWorkspace {
    staging: Vec<u64>,
    intermediate: Vec<u64>,
    portable: Workspace,
}
impl PipelineWorkspace {
    pub fn scratch_capacity(&self) -> usize {
        self.staging.capacity()
    }
    pub fn intermediate_capacity(&self) -> usize {
        self.intermediate.capacity()
    }
}

/// One immutable module/generation, two pure binary exports, and optionally one
/// fused code page. This API has one entry cancellation snapshot for the whole
/// operation. It does not compose independently cancelled batch invocations.
/// Short-circuit consumers and interstage callbacks/observations are outside
/// this contract and cannot be supplied. Effects are rejected at binding.
pub struct BoundU64BinaryPipeline<'module> {
    stages: [BoundU64Binary<'module>; 2],
    refusal: Option<FusionRefusal>,
    #[cfg(all(
        feature = "typed-jit",
        target_arch = "x86_64",
        any(target_os = "windows", all(target_os = "linux", target_env = "gnu"))
    ))]
    native: Option<super::typed_jit::U64AddPipeline>,
}

impl Module {
    /// Prepare a pipeline `second(first(x[row], y[row]), z[row])` with full
    /// stage-major traversal. Only two exact checked unsigned additions fuse.
    /// Other pure binary-u64 exports keep the checked unfused implementation.
    /// Binding neither compiles scalar pages nor changes default execution.
    pub fn bind_u64_binary_pipeline(
        &self,
        first: &str,
        second: &str,
        generation: u64,
    ) -> Result<BoundU64BinaryPipeline<'_>, Error> {
        let a = self.bind_u64_binary_portable(first, generation)?;
        let b = self.bind_u64_binary_portable(second, generation)?;
        if self.export_uses_host(first) || self.export_uses_host(second) {
            return Err(Error::coded(
                DiagnosticCode::Check,
                "bound pipeline requires pure exports",
            ));
        }
        let exact = |index: usize| {
            let code = &self.code[index];
            // These are the compiler's compact two-operand instructions, with
            // source fuel preserved. No calls, extra statements or branches.
            code.slots == 2
                && code.ops.len() == 2
                && matches!(
                    &code.ops[0].op,
                    Op::BinaryOperands(Binary::Add, Operand::Local(0), Operand::Local(1))
                )
                && code.ops[0].fuel == 3
                && matches!(code.ops[1].op, Op::Return)
                && code.ops[1].fuel == 1
        };
        let eligible = exact(a.prepared.function) && exact(b.prepared.function);
        #[allow(unused_mut)]
        let mut refusal = if !eligible {
            Some(FusionRefusal::NotExactUnsignedAdd)
        } else if !cfg!(feature = "typed-jit") {
            Some(FusionRefusal::FeatureDisabled)
        } else if !cfg!(all(
            target_arch = "x86_64",
            any(
                target_os = "windows",
                all(target_os = "linux", target_env = "gnu")
            )
        )) {
            Some(FusionRefusal::PlatformUnsupported)
        } else {
            Some(FusionRefusal::PreparationUnavailable)
        };
        #[cfg(all(
            feature = "typed-jit",
            target_arch = "x86_64",
            any(target_os = "windows", all(target_os = "linux", target_env = "gnu"))
        ))]
        let native = if eligible {
            let native = super::typed_jit::U64AddPipeline::compile(
                self,
                [a.prepared.function, b.prepared.function],
            );
            if native.is_some() {
                refusal = None;
            }
            native
        } else {
            None
        };
        Ok(BoundU64BinaryPipeline {
            stages: [a, b],
            refusal,
            #[cfg(all(
                feature = "typed-jit",
                target_arch = "x86_64",
                any(target_os = "windows", all(target_os = "linux", target_env = "gnu"))
            ))]
            native,
        })
    }
}

impl BoundU64BinaryPipeline<'_> {
    pub fn preparation_refusal(&self) -> Option<FusionRefusal> {
        self.refusal
    }
    /// Exact emitted body bytes, excluding mapping slack/unwind metadata.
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

    /// Generation, entry cancellation, lengths, and both stage reservations are
    /// checked in that order before execution. Reservation is the sum of both
    /// `rows * per_row.instructions`, capped by MAX_BATCH_INSTRUCTIONS, and
    /// each stage also obeys its own total_instructions. Pure native failure
    /// can replay both stages: attempted source fuel is at most twice the
    /// combined reservation, plus bounded boundary/loop work. Each row keeps
    /// independent instruction/cell/frame limits in each stage. All failures
    /// leave output unchanged. Inputs may overlap each other; safe Rust forbids
    /// output/input overlap. Scratch is bounded to two MAX_BATCH_ROWS vectors.
    #[allow(clippy::too_many_arguments)]
    pub fn run_with_route(
        &self,
        x: &[u64],
        y: &[u64],
        z: &[u64],
        output: &mut [u64],
        limits: [BatchLimits; 2],
        current_generation: u64,
        cancel: &AtomicBool,
        workspace: &mut PipelineWorkspace,
    ) -> PipelineOutcome {
        self.run(
            x,
            y,
            z,
            output,
            limits,
            current_generation,
            cancel,
            workspace,
            true,
        )
    }

    /// Checked stage-major oracle; never prepares or enters native code.
    #[allow(clippy::too_many_arguments)]
    pub fn run_unfused_with(
        &self,
        x: &[u64],
        y: &[u64],
        z: &[u64],
        output: &mut [u64],
        limits: [BatchLimits; 2],
        current_generation: u64,
        cancel: &AtomicBool,
        workspace: &mut PipelineWorkspace,
    ) -> PipelineOutcome {
        self.run(
            x,
            y,
            z,
            output,
            limits,
            current_generation,
            cancel,
            workspace,
            false,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn run(
        &self,
        x: &[u64],
        y: &[u64],
        z: &[u64],
        output: &mut [u64],
        limits: [BatchLimits; 2],
        current_generation: u64,
        cancel: &AtomicBool,
        workspace: &mut PipelineWorkspace,
        native: bool,
    ) -> PipelineOutcome {
        let reject = |error| PipelineOutcome {
            result: Err(PipelineError {
                stage: None,
                row: None,
                error,
            }),
            route: ExecutionRoute::Portable,
            native_crossings: 0,
            fusion_refusal: Some(FusionRefusal::InvocationRejected),
            eliminated_materializations: 0,
            eliminated_intermediate_bytes: 0,
        };
        // Both stages were bound together to the same module and generation.
        // Sample cancellation exactly once, including all portable replay.
        if let Err(error) = self.stages[0].check_controls(current_generation, cancel) {
            return reject(error);
        }
        let n = x.len();
        if n != y.len() || n != z.len() || n != output.len() {
            return reject(Error::coded(
                DiagnosticCode::TypeMismatch,
                "bound pipeline lengths differ",
            ));
        }
        let totals = limits.map(|limit| (n as u64).checked_mul(limit.per_row.instructions));
        if n > MAX_BATCH_ROWS
            || totals.iter().zip(limits).any(|(total, limit)| {
                total.is_none_or(|t| t > limit.total_instructions.min(MAX_BATCH_INSTRUCTIONS))
            })
            || totals[0]
                .and_then(|a| totals[1].and_then(|b| a.checked_add(b)))
                .is_none_or(|total| total > MAX_BATCH_INSTRUCTIONS)
        {
            return reject(Error::coded(
                DiagnosticCode::ResourceExhaustion,
                "bound pipeline total work limit exceeded",
            ));
        }
        let mut outcome = PipelineOutcome {
            result: Ok(()),
            route: ExecutionRoute::Portable,
            native_crossings: 0,
            fusion_refusal: if native {
                self.refusal
            } else {
                Some(FusionRefusal::ExplicitUnfused)
            },
            eliminated_materializations: 0,
            eliminated_intermediate_bytes: 0,
        };
        if n == 0 {
            outcome.fusion_refusal = None;
            return outcome;
        }
        if grow(&mut workspace.staging, n).is_err() {
            return reject(allocation_error());
        }
        #[cfg(all(
            feature = "typed-jit",
            target_arch = "x86_64",
            any(target_os = "windows", all(target_os = "linux", target_env = "gnu"))
        ))]
        if native && let Some(kernel) = &self.native {
            match kernel.run(
                x,
                y,
                z,
                &mut workspace.staging[..n],
                limits.map(|l| l.per_row),
            ) {
                None => outcome.fusion_refusal = Some(FusionRefusal::LimitsInsufficient),
                Some(success) => {
                    outcome.native_crossings = 1;
                    if success {
                        output.copy_from_slice(&workspace.staging[..n]);
                        outcome.route = ExecutionRoute::TypedJit;
                        outcome.fusion_refusal = None;
                        outcome.eliminated_materializations = 1;
                        outcome.eliminated_intermediate_bytes = n * 16;
                        return outcome;
                    }
                    outcome.fusion_refusal = Some(FusionRefusal::NativeTrap);
                }
            }
        }
        if grow(&mut workspace.intermediate, n).is_err() {
            // Preserve an already observed speculative native crossing.
            outcome.result = Err(PipelineError {
                stage: None,
                row: None,
                error: allocation_error(),
            });
            return outcome;
        }
        // Preserve the original stage-major first failure and diagnostics.
        for row in 0..n {
            match self.stages[0].run_portable(
                x[row],
                y[row],
                limits[0].per_row,
                &mut workspace.portable,
            ) {
                Ok(value) => workspace.intermediate[row] = value,
                Err(error) => {
                    outcome.result = Err(PipelineError {
                        stage: Some(0),
                        row: Some(row),
                        error,
                    });
                    return outcome;
                }
            }
        }
        for row in 0..n {
            match self.stages[1].run_portable(
                workspace.intermediate[row],
                z[row],
                limits[1].per_row,
                &mut workspace.portable,
            ) {
                Ok(value) => workspace.staging[row] = value,
                Err(error) => {
                    outcome.result = Err(PipelineError {
                        stage: Some(1),
                        row: Some(row),
                        error,
                    });
                    return outcome;
                }
            }
        }
        output.copy_from_slice(&workspace.staging[..n]);
        outcome
    }
}

fn grow(values: &mut Vec<u64>, n: usize) -> Result<(), ()> {
    if values.len() < n {
        values.try_reserve_exact(n - values.len()).map_err(|_| ())?;
        values.resize(n, 0);
    }
    Ok(())
}
fn allocation_error() -> Error {
    Error::coded(
        DiagnosticCode::ResourceExhaustion,
        "bound pipeline scratch allocation failed",
    )
}
