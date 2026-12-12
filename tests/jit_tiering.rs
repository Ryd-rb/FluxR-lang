//! Bounded non-image contracts for explicitly driven revision tiering.
use fluxr::structured::tiering::*;
use fluxr::structured::{ExecutionRoute, Limits, Module, SourceDocument, Value, Workspace};
use std::sync::{Arc, atomic::AtomicBool};

const DIV: &str = "fluxr 1\npub run 2 x uint y uint uint ret div x y";
const NATIVE: bool = cfg!(all(
    feature = "typed-jit",
    target_arch = "x86_64",
    any(
        target_os = "windows",
        all(target_os = "linux", target_env = "gnu")
    )
));
fn module(source: &str) -> Arc<Module> {
    Arc::new(SourceDocument::parse(source).unwrap().compile().unwrap())
}
fn pin(revision: u64) -> TierPin {
    TierPin {
        generation: 1,
        revision,
    }
}
fn costs(revision: u64) -> TierCosts {
    TierCosts {
        pin: pin(revision),
        export: "run".into(),
        portable_ns: 100,
        warm_ns: 20,
        fallback_ns: 5,
        contention_ns: 5,
        preparation_ns: 700,
    }
}
fn tier(mode: TierMode, cap: usize) -> TieredCall {
    TieredCall::new(module(DIV), "run", pin(1), mode, cap).unwrap()
}
fn run(
    tier: &mut TieredCall,
    revision: u64,
    x: u64,
    y: u64,
) -> (Result<Value, fluxr::Error>, fluxr::structured::Attribution) {
    tier.run_with(
        &[],
        &[Value::U64(x), Value::U64(y)],
        Limits::default(),
        pin(revision),
        &AtomicBool::new(false),
        &mut Workspace::default(),
    )
}

#[test]
fn measured_break_even_includes_fallback_contention_and_strict_positive_benefit() {
    let mut t = tier(TierMode::Adaptive, 4096);
    let mut c = costs(1);
    assert_eq!(t.consider(&c, 10).reason, TierReason::BelowBreakEven);
    c.contention_ns = 100;
    assert_eq!(
        t.consider(&c, u64::MAX).reason,
        TierReason::NonPositiveSavings
    );
    c.contention_ns = 5;
    c.fallback_ns = 100;
    assert_eq!(
        t.consider(&c, u64::MAX).reason,
        TierReason::NonPositiveSavings
    );
    c.fallback_ns = 5;
    let decision = t.consider(&c, 11);
    assert_eq!(decision.reason, TierReason::Queued);
    let e = decision.estimate.unwrap();
    assert_eq!(
        (
            e.net_savings_per_call_ns,
            e.predicted_savings_ns,
            e.break_even_calls
        ),
        (70, 770, 11)
    );
    assert_eq!(t.resources().pending_reserved_bytes, 4096);
    assert_eq!(t.consider(&c, u64::MAX).reason, TierReason::Pending);
    assert_eq!(t.stats().preparations_started, 0);
}

#[test]
fn explicit_modes_pin_export_and_overflow_controls_are_conservative() {
    let mut t = tier(TierMode::Portable, 4096);
    assert_eq!(
        t.consider(&costs(1), u64::MAX).reason,
        TierReason::PortableMode
    );
    t.set_mode(TierMode::Adaptive);
    assert_eq!(
        t.consider(&costs(2), 100).reason,
        TierReason::CostsPinMismatch
    );
    let mut c = costs(1);
    c.export = "other".into();
    assert_eq!(t.consider(&c, 100).reason, TierReason::CostsExportMismatch);
    c.export = "run".into();
    c.warm_ns = u64::MAX;
    c.fallback_ns = u64::MAX;
    assert_eq!(
        t.consider(&c, u64::MAX).reason,
        TierReason::NonPositiveSavings
    );
    c.warm_ns = 0;
    c.fallback_ns = 0;
    c.contention_ns = 0;
    c.portable_ns = u64::MAX;
    c.preparation_ns = u64::MAX;
    assert_eq!(
        t.consider(&c, u64::MAX)
            .estimate
            .unwrap()
            .predicted_savings_ns,
        u128::from(u64::MAX) * u128::from(u64::MAX)
    );
    let mut eager = tier(TierMode::Eager, 4096);
    assert_eq!(eager.consider(&costs(1), 0).reason, TierReason::Queued);
    assert!(
        TieredCall::new(
            module(DIV),
            "run",
            pin(1),
            TierMode::Adaptive,
            MAX_TIER_CODE_BYTES + 1
        )
        .is_err()
    );
    assert_eq!(
        tier(TierMode::Eager, 0).consider(&costs(1), 100).reason,
        TierReason::CodeBudget
    );
}

#[test]
fn completion_is_owned_until_checked_boundary_and_never_activates_on_cancellation() {
    let mut t = tier(TierMode::Adaptive, 4096);
    assert_eq!(t.consider(&costs(1), 100).reason, TierReason::Queued);
    let result = t.prepare_pending(&AtomicBool::new(false));
    assert_eq!(
        result.status,
        if NATIVE {
            PrepareStatus::Ready
        } else {
            PrepareStatus::Failed
        }
    );
    let before = t.resources();
    assert_eq!(before.active_code_bytes, 0);
    assert_eq!(before.pending_code_bytes, result.code_bytes);
    assert!(before.has_pending);
    let cancel = AtomicBool::new(true);
    let (value, attribution) = t.run_with(
        &[],
        &[],
        Limits::default(),
        pin(2),
        &cancel,
        &mut Workspace::default(),
    );
    assert!(value.unwrap_err().to_string().contains("pin changed"));
    assert_eq!(attribution.route, None);
    assert_eq!(t.resources(), before);
    let (value, attribution) = t.run_with(
        &[],
        &[],
        Limits::default(),
        pin(1),
        &cancel,
        &mut Workspace::default(),
    );
    assert!(value.unwrap_err().to_string().contains("cancelled"));
    assert_eq!(attribution.route, None);
    assert_eq!(t.resources(), before);
    let (value, attribution) = t.run_with(
        &[],
        &[],
        Limits::default(),
        pin(1),
        &AtomicBool::new(false),
        &mut Workspace::default(),
    );
    assert!(value.unwrap_err().to_string().contains("count differs"));
    assert_eq!(attribution.route, None);
    assert_eq!(t.resources(), before);
    let (value, attribution) = run(&mut t, 1, 21, 3);
    assert_eq!(value.unwrap(), Value::U64(7));
    assert_eq!(
        attribution.route,
        Some(if NATIVE {
            ExecutionRoute::TypedJit
        } else {
            ExecutionRoute::Portable
        })
    );
    assert!(!t.resources().has_pending);
    assert_eq!(t.resources().active_code_bytes, result.code_bytes);
    assert_eq!(t.stats().activations, u64::from(NATIVE));
}

#[test]
fn stale_completed_code_counts_until_retirement_and_cannot_enter_new_revision() {
    let mut t = tier(TierMode::Eager, 4096);
    t.consider(&costs(1), 100);
    let first = t.prepare_pending(&AtomicBool::new(false));
    assert!(
        t.replace(
            module("fluxr 1\npub run 2 x uint y uint uint ret add x y"),
            "run",
            pin(2)
        )
        .is_ok()
    );
    let held = t.resources();
    assert_eq!(held.pending_code_bytes, first.code_bytes);
    assert_eq!(
        t.prepare_pending(&AtomicBool::new(false)).status,
        PrepareStatus::Stale
    );
    assert_eq!(t.consider(&costs(2), 100).reason, TierReason::Pending);
    assert_eq!(t.resources(), held);
    assert_eq!(run(&mut t, 2, 21, 3).0.unwrap(), Value::U64(24));
    assert_eq!(t.stats().activations, 0);
    assert_eq!(t.stats().stale_completions, u64::from(NATIVE));
    assert_eq!(t.stats().discarded_code_bytes, first.code_bytes as u64);
    assert_eq!(
        t.stats().wasted_preparation_ns,
        u128::from(first.elapsed_ns)
    );
    assert_eq!(t.consider(&costs(2), 100).reason, TierReason::Queued);
}

#[test]
fn repeated_replacement_has_one_bounded_slot_and_no_incidental_compilation() {
    let mut t = tier(TierMode::Eager, 4096);
    t.consider(&costs(1), 100);
    for revision in 2..40 {
        t.replace(module(DIV), "run", pin(revision)).unwrap();
        assert_eq!(
            t.consider(&costs(revision), 100).reason,
            TierReason::Pending
        );
        assert_eq!(t.resources().pending_reserved_bytes, 4096);
        assert_eq!(t.stats().preparations_started, 0);
    }
    assert_eq!(run(&mut t, 39, 21, 3).0.unwrap(), Value::U64(7));
    assert!(!t.resources().has_pending);
    assert_eq!(t.stats().preparations_started, 0);
    assert_eq!(t.stats().activations, 0);
}

#[test]
fn same_pin_different_module_and_invalid_replacements_preserve_target_and_slot() {
    let mut t = tier(TierMode::Eager, 4096);
    t.consider(&costs(1), 100);
    let before = t.resources();
    assert!(
        t.replace(
            module("fluxr 1\npub run 2 x uint y uint uint ret add x y"),
            "run",
            pin(1)
        )
        .is_err()
    );
    assert!(t.replace(module(DIV), "missing", pin(2)).is_err());
    assert_eq!(t.resources(), before);
    assert_eq!(run(&mut t, 1, 21, 3).0.unwrap(), Value::U64(7));
    assert!(
        t.replace(
            module(DIV),
            "run",
            TierPin {
                generation: 0,
                revision: u64::MAX
            }
        )
        .is_err()
    );
    assert!(
        t.replace(
            module(DIV),
            "run",
            TierPin {
                generation: 2,
                revision: 0
            }
        )
        .is_ok()
    );
}

#[test]
fn failed_and_cancelled_preparations_have_bounded_explicit_retry() {
    let mut t = tier(TierMode::Eager, 4096);
    t.consider(&costs(1), 100);
    assert!(t.fail_pending());
    assert!(!t.fail_pending());
    assert_eq!(
        t.prepare_pending(&AtomicBool::new(false)).status,
        PrepareStatus::Failed
    );
    assert_eq!(run(&mut t, 1, 21, 3).0.unwrap(), Value::U64(7));
    assert_eq!(t.stats().preparations_failed, 1);
    assert_eq!(t.stats().preparations_started, 0);
    assert_eq!(
        t.consider(&costs(1), 100).reason,
        TierReason::AlreadyAttempted
    );
    t.set_mode(TierMode::Adaptive);
    assert_eq!(t.consider(&costs(1), 100).reason, TierReason::Queued);
    assert_eq!(
        t.prepare_pending(&AtomicBool::new(true)).status,
        PrepareStatus::Cancelled
    );
    assert_eq!(t.stats().preparations_started, 0);
    assert_eq!(run(&mut t, 1, 21, 3).0.unwrap(), Value::U64(7));
    assert_eq!(t.stats().cancelled_preparations, 1);
}

#[test]
fn portable_control_stays_portable_even_if_original_module_has_native_cache() {
    let m = module(DIV);
    let cached = m.prepare_call("run").unwrap();
    let mut t = TieredCall::new(Arc::clone(&m), "run", pin(1), TierMode::Portable, 4096).unwrap();
    let (value, attribution) = run(&mut t, 1, 21, 3);
    assert_eq!(value.unwrap(), Value::U64(7));
    assert_eq!(attribution.route, Some(ExecutionRoute::Portable));
    assert_eq!(attribution.native_attempts, 0);
    assert_eq!(t.resources().active_code_bytes, 0);
    assert_eq!(t.stats().preparations_started, 0);
    assert_eq!(cached.code_bytes() > 0, NATIVE);
}

#[test]
fn mode_switch_retains_cancelled_completed_code_until_explicit_discard() {
    let mut t = tier(TierMode::Eager, 4096);
    t.consider(&costs(1), 100);
    let prep = t.prepare_pending(&AtomicBool::new(false));
    t.set_mode(TierMode::Portable);
    assert_eq!(t.resources().pending_code_bytes, prep.code_bytes);
    assert_eq!(t.resources().active_code_bytes, 0);
    assert!(!t.fail_pending());
    t.discard_pending();
    assert!(!t.resources().has_pending);
    assert_eq!(t.stats().wasted_preparation_ns, u128::from(prep.elapsed_ns));
    assert_eq!(
        run(&mut t, 1, 21, 3).1.route,
        Some(ExecutionRoute::Portable)
    );
}

#[test]
fn eager_portable_adaptive_identical_short_hot_and_alternating_traces() {
    for repeats in [2, 32, 96] {
        for mode in [TierMode::Eager, TierMode::Portable, TierMode::Adaptive] {
            let mut t = tier(mode, 4096);
            t.consider(&costs(1), repeats);
            t.prepare_pending(&AtomicBool::new(false));
            for i in 0..repeats {
                let (x, y) = if i % 2 == 0 { (u64::MAX, 7) } else { (35, 5) };
                let (value, route) = run(&mut t, 1, x, y);
                assert_eq!(value.unwrap(), Value::U64(x / y));
                if mode == TierMode::Portable || (mode == TierMode::Adaptive && repeats <= 10) {
                    assert_eq!(route.route, Some(ExecutionRoute::Portable));
                }
                let resources = t.resources();
                assert!(
                    resources.active_code_bytes + resources.pending_reserved_bytes
                        <= resources.max_code_bytes
                );
            }
        }
    }
}

#[test]
fn native_declines_preserve_portable_first_trap_diagnostics_and_limits() {
    let mut oracle = tier(TierMode::Portable, 4096);
    let mut t = tier(TierMode::Eager, 4096);
    t.consider(&costs(1), 100);
    t.prepare_pending(&AtomicBool::new(false));
    for (x, y, limits) in [
        (21, 0, Limits::default()),
        (
            21,
            3,
            Limits {
                instructions: 0,
                ..Limits::default()
            },
        ),
        (
            21,
            3,
            Limits {
                cells: 0,
                ..Limits::default()
            },
        ),
        (
            21,
            3,
            Limits {
                frames: 0,
                ..Limits::default()
            },
        ),
    ] {
        let invoke = |tier: &mut TieredCall| {
            tier.run_with(
                &[],
                &[Value::U64(x), Value::U64(y)],
                limits,
                pin(1),
                &AtomicBool::new(false),
                &mut Workspace::default(),
            )
        };
        let (expected, _) = invoke(&mut oracle);
        let (actual, attr) = invoke(&mut t);
        let actual = actual.unwrap_err();
        let expected = expected.unwrap_err();
        assert_eq!(actual, expected);
        assert_eq!(actual.diagnostic(), expected.diagnostic());
        assert_eq!(attr.route, Some(ExecutionRoute::Portable));
        assert_eq!(attr.native_attempts, u8::from(NATIVE));
    }
}

#[test]
fn emitted_code_cap_rejects_candidate_before_activation_and_does_not_poison_module() {
    let m = module(DIV);
    let mut t = TieredCall::new(Arc::clone(&m), "run", pin(1), TierMode::Eager, 1).unwrap();
    t.consider(&costs(1), 100);
    let prep = t.prepare_pending(&AtomicBool::new(false));
    assert_eq!(prep.status, PrepareStatus::Failed);
    assert_eq!(prep.code_bytes, 0);
    assert_eq!(t.resources().pending_code_bytes, 0);
    assert_eq!(
        run(&mut t, 1, 21, 3).1.route,
        Some(ExecutionRoute::Portable)
    );
    // The failed bounded detached attempt leaves normal publication available.
    assert_eq!(m.prepare_call("run").unwrap().code_bytes() > 0, NATIVE);
}

#[test]
fn unsupported_effectful_export_fails_preparation_and_preserves_portable_diagnostic() {
    let source = "fluxr 1\npub run 2 x uint y uint uint ret host missing uint 0";
    let mut portable =
        TieredCall::new(module(source), "run", pin(1), TierMode::Portable, 4096).unwrap();
    let mut eager = TieredCall::new(module(source), "run", pin(1), TierMode::Eager, 4096).unwrap();
    eager.consider(&costs(1), 100);
    assert_eq!(
        eager.prepare_pending(&AtomicBool::new(false)).status,
        PrepareStatus::Failed
    );
    let (expected, _) = run(&mut portable, 1, 21, 3);
    let (actual, attribution) = run(&mut eager, 1, 21, 3);
    let actual = actual.unwrap_err();
    let expected = expected.unwrap_err();
    assert_eq!(actual, expected);
    assert_eq!(actual.diagnostic(), expected.diagnostic());
    assert_eq!(attribution.route, Some(ExecutionRoute::Portable));
    assert_eq!(attribution.native_attempts, 0);
    assert_eq!(eager.stats().activations, 0);
    assert_eq!(eager.resources().active_code_bytes, 0);
}
