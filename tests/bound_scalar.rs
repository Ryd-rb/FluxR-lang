//! Opt-in typed calls retain the portable evaluator as their error oracle.
use fluxr::structured::{
    ExecutionRoute, HostServices, Invocation, Limits, Module, SourceDocument, Value, Workspace,
};
use std::sync::atomic::{AtomicBool, Ordering};

const GENERATION: u64 = 17;
const DIVISION: &str = "v2 (pub div (x:u64 y:u64) u64 = (/ x y))
    (pub rem (x:u64 y:u64) u64 = (% x y))";

fn assert_accelerated(route: ExecutionRoute) {
    assert_eq!(
        route,
        if cfg!(all(
            feature = "typed-jit",
            target_arch = "x86_64",
            any(
                target_os = "windows",
                all(target_os = "linux", target_env = "gnu")
            )
        )) {
            ExecutionRoute::TypedJit
        } else {
            ExecutionRoute::Portable
        }
    );
}

#[test]
fn binding_rejects_unknown_exports_and_every_wrong_signature_shape() {
    for source in [
        "v2 (pub run (x:i64 y:u64) u64 = y)",
        "v2 (pub run (x:u64 y:i64) u64 = x)",
        "v2 (pub run (x:u64 y:u64) bool = (== x y))",
        "v2 (pub run (x:u64) u64 = x)",
        "v2 (pub run (x:u64 y:u64 z:u64) u64 = z)",
        "v2 (inputs n:u64) (pub run (x:u64 y:u64) u64 = $n)",
    ] {
        let module = Module::compile_compact(source).unwrap();
        let error = module.bind_u64_binary("run", GENERATION).err().unwrap();
        assert_eq!(
            error.diagnostic().unwrap().code().as_str(),
            "FLX-TYPE-MISMATCH"
        );
    }
    let module = Module::compile_compact(DIVISION).unwrap();
    assert_eq!(
        module
            .bind_u64_binary("missing", GENERATION)
            .err()
            .unwrap()
            .diagnostic()
            .unwrap()
            .code()
            .as_str(),
        "FLX-UNKNOWN-SYMBOL"
    );
}

#[test]
fn division_remainder_extremes_traps_and_exact_limits_match_all_existing_routes() {
    let module = Module::compile_compact(DIVISION).unwrap();
    let cancel = AtomicBool::new(false);
    let mut workspace = Workspace::default();
    let mut oracle = Workspace::default();
    for export in ["div", "rem"] {
        let bound = module.bind_u64_binary(export, GENERATION).unwrap();
        assert_eq!(
            bound.code_bytes() > 0,
            cfg!(all(
                feature = "typed-jit",
                target_arch = "x86_64",
                any(
                    target_os = "windows",
                    all(target_os = "linux", target_env = "gnu")
                )
            ))
        );
        let prepared = module.prepare_call(export).unwrap();
        for x in [0, 1, (1 << 63) - 1, 1 << 63, u64::MAX] {
            for y in [0, 1, (1 << 63) - 1, 1 << 63, u64::MAX] {
                let expected = if export == "div" {
                    x.checked_div(y)
                } else {
                    x.checked_rem(y)
                };
                for instructions in 0..=5 {
                    for cells in 0..=7 {
                        for frames in 0..=1 {
                            let limits = Limits {
                                instructions,
                                cells,
                                frames,
                            };
                            let args = [Value::U64(x), Value::U64(y)];
                            let invocation = || Invocation {
                                export,
                                inputs: &[],
                                arguments: &args,
                                limits,
                            };
                            let portable = module.run_portable_with(invocation(), &mut oracle);
                            let (actual, route) = bound.run_with_route(
                                x,
                                y,
                                limits,
                                GENERATION,
                                &cancel,
                                &mut workspace,
                            );
                            assert_eq!(
                                actual.as_ref().map(|value| Value::U64(*value)),
                                portable.as_ref().map(|value| value.clone())
                            );
                            assert_eq!(
                                bound
                                    .run_portable_with(
                                        x,
                                        y,
                                        limits,
                                        GENERATION,
                                        &cancel,
                                        &mut workspace
                                    )
                                    .map(Value::U64),
                                portable
                            );
                            assert_eq!(module.run_with(invocation(), &mut workspace), portable);
                            assert_eq!(
                                prepared.run_with(&[], &args, limits, &mut workspace),
                                portable
                            );
                            if actual.is_ok() {
                                assert_eq!(actual.ok(), expected);
                                assert_accelerated(route);
                            } else {
                                assert_eq!(route, ExecutionRoute::Portable);
                            }
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn stale_generation_precedes_entry_cancellation_and_portable_errors() {
    let module = Module::compile_compact(DIVISION).unwrap();
    let bound = module.bind_u64_binary("div", GENERATION).unwrap();
    let cancel = AtomicBool::new(true);
    let limits = Limits {
        instructions: 0,
        cells: 0,
        frames: 0,
    };
    let mut workspace = Workspace::default();
    for current in [0, GENERATION - 1, GENERATION + 1, u64::MAX] {
        let (actual, route) = bound.run_with_route(1, 0, limits, current, &cancel, &mut workspace);
        assert_eq!(
            actual.unwrap_err().to_string(),
            "bound scalar generation changed"
        );
        assert_eq!(route, ExecutionRoute::Portable);
        assert_eq!(
            bound
                .run_portable_with(1, 0, limits, current, &cancel, &mut workspace)
                .unwrap_err()
                .to_string(),
            "bound scalar generation changed"
        );
    }
    assert_eq!(
        bound
            .run_with_route(1, 0, limits, GENERATION, &cancel, &mut workspace)
            .0
            .unwrap_err()
            .to_string(),
        "bound scalar call cancelled"
    );
    assert_eq!(
        bound
            .run_portable_with(1, 0, limits, GENERATION, &cancel, &mut workspace)
            .unwrap_err()
            .to_string(),
        "bound scalar call cancelled"
    );
    cancel.store(false, Ordering::Release);
    assert_eq!(
        bound
            .run_with_route(
                u64::MAX,
                1,
                Limits::default(),
                GENERATION,
                &cancel,
                &mut workspace
            )
            .0,
        Ok(u64::MAX)
    );
}

fn gcd(mut x: u64, mut y: u64) -> u64 {
    while y != 0 {
        (x, y) = (y, x % y);
    }
    x
}

#[test]
fn dynamic_metered_unsigned_gcd_matches_rust_and_portable_limits() {
    let module = SourceDocument::parse(include_str!("../examples/cookbook/gcd.fluxr"))
        .unwrap()
        .compile()
        .unwrap();
    let bound = module.bind_u64_binary("run", GENERATION).unwrap();
    let cancel = AtomicBool::new(false);
    let mut workspace = Workspace::default();
    let mut oracle = Workspace::default();
    for (x, y) in [
        (0, 0),
        (48, 18),
        (0, u64::MAX),
        (1 << 63, 1 << 62),
        (u64::MAX, 1 << 63),
    ] {
        let (actual, route) =
            bound.run_with_route(x, y, Limits::default(), GENERATION, &cancel, &mut workspace);
        assert_eq!(actual, Ok(gcd(x, y)));
        assert_accelerated(route);
        for limits in (0..=96)
            .map(|instructions| Limits {
                instructions,
                ..Limits::default()
            })
            .chain((0..=40).map(|cells| Limits {
                cells,
                ..Limits::default()
            }))
            .chain((0..=2).map(|frames| Limits {
                frames,
                ..Limits::default()
            }))
        {
            let args = [Value::U64(x), Value::U64(y)];
            let expected = module.run_portable_with(
                Invocation {
                    export: "run",
                    inputs: &[],
                    arguments: &args,
                    limits,
                },
                &mut oracle,
            );
            let (actual, route) =
                bound.run_with_route(x, y, limits, GENERATION, &cancel, &mut workspace);
            assert_eq!(actual.map(Value::U64), expected);
            if expected.is_err() {
                assert_eq!(route, ExecutionRoute::Portable);
            }
        }
    }
}

#[test]
fn portable_only_recursive_export_remains_supported() {
    let module = Module::compile_compact(
        "v2 (pub run (x:u64 y:u64) u64 () (if (== x 0u) ((ret y)) ((ret (call run (- x 1u) y)))))",
    )
    .unwrap();
    let bound = module.bind_u64_binary("run", GENERATION).unwrap();
    assert_eq!(bound.code_bytes(), 0);
    let cancel = AtomicBool::new(false);
    let mut workspace = Workspace::default();
    let (result, route) = bound.run_with_route(
        3,
        u64::MAX,
        Limits::default(),
        GENERATION,
        &cancel,
        &mut workspace,
    );
    assert_eq!(result, Ok(u64::MAX));
    assert_eq!(route, ExecutionRoute::Portable);
}

#[test]
fn checked_traps_keep_portable_diagnostics_and_source_locations() {
    let cancel = AtomicBool::new(false);
    for source in [
        "fluxr 1\npub run 2 x uint y uint uint ret add x y",
        "fluxr 1\npub run 2 x uint y uint uint do 1 z uint 1 ret div z y",
    ] {
        let module = SourceDocument::parse(source).unwrap().compile().unwrap();
        let bound = module.bind_u64_binary("run", GENERATION).unwrap();
        let mut workspace = Workspace::default();
        for limits in [
            Limits::default(),
            Limits {
                instructions: 0,
                ..Limits::default()
            },
        ] {
            let args = [Value::U64(u64::MAX), Value::U64(1)];
            let expected = module
                .run_portable_with(
                    Invocation {
                        export: "run",
                        inputs: &[],
                        arguments: &args,
                        limits,
                    },
                    &mut workspace,
                )
                .unwrap_err();
            let (actual, route) =
                bound.run_with_route(u64::MAX, 1, limits, GENERATION, &cancel, &mut workspace);
            let actual = actual.unwrap_err();
            assert_eq!(actual, expected);
            assert_eq!(
                serde_json::to_value(actual.diagnostic()).unwrap(),
                serde_json::to_value(expected.diagnostic()).unwrap()
            );
            assert_eq!(route, ExecutionRoute::Portable);
        }
    }
}

#[test]
fn shared_handle_has_call_local_scratch_in_concurrent_and_nested_host_entries() {
    let module = Module::compile_compact(DIVISION).unwrap();
    let bound = module.bind_u64_binary("div", GENERATION).unwrap();
    let cancel = AtomicBool::new(false);
    std::thread::scope(|scope| {
        for divisor in [1, 3] {
            let bound = &bound;
            let cancel = &cancel;
            scope.spawn(move || {
                let mut workspace = Workspace::default();
                for x in [0, 1 << 63, u64::MAX] {
                    assert_eq!(
                        bound
                            .run_with_route(
                                x,
                                divisor,
                                Limits::default(),
                                GENERATION,
                                cancel,
                                &mut workspace
                            )
                            .0,
                        Ok(x / divisor)
                    );
                }
            });
        }
    });
    struct Host<'a>(&'a fluxr::structured::BoundU64Binary<'a>, &'a AtomicBool);
    impl HostServices for Host<'_> {
        fn call(&self, _: &str, _: &[Value]) -> Result<Value, fluxr::Error> {
            self.0
                .run_with_route(
                    u64::MAX,
                    3,
                    Limits::default(),
                    GENERATION,
                    self.1,
                    &mut Workspace::default(),
                )
                .0
                .map(Value::U64)
        }
    }
    let outer = SourceDocument::parse("fluxr 1\npub run 0 uint ret host nested uint 0")
        .unwrap()
        .compile()
        .unwrap();
    let result = outer.run_with_host(
        Invocation {
            export: "run",
            inputs: &[],
            arguments: &[],
            limits: Limits::default(),
        },
        &mut Workspace::default(),
        &Host(&bound, &cancel),
    );
    assert_eq!(result, Ok(Value::U64(u64::MAX / 3)));
}
