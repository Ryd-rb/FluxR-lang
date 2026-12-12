//! Matched two-stage checked additions over held-out rows. The timed arms
//! all retain an exclusive output and publish only complete results.
mod bound_support;
use bound_support::measure;
use fluxr::structured::{
    BatchLimits, BatchWorkspace, ExecutionRoute, Limits, Module, PipelineWorkspace,
};
use serde_json::json;
use std::{
    hint::black_box,
    sync::atomic::{AtomicBool, Ordering},
};

const GEN: u64 = 17;
const CODE: &str =
    "v2 (pub first (x:u64 y:u64) u64 = (+ x y)) (pub second (x:u64 y:u64) u64 = (+ x y))";
const SIZES: [usize; 7] = [0, 1, 7, 32, 255, 1024, 4096];
const ARMS: [&str; 6] = [
    "rust_split",
    "rust_fused",
    "portable",
    "split",
    "fused",
    "packed",
];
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
fn module() -> Module {
    Module::compile_compact(CODE).unwrap()
}

fn data(round: usize, n: usize) -> Vec<[u64; 3]> {
    let mut seed = 0x9e3779b97f4a7c15u64.wrapping_mul(round as u64 + 1);
    (0..n)
        .map(|_| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            [
                seed >> 2,
                seed.rotate_left(21) >> 2,
                seed.rotate_left(33) >> 2,
            ]
        })
        .collect()
}
fn pack(rows: &[[u64; 3]], x: &mut [u64], y: &mut [u64], z: &mut [u64]) {
    for (i, &[a, b, c]) in rows.iter().enumerate() {
        x[i] = a;
        y[i] = b;
        z[i] = c;
    }
}
fn checksum(vals: &[u64]) -> u64 {
    vals.iter()
        .fold(17, |acc, &v| acc.rotate_left(11).wrapping_add(v))
}

// Both Rust controls reserve identical per-stage work and return a stage
// and row on overflow. They do not allocate diagnostic objects.
#[inline(never)]
fn rust<const FUSED: bool>(
    x: &[u64],
    y: &[u64],
    z: &[u64],
    out: &mut [u64],
    scratch: &mut [u64],
    mid: &mut [u64],
    l: BatchLimits,
    generation: u64,
    cancel: &AtomicBool,
) -> Result<(), (usize, usize)> {
    let n = x.len();
    if generation != GEN
        || cancel.load(Ordering::Acquire)
        || n > 65536
        || n != y.len()
        || n != z.len()
        || n != out.len()
        || n != scratch.len()
        || (!FUSED && n != mid.len())
        || (n > 0 && (l.per_row.frames < 1 || l.per_row.cells < 6 || l.per_row.instructions < 4))
        || (n as u64)
            .checked_mul(l.per_row.instructions)
            .is_none_or(|v| v > l.total_instructions.min(67_108_864 / 2))
    {
        return Err((0, 0));
    }
    if FUSED {
        let mut second = None;
        for i in 0..n {
            let tmp = x[i].checked_add(y[i]).ok_or((1, i))?;
            let (v, failed) = tmp.overflowing_add(z[i]);
            if failed && second.is_none() {
                second = Some(i);
            }
            scratch[i] = v;
        }
        if let Some(i) = second {
            return Err((2, i));
        }
    } else {
        for i in 0..n {
            mid[i] = x[i].checked_add(y[i]).ok_or((1, i))?;
        }
        for i in 0..n {
            scratch[i] = mid[i].checked_add(z[i]).ok_or((2, i))?;
        }
    }
    out.copy_from_slice(scratch);
    Ok(())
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
        let (a, parse) = measure(module);
        let b = module();
        let split = || {
            measure(|| {
                (
                    a.bind_u64_binary_batch("first", GEN).unwrap(),
                    a.bind_u64_binary_batch("second", GEN).unwrap(),
                )
            })
        };
        let fused = || measure(|| b.bind_u64_binary_pipeline("first", "second", GEN).unwrap());
        let (((p, q), bind_split), (pipeline, bind_fused)) = if round % 2 == 0 {
            (split(), fused())
        } else {
            let second = fused();
            (split(), second)
        };
        let split_bytes = p.code_bytes() + q.code_bytes();
        assert!(
            pipeline.code_bytes() > 0 && split_bytes > 0,
            "requires typed-jit"
        );
        let mut traces = Vec::new();
        for offset in 0..SIZES.len() {
            let size = SIZES[(round + offset) % SIZES.len()];
            let repeats = target_rows.div_ceil(size.max(1));
            let rows = data(round, size);
            let mut x = vec![0; size];
            let mut y = x.clone();
            let mut z = x.clone();
            pack(&rows, &mut x, &mut y, &mut z);
            let expected: Vec<_> = rows
                .iter()
                .map(|[a, b, c]| a.checked_add(*b).unwrap().checked_add(*c).unwrap())
                .collect();

            let mut samples = Vec::new();
            let l = limits(size);
            for slot in 0..ARMS.len() {
                let arm = (slot + round + offset) % ARMS.len();
                let mut out = vec![u64::MAX; size];
                let mut ws = PipelineWorkspace::default();
                let mut bw = BatchWorkspace::default();
                let mut mid = Vec::new();
                let mut scratch = Vec::new();
                let mut invoke = |out: &mut [u64]| {
                    if arm == 5 {
                        pack(black_box(&rows), &mut x, &mut y, &mut z);
                    }
                    let (x, y, z) = (
                        black_box(x.as_slice()),
                        black_box(y.as_slice()),
                        black_box(z.as_slice()),
                    );
                    let generation = black_box(GEN);
                    let limits = black_box(l);
                    let mut crossings = 0;
                    if arm < 2 && scratch.len() != size {
                        scratch = vec![0; size];
                    }
                    if (arm == 0 || arm == 3) && mid.len() != size {
                        mid = vec![0; size];
                    }
                    match arm {
                        0 => {
                            rust::<false>(
                                x,
                                y,
                                z,
                                out,
                                &mut scratch,
                                &mut mid,
                                limits,
                                generation,
                                &cancel,
                            )
                            .unwrap();
                        }
                        1 => rust::<true>(
                            x,
                            y,
                            z,
                            out,
                            &mut scratch,
                            &mut [],
                            limits,
                            generation,
                            &cancel,
                        )
                        .unwrap(),
                        3 => {
                            let a = p.run_with_route(
                                x, y, &mut mid, limits, generation, &cancel, &mut bw,
                            );
                            a.result.unwrap();
                            let b = q
                                .run_with_route(&mid, z, out, limits, generation, &cancel, &mut bw);
                            b.result.unwrap();
                            crossings = a.native_crossings + b.native_crossings;
                            assert_eq!(crossings, if size > 0 { 2 } else { 0 });
                            if size > 0 {
                                assert_eq!(
                                    (a.route, b.route),
                                    (ExecutionRoute::TypedJit, ExecutionRoute::TypedJit)
                                );
                            }
                        }
                        _ => {
                            let outcome = if arm == 2 {
                                pipeline.run_unfused_with(
                                    x,
                                    y,
                                    z,
                                    out,
                                    [limits; 2],
                                    generation,
                                    &cancel,
                                    &mut ws,
                                )
                            } else {
                                pipeline.run_with_route(
                                    x,
                                    y,
                                    z,
                                    out,
                                    [limits; 2],
                                    generation,
                                    &cancel,
                                    &mut ws,
                                )
                            };
                            outcome.result.unwrap();
                            crossings = outcome.native_crossings;
                            if arm != 2 && size > 0 {
                                assert_eq!(outcome.route, ExecutionRoute::TypedJit);
                                assert_eq!(crossings, 1);
                                assert_eq!(outcome.eliminated_materializations, 1);
                                assert_eq!(outcome.eliminated_intermediate_bytes, size * 16);
                            } else {
                                assert_eq!(crossings, 0);
                            }
                        }
                    }
                    black_box(&*out);
                    crossings
                };
                let (crossings, first) = measure(|| invoke(&mut out));
                assert_eq!(out, expected);
                let (total, cost) = measure(|| {
                    let mut total = 0usize;
                    for _ in 0..repeats {
                        total += invoke(&mut out) as usize;
                    }
                    total
                });
                assert_eq!(total, crossings as usize * repeats);
                assert_eq!(out, expected);
                samples.push(json!({"arm":ARMS[arm],"first":first,"warm":cost,"sum":checksum(&out),"crossings":crossings,
          "scratch_bytes":8*(ws.scratch_capacity()+bw.scratch_capacity()+scratch.capacity()),
          "intermediate_bytes":8*(ws.intermediate_capacity()+mid.capacity())}));
            }
            traces.push(json!({"rows":size,"repeats":repeats,"samples":samples}));
        }
        results.push(json!({"round":round,"compile_source":parse,"bind_split":bind_split,"bind_fused":bind_fused,
      "split_bytes":split_bytes,"fused_bytes":pipeline.code_bytes(),"traces":traces}));
    }
    println!(
        "{}",
        json!({"unit":["ns","allocations","requested_bytes"],"rounds":results})
    );
}
