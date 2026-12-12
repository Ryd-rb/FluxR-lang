//! Bounded validation of the existing opt-in guarded unsigned division rule.
//!
//! This is a local testing tool, not an optimizer, deployment grant or sandbox.
//! The only candidate implementation is `bind_guarded_u64_division`. Closed
//! fault seeds exercise the validator without accepting generated/native code.
//! Exact compiler eligibility excludes inputs, callees, mutable aliases and host
//! effects. Equal scalar operands are still exercised. Portable fallback is
//! reported explicitly and cannot establish execution of a native shift.
use super::reducer::{
    self, CheckedSandbox, Comparison, FailureCategory, Observation, Outcome, ReductionOptions,
    ReductionReport, ReplayCase, ReplayEvent, ReplaySource, ReplayTarget, SandboxStop,
};
use super::{HarnessError, error};
use crate::Error;
use crate::structured::{
    Limits, Module, SourceDocument, Value, Workspace,
    guarded::{GuardPolicy, GuardPrepareStatus, GuardRoute, GuardedU64Division},
    tiering::TierPin,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, sync::atomic::AtomicBool, time::Instant};

pub const FORMAT: &str = "fluxr-checked-rewrite-v1";
pub const SUCCESS_LIMITS: Limits = Limits {
    instructions: 4,
    cells: 6,
    frames: 1,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RewritePin {
    pub generation: u64,
    pub revision: u64,
}
impl RewritePin {
    fn tier(self) -> TierPin {
        TierPin {
            generation: self.generation,
            revision: self.revision,
        }
    }
}

/// Fixed trusted fault models, never production rewrite implementations.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Proposal {
    ExistingGuardedShift,
    TruncateDividend,
    OmitDivisorGuard,
    DivisionBeforeLimits,
    DiscountInstructionCharge,
    EmitEffect,
}
impl Proposal {
    fn id(self) -> &'static str {
        match self {
            Self::ExistingGuardedShift => "existing-guarded-shift",
            Self::TruncateDividend => "truncate-dividend",
            Self::OmitDivisorGuard => "omit-divisor-guard",
            Self::DivisionBeforeLimits => "division-before-limits",
            Self::DiscountInstructionCharge => "discount-instruction-charge",
            Self::EmitEffect => "emit-effect",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RewriteRequest {
    pub source: ReplaySource,
    pub export: String,
    pub pin: RewritePin,
    pub divisor: u64,
    pub proposal: Proposal,
}

/// Separately supplied by the host. A digest identifies bytes, not authority.
/// This grants only bounded local validation, never adoption or deployment.
#[derive(Clone, Debug)]
pub struct RewriteGrant {
    pub source_sha256: String,
    pub document: String,
    pub export: String,
    pub pin: RewritePin,
    pub divisor: u64,
    pub proposal: Proposal,
    pub target: ReplayTarget,
}

#[derive(Clone, Debug)]
pub struct ValidationOptions {
    /// Exhaust every ordered pair in 0..=bounded_max; maximum 255.
    pub bounded_max: u16,
    /// SplitMix64 full-width adversarial pairs, at most 4096.
    pub random_cases: usize,
    pub seed: u64,
    pub reduction: ReductionOptions,
}
impl Default for ValidationOptions {
    fn default() -> Self {
        Self {
            bounded_max: 255,
            random_cases: 512,
            seed: 0x0072_6577_7269_7465,
            reduction: ReductionOptions::default(),
        }
    }
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Coverage {
    pub bounded_pairs: usize,
    pub extreme_pairs: usize,
    pub random_pairs: usize,
    pub limit_cases: usize,
    pub independent_checks: usize,
    /// Actual execution routes, excluding preparation observations/reduction.
    pub routes: BTreeMap<&'static str, usize>,
}

#[derive(Debug, Serialize)]
pub struct ValidationReport {
    pub format: &'static str,
    pub request: RewriteRequest,
    pub target: ReplayTarget,
    pub bounded_max: u16,
    pub random_cases: usize,
    pub seed: u64,
    /// Finite observations agree; this is not a universal proof.
    pub semantics_passed: bool,
    pub native_guard_tested: bool,
    pub preparation_status: String,
    pub code_bytes: usize,
    pub coverage: Coverage,
    pub witness: Option<ReductionReport>,
    /// Includes compilation, binding, preparation, validation and reduction.
    pub duration_micros: u64,
    pub arithmetic_lemma: &'static str,
    pub proof_limits: &'static str,
    pub benefit_proven: bool,
    pub deployment_authorized: bool,
}

fn policy() -> GuardPolicy {
    GuardPolicy {
        min_observations: 1,
        max_variants: 1,
        max_preparations: 1,
        max_code_bytes: 4096,
    }
}
fn check_bounds(request: &RewriteRequest) -> Result<(), HarnessError> {
    if request.source.source.len() > 16_384
        || request.source.sha256.len() != 64
        || !super::text_valid(&request.source.document, 256)
        || !super::text_valid(&request.export, 256)
    {
        return Err(error("rewrite source or identity exceeds bounded contract"));
    }
    Ok(())
}
fn authorize(request: &RewriteRequest, grant: &RewriteGrant) -> Result<Module, HarnessError> {
    check_bounds(request)?;
    let hash = format!("{:x}", Sha256::digest(request.source.source.as_bytes()));
    if request.source.sha256 != hash
        || grant.source_sha256 != hash
        || grant.document != request.source.document
        || grant.export != request.export
        || grant.pin != request.pin
        || grant.divisor != request.divisor
        || grant.proposal != request.proposal
        || grant.target != ReplayTarget::current()
    {
        return Err(error("rewrite differs from host validation grant"));
    }
    if !request.divisor.is_power_of_two() {
        return Err(error(
            "unproven rewrite precondition: divisor must be a nonzero power of two",
        ));
    }
    let document = SourceDocument::parse_named(&request.source.document, &request.source.source)
        .map_err(|e| error(e.to_string()))?;
    if document.has_native_items() {
        return Err(error(
            "rewrite validation cannot execute native source spans",
        ));
    }
    let module = document.compile().map_err(|e| error(e.to_string()))?;
    if !module
        .host_requirements()
        .map_err(|e| error(e.to_string()))?
        .is_empty()
    {
        return Err(error("rewrite validation cannot supply host effects"));
    }
    Ok(module)
}

fn comparator(request: &RewriteRequest) -> String {
    format!(
        "{FORMAT}/{}/{}/{}/{}",
        request.proposal.id(),
        request.divisor,
        request.pin.generation,
        request.pin.revision
    )
}
fn outcome(result: Result<u64, Error>) -> Outcome {
    match result {
        Ok(value) => Outcome::Value {
            value: Value::U64(value),
        },
        Err(e) => Outcome::Error {
            code: e
                .diagnostic()
                .map_or("checked", |d| d.code().as_str())
                .into(),
            message: e.to_string(),
        },
    }
}
fn fail(code: &str, message: &str) -> Outcome {
    Outcome::Error {
        code: code.into(),
        message: message.into(),
    }
}

/// Restoring long division in 128-bit intermediates. It does not use integer
/// division, a trailing-zero count, the candidate shift, or compiler IR.
pub fn independent_quotient(x: u64, y: u64) -> Option<u64> {
    if y == 0 {
        return None;
    }
    let mut quotient = 0u64;
    let mut remainder = 0u128;
    for bit in (0..64).rev() {
        remainder = remainder * 2 + u128::from((x >> bit) & 1);
        if remainder >= u128::from(y) {
            remainder -= u128::from(y);
            quotient |= 1u64 << bit;
        }
    }
    Some(quotient)
}

// Independent small-step contract for the admitted exact scalar shape:
// argument checks (2 cells), frame check, activation (3 cells), arithmetic
// after 3 fuel, return after 4 fuel, result check (1 cell). Both released
// compiler forms admitted by the guard have this same ordered contract.
fn independent(x: u64, y: u64, limits: Limits) -> Outcome {
    let resource = |message| fail("FLX-RESOURCE", message);
    if limits.cells < 2 {
        return resource("module cell budget exhausted");
    }
    if limits.frames == 0 {
        return resource("module frame limit exceeded");
    }
    if limits.cells < 5 {
        return resource("module cell budget exhausted");
    }
    if limits.instructions < 3 {
        return resource("module instruction budget exhausted");
    }
    let Some(value) = independent_quotient(x, y) else {
        return fail(
            "FLX-ARITHMETIC",
            "invalid or overflowing integer arithmetic",
        );
    };
    if limits.instructions < 4 {
        return resource("module instruction budget exhausted");
    }
    if limits.cells < 6 {
        return resource("module cell budget exhausted");
    }
    Outcome::Value {
        value: Value::U64(value),
    }
}

fn prepare(call: &mut GuardedU64Division<'_>, request: &RewriteRequest) -> (String, usize) {
    let cancel = AtomicBool::new(false);
    let mut workspace = Workspace::default();
    let _ = call.run_with_route(
        0,
        request.divisor,
        SUCCESS_LIMITS,
        request.pin.tier(),
        &cancel,
        &mut workspace,
    );
    let prepared = call.prepare_divisor(request.divisor, request.pin.tier(), &cancel);
    (format!("{:?}", prepared.status), prepared.code_bytes)
}

fn candidate(
    call: &mut GuardedU64Division<'_>,
    request: &RewriteRequest,
    x: u64,
    y: u64,
    mut limits: Limits,
    workspace: &mut Workspace,
) -> (Outcome, GuardRoute) {
    let cancel = AtomicBool::new(false);
    let (mut x, mut y) = (x, y);
    match request.proposal {
        Proposal::TruncateDividend => x = u64::from(x as u32),
        Proposal::OmitDivisorGuard => y = request.divisor,
        Proposal::DivisionBeforeLimits if y == 0 => limits = SUCCESS_LIMITS,
        Proposal::DiscountInstructionCharge => limits.instructions += 1,
        _ => {}
    }
    let (result, route) = call.run_with_route(x, y, limits, request.pin.tier(), &cancel, workspace);
    (outcome(result), route)
}

fn category(reference: &Observation, candidate: &Observation) -> Option<FailureCategory> {
    if reference.callbacks != candidate.callbacks {
        return Some(FailureCategory::CallbackCount);
    }
    let mismatch = reference
        .outcomes
        .iter()
        .zip(&candidate.outcomes)
        .find(|(a, b)| a != b);
    match mismatch {
        Some((Outcome::Value { .. }, Outcome::Value { .. })) => Some(FailureCategory::Value),
        Some(_) => Some(FailureCategory::FailureOrder),
        None if reference.outcomes.len() != candidate.outcomes.len() => {
            Some(FailureCategory::EventOrder)
        }
        None => None,
    }
}

/// Deterministic known-bad inputs. EmitEffect is a trusted injected extra
/// callback marker in the reducer observation, with no external effect executed.
/// The real admitted rule is pure and must preserve exactly one invocation.
pub fn seed_case(request: &RewriteRequest) -> Result<Option<ReplayCase>, HarnessError> {
    check_bounds(request)?;
    let (x, y, limits, failure) = match request.proposal {
        Proposal::ExistingGuardedShift => return Ok(None),
        Proposal::TruncateDividend => (
            u64::MAX,
            request.divisor,
            SUCCESS_LIMITS,
            FailureCategory::Value,
        ),
        Proposal::OmitDivisorGuard => (u64::MAX, 3, SUCCESS_LIMITS, FailureCategory::Value),
        Proposal::DivisionBeforeLimits => (
            u64::MAX,
            0,
            Limits {
                instructions: 0,
                ..SUCCESS_LIMITS
            },
            FailureCategory::FailureOrder,
        ),
        Proposal::DiscountInstructionCharge => (
            u64::MAX,
            request.divisor,
            Limits {
                instructions: 3,
                ..SUCCESS_LIMITS
            },
            FailureCategory::FailureOrder,
        ),
        Proposal::EmitEffect => (
            u64::MAX,
            request.divisor,
            SUCCESS_LIMITS,
            FailureCategory::CallbackCount,
        ),
    };
    let event = ReplayEvent {
        arguments: vec![Value::U64(x), Value::U64(y)],
        inputs: vec![],
    };
    let case = ReplayCase {
        format: reducer::FORMAT.into(),
        source: request.source.clone(),
        target: ReplayTarget::current(),
        comparator: comparator(request),
        export: request.export.clone(),
        arguments: event.arguments.clone(),
        inputs: vec![],
        events: vec![event; 3],
        limits,
        failure,
    };
    case.to_json()?;
    Ok(Some(case))
}

fn compare_case(
    call: &mut GuardedU64Division<'_>,
    request: &RewriteRequest,
    case: &ReplayCase,
    reference: &Observation,
) -> Result<Observation, SandboxStop> {
    let mut result = Observation {
        outcomes: Vec::new(),
        callbacks: 0,
    };
    let mut workspace = Workspace::default();
    for (arguments, expected) in std::iter::once(&case.arguments)
        .chain(case.events.iter().map(|event| &event.arguments))
        .zip(&reference.outcomes)
    {
        let [Value::U64(x), Value::U64(y)] = &arguments[..] else {
            return Err(SandboxStop::Budget);
        };
        if independent(*x, *y, case.limits) != *expected {
            return Err(SandboxStop::Budget);
        }
        result
            .outcomes
            .push(candidate(call, request, *x, *y, case.limits, &mut workspace).0);
        result.callbacks += 1 + u64::from(request.proposal == Proposal::EmitEffect);
    }
    Ok(result)
}

fn check_case_identity(request: &RewriteRequest, case: &ReplayCase) -> Result<(), HarnessError> {
    // Rust callers may construct a case directly. Enforce the reducer's
    // aggregate bounds before inspecting any caller-supplied event sequence.
    case.to_json()?;
    if case.source != request.source
        || case.export != request.export
        || case.comparator != comparator(request)
        || case.target != ReplayTarget::current()
        || !case.inputs.is_empty()
        || case.events.iter().any(|e| !e.inputs.is_empty())
        || std::iter::once(&case.arguments)
            .chain(case.events.iter().map(|e| &e.arguments))
            .any(|args| !matches!(&args[..], [Value::U64(_), Value::U64(_)]))
        || case.limits.instructions > 4
        || case.limits.cells > 6
        || case.limits.frames > 1
    {
        return Err(error("witness differs from authorized rewrite contract"));
    }
    Ok(())
}

/// Replay after strict `ReplayCase::from_json(json, sha256)` decoding. The
/// separate host grant and compiler admission are checked again on every replay.
pub fn replay_witness(
    request: &RewriteRequest,
    grant: &RewriteGrant,
    case: &ReplayCase,
) -> Result<Comparison, HarnessError> {
    let module = authorize(request, grant)?;
    check_case_identity(request, case)?;
    let mut call = module
        .bind_guarded_u64_division(&request.export, request.pin.tier(), policy())
        .map_err(|e| error(e.to_string()))?;
    prepare(&mut call, request);
    let mut sandbox = CheckedSandbox::authorize(
        case,
        &grant.target,
        &comparator(request),
        |case, reference| compare_case(&mut call, request, case, reference),
    )?;
    let comparison = sandbox
        .replay(case)?
        .map_err(|_| error("witness independent contract or bounded comparator failed"))?;
    if category(&comparison.reference, &comparison.candidate) != Some(case.failure) {
        return Err(error("witness does not reproduce its claimed rejection"));
    }
    Ok(comparison)
}

fn reduce_case(
    request: &RewriteRequest,
    grant: &RewriteGrant,
    module: &Module,
    case: &ReplayCase,
    options: &ReductionOptions,
) -> Result<ReductionReport, HarnessError> {
    check_case_identity(request, case)?;
    let mut call = module
        .bind_guarded_u64_division(&request.export, request.pin.tier(), policy())
        .map_err(|e| error(e.to_string()))?;
    prepare(&mut call, request);
    let mut sandbox = CheckedSandbox::authorize(
        case,
        &grant.target,
        &comparator(request),
        |case, reference| compare_case(&mut call, request, case, reference),
    )?;
    reducer::reduce(&mut sandbox, case, options)
}

fn draw(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut value = *state;
    value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    value ^ (value >> 31)
}

/// One full cost-inclusive validation admission. No universal compiler/backend
/// correctness claim follows from a passing finite corpus. Measured benefit
/// must be reviewed separately; this API never enables a production rewrite.
pub fn validate(
    request: &RewriteRequest,
    grant: &RewriteGrant,
    options: &ValidationOptions,
) -> Result<ValidationReport, HarnessError> {
    let start = Instant::now();
    if options.bounded_max > 255 || options.random_cases > 4096 {
        return Err(error("rewrite validation corpus exceeds bounded work cap"));
    }
    let module = authorize(request, grant)?;
    let mut call = module
        .bind_guarded_u64_division(&request.export, request.pin.tier(), policy())
        .map_err(|e| error(e.to_string()))?;
    let (preparation_status, code_bytes) = prepare(&mut call, request);
    if preparation_status != format!("{:?}", GuardPrepareStatus::Ready)
        && preparation_status != format!("{:?}", GuardPrepareStatus::Failed)
    {
        return Err(error("unexpected guarded preparation status"));
    }
    let baseline = module
        .bind_u64_binary(&request.export, request.pin.generation)
        .map_err(|e| error(e.to_string()))?;
    let mut coverage = Coverage::default();
    let mut witness = None;
    if let Some(seed) = seed_case(request)? {
        let reduced = reduce_case(request, grant, &module, &seed, &options.reduction)?;
        if reduced.mismatch.is_none() {
            return Err(error("fault seed did not reproduce its rejection"));
        }
        witness = Some(reduced);
    } else {
        let cancel = AtomicBool::new(false);
        let mut workspace = Workspace::default();
        let mut check = |x, y, limits| -> Result<bool, HarnessError> {
            let reference = outcome(baseline.run_portable_with(
                x,
                y,
                limits,
                request.pin.generation,
                &cancel,
                &mut workspace,
            ));
            if reference != independent(x, y, limits) {
                return Err(error(
                    "portable result differs from independent exact-division contract",
                ));
            }
            coverage.independent_checks += 1;
            let (actual, route) = candidate(&mut call, request, x, y, limits, &mut workspace);
            let label = match route {
                GuardRoute::GuardHit => "GuardHit",
                GuardRoute::GenericJit => "GenericJit",
                GuardRoute::Portable => "Portable",
                GuardRoute::Rejected => "Rejected",
            };
            *coverage.routes.entry(label).or_default() += 1;
            if actual != reference {
                let reference_observation = Observation {
                    outcomes: vec![reference],
                    callbacks: 1,
                };
                let actual_observation = Observation {
                    outcomes: vec![actual],
                    callbacks: 1,
                };
                let failure =
                    category(&reference_observation, &actual_observation).expect("mismatch");
                let case = ReplayCase {
                    format: reducer::FORMAT.into(),
                    source: request.source.clone(),
                    target: grant.target.clone(),
                    comparator: comparator(request),
                    export: request.export.clone(),
                    arguments: vec![Value::U64(x), Value::U64(y)],
                    inputs: vec![],
                    events: vec![],
                    limits,
                    failure,
                };
                let reduced = reduce_case(request, grant, &module, &case, &options.reduction)?;
                if reduced
                    .mismatch
                    .as_ref()
                    .is_none_or(|m| m.category != failure)
                {
                    return Err(error(
                        "candidate rejection did not reproduce during reduction",
                    ));
                }
                witness = Some(reduced);
                return Ok(true);
            }
            Ok(false)
        };
        'corpus: {
            for x in 0..=u64::from(options.bounded_max) {
                for y in 0..=u64::from(options.bounded_max) {
                    let rejected = check(x, y, SUCCESS_LIMITS)?;
                    coverage.bounded_pairs += 1;
                    if rejected {
                        break 'corpus;
                    }
                }
            }
            let mut extremes = vec![0, 1, 2, 3, request.divisor, u64::MAX];
            for bit in 0..64 {
                let power = 1u64 << bit;
                extremes.extend([power - 1, power, power.saturating_add(1)]);
            }
            extremes.sort_unstable();
            extremes.dedup();
            for &x in &extremes {
                for &y in &extremes {
                    let rejected = check(x, y, SUCCESS_LIMITS)?;
                    coverage.extreme_pairs += 1;
                    if rejected {
                        break 'corpus;
                    }
                }
            }
            let mut state = options.seed;
            for _ in 0..options.random_cases {
                let rejected = check(draw(&mut state), draw(&mut state), SUCCESS_LIMITS)?;
                coverage.random_pairs += 1;
                if rejected {
                    break 'corpus;
                }
            }
            // All resource boundaries, including competing zero-division traps.
            for instructions in 0..=4 {
                for cells in 0..=6 {
                    for frames in 0..=1 {
                        for y in [0, request.divisor, 3] {
                            let rejected = check(
                                u64::MAX,
                                y,
                                Limits {
                                    instructions,
                                    cells,
                                    frames,
                                },
                            )?;
                            coverage.limit_cases += 1;
                            if rejected {
                                break 'corpus;
                            }
                        }
                    }
                }
            }
        }
    }
    let native_guard_tested = coverage.routes.get("GuardHit").copied().unwrap_or(0) > 0;
    Ok(ValidationReport {
        format: FORMAT,
        request: request.clone(),
        target: grant.target.clone(),
        bounded_max: options.bounded_max,
        random_cases: options.random_cases,
        seed: options.seed,
        semantics_passed: witness.is_none(),
        native_guard_tested,
        preparation_status,
        code_bytes,
        coverage,
        witness,
        duration_micros: start.elapsed().as_micros().min(u128::from(u64::MAX)) as u64,
        arithmetic_lemma: "For unsigned x and 0<=k<64, floor(x / 2^k) equals x >> k; Euclidean quotient/remainder identity.",
        proof_limits: "Arithmetic identity only. Compiler eligibility, guard, charging, trap order and effect preservation are checked by bounded tests; no machine-code proof or measured benefit is implied. Scalar values have no mutable aliases; equal values are covered.",
        benefit_proven: false,
        deployment_authorized: false,
    })
}
