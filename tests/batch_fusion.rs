//! Full-traversal, pure, stage-major pipeline contracts; no image tests.
use fluxr::structured::{
    BatchLimits, ExecutionRoute, FusionRefusal, Invocation, Limits, MAX_BATCH_INSTRUCTIONS,
    MAX_BATCH_ROWS, Module, PipelineWorkspace, SourceDocument, Value, Workspace,
};
use std::sync::atomic::{AtomicBool, Ordering};

const PIN: u64 = 17;
const SOURCE: &str = "v2 (pub first (x:u64 y:u64) u64 = (+ x y))
    (pub second (x:u64 y:u64) u64 = (+ x y))
    (pub div (x:u64 y:u64) u64 = (/ x y))";
fn enabled() -> bool {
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

// Independent stage-major trace, including original diagnostic source frames.
fn oracle(
    module: &Module,
    names: [&str; 2],
    x: &[u64],
    y: &[u64],
    z: &[u64],
    limits: [BatchLimits; 2],
) -> Result<Vec<u64>, (usize, usize, fluxr::Error)> {
    let mut workspace = Workspace::default();
    let mut mid = vec![];
    let mut output = vec![];
    for stage in 0..2 {
        for row in 0..x.len() {
            let args = if stage == 0 {
                [Value::U64(x[row]), Value::U64(y[row])]
            } else {
                [Value::U64(mid[row]), Value::U64(z[row])]
            };
            let value = module
                .run_portable_with(
                    Invocation {
                        export: names[stage],
                        inputs: &[],
                        arguments: &args,
                        limits: limits[stage].per_row,
                    },
                    &mut workspace,
                )
                .map_err(|error| (stage, row, error))?;
            let Value::U64(value) = value else {
                panic!("unsigned result")
            };
            if stage == 0 {
                mid.push(value);
            } else {
                output.push(value);
            }
        }
    }
    Ok(output)
}

#[test]
fn empty_odd_and_max_lengths_match_independent_reference_without_intermediate() {
    let module = Module::compile_compact(SOURCE).unwrap();
    let pipeline = module
        .bind_u64_binary_pipeline("first", "second", PIN)
        .unwrap();
    assert_eq!(pipeline.code_bytes() > 0, enabled());
    assert_eq!(
        pipeline.preparation_refusal(),
        if enabled() {
            None
        } else if !cfg!(feature = "typed-jit") {
            Some(FusionRefusal::FeatureDisabled)
        } else {
            Some(FusionRefusal::PlatformUnsupported)
        }
    );
    let cancel = AtomicBool::new(false);
    for n in [0, 1, 3, 127, 4096, MAX_BATCH_ROWS] {
        let x: Vec<_> = (0..n as u64).collect();
        let y = vec![2; n];
        let z = vec![3; n];
        let expected: Vec<_> = x.iter().map(|x| x + 5).collect();
        let mut output = vec![99; n];
        let mut workspace = PipelineWorkspace::default();
        let result = pipeline.run_with_route(
            &x,
            &y,
            &z,
            &mut output,
            [exact(); 2],
            PIN,
            &cancel,
            &mut workspace,
        );
        result.result.unwrap();
        assert_eq!(output, expected);
        let fused = enabled() && n != 0;
        assert_eq!(result.native_crossings, u8::from(fused));
        assert_eq!(
            result.route,
            if fused {
                ExecutionRoute::TypedJit
            } else {
                ExecutionRoute::Portable
            }
        );
        assert_eq!(result.eliminated_materializations, u8::from(fused));
        assert_eq!(
            result.eliminated_intermediate_bytes,
            if fused { 16 * n } else { 0 }
        );
        if fused {
            assert_eq!(workspace.intermediate_capacity(), 0);
        }
        assert!(workspace.scratch_capacity() <= MAX_BATCH_ROWS);
        if n <= 127 {
            assert_eq!(
                oracle(&module, ["first", "second"], &x, &y, &z, [exact(); 2]).unwrap(),
                expected
            );
        }
        let capacity = workspace.scratch_capacity();
        let result = pipeline.run_unfused_with(
            &x,
            &y,
            &z,
            &mut output,
            [exact(); 2],
            PIN,
            &cancel,
            &mut workspace,
        );
        result.result.unwrap();
        assert_eq!(
            (result.route, result.native_crossings),
            (ExecutionRoute::Portable, 0)
        );
        assert_eq!(output, expected);
        assert_eq!(workspace.scratch_capacity(), capacity);
        assert!(workspace.intermediate_capacity() <= MAX_BATCH_ROWS);
    }
}

#[test]
fn competing_traps_preserve_stage_major_priority_and_diagnostic_trace() {
    let module = Module::compile_compact(SOURCE).unwrap();
    let pipeline = module
        .bind_u64_binary_pipeline("first", "second", PIN)
        .unwrap();
    let cancel = AtomicBool::new(false);
    for (x, y, z) in [
        // Stage 1 row 0 overflows first in a fused row walk, but stage 0 row 2 wins.
        ([u64::MAX - 1, 1, u64::MAX], [1, 2, 1], [1, 3, 0]),
        ([u64::MAX - 1, u64::MAX - 1, 1], [1, 1, 2], [1, 2, 3]),
        ([1, u64::MAX, u64::MAX], [2, 1, 1], [3, 0, 0]),
    ] {
        let (stage, row, error) =
            oracle(&module, ["first", "second"], &x, &y, &z, [exact(); 2]).unwrap_err();
        for unfused in [false, true] {
            let mut output = [0x1234; 3];
            let mut workspace = PipelineWorkspace::default();
            let result = if unfused {
                pipeline.run_unfused_with(
                    &x,
                    &y,
                    &z,
                    &mut output,
                    [exact(); 2],
                    PIN,
                    &cancel,
                    &mut workspace,
                )
            } else {
                pipeline.run_with_route(
                    &x,
                    &y,
                    &z,
                    &mut output,
                    [exact(); 2],
                    PIN,
                    &cancel,
                    &mut workspace,
                )
            };
            let actual = result.result.unwrap_err();
            assert_eq!((actual.stage, actual.row), (Some(stage), Some(row)));
            assert_eq!(actual.error, error);
            assert_eq!(
                serde_json::to_value(actual.error.diagnostic()).unwrap(),
                serde_json::to_value(error.diagnostic()).unwrap()
            );
            assert_eq!(output, [0x1234; 3]);
            assert_eq!(result.route, ExecutionRoute::Portable);
            assert_eq!(result.native_crossings, u8::from(enabled() && !unfused));
        }
    }
}

#[test]
fn each_stage_resource_edge_replays_exact_checked_failure() {
    let module = Module::compile_compact(SOURCE).unwrap();
    let pipeline = module
        .bind_u64_binary_pipeline("first", "second", PIN)
        .unwrap();
    let cancel = AtomicBool::new(false);
    for stage in 0..2 {
        for per_row in [
            Limits {
                instructions: 3,
                ..exact().per_row
            },
            Limits {
                cells: 5,
                ..exact().per_row
            },
            Limits {
                frames: 0,
                ..exact().per_row
            },
        ] {
            let mut limits = [exact(); 2];
            limits[stage].per_row = per_row;
            let expected = oracle(
                &module,
                ["first", "second"],
                &[1; 3],
                &[2; 3],
                &[3; 3],
                limits,
            )
            .unwrap_err();
            let mut output = [77; 3];
            let result = pipeline.run_with_route(
                &[1; 3],
                &[2; 3],
                &[3; 3],
                &mut output,
                limits,
                PIN,
                &cancel,
                &mut PipelineWorkspace::default(),
            );
            let actual = result.result.unwrap_err();
            assert_eq!(
                (actual.stage, actual.row),
                (Some(expected.0), Some(expected.1))
            );
            assert_eq!(actual.error, expected.2);
            assert_eq!(result.native_crossings, 0);
            assert_eq!(output, [77; 3]);
            if enabled() {
                assert_eq!(
                    result.fusion_refusal,
                    Some(FusionRefusal::LimitsInsufficient)
                );
            }
        }
    }
}

#[test]
fn controls_shape_reservations_and_scratch_limits_reject_before_entry() {
    let module = Module::compile_compact(SOURCE).unwrap();
    let pipeline = module
        .bind_u64_binary_pipeline("first", "second", PIN)
        .unwrap();
    let cancel = AtomicBool::new(true);
    let mut workspace = PipelineWorkspace::default();
    let mut output = [77; 3];
    let result = pipeline.run_with_route(
        &[1; 3],
        &[2; 3],
        &[3; 3],
        &mut output,
        [exact(); 2],
        PIN + 1,
        &cancel,
        &mut workspace,
    );
    assert!(
        result
            .result
            .unwrap_err()
            .error
            .to_string()
            .contains("generation")
    );
    let result = pipeline.run_with_route(
        &[1; 3],
        &[2; 3],
        &[3; 3],
        &mut output,
        [exact(); 2],
        PIN,
        &cancel,
        &mut workspace,
    );
    assert!(
        result
            .result
            .unwrap_err()
            .error
            .to_string()
            .contains("cancelled")
    );
    cancel.store(false, Ordering::Release);
    let result = pipeline.run_with_route(
        &[1; 2],
        &[2; 3],
        &[3; 3],
        &mut output,
        [exact(); 2],
        PIN,
        &cancel,
        &mut workspace,
    );
    assert!(result.result.is_err());
    for limits in [
        [
            BatchLimits {
                total_instructions: 11,
                ..exact()
            },
            exact(),
        ],
        [
            exact(),
            BatchLimits {
                total_instructions: 11,
                ..exact()
            },
        ],
        [BatchLimits {
            per_row: Limits {
                instructions: u64::MAX,
                ..exact().per_row
            },
            total_instructions: u64::MAX,
        }; 2],
        [BatchLimits {
            per_row: Limits {
                instructions: MAX_BATCH_INSTRUCTIONS / 6 + 1,
                ..exact().per_row
            },
            total_instructions: u64::MAX,
        }; 2],
    ] {
        let result = pipeline.run_with_route(
            &[1; 3],
            &[2; 3],
            &[3; 3],
            &mut output,
            limits,
            PIN,
            &cancel,
            &mut workspace,
        );
        let error = result.result.unwrap_err();
        assert_eq!((error.stage, error.row), (None, None));
        assert_eq!(result.native_crossings, 0);
        assert_eq!(output, [77; 3]);
    }
    assert_eq!(
        (
            workspace.scratch_capacity(),
            workspace.intermediate_capacity()
        ),
        (0, 0)
    );
    let input = vec![1; MAX_BATCH_ROWS + 1];
    let mut output = vec![77; input.len()];
    assert!(
        pipeline
            .run_with_route(
                &input,
                &input,
                &input,
                &mut output,
                [exact(); 2],
                PIN,
                &cancel,
                &mut workspace
            )
            .result
            .is_err()
    );
    assert!(output.iter().all(|&x| x == 77));
    // Exactly the combined reservation ceiling is admitted.
    let n = 8;
    let limits = [BatchLimits {
        per_row: Limits {
            instructions: MAX_BATCH_INSTRUCTIONS / 16,
            ..exact().per_row
        },
        total_instructions: u64::MAX,
    }; 2];
    pipeline
        .run_with_route(
            &[1; 8],
            &[2; 8],
            &[3; 8],
            &mut [0; 8],
            limits,
            PIN,
            &cancel,
            &mut workspace,
        )
        .result
        .unwrap();
    assert_eq!(
        n * limits[0].per_row.instructions as usize * 2,
        MAX_BATCH_INSTRUCTIONS as usize
    );
}

#[test]
fn unsupported_pure_stages_keep_unfused_behavior_and_explicit_refusal() {
    let module = Module::compile_compact(SOURCE).unwrap();
    let pipeline = module
        .bind_u64_binary_pipeline("first", "div", PIN)
        .unwrap();
    assert_eq!(
        pipeline.preparation_refusal(),
        Some(FusionRefusal::NotExactUnsignedAdd)
    );
    assert_eq!(pipeline.code_bytes(), 0);
    let mut output = [0; 3];
    let result = pipeline.run_with_route(
        &[6; 3],
        &[6; 3],
        &[3; 3],
        &mut output,
        [exact(); 2],
        PIN,
        &AtomicBool::new(false),
        &mut PipelineWorkspace::default(),
    );
    result.result.unwrap();
    assert_eq!(output, [4; 3]);
    assert_eq!(result.native_crossings, 0);
    assert_eq!(
        result.fusion_refusal,
        Some(FusionRefusal::NotExactUnsignedAdd)
    );
}

#[test]
fn high_unsigned_success_and_unproven_near_matches_keep_their_contract() {
    let cancel = AtomicBool::new(false);
    let module = Module::compile_compact(SOURCE).unwrap();
    let pipeline = module
        .bind_u64_binary_pipeline("first", "second", PIN)
        .unwrap();
    let mut output = [0; 3];
    let result = pipeline.run_with_route(
        &[1 << 63, u64::MAX - 3, 0],
        &[0, 1, 0],
        &[0, 2, u64::MAX],
        &mut output,
        [exact(); 2],
        PIN,
        &cancel,
        &mut PipelineWorkspace::default(),
    );
    result.result.unwrap();
    assert_eq!(output, [1 << 63, u64::MAX, u64::MAX]);
    assert_eq!(result.native_crossings, u8::from(enabled()));
    for source in [
        "v2 (pub run (x:u64 y:u64) u64 = (+ y x))",
        "v2 (fn helper (x:u64 y:u64) u64 = (+ x y)) (pub run (x:u64 y:u64) u64 = (call helper x y))",
        "v2 (pub run (x:u64 y:u64) u64 () (if (== x 0u) ((ret y)) ((ret (+ x y)))))",
    ] {
        let module = Module::compile_compact(source).unwrap();
        let pipeline = module.bind_u64_binary_pipeline("run", "run", PIN).unwrap();
        assert_eq!(
            pipeline.preparation_refusal(),
            Some(FusionRefusal::NotExactUnsignedAdd)
        );
        let limits = [BatchLimits {
            per_row: Limits::default(),
            ..exact()
        }; 2];
        let expected = oracle(&module, ["run", "run"], &[1], &[2], &[3], limits).unwrap();
        let mut output = [0];
        let result = pipeline.run_with_route(
            &[1],
            &[2],
            &[3],
            &mut output,
            limits,
            PIN,
            &cancel,
            &mut PipelineWorkspace::default(),
        );
        result.result.unwrap();
        assert_eq!(output.as_slice(), expected.as_slice());
        assert_eq!(result.native_crossings, 0);
    }
}

#[test]
fn short_circuit_signatures_and_direct_or_transitive_callbacks_are_rejected() {
    let short =
        Module::compile_compact("v2 (pub any (x:u64 y:u64) bool = (|| (== x 0u) (== y 0u)))")
            .unwrap();
    assert!(short.bind_u64_binary_pipeline("any", "any", PIN).is_err());
    for source in [
        "fluxr 1\npub run 2 x uint y uint uint ret host service uint 0",
        "fluxr 1\nfn helper 0 uint ret host service uint 0\npub run 2 x uint y uint uint ret call helper 0",
    ] {
        let module = SourceDocument::parse(source).unwrap().compile().unwrap();
        assert!(module.export_uses_host("run"));
        let error = match module.bind_u64_binary_pipeline("run", "run", PIN) {
            Ok(_) => panic!("effectful binding accepted"),
            Err(error) => error,
        };
        assert!(error.to_string().contains("pure exports"));
    }
}

#[test]
fn overlapping_input_subslices_and_concurrent_workspaces_are_safe() {
    let module = Module::compile_compact(SOURCE).unwrap();
    let pipeline = module
        .bind_u64_binary_pipeline("first", "second", PIN)
        .unwrap();
    let input = [1, 2, 3, 4, 5];
    std::thread::scope(|scope| {
        for _ in 0..2 {
            let pipeline = &pipeline;
            let input = &input;
            scope.spawn(move || {
                let mut workspace = PipelineWorkspace::default();
                let mut output = [0; 3];
                for _ in 0..10 {
                    pipeline
                        .run_with_route(
                            &input[..3],
                            &input[1..4],
                            &input[2..],
                            &mut output,
                            [exact(); 2],
                            PIN,
                            &AtomicBool::new(false),
                            &mut workspace,
                        )
                        .result
                        .unwrap();
                    assert_eq!(output, [6, 9, 12]);
                }
            });
        }
    });
}
