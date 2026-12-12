//! Replay the same FluxR 1 revision traces under three preparation policies.
//! Offline calibration prices are estimated independently of the timed traces.
mod bound_support;
use bound_support::measure;
use fluxr::structured::{
    ExecutionRoute, Limits, SourceDocument, Value, Workspace,
    tiering::{TierCosts, TierMode, TierPin, TieredCall},
};
use serde_json::{Value as Json, json};
use std::sync::{Arc, atomic::AtomicBool};
use std::{error::Error, hint::black_box, time::Instant};

const CAP: usize = 4096;
const MODES: [TierMode; 3] = [TierMode::Portable, TierMode::Eager, TierMode::Adaptive];
const ARMS: [&str; 3] = ["portable", "eager", "adaptive"];
const CALIBRATION_CALLS: u64 = 8192;
const CALIBRATION_ROUNDS: usize = 12;
const HOT: u64 = 32768;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kernel {
    Division,
    Guard,
    Mixed,
}

struct Row {
    args: [Value; 2],
    expected: Option<Value>,
}

impl Kernel {
    fn source(self) -> &'static str {
        match self {
            Self::Division | Self::Mixed => "fluxr 1\npub run 2 x uint y uint uint ret div x y",
            Self::Guard => include_str!("cookbook/guarded_division.fluxr"),
        }
    }

    fn rows(self) -> Vec<Row> {
        (0..256u64)
            .map(|i| {
                let x = u64::MAX - (i << 19);
                let y = if self == Self::Mixed && i % 4 == 0 {
                    0
                } else {
                    (i % 41) + 1
                };
                match self {
                    Self::Division | Self::Mixed => Row {
                        args: [Value::U64(x), Value::U64(y)],
                        expected: x.checked_div(y).map(Value::U64),
                    },
                    Self::Guard => {
                        let (x, y) = (i as i64 - 97, (i % 11) as i64 - 5);
                        Row {
                            args: [Value::I64(x), Value::I64(y)],
                            expected: Some(Value::Bool(y != 0 && x / y > 0)),
                        }
                    }
                }
            })
            .collect()
    }
}

struct Workload {
    kernel: Kernel,
    rows: Vec<Row>,
    portable: u64,
    warm: u64,
    prepare: u64,
}
impl Workload {
    fn prices(&self, pin: TierPin) -> TierCosts {
        // Observed warm prices include fallback frequency. Do not double charge.
        TierCosts {
            pin,
            export: "run".into(),
            portable_ns: self.portable,
            warm_ns: self.warm,
            fallback_ns: 0,
            contention_ns: 0,
            preparation_ns: self.prepare,
        }
    }
}
#[derive(Default)]
struct Counts {
    typed: u64,
    portable: u64,
    traps: u64,
    checksum: u64,
}
impl Counts {
    #[inline]
    fn step(
        &mut self,
        call: &mut TieredCall,
        row: &Row,
        pin: TierPin,
        cancel: &AtomicBool,
        ws: &mut Workspace,
    ) {
        let (actual, trace) = call.run_with(
            &[],
            black_box(&row.args),
            black_box(Limits::default()),
            black_box(pin),
            cancel,
            ws,
        );
        match trace.route {
            Some(ExecutionRoute::TypedJit) => self.typed += 1,
            Some(ExecutionRoute::Portable) => self.portable += 1,
            other => panic!("unexpected route {other:?}"),
        }
        let value = match (&row.expected, actual) {
            (Some(expected), Ok(v)) => {
                assert_eq!(&v, expected);
                match v {
                    Value::U64(x) => x,
                    Value::Bool(b) => u64::from(b),
                    _ => unreachable!(),
                }
            }
            (None, Err(e)) => {
                assert_eq!(trace.route, Some(ExecutionRoute::Portable));
                assert_eq!(e.to_string(), "invalid or overflowing integer arithmetic");
                self.traps += 1;
                13
            }
            (expected, actual) => panic!("expected {expected:?}, got {actual:?}"),
        };
        self.checksum = self.checksum.rotate_left(7).wrapping_add(value);
    }
}
fn median(samples: &[u64]) -> u64 {
    let mut sorted = samples.to_vec();
    sorted.sort_unstable();
    let mid = sorted.len() / 2;
    sorted[mid - 1].midpoint(sorted[mid])
}

// Kernel and Value-adapter references. They validate arithmetic but omit
// FluxR diagnostics, logical budgets and the policy's revision machinery.
fn references(work: &Workload, expected: u64) -> Json {
    let pairs: Vec<_> = work
        .rows
        .iter()
        .map(|row| match row.args {
            [Value::U64(x), Value::U64(y)] => [x, y],
            [Value::I64(x), Value::I64(y)] => [x as u64, y as u64],
            _ => unreachable!(),
        })
        .collect();
    let mut arms = [Vec::new(), Vec::new()];
    for round in 0..CALIBRATION_ROUNDS {
        for offset in 0..2 {
            let arm = (round + offset) % 2;
            let (checksum, totals) = measure(|| {
                (0..CALIBRATION_CALLS).fold(0u64, |sum, i| {
                    let index = (i & 255) as usize;
                    let v = if arm == 0 {
                        let [x, y] = black_box(pairs[index]);
                        match work.kernel {
                            Kernel::Division | Kernel::Mixed => x.checked_div(y).unwrap_or(13),
                            Kernel::Guard => {
                                let (x, y) = (x as i64, y as i64);
                                u64::from(y != 0 && x.checked_div(y).unwrap() > 0)
                            }
                        }
                    } else {
                        let result = match black_box(&work.rows[index].args[..]) {
                            [Value::U64(x), Value::U64(y)] => x.checked_div(*y).map(Value::U64),
                            [Value::I64(x), Value::I64(y)] => {
                                Some(Value::Bool(*y != 0 && x.checked_div(*y).unwrap() > 0))
                            }
                            _ => unreachable!(),
                        };
                        match black_box(result) {
                            Some(Value::U64(x)) => x,
                            Some(Value::Bool(x)) => u64::from(x),
                            None => 13,
                            _ => unreachable!(),
                        }
                    };
                    sum.rotate_left(7).wrapping_add(black_box(v))
                })
            });
            assert_eq!(checksum, expected);
            arms[arm].push(totals);
        }
    }
    json!({"rust_kernel":arms[0],"rust_adapter":arms[1]})
}
fn calibrate(kernel: Kernel) -> Result<(Workload, Json), Box<dyn Error>> {
    let started = Instant::now();
    let mut work = Workload {
        kernel,
        rows: kernel.rows(),
        portable: 0,
        warm: 0,
        prepare: 0,
    };
    let cancel = AtomicBool::new(false);
    let mut costs = [Vec::new(), Vec::new()];
    let mut preparations = Vec::new();
    let mut checksum = None;
    for round in 0..CALIBRATION_ROUNDS {
        for offset in 0..2 {
            let arm = (round + offset) % 2;
            let pin = TierPin {
                generation: 0,
                revision: round as u64 + 1,
            };
            let module = Arc::new(SourceDocument::parse(kernel.source())?.compile()?);
            let mut call = TieredCall::new(module, "run", pin, MODES[arm], CAP)?;
            let mut ws = Workspace::default();
            if arm == 1 {
                let _ = call.consider(&work.prices(pin), CALIBRATION_CALLS);
                let result = call.prepare_pending(&cancel);
                assert!(call.resources().ready, "{result:?}");
                preparations.push(result.elapsed_ns);
            }
            Counts::default().step(&mut call, &work.rows[1], pin, &cancel, &mut ws);
            let mut counts = Counts::default();
            let start = Instant::now();
            for i in 0..CALIBRATION_CALLS {
                counts.step(
                    &mut call,
                    &work.rows[(i & 255) as usize],
                    pin,
                    &cancel,
                    &mut ws,
                );
            }
            costs[arm].push(start.elapsed().as_nanos() as u64);
            assert_eq!(
                counts.typed,
                if arm == 1 {
                    CALIBRATION_CALLS - counts.traps
                } else {
                    0
                }
            );
            assert_eq!(*checksum.get_or_insert(counts.checksum), counts.checksum);
        }
    }
    work.prepare = median(&preparations);
    work.portable = median(&costs[0]).div_ceil(CALIBRATION_CALLS);
    work.warm = median(&costs[1]).div_ceil(CALIBRATION_CALLS);
    let elapsed = started.elapsed().as_nanos();
    let controls = references(&work, checksum.unwrap());
    let data = json!({"name":format!("{kernel:?}"),"elapsed_ns":elapsed,"controls":controls,
        "prepare_samples_ns":preparations,"calls":CALIBRATION_CALLS,"portable_samples_ns":costs[0],
        "warm_samples_ns":costs[1],"portable_ns":work.portable,"warm_ns":work.warm,
        "preparation_ns":work.prepare,"checksum":format!("{:016x}",checksum.unwrap())});
    Ok((work, data))
}
struct Phase<'a> {
    work: &'a Workload,
    calls: u64,
    remaining: u64,
}

fn replay(phases: &[Phase<'_>], arm: usize) -> Result<Json, Box<dyn Error>> {
    let mut call: Option<TieredCall> = None;
    let mut workspace = Workspace::default();
    let mut counts = Counts::default();
    let mut high_water = 0;
    let mut peak_reserved = 0;
    let mut first = Vec::with_capacity(phases.len());
    let mut predictions = Vec::with_capacity(phases.len());
    let cancel = AtomicBool::new(false);
    let start = Instant::now();
    for (index, phase) in phases.iter().enumerate() {
        let before = Instant::now();
        let pin = TierPin {
            generation: index as u64 + 1,
            revision: 1,
        };
        let work = phase.work;
        let module = Arc::new(SourceDocument::parse(work.kernel.source())?.compile()?);
        if let Some(tier) = &mut call {
            tier.replace(module, "run", pin)?;
        } else {
            call = Some(TieredCall::new(module, "run", pin, MODES[arm], CAP)?);
        }
        let tier = call.as_mut().unwrap();
        let mut step = |i: u64, tier: &mut TieredCall| {
            counts.step(
                tier,
                &work.rows[(i & 255) as usize],
                pin,
                &cancel,
                &mut workspace,
            );
        };
        // Eager preparation blocks the first result. Adaptive gets one
        // portable result before deciding what to spend on the next calls.
        if arm != 1 {
            step(0, tier);
            first.push(before.elapsed().as_nanos());
        }
        if arm != 0 {
            let decision = tier.consider(&work.prices(pin), phase.remaining);
            predictions.push(decision.estimate.map(|e| e.break_even_calls));
            let state = tier.resources();
            assert!(state.active_code_bytes + state.pending_reserved_bytes <= CAP);
            peak_reserved = peak_reserved.max(state.pending_reserved_bytes);
            if state.has_pending {
                let _ = tier.prepare_pending(&cancel);
                assert!(tier.resources().ready);
            }
            let state = tier.resources();
            high_water = high_water.max(state.active_code_bytes + state.pending_code_bytes);
            assert!(high_water <= CAP);
        }
        if arm == 1 {
            step(0, tier);
            first.push(before.elapsed().as_nanos());
        }
        for i in 1..phase.calls {
            step(i, tier);
        }
    }
    let mut tier = call.unwrap();
    tier.discard_pending();
    let retained = tier.resources().active_code_bytes;
    let stats = tier.stats();
    drop(tier);
    drop(workspace);
    let elapsed = start.elapsed().as_nanos();
    assert_eq!(
        counts.portable + counts.typed,
        phases.iter().map(|p| p.calls).sum::<u64>()
    );
    if arm == 0 {
        assert_eq!(counts.typed, 0);
    }
    if arm == 1 {
        assert_eq!(counts.portable, counts.traps);
    }
    Ok(
        json!({"mode":ARMS[arm],"total_ns":elapsed,"first_result_ns":first,"predictions":predictions,
       "peak_code_bytes":high_water,"peak_reservation_bytes":peak_reserved,"retained_before_drop":retained,
       "preparations":stats.preparations_started,"activations":stats.activations,
       "stale":stats.stale_completions,"preparation_ns":stats.preparation_ns,
       "wasted_ns":stats.wasted_preparation_ns,"discarded_bytes":stats.discarded_code_bytes,
       "typed":counts.typed,"portable":counts.portable,"traps":counts.traps,"checksum":format!("{:016x}",counts.checksum)}),
    )
}

fn main() -> Result<(), Box<dyn Error>> {
    if cfg!(debug_assertions)
        || !cfg!(all(
            feature = "typed-jit",
            target_arch = "x86_64",
            any(
                target_os = "windows",
                all(target_os = "linux", target_env = "gnu")
            )
        ))
    {
        return Err("use --release --features typed-jit on a supported x86-64 target".into());
    }
    fluxr::telemetry::configure("off")?;
    let mut args = std::env::args().skip(1);
    let rounds: usize = args.next().unwrap_or_else(|| "18".into()).parse()?;
    if !(3..=30).contains(&rounds) || args.next().is_some() {
        return Err("bench_tiering [rounds 3..30]".into());
    }
    let mut calibration = Vec::new();
    let mut workloads = Vec::new();
    for kernel in [Kernel::Division, Kernel::Guard, Kernel::Mixed] {
        let (w, t) = calibrate(kernel)?;
        workloads.push(w);
        calibration.push(t);
    }
    let phase = |i: usize, n: u64| Phase {
        work: &workloads[i],
        calls: n,
        remaining: n - 1,
    };
    let alternating = (0..12)
        .map(|i| phase(i % 2, if i % 2 == 0 { 4 } else { HOT }))
        .collect();
    // An overly optimistic predictor schedules compilation after the last
    // request. The next revision must retire the stale completion.
    let rapid = (0..16)
        .map(|i| Phase {
            remaining: HOT,
            ..phase(i % 2, 1)
        })
        .collect();
    let mut cases = Vec::new();
    for (name, phases) in [
        ("short", vec![phase(0, 4)]),
        ("hot", vec![phase(0, HOT)]),
        ("guard", vec![phase(1, HOT)]),
        ("mixed", vec![phase(2, HOT)]),
        ("alternating", alternating),
        ("replaced", rapid),
    ] {
        let mut samples = Vec::new();
        for round in 0..rounds {
            let mut rows = Vec::new();
            for offset in 0..3 {
                rows.push(replay(&phases, (round + offset) % 3)?);
            }
            for row in &rows {
                assert_eq!(row["checksum"], rows[0]["checksum"]);
            }
            samples.push(rows);
        }
        let revisions=phases.iter().map(|p|json!({"kernel":format!("{:?}",p.work.kernel),"calls":p.calls,"forecast_after_first":p.remaining})).collect::<Vec<_>>();
        cases.push(json!({"case":name,"revisions":revisions,"samples":samples}));
    }
    println!(
        "{}",
        json!({"schema":"fluxr-tier-traces-v1","rounds":rounds,"max_code_bytes":CAP,
        "offline_calibration":calibration,"cases":cases,"os":std::env::consts::OS,"arch":std::env::consts::ARCH})
    );
    Ok(())
}
