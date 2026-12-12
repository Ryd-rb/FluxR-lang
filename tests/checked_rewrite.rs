use fluxr::{
    structured::{Limits, Value},
    testing::{
        reducer::{ReplayCase, ReplaySource, ReplayTarget},
        rewrite::*,
    },
};
use std::time::Duration;

const SOURCE: &str = "fluxr 1\npub run 2 x uint y uint uint ret div x y\n";
const NATIVE: bool = cfg!(all(
    feature = "typed-jit",
    target_arch = "x86_64",
    any(
        target_os = "windows",
        all(target_os = "linux", target_env = "gnu")
    )
));

fn request(proposal: Proposal) -> RewriteRequest {
    RewriteRequest {
        source: ReplaySource::new("rewrite.fluxr", SOURCE),
        export: "run".into(),
        pin: RewritePin {
            generation: 7,
            revision: 3,
        },
        divisor: 32,
        proposal,
    }
}
fn grant(request: &RewriteRequest) -> RewriteGrant {
    RewriteGrant {
        source_sha256: request.source.sha256.clone(),
        export: request.export.clone(),
        document: request.source.document.clone(),
        pin: request.pin,
        divisor: request.divisor,
        proposal: request.proposal,
        target: ReplayTarget::current(),
    }
}
fn options() -> ValidationOptions {
    ValidationOptions {
        bounded_max: 31,
        random_cases: 64,
        reduction: fluxr::testing::reducer::ReductionOptions {
            max_replays: 2048,
            max_duration: Duration::from_secs(10),
        },
        ..ValidationOptions::default()
    }
}

#[test]
fn real_guarded_rule_exhausts_ordered_grid_extremes_limits_and_routes() {
    let request = request(Proposal::ExistingGuardedShift);
    let report = validate(&request, &grant(&request), &ValidationOptions::default()).unwrap();
    assert!(report.semantics_passed);
    assert!(report.witness.is_none());
    assert_eq!(report.coverage.bounded_pairs, 256 * 256);
    assert!(report.coverage.extreme_pairs > 30_000);
    assert_eq!(report.coverage.random_pairs, 512);
    assert_eq!(report.coverage.limit_cases, 5 * 7 * 2 * 3);
    assert_eq!(
        report.coverage.independent_checks,
        report.coverage.bounded_pairs
            + report.coverage.extreme_pairs
            + report.coverage.random_pairs
            + report.coverage.limit_cases
    );
    assert_eq!(report.native_guard_tested, NATIVE);
    assert_eq!(
        report.preparation_status,
        if NATIVE { "Ready" } else { "Failed" }
    );
    assert!(report.coverage.routes.get("Portable").copied().unwrap_or(0) > 0);
    if NATIVE {
        assert!(report.coverage.routes.get("GuardHit").copied().unwrap_or(0) > 0);
        assert!(
            report
                .coverage
                .routes
                .get("GenericJit")
                .copied()
                .unwrap_or(0)
                > 0
        );
        assert!(report.code_bytes > 0);
    } else {
        assert_eq!(report.code_bytes, 0);
        assert_eq!(report.coverage.routes.len(), 1);
    }
    assert!(!report.deployment_authorized);
    assert!(!report.benefit_proven);
}

#[test]
fn restoring_oracle_covers_zero_extremes_and_equal_scalar_values() {
    for x in [0, 1, 2, 3, 31, 32, 33, u32::MAX as u64, 1 << 63, u64::MAX] {
        for y in [0, 1, 2, 3, 32, 1 << 63, u64::MAX] {
            assert_eq!(independent_quotient(x, y), x.checked_div(y));
        }
        assert_eq!(
            independent_quotient(x, x),
            if x == 0 { None } else { Some(1) }
        );
    }
}

#[test]
fn every_bad_proposal_has_a_seed_minimized_rejection_and_exact_replay() {
    use fluxr::testing::reducer::{FailureCategory, StopReason};
    for (proposal, failure) in [
        (Proposal::TruncateDividend, FailureCategory::Value),
        (Proposal::OmitDivisorGuard, FailureCategory::Value),
        (
            Proposal::DivisionBeforeLimits,
            FailureCategory::FailureOrder,
        ),
        (
            Proposal::DiscountInstructionCharge,
            FailureCategory::FailureOrder,
        ),
        (Proposal::EmitEffect, FailureCategory::CallbackCount),
    ] {
        let request = request(proposal);
        let grant = grant(&request);
        let original = seed_case(&request).unwrap().unwrap();
        let seeded = replay_witness(&request, &grant, &original).unwrap();
        assert_ne!(seeded.reference, seeded.candidate, "{proposal:?}");
        let report = validate(&request, &grant, &options()).unwrap();
        assert!(!report.semantics_passed, "{proposal:?}");
        let reduced = report.witness.unwrap();
        assert_eq!(reduced.stop, StopReason::LocalMinimum, "{proposal:?}");
        assert!(reduced.locally_minimal);
        assert!(reduced.reduced_bytes < reduced.original_bytes);
        assert_eq!(reduced.mismatch.as_ref().unwrap().category, failure);
        // The reducer freezes callback deltas and complete trap sequences.
        // Error/effect defects retain the count needed to preserve that evidence.
        if failure == FailureCategory::Value {
            assert!(reduced.minimized.events.is_empty(), "{proposal:?}");
        } else {
            assert_eq!(reduced.minimized.events.len(), original.events.len());
        }
        let decoded = ReplayCase::from_json(&reduced.replay.json, &reduced.replay.sha256).unwrap();
        let first = replay_witness(&request, &grant, &decoded).unwrap();
        let second = replay_witness(&request, &grant, &decoded).unwrap();
        assert_eq!(first, second);
        assert_ne!(first.reference, first.candidate);
        let again = validate(&request, &grant, &options())
            .unwrap()
            .witness
            .unwrap();
        assert_eq!(again.replay.json, reduced.replay.json);
        assert_eq!(again.replay.sha256, reduced.replay.sha256);
        assert_eq!(again.replays, reduced.replays);
        assert!(!report.deployment_authorized);
    }
}

#[test]
fn ordered_arithmetic_and_limits_have_concrete_competing_failure_witnesses() {
    for proposal in [
        Proposal::DivisionBeforeLimits,
        Proposal::DiscountInstructionCharge,
    ] {
        let request = request(proposal);
        let report = validate(&request, &grant(&request), &options()).unwrap();
        let minimized = report.witness.unwrap().minimized;
        let comparison = replay_witness(&request, &grant(&request), &minimized).unwrap();
        let reference = &comparison.reference.outcomes[0];
        let candidate = &comparison.candidate.outcomes[0];
        if proposal == Proposal::DivisionBeforeLimits {
            assert!(format!("{reference:?}").contains("budget exhausted"));
            assert!(format!("{candidate:?}").contains("FLX-ARITHMETIC"));
            assert_eq!(minimized.arguments[1], Value::U64(0));
        } else {
            assert!(format!("{reference:?}").contains("instruction budget"));
            assert!(matches!(
                candidate,
                fluxr::testing::reducer::Outcome::Value { .. }
            ));
            assert_eq!(minimized.limits.instructions, 3);
        }
    }
}

#[test]
fn rejects_unproven_preconditions_complete_shape_changes_and_native_sources() {
    for divisor in [0, 3, 31, u64::MAX] {
        let mut request = request(Proposal::ExistingGuardedShift);
        request.divisor = divisor;
        assert!(
            validate(&request, &grant(&request), &options())
                .unwrap_err()
                .to_string()
                .contains("unproven rewrite precondition")
        );
    }
    for source in [
        "fluxr 1\npub run 2 x uint y uint uint ret div y x\n",
        "fluxr 1\npub run 2 x uint y uint uint ret add div x y 0u\n",
        "fluxr 1\npub run 2 x int y int int ret div x y\n",
        "fluxr 1\npub run 2 x uint y uint uint ret rem x y\n",
        "fluxr 1\npub run 2 x uint y uint uint ret div x 32u\n",
    ] {
        // Establish valid checked source; rejection must be eligibility, not
        // an accidental syntax/type failure in a negative fixture.
        fluxr::structured::SourceDocument::parse(source)
            .unwrap()
            .compile()
            .unwrap();
        let mut request = request(Proposal::ExistingGuardedShift);
        request.source = ReplaySource::new("bad.fluxr", source);
        assert!(
            validate(&request, &grant(&request), &options()).is_err(),
            "{source}"
        );
    }
    for source in [
        "fluxr 1\nnative-fn foreign 0 usize 1 tail int 1usize\npub run 2 x uint y uint uint ret div x y\n",
        "fluxr 1\npub run 2 x uint y uint uint ret host effect uint 0\n",
    ] {
        let mut request = request(Proposal::ExistingGuardedShift);
        request.source = ReplaySource::new("bad.fluxr", source);
        assert!(
            validate(&request, &grant(&request), &options()).is_err(),
            "{source}"
        );
    }
}

#[test]
fn grants_and_replays_pin_source_rule_target_divisor_export_and_full_revision() {
    let request = request(Proposal::OmitDivisorGuard);
    let good = grant(&request);
    let case = seed_case(&request).unwrap().unwrap();
    let mut bad_grants = vec![];
    let mut bad = good.clone();
    bad.pin.revision += 1;
    bad_grants.push(bad);
    let mut bad = good.clone();
    bad.pin.generation += 1;
    bad_grants.push(bad);
    let mut bad = good.clone();
    bad.divisor = 8;
    bad_grants.push(bad);
    let mut bad = good.clone();
    bad.proposal = Proposal::EmitEffect;
    bad_grants.push(bad);
    let mut bad = good.clone();
    bad.export = "other".into();
    bad_grants.push(bad);
    let mut bad = good.clone();
    bad.source_sha256 = "0".repeat(64);
    bad_grants.push(bad);
    let mut bad = good.clone();
    bad.target.host = "other-host".into();
    bad_grants.push(bad);
    let mut bad = good.clone();
    bad.document = "other.fluxr".into();
    bad_grants.push(bad);
    for bad in bad_grants {
        assert!(validate(&request, &bad, &options()).is_err());
        assert!(replay_witness(&request, &bad, &case).is_err());
    }
    let mut bad = case.clone();
    bad.comparator.push('x');
    assert!(replay_witness(&request, &good, &bad).is_err());
    let mut bad = case.clone();
    bad.arguments = vec![Value::U64(1)];
    assert!(replay_witness(&request, &good, &bad).is_err());
    let mut bad = case.clone();
    bad.inputs.push(Value::U64(1));
    assert!(replay_witness(&request, &good, &bad).is_err());
    let mut bad = case.clone();
    bad.limits = Limits::default();
    assert!(replay_witness(&request, &good, &bad).is_err());
    let mut bad = case.clone();
    bad.failure = fluxr::testing::reducer::FailureCategory::CallbackCount;
    assert!(replay_witness(&request, &good, &bad).is_err());
    let mut bad = case.clone();
    bad.arguments = vec![Value::U64(0), Value::U64(0)];
    bad.events.clear();
    assert!(replay_witness(&request, &good, &bad).is_err());
    let mut bad = request.clone();
    bad.source.source.push(' ');
    assert!(validate(&bad, &good, &options()).is_err());
    for document in ["", " ", "bad\nname", &"x".repeat(257)] {
        let mut bad = request.clone();
        bad.source.document = document.into();
        assert!(validate(&bad, &grant(&bad), &options()).is_err());
    }
}

#[test]
fn direct_seed_and_replay_construction_enforce_bounds() {
    let valid = request(Proposal::TruncateDividend);
    let mut oversized = valid.clone();
    oversized.source = ReplaySource::new("big.fluxr", " ".repeat(16_385));
    assert!(seed_case(&oversized).is_err());
    let mut forged = valid.clone();
    forged.source.sha256.push('0');
    assert!(seed_case(&forged).is_err());
    let mut case = seed_case(&valid).unwrap().unwrap();
    case.events.resize(257, case.events[0].clone());
    assert!(replay_witness(&valid, &grant(&valid), &case).is_err());
}

#[test]
fn validation_work_and_reduction_are_bounded_and_do_not_claim_success_on_budget_stop() {
    let request = request(Proposal::ExistingGuardedShift);
    for bad in [
        ValidationOptions {
            bounded_max: 256,
            ..options()
        },
        ValidationOptions {
            random_cases: 4097,
            ..options()
        },
    ] {
        assert!(validate(&request, &grant(&request), &bad).is_err());
    }
    let request = self::request(Proposal::TruncateDividend);
    let mut limited = options();
    limited.reduction.max_replays = 2;
    let report = validate(&request, &grant(&request), &limited).unwrap();
    assert!(!report.semantics_passed);
    assert!(!report.witness.unwrap().locally_minimal);
}
