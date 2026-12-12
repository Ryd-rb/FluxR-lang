//! Explicit, bounded runtime-fact specialization for exact pure unsigned division.
//!
//! The host observes successful calls, drives synchronous preparation separately,
//! and serializes authoritative pin replacement with entry. Defaults elsewhere
//! are unchanged. Pins include both host generation and immutable revision.
use super::compile::{Op, Operand};
use super::diagnostics::DiagnosticCode;
use super::tiering::TierPin;
use super::{Binary, BoundU64Binary, Error, ExecutionRoute, Limits, Module, Workspace};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

pub const MAX_GUARD_VARIANTS: usize = 16;
pub const MAX_GUARD_CODE_BYTES: usize = 16 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GuardPolicy {
    /// Successful observations of this exact power-of-two divisor before build.
    pub min_observations: u32,
    pub max_variants: usize,
    /// At most 64 distinct divisor attempts per revision, including failures.
    pub max_preparations: u32,
    /// Emitted variant bodies, including an unpublished synchronous candidate.
    /// Excludes borrowed generic code, mapping slack, metadata and compiler scratch.
    pub max_code_bytes: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GuardRoute {
    GuardHit,
    GenericJit,
    Portable,
    /// Pin or cooperative entry cancellation rejected before either evaluator.
    Rejected,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GuardPrepareStatus {
    Ready,
    NotRecurring,
    UnsupportedDivisor,
    AlreadyReady,
    AlreadyAttempted,
    PreparationLimit,
    CodeBudget,
    Cancelled,
    Stale,
    /// Unsupported backend, compiler rejection or over-cap emitted body.
    Failed,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GuardPrepareOutcome {
    pub status: GuardPrepareStatus,
    pub elapsed_ns: u64,
    pub code_bytes: usize,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GuardResources {
    pub active_variants: usize,
    pub variant_code_bytes: usize,
    /// Borrowed module cache: eviction cannot release this separately owned code.
    pub generic_code_bytes: usize,
    pub max_code_bytes: usize,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GuardStats {
    pub hits: u64,
    pub misses: u64,
    pub rejected: u64,
    pub preparations_started: u64,
    pub preparations_failed: u64,
    pub cancelled_preparations: u64,
    pub evictions: u64,
    pub discarded_code_bytes: u64,
    pub preparation_ns: u128,
    /// All successful initial/replacement generic bindings, including lookup.
    pub baseline_preparation_ns: u128,
}

struct Candidate {
    #[cfg(all(
        feature = "typed-jit",
        target_arch = "x86_64",
        any(target_os = "windows", all(target_os = "linux", target_env = "gnu"))
    ))]
    native: super::typed_jit::Division,
}
impl Candidate {
    fn compile(_module: &Module, _function: usize, _divisor: u64, _cap: usize) -> Option<Self> {
        #[cfg(all(
            feature = "typed-jit",
            target_arch = "x86_64",
            any(target_os = "windows", all(target_os = "linux", target_env = "gnu"))
        ))]
        {
            return super::typed_jit::Division::compile(_module, _function, _divisor, _cap)
                .map(|native| Self { native });
        }
        #[cfg(not(all(
            feature = "typed-jit",
            target_arch = "x86_64",
            any(target_os = "windows", all(target_os = "linux", target_env = "gnu"))
        )))]
        None
    }
    fn code_bytes(&self) -> usize {
        #[cfg(all(
            feature = "typed-jit",
            target_arch = "x86_64",
            any(target_os = "windows", all(target_os = "linux", target_env = "gnu"))
        ))]
        {
            return self.native.code_bytes();
        }
        #[cfg(not(all(
            feature = "typed-jit",
            target_arch = "x86_64",
            any(target_os = "windows", all(target_os = "linux", target_env = "gnu"))
        )))]
        0
    }
    #[inline]
    fn run(&self, _x: u64, _limits: Limits) -> Option<u64> {
        #[cfg(all(
            feature = "typed-jit",
            target_arch = "x86_64",
            any(target_os = "windows", all(target_os = "linux", target_env = "gnu"))
        ))]
        {
            return self.native.run(_x, _limits);
        }
        #[cfg(not(all(
            feature = "typed-jit",
            target_arch = "x86_64",
            any(target_os = "windows", all(target_os = "linux", target_env = "gnu"))
        )))]
        None
    }
}
struct Variant {
    divisor: u64,
    candidate: Candidate,
}

/// One serialized owner borrowing the exact immutable module and generic code.
/// The semantic key is this module, checked export, full pin and fixed divisor;
/// there are no snapshot inputs, effects, callees or unbound semantic facts.
///
/// Active variants are FIFO, at most `max_variants`. During synchronous build
/// one unpublished candidate may coexist, with all emitted bytes still inside
/// `max_code_bytes`; scratch and RX allocation slack are not an OS memory quota.
/// Each divisor is attempted at most once until replacement, even after eviction.
/// Calls never compile. Cancellation is cooperative before entry and before/after
/// synchronous compilation; it cannot interrupt a running compiler or kernel.
pub struct GuardedU64Division<'module> {
    module: &'module Module,
    function: usize,
    baseline: BoundU64Binary<'module>,
    pin: TierPin,
    policy: GuardPolicy,
    observed: [u32; 64],
    attempted: u64,
    attempts: u32,
    variants: Vec<Variant>,
    stats: GuardStats,
}

impl Module {
    pub fn bind_guarded_u64_division(
        &self,
        export: &str,
        pin: TierPin,
        policy: GuardPolicy,
    ) -> Result<GuardedU64Division<'_>, Error> {
        GuardedU64Division::new(self, export, pin, policy)
    }
}

// Match the complete checked instruction stream, not a subtree. Released
// source readers may produce either the fused operand instruction or stack form.
pub(super) fn exact_division(module: &Module, function: usize) -> bool {
    let code = &module.code[function];
    if code.slots != 2 || code.slot_types != [super::Type::U64, super::Type::U64] {
        return false;
    }
    match &code.ops[..] {
        [binary, ret] => matches!(
            (&binary.op, binary.fuel, &ret.op, ret.fuel),
            (
                Op::BinaryOperands(Binary::Div, Operand::Local(0), Operand::Local(1)),
                3,
                Op::Return,
                1
            )
        ),
        [left, right, binary, ret] => matches!(
            (
                &left.op,
                left.fuel,
                &right.op,
                right.fuel,
                &binary.op,
                binary.fuel,
                &ret.op,
                ret.fuel
            ),
            (
                Op::Operand(Operand::Local(0)),
                1,
                Op::Operand(Operand::Local(1)),
                1,
                Op::Binary(Binary::Div),
                1,
                Op::Return,
                1
            )
        ),
        _ => false,
    }
}

impl<'module> GuardedU64Division<'module> {
    fn new(
        module: &'module Module,
        export: &str,
        pin: TierPin,
        policy: GuardPolicy,
    ) -> Result<Self, Error> {
        if policy.min_observations == 0
            || policy.max_variants == 0
            || policy.max_variants > MAX_GUARD_VARIANTS
            || policy.max_preparations > 64
            || policy.max_code_bytes > MAX_GUARD_CODE_BYTES
        {
            return Err(super::error("invalid guard policy"));
        }
        let function = Self::validate(module, export)?;
        let start = Instant::now();
        let baseline = module.bind_u64_binary(export, pin.generation)?;
        let stats = GuardStats {
            baseline_preparation_ns: start.elapsed().as_nanos(),
            ..GuardStats::default()
        };
        Ok(Self {
            module,
            function,
            baseline,
            pin,
            policy,
            observed: [0; 64],
            attempted: 0,
            attempts: 0,
            variants: Vec::with_capacity(policy.max_variants),
            stats,
        })
    }
    fn validate(module: &Module, export: &str) -> Result<usize, Error> {
        let function = module.validate_u64_binary(export)?;
        if !exact_division(module, function) {
            return Err(super::error("guard requires exact pure unsigned x / y"));
        }
        Ok(function)
    }
    /// Validation failure preserves the current target and every variant.
    /// Successful replacement immediately retires all old variant owners and
    /// resets observations/attempts, even for byte-identical source or export.
    pub fn replace(
        &mut self,
        module: &'module Module,
        export: &str,
        pin: TierPin,
    ) -> Result<(), Error> {
        if pin <= self.pin {
            return Err(super::error("guard pin must increase"));
        }
        let function = Self::validate(module, export)?;
        let start = Instant::now();
        let baseline = module.bind_u64_binary(export, pin.generation)?;
        self.stats.baseline_preparation_ns = self
            .stats
            .baseline_preparation_ns
            .saturating_add(start.elapsed().as_nanos());
        self.clear_variants();
        self.module = module;
        self.function = function;
        self.baseline = baseline;
        self.pin = pin;
        self.observed = [0; 64];
        self.attempted = 0;
        self.attempts = 0;
        Ok(())
    }
    #[inline]
    fn check(&self, pin: TierPin, cancel: &AtomicBool) -> Result<(), Error> {
        if pin != self.pin {
            return Err(Error::coded(DiagnosticCode::Check, "guard pin changed"));
        }
        self.baseline.check_controls(pin.generation, cancel)
    }
    pub fn resources(&self) -> GuardResources {
        GuardResources {
            active_variants: self.variants.len(),
            variant_code_bytes: self.variants.iter().map(|v| v.candidate.code_bytes()).sum(),
            generic_code_bytes: self.baseline.code_bytes(),
            max_code_bytes: self.policy.max_code_bytes,
        }
    }
    pub fn stats(&self) -> GuardStats {
        self.stats
    }

    /// Returns Ready only after successful compilation and the final cancellation
    /// check. Declines and cancellation preserve all active code. A full byte cap
    /// can require explicit eviction to leave room for the unpublished candidate.
    /// Emitted size is checked before executable allocation/registration.
    pub fn prepare_divisor(
        &mut self,
        divisor: u64,
        pin: TierPin,
        cancel: &AtomicBool,
    ) -> GuardPrepareOutcome {
        use GuardPrepareStatus::*;
        let outcome = |status| GuardPrepareOutcome {
            status,
            elapsed_ns: 0,
            code_bytes: 0,
        };
        if pin != self.pin {
            return outcome(Stale);
        }
        if cancel.load(Ordering::Acquire) {
            return outcome(Cancelled);
        }
        if !divisor.is_power_of_two() {
            return outcome(UnsupportedDivisor);
        }
        if self.variants.iter().any(|v| v.divisor == divisor) {
            return outcome(AlreadyReady);
        }
        let shift = divisor.trailing_zeros() as usize;
        if self.observed[shift] < self.policy.min_observations {
            return outcome(NotRecurring);
        }
        if self.attempted & (1u64 << shift) != 0 {
            return outcome(AlreadyAttempted);
        }
        if self.attempts >= self.policy.max_preparations {
            return outcome(PreparationLimit);
        }
        let cap = self.policy.max_code_bytes - self.resources().variant_code_bytes;
        if cap == 0 {
            return outcome(CodeBudget);
        }
        self.attempted |= 1u64 << shift;
        self.attempts += 1;
        self.stats.preparations_started = self.stats.preparations_started.saturating_add(1);
        let start = Instant::now();
        let candidate = Candidate::compile(self.module, self.function, divisor, cap);
        let elapsed_ns = start.elapsed().as_nanos().min(u128::from(u64::MAX)) as u64;
        self.stats.preparation_ns = self
            .stats
            .preparation_ns
            .saturating_add(u128::from(elapsed_ns));
        if cancel.load(Ordering::Acquire) {
            self.stats.cancelled_preparations = self.stats.cancelled_preparations.saturating_add(1);
            self.stats.discarded_code_bytes = self
                .stats
                .discarded_code_bytes
                .saturating_add(candidate.as_ref().map_or(0, Candidate::code_bytes) as u64);
            return GuardPrepareOutcome {
                status: Cancelled,
                elapsed_ns,
                code_bytes: 0,
            };
        }
        let Some(candidate) = candidate else {
            self.stats.preparations_failed = self.stats.preparations_failed.saturating_add(1);
            return GuardPrepareOutcome {
                status: Failed,
                elapsed_ns,
                code_bytes: 0,
            };
        };
        let code_bytes = candidate.code_bytes();
        if self.variants.len() == self.policy.max_variants {
            self.evict_at(0);
        }
        self.variants.push(Variant { divisor, candidate });
        GuardPrepareOutcome {
            status: Ready,
            elapsed_ns,
            code_bytes,
        }
    }
    fn evict_at(&mut self, index: usize) {
        let old = self.variants.remove(index);
        self.stats.evictions = self.stats.evictions.saturating_add(1);
        self.stats.discarded_code_bytes = self
            .stats
            .discarded_code_bytes
            .saturating_add(old.candidate.code_bytes() as u64);
    }
    pub fn evict_divisor(&mut self, divisor: u64) -> bool {
        if let Some(index) = self.variants.iter().position(|v| v.divisor == divisor) {
            self.evict_at(index);
            true
        } else {
            false
        }
    }
    /// Releases owned variant RX/unwind allocations; keeps bounded observations,
    /// attempted-divisor bits and borrowed generic module cache unchanged.
    pub fn clear_variants(&mut self) {
        while !self.variants.is_empty() {
            self.evict_at(self.variants.len() - 1);
        }
    }
    // Keep the success path in the caller so the full pin and result need
    // not cross another ABI boundary before and after the tiny native entry.
    #[inline(always)]
    pub fn run_with_route(
        &mut self,
        x: u64,
        y: u64,
        limits: Limits,
        pin: TierPin,
        cancel: &AtomicBool,
        workspace: &mut Workspace,
    ) -> (Result<u64, Error>, GuardRoute) {
        if let Err(error) = self.check(pin, cancel) {
            self.stats.rejected = self.stats.rejected.saturating_add(1);
            return (Err(error), GuardRoute::Rejected);
        }
        // Guard before code entry; admission then reserves the complete checked
        // path. A miss does no arithmetic and falls through exactly once.
        if let Some(variant) = self.variants.iter().rev().find(|v| v.divisor == y)
            && let Some(value) = variant.candidate.run(x, limits)
        {
            self.stats.hits = self.stats.hits.saturating_add(1);
            return (Ok(value), GuardRoute::GuardHit);
        }
        self.stats.misses = self.stats.misses.saturating_add(1);
        let (result, route) = self.baseline.run_checked(x, y, limits, workspace);
        if result.is_ok() && y.is_power_of_two() {
            let count = &mut self.observed[y.trailing_zeros() as usize];
            *count = count.saturating_add(1);
        }
        (
            result,
            if route == ExecutionRoute::TypedJit {
                GuardRoute::GenericJit
            } else {
                GuardRoute::Portable
            },
        )
    }
}
