//! Matched scalar-boundary controls. Observations are means of complete batches.
//! Run with an optimized build and compare the same machine and feature set.
use fluxr::structured::{ExecutionRoute, Limits, Module, SourceDocument, Value, Workspace};
use serde_json::{Value as Json, json};
use std::{
    alloc::{GlobalAlloc, Layout, System},
    error::Error,
    hint::black_box,
    sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
    time::Instant,
};
#[path = "cookbook/gcd.rs"]
mod gcd;

struct Counts;
static ALLOCS: AtomicU64 = AtomicU64::new(0);
static BYTES: AtomicU64 = AtomicU64::new(0);
#[global_allocator]
static ALLOCATOR: Counts = Counts;

// SAFETY: Delegate every operation to System using the provided pointer and
// layout. Relaxed counters only observe requests in this single-threaded probe.
unsafe impl GlobalAlloc for Counts {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCS.fetch_add(1, Relaxed);
        BYTES.fetch_add(layout.size() as u64, Relaxed);
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        ALLOCS.fetch_add(1, Relaxed);
        BYTES.fetch_add(layout.size() as u64, Relaxed);
        unsafe { System.alloc_zeroed(layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        ALLOCS.fetch_add(1, Relaxed);
        BYTES.fetch_add(size as u64, Relaxed);
        unsafe { System.realloc(ptr, layout, size) }
    }
}

fn measure<T>(op: impl FnOnce() -> T) -> (T, [u64; 3]) {
    let start_allocs = ALLOCS.load(Relaxed);
    let start_bytes = BYTES.load(Relaxed);
    let start = Instant::now();
    let value = black_box(op());
    let ns = start.elapsed().as_nanos() as u64;
    (
        value,
        [
            ns,
            ALLOCS.load(Relaxed) - start_allocs,
            BYTES.load(Relaxed) - start_bytes,
        ],
    )
}

const GENERATION: u64 = 19;
const ARMS: [&str; 6] = [
    "rust_kernel",
    "rust_checked",
    "rust_tagged",
    "prepared",
    "bound",
    "portable",
];
#[derive(Copy, Clone, PartialEq, Eq)]
enum Op {
    Div,
    Rem,
    Gcd,
}
impl Op {
    fn module(self) -> Result<Module, fluxr::Error> {
        match self {
            Self::Div => Module::compile_compact("v2 (pub run (x:u64 y:u64) u64 = (/ x y))"),
            Self::Rem => Module::compile_compact("v2 (pub run (x:u64 y:u64) u64 = (% x y))"),
            Self::Gcd => SourceDocument::parse(include_str!("cookbook/gcd.fluxr"))?.compile(),
        }
    }
    fn kernel(self) -> fn(u64, u64) -> Option<u64> {
        match self {
            Self::Div => u64::checked_div,
            Self::Rem => u64::checked_rem,
            Self::Gcd => |x, y| Some(gcd::run(x, y)),
        }
    }
    fn limits(self) -> Limits {
        if self == Self::Gcd {
            Limits::default()
        } else {
            Limits {
                instructions: 4,
                cells: 6,
                frames: 1,
            }
        }
    }
    // Same success-domain inputs as bench_unsigned_jit and the cookbook.
    fn rows(self) -> Vec<[u64; 2]> {
        let next = |s: &mut u64| {
            *s ^= *s << 13;
            *s ^= *s >> 7;
            *s ^= *s << 17;
            *s
        };
        if self == Self::Gcd {
            let e = [0, 1, 2, 17, 16777217, u64::MAX - 1, u64::MAX];
            let mut rows: Vec<_> = (0..e.len()).map(|i| [e[i], e[(i + 3) % e.len()]]).collect();
            let mut s = 0x32a1_8723_00ee_0191;
            rows.extend((0..64).map(|_| [next(&mut s) % 1000, next(&mut s) % 1000]));
            return rows;
        }
        let h = 1u64 << 63;
        let m = u64::MAX;
        let u = u32::MAX as u64;
        let mut rows = vec![
            [0, 1],
            [m, 1],
            [1, m],
            [h - 1, 1],
            [h, h - 1],
            [h, 1],
            [m - 1, 1],
            [u, u],
            [m / 3, 3],
            [m, m],
            [h, h],
        ];
        let mut s = 0x6a09_e667_f3bc_c909;
        rows.extend((0..64).map(|_| {
            let x = next(&mut s);
            [x, x.rotate_left(21)]
        }));
        rows
    }
}

// Success-domain Rust control. For GCD the final failed condition and return
// cost seven operations. Each successful iteration adds fourteen more.
// Exact first errors are independently compared against the portable VM.
#[inline(never)]
fn rust_checked(
    op: Op,
    mut x: u64,
    mut y: u64,
    limits: Limits,
    generation: u64,
    cancel: &AtomicBool,
) -> Option<u64> {
    if generation != GENERATION
        || cancel.load(std::sync::atomic::Ordering::Acquire)
        || limits.frames == 0
    {
        return None;
    }
    if op != Op::Gcd {
        if limits.cells < 6 || limits.instructions < 4 {
            return None;
        }
        return (op.kernel())(x, y);
    }
    if limits.cells < 7 {
        return None;
    }
    let mut remaining = limits.instructions.checked_sub(7)?;
    while y != 0 {
        remaining = remaining.checked_sub(14)?;
        (x, y) = (y, x % y);
    }
    Some(x)
}

#[inline(never)]
fn rust_tagged(
    op: Op,
    inputs: &[Value],
    args: &[Value],
    limits: Limits,
    cancel: &AtomicBool,
) -> Option<Value> {
    let [Value::U64(x), Value::U64(y)] = args else {
        return None;
    };
    if !inputs.is_empty() {
        return None;
    }
    rust_checked(op, *x, *y, limits, black_box(GENERATION), cancel).map(Value::U64)
}

fn timed(n: usize, len: usize, mut call: impl FnMut(usize) -> u64) -> (u64, [u64; 3], Vec<u64>) {
    let (checksum, totals) = measure(|| {
        (0..n).fold(0x15u64, |sum, i| {
            sum.rotate_left(7)
                .wrapping_add(black_box(call(black_box(i % len))))
        })
    });
    // Keep clock-quantized single-call observations separate from batch costs.
    let latency = (0..len)
        .map(|i| {
            let start = Instant::now();
            black_box(call(black_box(i)));
            start.elapsed().as_nanos() as u64
        })
        .collect();
    (checksum, totals, latency)
}
fn bits(value: Value) -> u64 {
    let Value::U64(v) = value else {
        panic!("wrong result type")
    };
    v
}
fn operation(
    op: Op,
    n: usize,
    repeats: usize,
    required: ExecutionRoute,
) -> Result<Json, Box<dyn Error>> {
    let label = match op {
        Op::Div => "div",
        Op::Rem => "rem",
        Op::Gcd => "gcd",
    };
    let rows = op.rows();
    let len = rows.len();
    let limits = op.limits();
    let kernel = op.kernel();
    let cancel = AtomicBool::new(false);
    let args: Vec<_> = rows
        .iter()
        .map(|[a, b]| [Value::U64(*a), Value::U64(*b)])
        .collect();
    let expected: Vec<_> = rows.iter().map(|[a, b]| kernel(*a, *b).unwrap()).collect();
    let checksum = (0..n).fold(0x15u64, |sum, i| {
        sum.rotate_left(7).wrapping_add(expected[i % len])
    });
    let mut samples = Vec::new();
    for sample in 0..repeats {
        let (bound_module, compile) = measure(|| op.module());
        let bound_module = bound_module?;
        let dynamic_module = op.module()?;
        let dynamic_bind = || measure(|| dynamic_module.prepare_call("run"));
        let typed_bind = || measure(|| bound_module.bind_u64_binary("run", black_box(GENERATION)));
        let ((dynamic, cold_dynamic), (bound, cold_typed)) = if sample % 2 == 0 {
            (dynamic_bind(), typed_bind())
        } else {
            let typed = typed_bind();
            (dynamic_bind(), typed)
        };
        let dynamic = dynamic?;
        let bound = bound?;
        let (_, warm_bind) = measure(|| {
            bound_module
                .bind_u64_binary("run", black_box(GENERATION))
                .unwrap()
        });
        let mut ws = Workspace::default();
        let mut typed_ws = Workspace::default();
        let mut portable = Workspace::default();
        for (i, &[x, y]) in rows.iter().enumerate() {
            let (result, route) = dynamic.run_with_route(&[], &args[i], limits, &mut ws);
            assert_eq!(route, required);
            assert_eq!(bits(result?), expected[i]);
            let (result, route) =
                bound.run_with_route(x, y, limits, GENERATION, &cancel, &mut typed_ws);
            assert_eq!(route, required);
            assert_eq!(result?, expected[i]);
            assert_eq!(
                bound.run_portable_with(x, y, limits, GENERATION, &cancel, &mut portable)?,
                expected[i]
            );
            assert_eq!(
                rust_checked(op, x, y, limits, GENERATION, &cancel),
                Some(expected[i])
            );
            assert_eq!(
                rust_tagged(op, &[], &args[i], limits, &cancel),
                Some(Value::U64(expected[i]))
            );
            if sample == 0 {
                let mut fuel = if op == Op::Gcd { 7 } else { 4 };
                let mut a = x;
                let mut b = y;
                if op == Op::Gcd {
                    while b != 0 {
                        fuel += 14;
                        (a, b) = (b, a % b);
                    }
                }
                let exact = Limits {
                    instructions: fuel,
                    cells: if op == Op::Gcd { 7 } else { 6 },
                    frames: 1,
                };
                for budget in [
                    exact,
                    Limits {
                        instructions: fuel - 1,
                        ..exact
                    },
                    Limits {
                        cells: exact.cells - 1,
                        ..exact
                    },
                    Limits { frames: 0, ..exact },
                ] {
                    let control = rust_checked(op, x, y, budget, GENERATION, &cancel);
                    let actual =
                        bound.run_portable_with(x, y, budget, GENERATION, &cancel, &mut portable);
                    assert_eq!(control, actual.ok(), "{label} {x} {y} {budget:?}");
                }
            }
        }
        let mut observations = Vec::new();
        for stage in 0..ARMS.len() {
            let lane = (sample + stage) % ARMS.len();
            let (actual, measurements, latency) = match lane {
                0 => timed(n, len, |i| {
                    let [x, y] = black_box(rows[i]);
                    black_box(kernel)(x, y).unwrap()
                }),
                1 => timed(n, len, |i| {
                    let [x, y] = black_box(rows[i]);
                    rust_checked(op, x, y, black_box(limits), black_box(GENERATION), &cancel)
                        .unwrap()
                }),
                2 => timed(n, len, |i| {
                    bits(
                        rust_tagged(
                            op,
                            black_box(&[]),
                            black_box(&args[i]),
                            black_box(limits),
                            &cancel,
                        )
                        .unwrap(),
                    )
                }),
                3 => timed(n, len, |i| {
                    let (result, route) = dynamic.run_with_route(
                        black_box(&[]),
                        black_box(&args[i]),
                        black_box(limits),
                        &mut ws,
                    );
                    assert_eq!(route, required);
                    bits(result.unwrap())
                }),
                4 => timed(n, len, |i| {
                    let [x, y] = black_box(rows[i]);
                    let (result, route) = bound.run_with_route(
                        x,
                        y,
                        black_box(limits),
                        black_box(GENERATION),
                        &cancel,
                        &mut typed_ws,
                    );
                    assert_eq!(route, required);
                    result.unwrap()
                }),
                _ => timed(n, len, |i| {
                    let [x, y] = black_box(rows[i]);
                    bound
                        .run_portable_with(
                            x,
                            y,
                            black_box(limits),
                            black_box(GENERATION),
                            &cancel,
                            &mut portable,
                        )
                        .unwrap()
                }),
            };
            assert_eq!(actual, checksum, "{label} sample {sample} lane {lane}");
            let route = match lane {
                3 | 4 => Some(required),
                5 => Some(ExecutionRoute::Portable),
                _ => None,
            };
            observations.push(json!({"arm":ARMS[lane],"measurements":measurements,"checksum":format!("{actual:016x}"),"route":route,"single_call_ns":latency}));
        }
        assert_eq!(bound.code_bytes() > 0, required == ExecutionRoute::TypedJit);
        samples.push(json!({"sample":sample,"compile":compile,"cold_dynamic":cold_dynamic,"cold_bound":cold_typed,"warm_bind":warm_bind,"native_body_bytes":bound.code_bytes(),"observations":observations}));
    }
    Ok(json!({"op":label,"input_pairs":rows,"samples":samples,"warmup_rows":len}))
}

fn main() -> Result<(), Box<dyn Error>> {
    if cfg!(debug_assertions) {
        return Err("use --release".into());
    }
    let mut args = std::env::args().skip(1);
    let n: usize = args.next().unwrap_or_else(|| "20000".into()).parse()?;
    let repeats: usize = args.next().unwrap_or_else(|| "12".into()).parse()?;
    if !(1..=300_000).contains(&n) || !(1..=27).contains(&repeats) || args.next().is_some() {
        return Err("bench_bound_scalar [iterations 1..300000] [batches 1..27]".into());
    }
    let required = if cfg!(all(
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
    };
    let cases = [Op::Div, Op::Rem, Op::Gcd]
        .into_iter()
        .map(|op| operation(op, n, repeats, required))
        .collect::<Result<Vec<_>, _>>()?;
    println!(
        "{}",
        json!({"schema":"fluxr-bound-u64-v1","iterations":n,"batches":repeats,
        "measurements":["elapsed_ns","rust_allocator_requests","rust_requested_bytes"],
        "cases":cases,"os":std::env::consts::OS,"arch":std::env::consts::ARCH})
    );
    Ok(())
}
