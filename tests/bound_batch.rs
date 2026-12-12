//! Non-image contracts for the single-crossing, atomically published batch.
use fluxr::structured::{
    BatchLimits, BatchWorkspace, ExecutionRoute, FallbackReason, Invocation, Limits,
    MAX_BATCH_INSTRUCTIONS, MAX_BATCH_ROWS, Module, SourceDocument, Value, Workspace,
};
use std::sync::atomic::{AtomicBool, Ordering};

const GENERATION: u64 = 41;
const SOURCE: &str = "v2
    (pub div (x:u64 y:u64) u64 = (/ x y))
    (pub rem (x:u64 y:u64) u64 = (% x y))
    (pub add (x:u64 y:u64) u64 = (+ x y))
    (pub sub (x:u64 y:u64) u64 = (- x y))
    (pub mul (x:u64 y:u64) u64 = (* x y))";

fn native_enabled() -> bool {
    cfg!(all(
        feature = "typed-jit",
        target_arch = "x86_64",
        any(
            target_os = "windows",
            all(target_os = "linux", target_env = "gnu")
        )
    ))
}

fn exact() -> BatchLimits {
    BatchLimits {
        per_row: Limits {
            instructions: 4,
            cells: 6,
            frames: 1,
        },
        total_instructions: MAX_BATCH_INSTRUCTIONS,
    }
}

fn oracle(
    module: &Module,
    export: &str,
    x: &[u64],
    y: &[u64],
    limits: Limits,
) -> Result<Vec<u64>, (usize, fluxr::Error)> {
    let mut workspace = Workspace::default();
    x.iter()
        .zip(y)
        .enumerate()
        .map(|(row, (&x, &y))| {
            let args = [Value::U64(x), Value::U64(y)];
            module
                .run_portable_with(
                    Invocation {
                        export,
                        inputs: &[],
                        arguments: &args,
                        limits,
                    },
                    &mut workspace,
                )
                .map(|value| {
                    let Value::U64(value) = value else {
                        panic!("unsigned result")
                    };
                    value
                })
                .map_err(|error| (row, error))
        })
        .collect()
}

#[test]
fn contiguous_sizes_match_rust_and_portable_with_exactly_one_native_crossing() {
    let module = Module::compile_compact(SOURCE).unwrap();
    let cancel = AtomicBool::new(false);
    for export in ["div", "rem", "add", "sub", "mul"] {
        let bound = module.bind_u64_binary_batch(export, GENERATION).unwrap();
        assert_eq!(bound.code_bytes() > 0, native_enabled());
        let mut workspace = BatchWorkspace::default();
        for rows in [0, 1, 8, 64, 1024] {
            let x: Vec<_> = (0..rows).map(|i| 100_000 + i as u64).collect();
            let y: Vec<_> = (0..rows).map(|i| 1 + i as u64).collect();
            let expected: Vec<_> = x
                .iter()
                .zip(&y)
                .map(|(&x, &y)| match export {
                    "div" => x.checked_div(y).unwrap(),
                    "rem" => x.checked_rem(y).unwrap(),
                    "add" => x.checked_add(y).unwrap(),
                    "sub" => x.checked_sub(y).unwrap(),
                    _ => x.checked_mul(y).unwrap(),
                })
                .collect();
            assert_eq!(
                oracle(&module, export, &x, &y, exact().per_row).unwrap(),
                expected
            );
            let mut output = vec![u64::MAX; rows];
            let outcome = bound.run_with_route(
                &x,
                &y,
                &mut output,
                exact(),
                GENERATION,
                &cancel,
                &mut workspace,
            );
            outcome.result.unwrap();
            assert_eq!(output, expected);
            let accelerated = rows > 0 && native_enabled();
            assert_eq!(outcome.native_crossings, u8::from(accelerated));
            assert_eq!(
                outcome.route,
                if accelerated {
                    ExecutionRoute::TypedJit
                } else {
                    ExecutionRoute::Portable
                }
            );
            if accelerated || rows == 0 {
                assert_eq!(outcome.fallback, None);
            }
            let capacity = workspace.scratch_capacity();
            output.fill(0);
            let portable = bound.run_portable_with(
                &x,
                &y,
                &mut output,
                exact(),
                GENERATION,
                &cancel,
                &mut workspace,
            );
            portable.result.unwrap();
            assert_eq!(portable.route, ExecutionRoute::Portable);
            assert_eq!(portable.native_crossings, 0);
            assert_eq!(portable.fallback, None);
            assert_eq!(output, expected);
            assert_eq!(workspace.scratch_capacity(), capacity);
        }
    }
}

#[test]
fn first_middle_last_and_multiple_traps_keep_atomic_output_and_source_diagnostics() {
    let module = Module::compile_compact(SOURCE).unwrap();
    let cancel = AtomicBool::new(false);
    for export in ["div", "rem", "add", "sub", "mul"] {
        let bound = module.bind_u64_binary_batch(export, GENERATION).unwrap();
        let mut workspace = BatchWorkspace::default();
        for first in [0, 4, 7] {
            let mut x = [100u64; 8];
            let mut y = [2u64; 8];
            for row in [first, 7] {
                (x[row], y[row]) = match export {
                    "div" | "rem" => (100, 0),
                    "add" => (u64::MAX, 1),
                    "sub" => (0, 1),
                    _ => (u64::MAX, 2),
                };
            }
            let expected = oracle(&module, export, &x, &y, exact().per_row).unwrap_err();
            assert_eq!(expected.0, first);
            for portable in [false, true] {
                let mut output = [0x1234; 8];
                let outcome = if portable {
                    bound.run_portable_with(
                        &x,
                        &y,
                        &mut output,
                        exact(),
                        GENERATION,
                        &cancel,
                        &mut workspace,
                    )
                } else {
                    bound.run_with_route(
                        &x,
                        &y,
                        &mut output,
                        exact(),
                        GENERATION,
                        &cancel,
                        &mut workspace,
                    )
                };
                let error = outcome.result.unwrap_err();
                assert_eq!(error.row, Some(first));
                assert_eq!(error.error, expected.1);
                assert_eq!(
                    serde_json::to_value(error.error.diagnostic()).unwrap(),
                    serde_json::to_value(expected.1.diagnostic()).unwrap()
                );
                assert_eq!(output, [0x1234; 8]);
                assert_eq!(outcome.route, ExecutionRoute::Portable);
                assert_eq!(
                    outcome.native_crossings,
                    u8::from(!portable && native_enabled())
                );
                if !portable && native_enabled() {
                    assert_eq!(
                        outcome.fallback,
                        Some(FallbackReason::InvocationDeclinedUnclassified)
                    );
                }
            }
            // Reuse the same staging after its partial native prefix failed.
            let mut output = [0; 8];
            bound
                .run_with_route(
                    &[100; 8],
                    &[2; 8],
                    &mut output,
                    exact(),
                    GENERATION,
                    &cancel,
                    &mut workspace,
                )
                .result
                .unwrap();
            assert_eq!(
                output,
                oracle(&module, export, &[100; 8], &[2; 8], exact().per_row)
                    .unwrap()
                    .as_slice()
            );
        }
    }
}

#[test]
fn high_unsigned_bits_and_every_small_resource_boundary_match_portable() {
    let module = Module::compile_compact(SOURCE).unwrap();
    let cancel = AtomicBool::new(false);
    for export in ["div", "rem", "add", "sub", "mul"] {
        let bound = module.bind_u64_binary_batch(export, GENERATION).unwrap();
        let mut workspace = BatchWorkspace::default();
        for (x, y) in [
            (u64::MAX, 1),
            (1 << 63, 1 << 63),
            (0, 0),
            (u64::MAX, u64::MAX),
        ] {
            for instructions in 0..=5 {
                for cells in 0..=7 {
                    for frames in 0..=1 {
                        let limits = BatchLimits {
                            per_row: Limits {
                                instructions,
                                cells,
                                frames,
                            },
                            ..exact()
                        };
                        let x = [x; 8];
                        let y = [y; 8];
                        let expected = oracle(&module, export, &x, &y, limits.per_row);
                        let mut output = [123; 8];
                        let outcome = bound.run_with_route(
                            &x,
                            &y,
                            &mut output,
                            limits,
                            GENERATION,
                            &cancel,
                            &mut workspace,
                        );
                        if instructions < 4 || cells < 6 || frames == 0 {
                            assert_eq!(outcome.native_crossings, 0);
                        }
                        match expected {
                            Ok(values) => {
                                outcome.result.unwrap();
                                assert_eq!(output.as_slice(), values);
                            }
                            Err((row, error)) => {
                                let actual = outcome.result.unwrap_err();
                                assert_eq!(actual.row, Some(row));
                                assert_eq!(actual.error, error);
                                assert_eq!(output, [123; 8]);
                            }
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn entry_order_bad_lengths_row_cap_and_checked_total_reservation() {
    let module = Module::compile_compact(SOURCE).unwrap();
    let bound = module.bind_u64_binary_batch("div", GENERATION).unwrap();
    let cancel = AtomicBool::new(true);
    let mut workspace = BatchWorkspace::default();
    let mut output = [123; 8];
    for generation in [GENERATION - 1, GENERATION] {
        let outcome = bound.run_with_route(
            &[],
            &[1],
            &mut output,
            exact(),
            generation,
            &cancel,
            &mut workspace,
        );
        let error = outcome.result.unwrap_err();
        assert_eq!(error.row, None);
        assert_eq!(
            error.error.to_string(),
            if generation == GENERATION {
                "bound scalar call cancelled"
            } else {
                "bound scalar generation changed"
            }
        );
        assert_eq!(outcome.native_crossings, 0);
        assert_eq!(output, [123; 8]);
    }
    cancel.store(false, Ordering::Release);
    for (x, y) in [
        (&[100][..], &[2][..]),
        (&[100; 8][..], &[2][..]),
        (&[100][..], &[2; 8][..]),
    ] {
        let outcome = bound.run_with_route(
            x,
            y,
            &mut output,
            exact(),
            GENERATION,
            &cancel,
            &mut workspace,
        );
        assert_eq!(outcome.result.unwrap_err().row, None);
        assert_eq!(outcome.native_crossings, 0);
        assert_eq!(output, [123; 8]);
    }
    for limits in [
        BatchLimits {
            total_instructions: 31,
            ..exact()
        },
        BatchLimits {
            per_row: Limits {
                instructions: u64::MAX,
                ..exact().per_row
            },
            total_instructions: u64::MAX,
        },
        BatchLimits {
            per_row: Limits {
                instructions: MAX_BATCH_INSTRUCTIONS / 8 + 1,
                ..exact().per_row
            },
            total_instructions: u64::MAX,
        },
    ] {
        let outcome = bound.run_with_route(
            &[100; 8],
            &[2; 8],
            &mut output,
            limits,
            GENERATION,
            &cancel,
            &mut workspace,
        );
        let error = outcome.result.unwrap_err();
        assert_eq!(error.row, None);
        assert_eq!(
            error.error.diagnostic().unwrap().code().as_str(),
            "FLX-RESOURCE"
        );
        assert_eq!(outcome.native_crossings, 0);
        assert_eq!(output, [123; 8]);
    }
    let mut too_many = vec![123; MAX_BATCH_ROWS + 1];
    let outcome = bound.run_with_route(
        &vec![100; MAX_BATCH_ROWS + 1],
        &vec![2; MAX_BATCH_ROWS + 1],
        &mut too_many,
        exact(),
        GENERATION,
        &cancel,
        &mut workspace,
    );
    assert_eq!(outcome.result.unwrap_err().row, None);
    assert!(too_many.iter().all(|&value| value == 123));
    let mut full = vec![123; MAX_BATCH_ROWS];
    let outcome = bound.run_with_route(
        &vec![100; MAX_BATCH_ROWS],
        &vec![2; MAX_BATCH_ROWS],
        &mut full,
        exact(),
        GENERATION,
        &cancel,
        &mut workspace,
    );
    outcome.result.unwrap();
    assert!(full.iter().all(|&value| value == 50));
    assert!(workspace.scratch_capacity() <= MAX_BATCH_ROWS);
    // The total reservation limit is inclusive.
    let outcome = bound.run_with_route(
        &[100; 8],
        &[2; 8],
        &mut output,
        BatchLimits {
            total_instructions: 32,
            ..exact()
        },
        GENERATION,
        &cancel,
        &mut workspace,
    );
    outcome.result.unwrap();
    assert_eq!(output, [50; 8]);
    let outcome = bound.run_with_route(
        &[100; 8],
        &[2; 8],
        &mut output,
        BatchLimits {
            per_row: Limits {
                instructions: MAX_BATCH_INSTRUCTIONS / 8,
                ..exact().per_row
            },
            total_instructions: u64::MAX,
        },
        GENERATION,
        &cancel,
        &mut workspace,
    );
    outcome.result.unwrap();
    assert_eq!(output, [50; 8]);
    let outcome = bound.run_with_route(
        &[],
        &[],
        &mut [],
        BatchLimits {
            per_row: Limits {
                instructions: u64::MAX,
                ..exact().per_row
            },
            total_instructions: 0,
        },
        GENERATION,
        &cancel,
        &mut workspace,
    );
    outcome.result.unwrap();
    assert_eq!(outcome.native_crossings, 0);
    assert_eq!(outcome.fallback, None);
}

#[test]
fn shared_input_aliases_and_concurrent_handles_keep_independent_staging() {
    let module = Module::compile_compact(SOURCE).unwrap();
    let bound = module.bind_u64_binary_batch("div", GENERATION).unwrap();
    let cancel = AtomicBool::new(false);
    let input = [1, 1 << 63, u64::MAX, 8, 99, 123, 32, 1];
    std::thread::scope(|scope| {
        for _ in 0..2 {
            let bound = &bound;
            let cancel = &cancel;
            let input = &input;
            scope.spawn(move || {
                let mut workspace = BatchWorkspace::default();
                for _ in 0..10 {
                    let mut output = [0; 8];
                    bound
                        .run_with_route(
                            input,
                            input,
                            &mut output,
                            exact(),
                            GENERATION,
                            cancel,
                            &mut workspace,
                        )
                        .result
                        .unwrap();
                    assert_eq!(output, [1; 8]);
                }
            });
        }
    });
}

#[test]
fn complex_and_recursive_exports_use_portable_fallback_without_native_entries() {
    for source in [
        "v2 (pub run (x:u64 y:u64) u64 () (if (== x 0u) ((ret y)) ((ret (call run (- x 1u) y)))))",
        "v2 (pub run (x:u64 y:u64) u64 () (if (== x 0u) ((ret y)) ((ret x))))",
    ] {
        let module = Module::compile_compact(source).unwrap();
        let bound = module.bind_u64_binary_batch("run", GENERATION).unwrap();
        assert_eq!(bound.code_bytes(), 0);
        let mut output = [0; 8];
        let outcome = bound.run_with_route(
            &[3; 8],
            &[u64::MAX; 8],
            &mut output,
            BatchLimits::default(),
            GENERATION,
            &AtomicBool::new(false),
            &mut BatchWorkspace::default(),
        );
        outcome.result.unwrap();
        assert_eq!(outcome.route, ExecutionRoute::Portable);
        assert_eq!(outcome.native_crossings, 0);
        assert_eq!(
            output.as_slice(),
            oracle(&module, "run", &[3; 8], &[u64::MAX; 8], Limits::default()).unwrap()
        );
    }
}

#[test]
fn binding_reuses_signature_validation_and_rejects_host_effects() {
    let module = Module::compile_compact(SOURCE).unwrap();
    assert!(module.bind_u64_binary_batch("missing", GENERATION).is_err());
    for source in [
        "v2 (pub run (x:i64 y:u64) u64 = y)",
        "v2 (pub run (x:u64 y:u64) bool = (== x y))",
        "v2 (inputs n:u64) (pub run (x:u64 y:u64) u64 = $n)",
    ] {
        let module = Module::compile_compact(source).unwrap();
        assert!(module.bind_u64_binary_batch("run", GENERATION).is_err());
    }
    for source in [
        "fluxr 1\npub run 2 x uint y uint uint ret host service uint 0",
        "fluxr 1\nfn helper 0 uint ret host service uint 0\npub run 2 x uint y uint uint ret call helper 0",
    ] {
        let module = SourceDocument::parse(source).unwrap().compile().unwrap();
        assert!(module.export_uses_host("run"));
        assert_eq!(
            module
                .bind_u64_binary_batch("run", GENERATION)
                .err()
                .unwrap()
                .to_string(),
            "bound batch requires a pure export"
        );
    }
}

#[test]
fn identity_constant_and_uninitialized_entries_cover_guardless_and_guarded_ir() {
    let cancel = AtomicBool::new(false);
    for source in [
        "v2 (pub run (x:u64 y:u64) u64 = x)",
        "v2 (pub run (x:u64 y:u64) u64 = 18446744073709551615u)",
        "v2 (pub run (x:u64 y:u64) u64 (z:u64) (ret z))",
    ] {
        let module = Module::compile_compact(source).unwrap();
        let bound = module.bind_u64_binary_batch("run", GENERATION).unwrap();
        assert_eq!(bound.code_bytes() > 0, native_enabled());
        let mut output = [123; 8];
        let expected = oracle(&module, "run", &[1 << 63; 8], &[1; 8], Limits::default());
        let outcome = bound.run_with_route(
            &[1 << 63; 8],
            &[1; 8],
            &mut output,
            BatchLimits::default(),
            GENERATION,
            &cancel,
            &mut BatchWorkspace::default(),
        );
        match expected {
            Ok(values) => {
                outcome.result.unwrap();
                assert_eq!(output.as_slice(), values);
                assert_eq!(outcome.native_crossings, u8::from(native_enabled()));
            }
            Err((row, error)) => {
                let actual = outcome.result.unwrap_err();
                assert_eq!(actual.row, Some(row));
                assert_eq!(actual.error, error);
                assert_eq!(output, [123; 8]);
            }
        }
    }
}
