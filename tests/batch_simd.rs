//! Checked behavior of the opt-in AVX2 batch addition rule.
use fluxr::structured::{
    BatchLimits, BatchSimdRefusal, BatchWorkspace, BoundU64BinaryBatch, ExecutionRoute,
    FallbackReason, Limits, MAX_BATCH_INSTRUCTIONS, MAX_BATCH_ROWS, Module,
};
use std::sync::atomic::AtomicBool;

const GENERATION: u64 = 17;
const SOURCE: &str = "v2 (pub add (x:u64 y:u64) u64 = (+ x y))";

fn avx2_enabled() -> bool {
    #[cfg(all(
        feature = "typed-jit",
        target_arch = "x86_64",
        any(target_os = "windows", all(target_os = "linux", target_env = "gnu"))
    ))]
    return std::is_x86_feature_detected!("avx2");
    #[cfg(not(all(
        feature = "typed-jit",
        target_arch = "x86_64",
        any(target_os = "windows", all(target_os = "linux", target_env = "gnu"))
    )))]
    false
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

fn compare(bound: &BoundU64BinaryBatch<'_>, x: &[u64], y: &[u64], limits: BatchLimits) {
    let mut portable = vec![991; x.len()];
    let mut actual = portable.clone();
    let cancel = AtomicBool::new(false);
    let oracle = bound.run_portable_with(
        x,
        y,
        &mut portable,
        limits,
        GENERATION,
        &cancel,
        &mut BatchWorkspace::default(),
    );
    let simd = bound.run_simd_with_route(
        x,
        y,
        &mut actual,
        limits,
        GENERATION,
        &cancel,
        &mut BatchWorkspace::default(),
    );
    assert_eq!(
        simd.batch.result.map_err(|e| (e.row, e.error)),
        oracle.result.map_err(|e| (e.row, e.error))
    );
    assert_eq!(actual, portable);
}

#[test]
fn widths_tails_unaligned_high_bits_and_reused_scratch_match_scalar_controls() {
    let module = Module::compile_compact(SOURCE).unwrap();
    let bound = module.bind_u64_binary_batch("add", GENERATION).unwrap();
    let cancel = AtomicBool::new(false);
    let mut workspace = BatchWorkspace::default();
    for n in [
        0,
        1,
        2,
        3,
        4,
        5,
        7,
        8,
        9,
        15,
        16,
        17,
        64,
        1024,
        MAX_BATCH_ROWS,
    ] {
        for offset in 0..4 {
            let x: Vec<u64> = (0..n + 4)
                .map(|i| [0, 1 << 63, u64::MAX - 31, 31][i % 4])
                .collect();
            let y: Vec<u64> = (0..n + 4)
                .map(|i| [u64::MAX, (1 << 63) - 1, 31, 1 << 63][i % 4])
                .collect();
            let mut storage = vec![991; n + 4];
            let output = &mut storage[offset..offset + n];
            let x = &x[offset..offset + n];
            let y = &y[offset..offset + n];
            let simd = bound.run_simd_with_route(
                x,
                y,
                output,
                exact(),
                GENERATION,
                &cancel,
                &mut workspace,
            );
            simd.batch.result.unwrap();
            assert_eq!(
                output,
                x.iter()
                    .zip(y)
                    .map(|(a, b)| a.checked_add(*b).unwrap())
                    .collect::<Vec<_>>()
            );
            if n >= 4 && avx2_enabled() {
                assert_eq!(simd.batch.route, ExecutionRoute::PrecompiledScan);
                assert_eq!(simd.batch.native_crossings, 0);
                assert_eq!(simd.simd_crossings, 1);
                assert_eq!(simd.simd_refusal, None);
            } else {
                assert_eq!(simd.simd_crossings, 0);
                assert_ne!(simd.batch.route, ExecutionRoute::PrecompiledScan);
                if n > 0 && n < 4 {
                    assert_eq!(simd.simd_refusal, Some(BatchSimdRefusal::TooShort));
                }
            }
            compare(&bound, x, y, exact());
            // The original method explicitly keeps the opt-in SIMD route off.
            let scalar =
                bound.run_with_route(x, y, output, exact(), GENERATION, &cancel, &mut workspace);
            scalar.result.unwrap();
            assert_ne!(scalar.route, ExecutionRoute::PrecompiledScan);
            assert!(storage[..offset].iter().all(|&v| v == 991));
            assert!(storage[offset + n..].iter().all(|&v| v == 991));
        }
    }
    assert!(workspace.scratch_capacity() <= MAX_BATCH_ROWS);
}

#[test]
fn every_overflow_lane_and_tail_replays_first_fault_without_publication() {
    let module = Module::compile_compact(SOURCE).unwrap();
    let bound = module.bind_u64_binary_batch("add", GENERATION).unwrap();
    for n in [1, 3, 4, 5, 7, 8, 9, 12, 17] {
        for failed in 0..n {
            let mut x = vec![17; n];
            let mut y = vec![1; n];
            x[failed] = u64::MAX;
            // Add a second failure, including within the same vector, to check
            // source order rather than simply finding any overflowing lane.
            if failed + 1 < n {
                x[failed + 1] = 1 << 63;
                y[failed + 1] = 1 << 63;
            }
            compare(&bound, &x, &y, exact());
            let mut output = vec![991; n];
            let simd = bound.run_simd_with_route(
                &x,
                &y,
                &mut output,
                exact(),
                GENERATION,
                &AtomicBool::new(false),
                &mut BatchWorkspace::default(),
            );
            let error = simd.batch.result.unwrap_err();
            assert_eq!(error.row, Some(failed));
            assert_eq!(simd.batch.route, ExecutionRoute::Portable);
            assert_eq!(output, vec![991; n]);
            if n >= 4 && avx2_enabled() {
                assert_eq!(simd.simd_crossings, 1);
                assert_eq!(simd.batch.native_crossings, 0);
                assert_eq!(simd.simd_refusal, Some(BatchSimdRefusal::NativeTrap));
            }
        }
    }
}

#[test]
fn source_budget_precedence_and_exact_admission_match_portable() {
    let module = Module::compile_compact(SOURCE).unwrap();
    let bound = module.bind_u64_binary_batch("add", GENERATION).unwrap();
    for instructions in 0..=4 {
        for cells in 0..=6 {
            for frames in 0..=1 {
                let limits = BatchLimits {
                    per_row: Limits {
                        instructions,
                        cells,
                        frames,
                    },
                    ..exact()
                };
                compare(&bound, &[1; 8], &[2; 8], limits);
                compare(&bound, &[u64::MAX; 8], &[1; 8], limits);
                let simd = bound.run_simd_with_route(
                    &[1; 8],
                    &[2; 8],
                    &mut [991; 8],
                    limits,
                    GENERATION,
                    &AtomicBool::new(false),
                    &mut BatchWorkspace::default(),
                );
                if avx2_enabled() {
                    let admitted = instructions == 4 && cells == 6 && frames == 1;
                    assert_eq!(simd.simd_crossings, u8::from(admitted));
                    if !admitted {
                        assert_eq!(
                            simd.simd_refusal,
                            Some(BatchSimdRefusal::LimitsInsufficient)
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn controls_shape_and_total_reservation_reject_before_any_entry() {
    let module = Module::compile_compact(SOURCE).unwrap();
    let bound = module.bind_u64_binary_batch("add", GENERATION).unwrap();
    for (generation, cancelled, y, limits) in [
        (GENERATION + 1, true, vec![2; 8], exact()),
        (GENERATION, true, vec![2; 8], exact()),
        (GENERATION, false, vec![2; 7], exact()),
        (
            GENERATION,
            false,
            vec![2; 8],
            BatchLimits {
                total_instructions: 31,
                ..exact()
            },
        ),
        (
            GENERATION,
            false,
            vec![2; 8],
            BatchLimits {
                per_row: Limits {
                    instructions: u64::MAX,
                    ..exact().per_row
                },
                ..exact()
            },
        ),
    ] {
        let mut output = [991; 8];
        let simd = bound.run_simd_with_route(
            &[1; 8],
            &y,
            &mut output,
            limits,
            generation,
            &AtomicBool::new(cancelled),
            &mut BatchWorkspace::default(),
        );
        let mut expected = [991; 8];
        let scalar = bound.run_with_route(
            &[1; 8],
            &y,
            &mut expected,
            limits,
            generation,
            &AtomicBool::new(cancelled),
            &mut BatchWorkspace::default(),
        );
        assert_eq!(
            simd.batch.result.map_err(|e| (e.row, e.error)),
            scalar.result.map_err(|e| (e.row, e.error))
        );
        assert_eq!(
            simd.simd_refusal,
            Some(BatchSimdRefusal::InvocationRejected)
        );
        assert_eq!((simd.simd_crossings, simd.batch.native_crossings), (0, 0));
        assert_eq!(
            simd.batch.fallback,
            Some(FallbackReason::InvocationRejected)
        );
        assert_eq!(output, [991; 8]);
    }
    compare(
        &bound,
        &vec![1; MAX_BATCH_ROWS + 1],
        &vec![2; MAX_BATCH_ROWS + 1],
        exact(),
    );
    compare(
        &bound,
        &[1; 8],
        &[2; 8],
        BatchLimits {
            total_instructions: 32,
            ..exact()
        },
    );
    // Empty batches execute neither SIMD nor scalar even with no row resources.
    compare(
        &bound,
        &[],
        &[],
        BatchLimits {
            per_row: Limits {
                instructions: u64::MAX,
                cells: 0,
                frames: 0,
            },
            total_instructions: 0,
        },
    );
}

#[test]
fn near_matches_and_other_operators_are_explicit_scalar_fallbacks() {
    for source in [
        "v2 (pub run (x:u64 y:u64) u64 = (+ y x))",
        "v2 (pub run (x:u64 y:u64) u64 = (+ x (+ y 0u)))",
        "v2 (fn helper (x:u64 y:u64) u64 = (+ x y)) (pub run (x:u64 y:u64) u64 = (call helper x y))",
        "v2 (pub run (x:u64 y:u64) u64 = (- x y))",
        "v2 (pub run (x:u64 y:u64) u64 = (* x y))",
        "v2 (pub run (x:u64 y:u64) u64 = x)",
        "v2 (pub run (x:u64 y:u64) u64 () (if (== x 0u) ((ret y)) ((ret (+ x y)))))",
    ] {
        let module = Module::compile_compact(source).unwrap();
        let bound = module.bind_u64_binary_batch("run", GENERATION).unwrap();
        compare(&bound, &[7; 8], &[2; 8], BatchLimits::default());
        let simd = bound.run_simd_with_route(
            &[7; 8],
            &[2; 8],
            &mut [0; 8],
            BatchLimits::default(),
            GENERATION,
            &AtomicBool::new(false),
            &mut BatchWorkspace::default(),
        );
        simd.batch.result.unwrap();
        assert_eq!(simd.simd_crossings, 0);
        assert_eq!(
            simd.simd_refusal,
            Some(BatchSimdRefusal::NotExactUnsignedAdd)
        );
        assert_ne!(simd.batch.route, ExecutionRoute::PrecompiledScan);
    }
}

#[test]
fn deterministic_unsigned_differential_and_shared_input_aliases() {
    let module = Module::compile_compact(SOURCE).unwrap();
    let bound = module.bind_u64_binary_batch("add", GENERATION).unwrap();
    let mut state = 0xa57b_13cf_4092_38e1u64;
    for n in 4..70 {
        let mut x = Vec::new();
        let mut y = Vec::new();
        for _ in 0..n {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            x.push(state);
            y.push(state.rotate_left(29));
        }
        compare(&bound, &x, &y, exact());
        for value in &mut x {
            *value >>= 1;
        }
        for value in &mut y {
            *value >>= 1;
        }
        compare(&bound, &x, &y, exact());
        compare(&bound, &x, &x, exact());
    }
    if !cfg!(feature = "typed-jit") {
        let simd = bound.run_simd_with_route(
            &[1; 4],
            &[2; 4],
            &mut [0; 4],
            exact(),
            GENERATION,
            &AtomicBool::new(false),
            &mut BatchWorkspace::default(),
        );
        assert_eq!(simd.simd_refusal, Some(BatchSimdRefusal::FeatureDisabled));
        assert_eq!((simd.simd_crossings, simd.batch.native_crossings), (0, 0));
        assert_eq!(simd.batch.route, ExecutionRoute::Portable);
    }
}
