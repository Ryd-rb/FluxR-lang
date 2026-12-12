//! Public-contract checks against optimized Rust arithmetic and portable errors.
use fluxr::structured::guarded::{
    GuardPolicy, GuardPrepareStatus as Status, GuardRoute, GuardedU64Division,
};
use fluxr::structured::tiering::TierPin;
use fluxr::structured::{ExecutionRoute, Limits, Module, Workspace};
use std::sync::atomic::{AtomicBool, Ordering};

const PIN: TierPin = TierPin {
    generation: 7,
    revision: 3,
};
const LIMITS: Limits = Limits {
    instructions: 4,
    cells: 6,
    frames: 1,
};
const NATIVE: bool = cfg!(all(
    feature = "typed-jit",
    target_arch = "x86_64",
    any(
        target_os = "windows",
        all(target_os = "linux", target_env = "gnu")
    )
));
fn module() -> Module {
    Module::compile_compact("v2 (pub run (x:u64 y:u64) u64 = (/ x y))").unwrap()
}
fn policy() -> GuardPolicy {
    GuardPolicy {
        min_observations: 2,
        max_variants: 2,
        max_preparations: 8,
        max_code_bytes: 4096,
    }
}
fn observe(call: &mut GuardedU64Division<'_>, divisor: u64) {
    let mut workspace = Workspace::default();
    for x in [0, u64::MAX] {
        let (actual, route) = call.run_with_route(
            x,
            divisor,
            LIMITS,
            PIN,
            &AtomicBool::new(false),
            &mut workspace,
        );
        assert_eq!(actual.unwrap(), x / divisor);
        assert_eq!(
            route,
            if NATIVE {
                GuardRoute::GenericJit
            } else {
                GuardRoute::Portable
            }
        );
    }
}
fn prepare(call: &mut GuardedU64Division<'_>, divisor: u64) -> usize {
    let outcome = call.prepare_divisor(divisor, PIN, &AtomicBool::new(false));
    assert_eq!(
        outcome.status,
        if NATIVE {
            Status::Ready
        } else {
            Status::Failed
        }
    );
    if NATIVE {
        assert!(outcome.code_bytes > 0);
    } else {
        assert_eq!(outcome.code_bytes, 0);
    }
    outcome.code_bytes
}

#[test]
fn recurring_stable_and_holdout_values_preserve_all_bits_and_routes() {
    let module = module();
    let mut call = module
        .bind_guarded_u64_division("run", PIN, policy())
        .unwrap();
    assert_eq!(
        call.prepare_divisor(8, PIN, &AtomicBool::new(false)).status,
        Status::NotRecurring
    );
    observe(&mut call, 8);
    prepare(&mut call, 8);
    let generic = module.bind_u64_binary("run", PIN.generation).unwrap();
    let mut workspace = Workspace::default();
    for x in [0, 1, 7, 8, 9, (1 << 63) - 1, 1 << 63, u64::MAX] {
        let (actual, route) =
            call.run_with_route(x, 8, LIMITS, PIN, &AtomicBool::new(false), &mut workspace);
        assert_eq!(actual.unwrap(), x / 8);
        assert_eq!(
            route,
            if NATIVE {
                GuardRoute::GuardHit
            } else {
                GuardRoute::Portable
            }
        );
        let (expected, base_route) = generic.run_with_route(
            x,
            8,
            LIMITS,
            PIN.generation,
            &AtomicBool::new(false),
            &mut workspace,
        );
        assert_eq!(expected.unwrap(), x / 8);
        assert_eq!(
            base_route,
            if NATIVE {
                ExecutionRoute::TypedJit
            } else {
                ExecutionRoute::Portable
            }
        );
    }
    assert_eq!(call.stats().hits, if NATIVE { 8 } else { 0 });
}

#[test]
fn changing_adversarial_divisors_and_zero_fall_back_once() {
    let module = module();
    let mut call = module
        .bind_guarded_u64_division("run", PIN, policy())
        .unwrap();
    observe(&mut call, 8);
    prepare(&mut call, 8);
    let oracle = module.bind_u64_binary("run", PIN.generation).unwrap();
    let cancel = AtomicBool::new(false);
    let mut workspace = Workspace::default();
    let before = call.stats().misses;
    for y in [0, 1, 3, 8, 16, u64::MAX, 1 << 63, 8, 7, 0] {
        let (actual, route) =
            call.run_with_route(u64::MAX, y, LIMITS, PIN, &cancel, &mut workspace);
        let expected =
            oracle.run_portable_with(u64::MAX, y, LIMITS, PIN.generation, &cancel, &mut workspace);
        match (actual, expected) {
            (Ok(actual), Ok(expected)) => assert_eq!(actual, expected),
            (Err(actual), Err(expected)) => assert_eq!(actual, expected),
            values => panic!("mismatched {values:?}"),
        }
        assert_eq!(
            route,
            if NATIVE && y == 8 {
                GuardRoute::GuardHit
            } else if NATIVE && y != 0 {
                GuardRoute::GenericJit
            } else {
                GuardRoute::Portable
            }
        );
    }
    assert_eq!(call.stats().misses - before, if NATIVE { 8 } else { 10 });
    assert_eq!(call.stats().preparations_started, 1);
    for y in [0, 3, u64::MAX] {
        assert_eq!(
            call.prepare_divisor(y, PIN, &cancel).status,
            Status::UnsupportedDivisor
        );
    }
}

#[test]
fn every_budget_boundary_replays_exact_portable_diagnostic() {
    let module = module();
    let mut call = module
        .bind_guarded_u64_division("run", PIN, policy())
        .unwrap();
    observe(&mut call, 8);
    prepare(&mut call, 8);
    let oracle = module.bind_u64_binary("run", PIN.generation).unwrap();
    let cancel = AtomicBool::new(false);
    let mut workspace = Workspace::default();
    for instructions in 0..=4 {
        for cells in 0..=6 {
            for frames in 0..=1 {
                let limits = Limits {
                    instructions,
                    cells,
                    frames,
                };
                for y in [0, 8, 3] {
                    let (actual, route) =
                        call.run_with_route(u64::MAX, y, limits, PIN, &cancel, &mut workspace);
                    let expected = oracle.run_portable_with(
                        u64::MAX,
                        y,
                        limits,
                        PIN.generation,
                        &cancel,
                        &mut workspace,
                    );
                    match (actual, expected) {
                        (Ok(a), Ok(b)) => assert_eq!(a, b),
                        (Err(a), Err(b)) => {
                            assert_eq!(a, b);
                            assert_eq!(route, GuardRoute::Portable);
                        }
                        values => panic!("{instructions} {cells} {frames} {y}: {values:?}"),
                    }
                }
            }
        }
    }
}

#[test]
fn controls_and_cancelled_preparation_preserve_valid_code() {
    let module = module();
    let mut call = module
        .bind_guarded_u64_division("run", PIN, policy())
        .unwrap();
    observe(&mut call, 8);
    prepare(&mut call, 8);
    let before = call.resources();
    let cancel = AtomicBool::new(true);
    let stale = TierPin { revision: 4, ..PIN };
    let mut workspace = Workspace::default();
    let (error, route) = call.run_with_route(9, 8, LIMITS, stale, &cancel, &mut workspace);
    assert_eq!(error.unwrap_err().to_string(), "guard pin changed");
    assert_eq!(route, GuardRoute::Rejected);
    let (error, route) = call.run_with_route(9, 8, LIMITS, PIN, &cancel, &mut workspace);
    assert_eq!(
        error.unwrap_err().to_string(),
        "bound scalar call cancelled"
    );
    assert_eq!(route, GuardRoute::Rejected);
    assert_eq!(
        call.prepare_divisor(16, stale, &cancel).status,
        Status::Stale
    );
    assert_eq!(
        call.prepare_divisor(16, PIN, &cancel).status,
        Status::Cancelled
    );
    assert_eq!(call.resources(), before);
    cancel.store(false, Ordering::Release);
    assert_eq!(
        call.run_with_route(9, 8, LIMITS, PIN, &cancel, &mut workspace)
            .0
            .unwrap(),
        1
    );
}

#[test]
fn replacement_binds_full_key_and_rejects_bad_replacements_atomically() {
    let old = module();
    let replacement =
        Module::compile_compact("v2 (pub other (x:u64 y:u64) u64 = (/ x y))").unwrap();
    let bad = Module::compile_compact("v2 (pub run (x:u64 y:u64) u64 = (+ x y))").unwrap();
    let mut call = old.bind_guarded_u64_division("run", PIN, policy()).unwrap();
    observe(&mut call, 8);
    prepare(&mut call, 8);
    let before = call.resources();
    assert!(call.replace(&replacement, "other", PIN).is_err());
    let next = TierPin { revision: 4, ..PIN };
    assert!(call.replace(&bad, "run", next).is_err());
    assert_eq!(call.resources(), before);
    call.replace(&replacement, "other", next).unwrap();
    assert_eq!(call.resources().variant_code_bytes, 0);
    assert_eq!(call.resources().active_variants, 0);
    assert_eq!(
        call.prepare_divisor(8, next, &AtomicBool::new(false))
            .status,
        Status::NotRecurring
    );
    let mut workspace = Workspace::default();
    assert_eq!(
        call.run_with_route(9, 8, LIMITS, PIN, &AtomicBool::new(false), &mut workspace)
            .1,
        GuardRoute::Rejected
    );
    assert_eq!(
        call.run_with_route(9, 8, LIMITS, next, &AtomicBool::new(false), &mut workspace)
            .0
            .unwrap(),
        1
    );
    call.replace(
        &old,
        "run",
        TierPin {
            generation: 8,
            revision: 0,
        },
    )
    .unwrap();
    assert_eq!(call.resources().variant_code_bytes, 0);
}

#[test]
fn bounded_churn_and_explicit_eviction_account_only_owned_code() {
    let module = module();
    let mut config = policy();
    config.max_variants = 1;
    config.max_preparations = 3;
    let mut call = module
        .bind_guarded_u64_division("run", PIN, config)
        .unwrap();
    for divisor in [1, 8, 1 << 63] {
        observe(&mut call, divisor);
        prepare(&mut call, divisor);
        assert!(call.resources().active_variants <= 1);
        assert!(call.resources().variant_code_bytes <= config.max_code_bytes);
    }
    let cancel = AtomicBool::new(false);
    assert_eq!(
        call.prepare_divisor(1, PIN, &cancel).status,
        Status::AlreadyAttempted
    );
    observe(&mut call, 16);
    assert_eq!(
        call.prepare_divisor(16, PIN, &cancel).status,
        Status::PreparationLimit
    );
    let before = call.resources();
    assert_eq!(call.evict_divisor(1 << 63), NATIVE);
    assert_eq!(call.resources().variant_code_bytes, 0);
    assert_eq!(
        call.resources().generic_code_bytes,
        before.generic_code_bytes
    );
    assert_eq!(call.stats().preparations_started, 3);
    if NATIVE {
        assert_eq!(call.stats().evictions, 3);
        assert!(call.stats().discarded_code_bytes > 0);
    }
    call.clear_variants();
    assert!(!call.evict_divisor(1 << 63));
}

#[test]
fn zero_and_tiny_caps_never_publish_or_repeat_failed_builds() {
    let module = module();
    for cap in [0, 1] {
        let mut config = policy();
        config.max_code_bytes = cap;
        let mut call = module
            .bind_guarded_u64_division("run", PIN, config)
            .unwrap();
        observe(&mut call, 8);
        let first = call.prepare_divisor(8, PIN, &AtomicBool::new(false));
        assert_eq!(
            first.status,
            if cap == 0 {
                Status::CodeBudget
            } else {
                Status::Failed
            }
        );
        assert_eq!(first.code_bytes, 0);
        assert_eq!(call.resources().variant_code_bytes, 0);
        assert_eq!(
            call.prepare_divisor(8, PIN, &AtomicBool::new(false)).status,
            if cap == 0 {
                Status::CodeBudget
            } else {
                Status::AlreadyAttempted
            }
        );
        assert_eq!(
            call.stats().preparations_started,
            if cap == 0 { 0 } else { 1 }
        );
    }
}

#[test]
fn policy_and_complete_typed_shape_are_checked_on_every_backend() {
    let good = module();
    for source in [
        "v2 (pub run (x:u64 y:u64) u64 = (/ y x))",
        "v2 (pub run (x:u64 y:u64) u64 = (+ (/ x y) 0u))",
        "v2 (pub run (x:i64 y:i64) i64 = (/ x y))",
        "v2 (pub run (x:u64 y:u64) u64 = (% x y))",
        "v2 (pub run (x:u64 y:u64) u64 = (/ x 8u))",
    ] {
        let candidate = Module::compile_compact(source).unwrap();
        assert!(
            candidate
                .bind_guarded_u64_division("run", PIN, policy())
                .is_err(),
            "{source}"
        );
    }
    for config in [
        GuardPolicy {
            min_observations: 0,
            ..policy()
        },
        GuardPolicy {
            max_variants: 0,
            ..policy()
        },
        GuardPolicy {
            max_variants: 17,
            ..policy()
        },
        GuardPolicy {
            max_preparations: 65,
            ..policy()
        },
        GuardPolicy {
            max_code_bytes: 16 * 1024 * 1024 + 1,
            ..policy()
        },
    ] {
        assert!(good.bind_guarded_u64_division("run", PIN, config).is_err());
    }
}
