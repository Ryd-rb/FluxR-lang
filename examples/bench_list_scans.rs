//! Borrowed scan controls for signed list sum and membership.
//! Each sample rechecks logical cost and values against the portable evaluator.
mod bound_support;
#[path = "cookbook/list_contains.rs"]
mod list_contains;
#[path = "cookbook/list_sum.rs"]
mod list_sum;
use bound_support::measure;
use fluxr::structured::{ExecutionRoute, Invocation, Limits, SourceDocument, Value, Workspace};
use serde_json::{Value as Json, json};
use std::error::Error;
use std::hint::black_box;
use std::sync::Arc;

const ARMS: [&str; 5] = [
    "rust_kernel",
    "rust_checked",
    "portable",
    "prepared",
    "pack_prepared",
];
const SCAN: bool = cfg!(all(
    feature = "typed-jit",
    target_arch = "x86_64",
    any(
        target_os = "windows",
        all(target_os = "linux", target_env = "gnu")
    )
));
fn pack(xs: &[i64]) -> Value {
    Value::List(Arc::new(xs.iter().copied().map(Value::I64).collect()))
}

struct Scan {
    label: &'static str,
    xs: Vec<i64>,
    needle: Option<i64>,
    visited: usize,
    copied: usize,
    exact: Limits,
    expected: i64,
}

impl Scan {
    fn new(label: &'static str, n: usize) -> Self {
        let xs: Vec<_> = (1..=n as i64).collect();
        // Source loops inspect the last element first.
        let needle = match label {
            "sum" => None,
            "first" => Some(n as i64),
            "middle" => Some((n - n / 2) as i64),
            "last" => Some(1),
            "miss" => Some(-1),
            _ => unreachable!(),
        };
        let hit = needle.and_then(|v| xs.iter().rev().position(|&x| x == v));
        let visited = hit.map_or(n, |i| i + 1);
        let copied = if hit == Some(0) { 0 } else { n };
        let exact = Limits {
            frames: 1,
            cells: n + copied + if needle.is_some() { 6 } else { 5 },
            instructions: 11 * visited as u64
                + if needle.is_none() {
                    8
                } else if hit.is_some() {
                    0
                } else {
                    6
                },
        };
        let expected = match needle {
            Some(v) => i64::from(xs.contains(&v)),
            None => xs.iter().sum(),
        };
        Self {
            label,
            xs,
            needle,
            visited,
            copied,
            exact,
            expected,
        }
    }
    fn source(&self) -> &'static str {
        if self.needle.is_some() {
            include_str!("cookbook/list_contains.fluxr")
        } else {
            include_str!("cookbook/list_sum.fluxr")
        }
    }
    fn kernel(&self) -> i64 {
        match self.needle {
            Some(v) => i64::from(list_contains::run(black_box(&self.xs), black_box(v))),
            None => list_sum::run(black_box(&self.xs)).unwrap(),
        }
    }
}

// Success-domain adapter over the same tagged values. Validate every element,
// including the prefix skipped by a hit, and retain the VM's first-pop charge.
#[inline(never)]
fn checked(args: &[Value], limits: Limits) -> Option<i64> {
    let (xs, needle) = match args {
        [Value::List(xs)] => (xs, None),
        [Value::List(xs), Value::I64(v)] => (xs, Some(*v)),
        _ => return None,
    };
    let n = xs.len();
    let mut fuel = limits.instructions;
    let base = n.checked_add(if needle.is_some() { 6 } else { 5 })?;
    if limits.frames == 0 || limits.cells < base || !xs.iter().all(|v| matches!(v, Value::I64(_))) {
        return None;
    }
    let mut sum = 0i64;
    for (i, x) in xs.iter().rev().enumerate() {
        fuel = fuel.checked_sub(11)?;
        let Value::I64(x) = x else { return None };
        if let Some(v) = needle {
            if v == *x {
                return Some(1);
            }
        } else {
            sum = sum.checked_add(*x)?;
        }
        if i == 0 && limits.cells - base < n {
            return None;
        }
    }
    fuel.checked_sub(if needle.is_some() { 6 } else { 8 })?;
    Some(sum)
}

fn bits(v: Value) -> i64 {
    match v {
        Value::I64(x) => x,
        Value::Bool(x) => i64::from(x),
        _ => panic!("wrong result tag"),
    }
}

fn timed(calls: usize, expected: i64, mut op: impl FnMut() -> i64) -> [u64; 3] {
    measure(|| {
        for _ in 0..calls {
            assert_eq!(black_box(op()), expected);
        }
    })
    .1
}
fn probe(case: &Scan, rounds: usize) -> Result<Json, Box<dyn Error>> {
    let n = case.xs.len();
    let calls = (32768 / (n + 1)).max(32);
    let mut args = vec![pack(&case.xs)];
    if let Some(v) = case.needle {
        args.push(Value::I64(v));
    }
    let expected_route = if SCAN {
        ExecutionRoute::PrecompiledScan
    } else {
        ExecutionRoute::Portable
    };
    let exact = case.exact;
    let mut samples = Vec::new();
    for round in 0..rounds {
        let (module, compile) = measure(|| SourceDocument::parse(case.source())?.compile());
        let module = module?;
        let (call, bind) = measure(|| module.prepare_call("run"));
        let call = call?;
        let mut ws = Workspace::default();
        let mut portable = Workspace::default();
        let invoke = |arguments: &[Value], limits, workspace: &mut Workspace| {
            call.run_with_route(&[], arguments, limits, workspace)
        };
        let ((value, route), first) = measure(|| invoke(&args, exact, &mut ws));
        assert_eq!(route, expected_route, "{} n={n} {exact:?}", case.label);
        assert_eq!(bits(value?), case.expected);
        assert_eq!(case.kernel(), case.expected);
        let control = |limits| Invocation {
            export: "run",
            inputs: &[],
            arguments: &args,
            limits,
        };
        assert_eq!(
            bits(module.run_portable_with(control(exact), &mut portable)?),
            case.expected
        );
        if round == 0 {
            assert_eq!(checked(&args, exact), Some(case.expected));
            for short in [
                Limits {
                    instructions: exact.instructions - 1,
                    ..exact
                },
                Limits {
                    cells: exact.cells - 1,
                    ..exact
                },
                Limits { frames: 0, ..exact },
            ] {
                let error = module
                    .run_portable_with(control(short), &mut portable)
                    .unwrap_err();
                let (value, route) = invoke(&args, short, &mut ws);
                assert_eq!(route, ExecutionRoute::Portable);
                let error2 = value.unwrap_err();
                assert_eq!(error, error2);
                assert_eq!(error.diagnostic(), error2.diagnostic());
                assert_eq!(checked(&args, short), None);
            }
        }
        let mut observations = Vec::new();
        for stage in 0..ARMS.len() {
            let lane = (stage + round) % ARMS.len();
            let totals = match lane {
                0 => timed(calls, case.expected, || case.kernel()),
                1 => timed(calls, case.expected, || {
                    checked(black_box(&args), black_box(exact)).unwrap()
                }),
                2 => timed(calls, case.expected, || {
                    bits(
                        module
                            .run_portable_with(black_box(control(exact)), &mut portable)
                            .unwrap(),
                    )
                }),
                _ => timed(calls, case.expected, || {
                    let packed;
                    let arguments = if lane == 4 {
                        packed = [
                            pack(black_box(&case.xs)),
                            Value::I64(case.needle.unwrap_or(0)),
                        ];
                        &packed[..args.len()]
                    } else {
                        args.as_slice()
                    };
                    let (value, route) = invoke(black_box(arguments), black_box(exact), &mut ws);
                    assert_eq!(route, expected_route);
                    bits(value.unwrap())
                }),
            };
            observations.push(json!({"arm":ARMS[lane],"totals":totals}));
        }
        samples.push(json!({"compile":compile,"bind":bind,"first":first,"route":route,"typed_body_bytes":call.code_bytes(),"observations":observations}));
    }
    Ok(
        json!({"case":case.label,"len":n,"calls":calls,"visited":case.visited,"expected":case.expected,
       "logical_copy_cells":case.copied,"budget":exact,"samples":samples}),
    )
}
fn main() -> Result<(), Box<dyn Error>> {
    if cfg!(debug_assertions) {
        return Err("use --release".into());
    }
    fluxr::telemetry::configure("off")?;
    let mut args = std::env::args().skip(1);
    let rounds: usize = args.next().unwrap_or_else(|| "15".into()).parse()?;
    if !(1..=25).contains(&rounds) || args.next().is_some() {
        return Err("bench_list_scans [rounds 1..25]".into());
    }
    let mut cases = Vec::new();
    for n in [0, 1, 8, 64, 256, 1024, 4096] {
        for label in ["sum", "first", "middle", "last", "miss"] {
            if n == 0 && !matches!(label, "sum" | "miss") {
                continue;
            }
            cases.push(probe(&Scan::new(label, n), rounds)?);
        }
    }
    println!(
        "{}",
        json!({"schema":"fluxr-list-scan-v1","rounds":rounds,"cases":cases,
      "measurements":["elapsed_ns","rust_allocator_requests","rust_requested_bytes"],
          "value_bytes":std::mem::size_of::<Value>(),"os":std::env::consts::OS,"arch":std::env::consts::ARCH})
    );
    Ok(())
}
