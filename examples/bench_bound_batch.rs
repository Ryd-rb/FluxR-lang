//! End-to-end binary unsigned batches. Includes checked row loops, cold calls,
//! native crossing counts, failure replay, packing and atomic output copies.
mod bound_support;
use bound_support::measure;
use fluxr::structured::{
    BatchLimits, BatchWorkspace, ExecutionRoute, Limits, MAX_BATCH_INSTRUCTIONS, MAX_BATCH_ROWS,
    Module, Value, Workspace,
};
use serde_json::{Value as Json, json};
use std::error::Error;
use std::hint::black_box;
use std::sync::atomic::{AtomicBool, Ordering};

const GENERATION: u64 = 31;
const ARMS: [&str; 5] = ["rust", "prepared", "bound", "batch", "batch_pack"];
const JIT: bool = cfg!(all(
    feature = "typed-jit",
    target_arch = "x86_64",
    any(
        target_os = "windows",
        all(target_os = "linux", target_env = "gnu")
    )
));
const SENTINEL: u64 = 0x53a1_79ba_f4ec_8f77;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Op {
    Div,
    Rem,
    Add,
}

impl Op {
    fn source(self) -> &'static str {
        match self {
            Self::Div => "v2 (pub run (x:u64 y:u64) u64 = (/ x y))",
            Self::Rem => "v2 (pub run (x:u64 y:u64) u64 = (% x y))",
            Self::Add => "v2 (pub run (x:u64 y:u64) u64 = (+ x y))",
        }
    }
    fn checked(self, x: u64, y: u64) -> Option<u64> {
        match self {
            Self::Div => x.checked_div(y),
            Self::Rem => x.checked_rem(y),
            Self::Add => x.checked_add(y),
        }
    }
}

struct Inputs {
    op: Op,
    rows: Vec<[u64; 2]>,
    x: Vec<u64>,
    y: Vec<u64>,
    limits: BatchLimits,
    cancel: AtomicBool,
    end: usize,
    expected: Vec<u64>,
}

impl Inputs {
    fn new(op: Op, n: usize, case: &str) -> Self {
        let mut seed = 0x6a09_e667_f3bc_c909u64;
        let mut rows: Vec<_> = (0..n)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                [seed >> 1, (seed.rotate_left(21) >> 1) | 1]
            })
            .collect();
        if case == "trap" {
            rows[n / 2] = if op == Op::Add { [u64::MAX, 1] } else { [1, 0] };
        }
        let limits = BatchLimits {
            per_row: Limits {
                instructions: if case == "fuel" { 3 } else { 4 },
                cells: 6,
                frames: 1,
            },
            total_instructions: n as u64 * 4,
        };
        let end = match case {
            "fuel" => 0,
            "trap" => n / 2,
            _ => n,
        };
        let expected = if end == n {
            rows.iter()
                .map(|[a, b]| op.checked(*a, *b).unwrap())
                .collect()
        } else {
            vec![SENTINEL; n]
        };
        Self {
            op,
            x: rows.iter().map(|r| r[0]).collect(),
            y: rows.iter().map(|r| r[1]).collect(),
            rows,
            limits,
            cancel: AtomicBool::new(false),
            end,
            expected,
        }
    }
    // Generated inputs are bounded by 1024 rows and use no more than 4096
    // reserved instructions. Other rejection paths have separate contract tests.
    #[inline]
    fn admit(&self, out: &[u64], limits: BatchLimits, current: u64) {
        assert_eq!(current, GENERATION);
        assert!(!self.cancel.load(Ordering::Acquire));
        assert_eq!(out.len(), self.x.len());
        assert_eq!(out.len(), self.y.len());
        assert!(out.len() <= MAX_BATCH_ROWS);
        assert!(
            limits
                .per_row
                .instructions
                .checked_mul(out.len() as u64)
                .unwrap()
                <= limits.total_instructions.min(MAX_BATCH_INSTRUCTIONS)
        );
    }
}

// One scratch buffer and atomic publication for every row loop. The Rust arm
// reports the same failed row but omits constructing a FluxR diagnostic.
#[inline(never)]
fn rust_batch(
    input: &Inputs,
    scratch: &mut [u64],
    out: &mut [u64],
    limits: BatchLimits,
    current: u64,
) -> usize {
    input.admit(out, limits, current);
    let per = limits.per_row;
    if per.frames == 0 || per.cells < 6 || per.instructions < 4 {
        return 0;
    }
    for (i, ((&a, &b), target)) in input
        .x
        .iter()
        .zip(&input.y)
        .zip(scratch.iter_mut())
        .enumerate()
    {
        let Some(v) = input.op.checked(a, b) else {
            return i;
        };
        *target = v;
    }
    out.copy_from_slice(scratch);
    out.len()
}

fn checksum(values: &[u64]) -> u64 {
    values.iter().fold(37u64, |sum, v| sum.rotate_left(13) ^ v)
}

fn run(input: &Inputs, lane: usize, repeats: usize) -> Result<Json, Box<dyn Error>> {
    let n = input.x.len();
    let (module, compile) = if lane == 0 {
        (None, [0; 3])
    } else {
        let (module, compile) = measure(|| Module::compile_compact(input.op.source()));
        (Some(module?), compile)
    };
    let (binding, bind) = if let Some(module) = &module {
        measure(|| match lane {
            1 => module.prepare_call("run").map(|c| (Some(c), None, None)),
            2 => module
                .bind_u64_binary("run", GENERATION)
                .map(|c| (None, Some(c), None)),
            _ => module
                .bind_u64_binary_batch("run", GENERATION)
                .map(|c| (None, None, Some(c))),
        })
    } else {
        (Ok((None, None, None)), [0; 3])
    };
    let (dynamic, bound, batch) = binding?;
    let code_bytes = match lane {
        0 | 1 => None,
        2 => Some(bound.as_ref().unwrap().code_bytes()),
        _ => Some(batch.as_ref().unwrap().code_bytes()),
    };
    let mut out = vec![SENTINEL; n];
    let mut scratch = Vec::new();
    let mut packed_x = Vec::new();
    let mut packed_y = Vec::new();
    let mut ws = Workspace::default();
    let mut batch_ws = BatchWorkspace::default();
    // Row loops observe the authoritative flag once. Freeze it for their
    // scalar invocations to model the batch's entry-only cancellation.
    let entered = AtomicBool::new(false);
    let mut invoke = |out: &mut [u64]| {
        let current = black_box(GENERATION);
        let limits = black_box(input.limits);
        match lane {
            0 => {
                scratch.resize(n, 0);
                let end = rust_batch(black_box(input), &mut scratch, out, limits, current);
                (end, 0)
            }
            1 | 2 => {
                input.admit(out, limits, current);
                scratch.resize(n, 0);
                let mut crossings = 0;
                for (i, slot) in scratch.iter_mut().enumerate() {
                    let (x, y) = (input.x[i], input.y[i]);
                    let (result, route) = if let Some(call) = &dynamic {
                        let (value, route) = call.run_with_route(
                            &[],
                            &[Value::U64(x), Value::U64(y)],
                            limits.per_row,
                            &mut ws,
                        );
                        (
                            value.map(|v| {
                                let Value::U64(bits) = v else {
                                    panic!("wrong result tag")
                                };
                                bits
                            }),
                            route,
                        )
                    } else {
                        bound.as_ref().unwrap().run_with_route(
                            x,
                            y,
                            limits.per_row,
                            current,
                            &entered,
                            &mut ws,
                        )
                    };
                    if route == ExecutionRoute::TypedJit {
                        crossings += 1;
                    }
                    match result {
                        Ok(v) => *slot = v,
                        Err(err) => {
                            black_box(err);
                            return (i, crossings);
                        }
                    }
                }
                out.copy_from_slice(&scratch);
                (n, crossings)
            }
            _ => {
                let (x, y) = if lane == 4 {
                    packed_x.clear();
                    packed_y.clear();
                    for [x, y] in black_box(&input.rows) {
                        packed_x.push(*x);
                        packed_y.push(*y);
                    }
                    (&packed_x, &packed_y)
                } else {
                    (&input.x, &input.y)
                };
                let outcome = batch.as_ref().unwrap().run_with_route(
                    x,
                    y,
                    out,
                    limits,
                    current,
                    &input.cancel,
                    &mut batch_ws,
                );
                let end = match outcome.result {
                    Ok(()) => n,
                    Err(err) => {
                        let i = err.row.expect("expected a row error");
                        black_box(err);
                        i
                    }
                };
                let native = JIT && n > 0 && end == n;
                assert_eq!(
                    outcome.route,
                    if native {
                        ExecutionRoute::TypedJit
                    } else {
                        ExecutionRoute::Portable
                    }
                );
                (end, usize::from(outcome.native_crossings))
            }
        }
    };
    let expected = (
        input.end,
        match lane {
            _ if !JIT => 0,
            0 => 0,
            // A replayed scalar trap has no completed native result. Only the
            // batch API exposes physical crossings including declined entries.
            1 | 2 => input.end,
            _ => usize::from(n != 0 && input.limits.per_row.instructions >= 4),
        },
    );
    let (first_result, first) = measure(|| invoke(&mut out));
    assert_eq!(first_result, expected);
    assert_eq!(out, input.expected);
    out.fill(SENTINEL);
    let (_, warm) = measure(|| {
        for _ in 0..repeats {
            assert_eq!(invoke(black_box(&mut out)), expected);
            black_box(&out);
        }
    });
    assert_eq!(out, input.expected);
    Ok(
        json!({"arm":ARMS[lane],"compile":if lane==0{None}else{Some(compile)},"bind":bind,"first":first,"warm":warm,
        "body_bytes":code_bytes,"checksum":format!("{:016x}",checksum(&out)),"end":expected.0,
        "batch_crossings":(lane>=3).then_some(expected.1),"scalar_jit_completions":(lane==1||lane==2).then_some(expected.1)}),
    )
}

fn main() -> Result<(), Box<dyn Error>> {
    if cfg!(debug_assertions) {
        return Err("use --release".into());
    }
    let mut args = std::env::args().skip(1);
    let rounds: usize = args.next().unwrap_or_else(|| "20".into()).parse()?;
    let rows: usize = args.next().unwrap_or_else(|| "8192".into()).parse()?;
    if !(1..=30).contains(&rounds) || !(1024..=65536).contains(&rows) || args.next().is_some() {
        return Err("bench_bound_batch [rounds 1..30] [warm rows 1024..65536]".into());
    }
    let mut cases = Vec::new();
    for (name, op) in [("div", Op::Div), ("rem", Op::Rem), ("add", Op::Add)] {
        for (case, n) in [0, 1, 2, 4, 8, 16, 32, 64, 128, 256, 512, 1024]
            .map(|n| ("pass", n))
            .into_iter()
            .chain([("trap", 64), ("fuel", 64)])
        {
            let input = Inputs::new(op, n, case);
            let repeats = if case == "pass" {
                rows / n.max(1)
            } else {
                rows / 64
            };
            let mut samples = Vec::new();
            for round in 0..rounds {
                let mut observations = Vec::new();
                for stage in 0..ARMS.len() {
                    observations.push(run(&input, (stage + round) % ARMS.len(), repeats)?);
                }
                samples.push(observations);
            }
            cases.push(json!({"op":name,"case":case,"rows":n,"repeats":repeats,"samples":samples}));
        }
    }
    println!(
        "{}",
        json!({"schema":"fluxr-bound-batch-v1","rounds":rounds,"jit":JIT,"cases":cases,
        "measurements":["elapsed_ns","rust_allocator_requests","rust_requested_bytes"],
        "os":std::env::consts::OS,"arch":std::env::consts::ARCH})
    );
    Ok(())
}
