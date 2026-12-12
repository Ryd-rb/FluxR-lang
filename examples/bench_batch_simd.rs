//! Rotating warm, first-use and packing costs for checked unsigned addition.
//! Checked Rust controls stage all output and identify the same first failing
//! row. The two kernel-only timings exclude admission and atomic publication.
mod bound_support;
use bound_support::measure;
use fluxr::structured::{BatchLimits, BatchWorkspace, ExecutionRoute, Limits, Module};
use serde_json::json;
use std::{
    hint::black_box,
    sync::atomic::{AtomicBool, Ordering},
};
const PIN: u64 = 17;
const SIZES: [usize; 17] = [
    0, 1, 2, 3, 4, 5, 7, 8, 9, 15, 16, 17, 63, 64, 255, 1024, 4096,
];
const ARMS: [&str; 8] = [
    "rust_scalar",
    "rust_simd",
    "jit",
    "simd",
    "rust_packed",
    "simd_packed",
    "rust_kernel_scalar",
    "rust_kernel_simd",
];

fn data(seed: usize, n: usize) -> Vec<[u64; 2]> {
    let mut state = 0x9e3779b97f4a7c15u64.wrapping_mul(seed as u64 + 1);
    (0..n)
        .map(|i| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            let a = state;
            let b = ((state.rotate_left(21) as u128 * (!a as u128)) >> 64) as u64;
            if i % 2 == 0 { [a, b] } else { [b, a] }
        })
        .collect()
}
fn pack(rows: &[[u64; 2]], x: &mut [u64], y: &mut [u64]) {
    for (i, &[a, b]) in rows.iter().enumerate() {
        x[i] = a;
        y[i] = b;
    }
}
fn checksum(vals: &[u64]) -> u64 {
    vals.iter()
        .fold(17, |a, &v| a.rotate_left(11).wrapping_add(v))
}
fn avx2() -> bool {
    #[cfg(target_arch = "x86_64")]
    return std::is_x86_feature_detected!("avx2");
    #[cfg(not(target_arch = "x86_64"))]
    false
}

// A carry out of the sign bit occurs where both inputs have that bit set
// or where either has it set and the sum clears it.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn chunks(x: &[u64], y: &[u64], scratch: &mut [u64]) -> Result<usize, usize> {
    use std::arch::x86_64::*;
    let mut i = 0;
    while i + 4 <= x.len().min(y.len()).min(scratch.len()) {
        // SAFETY: all three slices cover this chunk. The two inputs can
        // alias, the exclusive output cannot. No alignment beyond u64.
        unsafe {
            let a = _mm256_loadu_si256(x.as_ptr().add(i).cast());
            let b = _mm256_loadu_si256(y.as_ptr().add(i).cast());
            let sum = _mm256_add_epi64(a, b);
            let carries = _mm256_or_si256(
                _mm256_and_si256(a, b),
                _mm256_andnot_si256(sum, _mm256_or_si256(a, b)),
            );
            let mask = _mm256_movemask_pd(_mm256_castsi256_pd(carries));
            if mask != 0 {
                return Err(i + mask.trailing_zeros() as usize);
            }
            _mm256_storeu_si256(scratch.as_mut_ptr().add(i).cast(), sum);
        }
        i += 4;
    }
    Ok(i)
}

#[inline(never)]
fn rust<const SIMD: bool>(
    x: &[u64],
    y: &[u64],
    out: &mut [u64],
    scratch: &mut [u64],
    limits: BatchLimits,
    generation: u64,
    cancel: &AtomicBool,
) -> Result<(), usize> {
    let n = x.len();
    let l = limits.per_row;
    if generation != PIN
        || cancel.load(Ordering::Acquire)
        || n > 65536
        || n != y.len()
        || n != out.len()
        || n != scratch.len()
        || (n as u64)
            .checked_mul(l.instructions)
            .is_none_or(|v| v > limits.total_instructions.min(67_108_864))
        || (n != 0 && (l.frames < 1 || l.cells < 6 || l.instructions < 4))
    {
        return Err(usize::MAX);
    }
    if n == 0 {
        return Ok(());
    }
    kernel::<SIMD>(x, y, scratch)?;
    out.copy_from_slice(scratch);
    Ok(())
}

fn kernel<const SIMD: bool>(x: &[u64], y: &[u64], scratch: &mut [u64]) -> Result<(), usize> {
    let n = x.len();
    #[cfg(target_arch = "x86_64")]
    let start = if SIMD && n >= 4 && avx2() {
        // SAFETY: runtime AVX2 detection includes OS support.
        unsafe { chunks(x, y, scratch)? }
    } else {
        0
    };
    #[cfg(not(target_arch = "x86_64"))]
    let start = 0;
    for i in start..n {
        scratch[i] = x[i].checked_add(y[i]).ok_or(i)?;
    }
    Ok(())
}
fn limits(n: usize) -> BatchLimits {
    BatchLimits {
        per_row: Limits {
            instructions: 4,
            cells: 6,
            frames: 1,
        },
        total_instructions: n as u64 * 4,
    }
}
fn main() {
    fluxr::telemetry::configure("off").unwrap();
    let args: Vec<_> = std::env::args()
        .skip(1)
        .map(|s| s.parse::<usize>().unwrap())
        .collect();
    let rounds = args.first().copied().unwrap_or(24);
    let target_rows = args.get(1).copied().unwrap_or(16384);
    assert!((1..=64).contains(&rounds) && (4096..=262144).contains(&target_rows));
    let cancel = AtomicBool::new(false);
    let mut results = Vec::new();
    for round in 0..rounds {
        let (m, parse) = measure(|| {
            Module::compile_compact("v2 (pub add (x:u64 y:u64) u64 = (+ x y))").unwrap()
        });
        let (batch, bind) = measure(|| m.bind_u64_binary_batch("add", PIN).unwrap());
        assert!(batch.code_bytes() > 0, "requires typed-jit");
        let mut traces = Vec::new();
        for offset in 0..SIZES.len() {
            let n = SIZES[(round + offset) % SIZES.len()];
            let repeats = target_rows.div_ceil(n.max(1));
            let rows = data(round, n);
            let expected: Vec<_> = rows
                .iter()
                .map(|[a, b]| a.checked_add(*b).unwrap())
                .collect();
            let mut x = vec![0; n + 4];
            let mut y = x.clone();
            let x = &mut x[round % 4..][..n];
            let y = &mut y[(round + 1) % 4..][..n];
            pack(&rows, x, y);
            let mut samples = Vec::new();
            let l = limits(n);
            for slot in 0..ARMS.len() {
                let arm = (slot + round + offset) % ARMS.len();
                let mut out = vec![u64::MAX; n];
                let mut ws = BatchWorkspace::default();
                let mut scratch = Vec::new();
                let mut invoke = |out: &mut [u64]| {
                    if matches!(arm, 4 | 5) {
                        pack(black_box(&rows), x, y);
                    }
                    let (x, y) = (black_box(&*x), black_box(&*y));
                    let generation = black_box(PIN);
                    let limits = black_box(l);
                    let route = match arm {
                        6 | 7 => {
                            if arm == 6 {
                                kernel::<false>(x, y, out)
                            } else {
                                kernel::<true>(x, y, out)
                            }
                            .unwrap();
                            None
                        }
                        0 | 1 | 4 => {
                            if scratch.len() != n {
                                scratch = vec![0; n];
                            }
                            if arm == 0 {
                                rust::<false>(x, y, out, &mut scratch, limits, generation, &cancel)
                            } else {
                                rust::<true>(x, y, out, &mut scratch, limits, generation, &cancel)
                            }
                            .unwrap();
                            None
                        }
                        2 => {
                            let b = batch
                                .run_with_route(x, y, out, limits, generation, &cancel, &mut ws);
                            b.result.unwrap();
                            Some((b.route, b.native_crossings, 0))
                        }
                        _ => {
                            let s = batch.run_simd_with_route(
                                x, y, out, limits, generation, &cancel, &mut ws,
                            );
                            s.batch.result.unwrap();
                            Some((s.batch.route, s.batch.native_crossings, s.simd_crossings))
                        }
                    };
                    black_box(&*out);
                    route
                };
                let (route, first) = measure(|| invoke(&mut out));
                assert_eq!(out, expected);
                if let Some(actual) = route {
                    let wanted = if n == 0 {
                        (ExecutionRoute::Portable, 0, 0)
                    } else if arm != 2 && n >= 4 && avx2() {
                        (ExecutionRoute::PrecompiledScan, 0, 1)
                    } else {
                        (ExecutionRoute::TypedJit, 1, 0)
                    };
                    assert_eq!(actual, wanted);
                }
                let (last, cost) = measure(|| {
                    let mut last = None;
                    for _ in 0..repeats {
                        last = black_box(invoke(&mut out));
                    }
                    last
                });
                assert_eq!(route, last);
                assert_eq!(out, expected);
                samples.push(json!({"arm":ARMS[arm],"first":first,"warm":cost,"sum":checksum(&out),"route":route,"scratch_bytes":8*(scratch.capacity()+ws.scratch_capacity())}));
            }
            traces.push(json!({"rows":n,"repeat":repeats,"alignment":[x.as_ptr() as usize%32,y.as_ptr() as usize%32],"samples":samples}));
        }
        results.push(json!({"round":round,"compile":parse,"bind":bind,"jit_bytes":batch.code_bytes(),"traces":traces}));
    }
    println!(
        "{}",
        json!({"unit":["ns","allocations","requested_bytes"],"avx2":avx2(),"arch":std::env::consts::ARCH,"rounds":results})
    );
}

#[test]
fn rust_control_identifies_first_error_before_copy() {
    for n in 1..=17 {
        for i in 0..n {
            let mut x = vec![u64::MAX - 1; n];
            x[i..].fill(u64::MAX);
            for vector in [false, true] {
                let mut out = vec![123; n];
                let mut temp = vec![0; n];
                let y = vec![1; n];
                let flag = AtomicBool::new(false);
                let r = if vector {
                    rust::<true>(&x, &y, &mut out, &mut temp, limits(n), PIN, &flag)
                } else {
                    rust::<false>(&x, &y, &mut out, &mut temp, limits(n), PIN, &flag)
                };
                assert_eq!(r, Err(i));
                assert!(out.iter().all(|v| *v == 123));
            }
        }
    }
}
