//! Hot replacement with one stable reader and a separate blocked-callback trial.
//! Elapsed call and publication samples include allocation instrumentation.
use fluxr::runtime::{
    ContinuousRuntime, HandoffConfig, Limits, ModulePin, PinnedCallReceipt, Runtime, RuntimeConfig,
    RuntimeError, Type, Value,
};
use serde_json::{Value as Json, json};
use std::fmt::Write as _;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
    mpsc,
};
use std::thread;
use std::time::{Duration, Instant};

mod live_support;
use live_support::live;

const STATE: usize = 4096;
fn fixture(n: i64) -> String {
    let mut text = format!(
        "fluxr 1\npub score 1 x int int ret add x {n}\npub ratio 2 x uint y uint uint ret div x y\npub slow 0 int ret add {n} host paused int 0\n"
    );
    for i in 0..45 {
        writeln!(text, "fn helper{i} 1 x int int ret mul x {}", i + 1).unwrap();
    }
    text
}
fn checked(r: PinnedCallReceipt, p: &ModulePin, value: Value) -> String {
    assert_eq!(&r.requested, p);
    assert_eq!(r.executed.as_ref(), Some(p));
    assert_eq!(r.observed.as_ref(), Some(p));
    assert!(r.error.is_none(), "{r:?}");
    let result = r.result.unwrap();
    assert_eq!(result.value, value);
    result.route
}
fn measure<T>(op: impl FnOnce() -> T) -> (T, u64) {
    let t = Instant::now();
    let result = op();
    (result, t.elapsed().as_nanos() as u64)
}

fn paired_reader<T>(
    count: usize,
    read: impl Fn() -> String + Send,
    write: impl FnMut(usize) -> T,
) -> (Vec<T>, Vec<u64>) {
    let (wake, ready) = mpsc::sync_channel::<()>(0);
    // Each wave starts one independent call and one writer operation.
    // Preparation can dominate a wave. This does not force lock contention.
    thread::scope(|scope| {
        let reader = scope.spawn(move || {
            let mut timings = Vec::with_capacity(count);
            let mut route = None;
            for _ in 0..count {
                ready.recv_timeout(Duration::from_secs(30)).unwrap();
                let (observed, ns) = measure(&read);
                assert_eq!(route.get_or_insert_with(|| observed.clone()), &observed);
                timings.push(ns);
            }
            timings
        });
        let mut write = write;
        let mut updates = Vec::with_capacity(count);
        for i in 0..count {
            wake.send(()).unwrap();
            updates.push(write(i));
        }
        drop(wake);
        (updates, reader.join().unwrap())
    })
}

fn legacy(text: &[String; 2], count: usize) -> Json {
    let r = Runtime::new();
    r.register_host("paused", vec![], Type::I64, |_| Ok(Value::I64(0)))
        .unwrap();
    let mut pin = ModulePin::from(&r.install("app", None, &text[0]).unwrap());
    let first = pin.clone();
    let stable = r.capture_pinned(&first).unwrap();
    let mut state = vec![1u8; STATE];
    let stable_state = state.clone();
    let mut routes = None;
    let (updates, reader) = paired_reader(
        count,
        || {
            assert_eq!(stable_state[0], 1);
            checked(
                stable.call("score", &[], &[Value::I64(0)], Limits::default()),
                &first,
                Value::I64(1),
            )
        },
        |i| {
            let k = 1 - i % 2;
            let time = Instant::now();
            let next = vec![(k + 1) as u8; STATE];
            let (info, stage) =
                measure(|| r.stage_generation("app", pin.revision, &text[k]).unwrap());
            state = next;
            let old = pin.revision;
            pin = ModulePin::from(&info);
            assert!(pin.revision > old);
            let snap = r.capture_pinned(&pin).unwrap();
            let ((signed, division), calls) = measure(|| {
                (
                    snap.call("score", &[], &[Value::I64(0)], Limits::default()),
                    snap.call(
                        "ratio",
                        &[],
                        &[Value::U64(20), Value::U64(4)],
                        Limits::default(),
                    ),
                )
            });
            let wall = time.elapsed().as_nanos() as u64;
            let observed = (
                checked(signed, &pin, Value::I64(state[0] as i64)),
                checked(division, &pin, Value::U64(5)),
            );
            assert_eq!(routes.get_or_insert_with(|| observed.clone()), &observed);
            (stage, 0u64, calls, wall)
        },
    );
    json!({"arm":"stage_generation","routes":routes,"updates":updates,"reader_ns":reader})
}
fn managed(timeout: Duration) -> ContinuousRuntime {
    let config = HandoffConfig {
        max_generations: 4,
        max_state_bytes: 4 * STATE,
        max_calls: 2,
        drain_timeout: timeout,
        ..HandoffConfig::default()
    };
    ContinuousRuntime::with_config(RuntimeConfig::default(), config).unwrap()
}
fn update(r: &ContinuousRuntime, p: Option<&ModulePin>, text: &str, n: u8) -> ModulePin {
    let candidate = r.prepare("app", p.cloned(), text, vec![n; STATE]).unwrap();
    r.publish(candidate).unwrap()
}
fn churn(text: &[String; 2], count: usize) -> Json {
    let r = managed(Duration::from_secs(60));
    r.register_host("paused", vec![], Type::I64, |_| Ok(Value::I64(0)))
        .unwrap();
    let mut pin = update(&r, None, &text[0], 1);
    let first = pin.clone();
    let stable = r.capture(&first).unwrap();
    let mut routes = None;
    let mut peaks = [0usize; 3];
    let start = live();
    let (updates, reader) = paired_reader(
        count,
        || {
            assert_eq!(stable.state()[0], 1);
            checked(
                stable.call("score", &[], &[Value::I64(0)], Limits::default()),
                &first,
                Value::I64(1),
            )
        },
        |i| {
            let k = 1 - i % 2;
            let time = Instant::now();
            let next = vec![(k + 1) as u8; STATE];
            let (staged, prepare) =
                measure(|| r.prepare("app", Some(pin.clone()), &text[k], next).unwrap());
            let (next, publish) = measure(|| r.publish(staged).unwrap());
            assert!(next.revision > pin.revision);
            pin = next;
            let snap = r.capture(&pin).unwrap();
            let ((signed, division), calls) = measure(|| {
                (
                    snap.call("score", &[], &[Value::I64(0)], Limits::default()),
                    snap.call(
                        "ratio",
                        &[],
                        &[Value::U64(20), Value::U64(4)],
                        Limits::default(),
                    ),
                )
            });
            let wall = time.elapsed().as_nanos() as u64;
            assert_eq!(snap.state()[0], (k + 1) as u8);
            let observed = (
                checked(signed, &pin, Value::I64(snap.state()[0] as i64)),
                checked(division, &pin, Value::U64(5)),
            );
            assert_eq!(routes.get_or_insert_with(|| observed.clone()), &observed);
            let status = r.collect().unwrap();
            assert_eq!(status.retained_generations, 2);
            assert_eq!(status.state_bytes, 2 * STATE);
            assert_eq!(status.staged_generations, 0);
            for (peak, value) in peaks.iter_mut().zip([
                status.accounted_code_bytes,
                status.native_code_bytes,
                status.state_bytes,
            ]) {
                *peak = (*peak).max(value);
            }
            (prepare, publish, calls, wall)
        },
    );
    let heap = live()
        - start
        - (updates.capacity() * std::mem::size_of::<(u64, u64, u64, u64)>()
            + reader.capacity() * std::mem::size_of::<u64>()) as isize;
    drop(stable);
    let after = r.collect().unwrap();
    assert_eq!(after.retained_generations, 1);
    assert_eq!(after.in_flight, 0);
    assert_eq!(after.state_bytes, STATE);
    json!({"arm":"continuous","routes":routes,"updates":updates,"reader_ns":reader,
        "max_after_collect":peaks,"heap_delta_bytes":heap,
        "final":[after.accounted_code_bytes,after.native_code_bytes,after.state_bytes]})
}

fn blocked(text: &[String; 2]) -> Json {
    let r = managed(Duration::ZERO);
    let (entered, wait) = mpsc::sync_channel(1);
    let (release, gate) = mpsc::sync_channel(1);
    let gate = Mutex::new(gate);
    let effects = Arc::new(AtomicUsize::new(0));
    let observed = effects.clone();
    r.register_host("paused", vec![], Type::I64, move |_| {
        observed.fetch_add(1, Ordering::SeqCst);
        entered.send(()).unwrap();
        gate.lock()
            .unwrap()
            .recv_timeout(Duration::from_secs(30))
            .map_err(|_| RuntimeError::new("deadline", "test gate timed out"))?;
        Ok(Value::I64(40))
    })
    .unwrap();
    let p = update(&r, None, &text[0], 1);
    let target = r.capture(&p).unwrap();
    let worker = target.clone();
    let slow = thread::spawn(move || worker.call("slow", &[], &[], Limits::default()));
    wait.recv_timeout(Duration::from_secs(30)).unwrap();
    let start = Instant::now();
    assert!(
        r.prepare("app", Some(p.clone()), "not checked source", vec![])
            .is_err()
    );
    assert_eq!(r.current("app").unwrap(), p);
    let b = update(&r, Some(&p), &text[1], 2);
    let held_b = r.capture(&b).unwrap();
    checked(
        held_b.call("score", &[], &[Value::I64(0)], Limits::default()),
        &b,
        Value::I64(2),
    );
    assert!(r.prepare("app", Some(p.clone()), &text[0], vec![]).is_err());
    let c = update(&r, Some(&b), &text[0], 3);
    let held_c = r.capture(&c).unwrap();
    assert_eq!(held_c.state()[0], 3);
    let (back, rollback_ns) = measure(|| r.rollback(&c, &target).unwrap());
    assert_eq!(back.source_sha256, p.source_sha256);
    assert!(back.revision > c.revision);
    let active = r.capture(&back).unwrap();
    assert_eq!(active.state(), target.state());
    checked(
        active.call("score", &[], &[Value::I64(0)], Limits::default()),
        &back,
        Value::I64(1),
    );
    let expired = target.call("slow", &[], &[], Limits::default());
    assert!(expired.executed.is_none());
    assert_eq!(expired.error.unwrap().code, "drain_timeout");
    let denial = r
        .prepare("app", Some(back.clone()), &text[1], vec![2; STATE])
        .err()
        .unwrap();
    assert_eq!(denial.code, "backpressure");
    let full = r.collect().unwrap();
    assert_eq!(
        (
            full.retained_generations,
            full.in_flight,
            full.expired_generations
        ),
        (4, 1, 3)
    );
    assert_eq!(full.state_bytes, 4 * STATE);
    drop((target, held_b, held_c));
    let retained = r.collect().unwrap();
    assert_eq!((retained.retained_generations, retained.in_flight), (2, 1));
    let held_ns = start.elapsed().as_nanos();
    let (_, drain_ns) = measure(|| {
        release.send(()).unwrap();
        let late = slow.join().unwrap();
        assert_eq!(checked(late, &p, Value::I64(41)), "vm");
        let drained = r.collect().unwrap();
        assert_eq!((drained.retained_generations, drained.in_flight), (1, 0));
        assert_eq!(drained.state_bytes, STATE);
    });
    assert_eq!(effects.load(Ordering::SeqCst), 1);
    // Let rollback win while the next source is staged. Reusing the
    // earlier digest cannot bypass the newer revision at publication.
    let newer = update(&r, Some(&back), &text[1], 2);
    let stale = r
        .prepare("app", Some(newer.clone()), &text[0], vec![7; STATE])
        .unwrap();
    let winner = r.rollback(&newer, &active).unwrap();
    assert_eq!(r.publish(stale).unwrap_err().code, "conflict");
    assert_eq!(r.current("app").unwrap(), winner);
    assert_eq!(r.collect().unwrap().staged_generations, 0);
    json!({"held_ns":held_ns,"drain_ns":drain_ns,"rollback_ns":rollback_ns,
        "rejected_publications":1,
        "rejected_stages":["invalid","stale","backpressure"],"expired_call_denied":true,
        "effects":1,"retained_at_capacity":[full.accounted_code_bytes,full.native_code_bytes,full.state_bytes]})
}
fn main() -> Result<(), Box<dyn std::error::Error>> {
    if cfg!(debug_assertions) {
        return Err("use --release".into());
    }
    fluxr::telemetry::configure("off")?;
    let mut args = std::env::args().skip(1);
    let count: usize = args.next().unwrap_or_else(|| "32".into()).parse()?;
    if !(1..=512).contains(&count) || args.next().is_some() {
        return Err("bench_handoff [updates per block 1..512]".into());
    }
    let text = [fixture(1), fixture(2)];
    let mut trials = Vec::new();
    for block in 0..4 {
        for first in [false, true] {
            trials.push(if first ^ (block % 2 == 0) {
                legacy(&text, count)
            } else {
                churn(&text, count)
            });
        }
    }
    let faults: Vec<_> = (0..16).map(|_| blocked(&text)).collect();
    println!(
        "{}",
        json!({"schema":"fluxr-handoff-benchmark-v1","updates_per_block":count,
        "columns":["stage_ns","publish_ns","first_two_calls_ns","through_first_calls_ns"],
        "byte_columns":["accounted_code","native_code_subset","state"],"trials":trials,"blocked":faults})
    );
    Ok(())
}
