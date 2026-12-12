use fluxr::runtime::*;
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    thread,
    time::Duration,
};

fn pure(n: u64) -> String {
    format!("fluxr 1\npub value 0 uint ret {n}u")
}
fn runtime(config: HandoffConfig) -> ContinuousRuntime {
    ContinuousRuntime::with_config(RuntimeConfig::default(), config).unwrap()
}
fn update(
    runtime: &ContinuousRuntime,
    expected: Option<ModulePin>,
    n: u64,
    state: Vec<u8>,
) -> ModulePin {
    runtime
        .publish(runtime.prepare("hot", expected, &pure(n), state).unwrap())
        .unwrap()
}
fn value(pin: &GenerationPin) -> u64 {
    let receipt = pin.call("value", &[], &[], Limits::default());
    assert_eq!(receipt.executed, Some(pin.pin()));
    match receipt.result.unwrap().value {
        Value::U64(n) => n,
        value => panic!("{value:?}"),
    }
}

#[test]
fn physical_callback_survives_two_updates_failure_rollback_timeout_and_late_return() {
    let runtime = runtime(HandoffConfig {
        max_generations: 8,
        max_calls: 2,
        drain_timeout: Duration::ZERO,
        ..Default::default()
    });
    let effects = Arc::new(AtomicUsize::new(0));
    let calls = Arc::clone(&effects);
    let (entered, waiting) = mpsc::channel();
    let (release, released) = mpsc::channel();
    let released = Mutex::new(released);
    runtime
        .register_host("slow", vec![], Type::U64, move |_| {
            if calls.fetch_add(1, Ordering::SeqCst) == 0 {
                entered.send(()).unwrap();
                released
                    .lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(10))
                    .unwrap();
            }
            Ok(Value::U64(7))
        })
        .unwrap();
    let first = runtime
        .publish(
            runtime
                .prepare(
                    "hot",
                    None,
                    "fluxr 1\npub value 0 uint ret host slow uint 0",
                    vec![1; 16],
                )
                .unwrap(),
        )
        .unwrap();
    let old = runtime.capture(&first).unwrap();
    let worker_pin = old.clone();
    let worker = thread::spawn(move || worker_pin.call("value", &[], &[], Limits::default()));
    waiting.recv_timeout(Duration::from_secs(3)).unwrap();
    let second = update(&runtime, Some(first.clone()), 8, vec![2; 32]);
    let middle = runtime.capture(&second).unwrap();
    assert_eq!(value(&middle), 8);
    let third = update(&runtime, Some(second.clone()), 9, vec![3; 64]);
    let new = runtime.capture(&third).unwrap();
    assert_eq!(value(&new), 9);
    assert!(
        runtime
            .prepare("hot", Some(third.clone()), "invalid", vec![0; 8])
            .is_err()
    );
    assert!(
        runtime
            .prepare(
                "hot",
                Some(third.clone()),
                "fluxr 1\npub value 0 uint ret host absent uint 0",
                vec![]
            )
            .and_then(|stage| runtime.publish(stage))
            .is_err()
    );
    assert_eq!(runtime.current("hot").unwrap(), third);
    let rolled = runtime.rollback(&third, &old).unwrap();
    assert!(rolled.revision > third.revision);
    assert_eq!(rolled.source_sha256, first.source_sha256);
    let current = runtime.capture(&rolled).unwrap();
    assert_eq!(current.state(), &[1; 16]);
    assert_eq!(value(&current), 7);
    assert_eq!(effects.load(Ordering::SeqCst), 2);
    let expired = old.call("value", &[], &[], Limits::default());
    assert_eq!(expired.error.unwrap().code, "drain_timeout");
    assert!(expired.executed.is_none());
    let held = runtime.collect().unwrap();
    assert_eq!(held.in_flight, 1);
    assert_eq!(held.retained_generations, 4);
    assert_eq!(held.expired_generations, 3);
    assert_eq!(held.state_bytes, 128);
    drop(old);
    drop(middle);
    drop(new);
    let held = runtime.collect().unwrap();
    assert_eq!(held.retained_generations, 2);
    assert_eq!(held.state_bytes, 32);
    assert_eq!(held.in_flight, 1);
    release.send(()).unwrap();
    let receipt = worker.join().unwrap();
    assert_eq!(receipt.executed, Some(first));
    assert_eq!(receipt.result.unwrap().value, Value::U64(7));
    let drained = runtime.collect().unwrap();
    assert_eq!(drained.retained_generations, 1);
    assert_eq!(drained.in_flight, 0);
    assert_eq!(drained.state_bytes, 16);
    assert_eq!(effects.load(Ordering::SeqCst), 2);
}

#[test]
fn stale_staging_foreign_owners_and_failed_interfaces_release_reservations() {
    let runtime = runtime(HandoffConfig::default());
    let first = update(&runtime, None, 1, vec![1]);
    let old = runtime.capture(&first).unwrap();
    let second = update(&runtime, Some(first.clone()), 2, vec![2]);
    let stage = runtime
        .prepare("hot", Some(second.clone()), &pure(3), vec![3])
        .unwrap();
    let pending = runtime.collect().unwrap();
    assert_eq!(pending.staged_generations, 1);
    assert!(
        runtime
            .prepare("hot", Some(second.clone()), &pure(4), vec![])
            .is_err()
    );
    let rollback = runtime.rollback(&second, &old).unwrap();
    assert_eq!(runtime.collect().unwrap().staged_generations, 1);
    assert_eq!(runtime.publish(stage).unwrap_err().code, "conflict");
    assert_eq!(runtime.collect().unwrap().staged_generations, 0);
    assert_eq!(runtime.current("hot").unwrap(), rollback);
    assert_eq!(runtime.capture(&first).err().unwrap().code, "conflict");
    assert_eq!(value(&old), 1);
    let stage = runtime
        .prepare(
            "hot",
            Some(rollback.clone()),
            "fluxr 1\npub value 0 int ret 1",
            vec![],
        )
        .unwrap();
    assert_eq!(runtime.publish(stage).unwrap_err().code, "interface");
    assert_eq!(runtime.collect().unwrap().staged_generations, 0);
    let other = super_runtime();
    let stage = runtime
        .prepare("hot", Some(rollback.clone()), &pure(5), vec![5])
        .unwrap();
    assert_eq!(other.publish(stage).unwrap_err().code, "owner");
    assert_eq!(runtime.collect().unwrap().staged_generations, 0);
    assert_eq!(
        runtime.rollback(&second, &old).unwrap_err().code,
        "conflict"
    );
    let fourth = update(&runtime, Some(rollback), 4, vec![]);
    assert_eq!(fourth.revision, 4);
}
fn super_runtime() -> ContinuousRuntime {
    runtime(HandoffConfig::default())
}

#[test]
fn count_state_and_code_pressure_preserve_independent_admission() {
    let bounded = runtime(HandoffConfig {
        max_generations: 2,
        max_state_bytes: 8,
        ..Default::default()
    });
    let first = update(&bounded, None, 1, vec![1; 4]);
    let old = bounded.capture(&first).unwrap();
    let second = update(&bounded, Some(first), 2, vec![2; 4]);
    assert_eq!(
        bounded
            .prepare("hot", Some(second.clone()), &pure(3), vec![])
            .err()
            .unwrap()
            .code,
        "backpressure"
    );
    assert_eq!(value(&bounded.capture(&second).unwrap()), 2);
    drop(old);
    assert_eq!(bounded.collect().unwrap().retained_generations, 1);
    assert_eq!(
        bounded
            .prepare("hot", Some(second.clone()), &pure(3), vec![3; 5])
            .err()
            .unwrap()
            .code,
        "backpressure"
    );
    let stage = bounded
        .prepare("hot", Some(second.clone()), &pure(3), vec![3; 4])
        .unwrap();
    assert_eq!(bounded.collect().unwrap().state_bytes, 8);
    drop(stage);
    assert_eq!(bounded.collect().unwrap().state_bytes, 4);
    let tiny = runtime(HandoffConfig {
        max_code_bytes: pure(1).len(),
        ..Default::default()
    });
    assert_eq!(
        tiny.prepare("hot", None, &pure(1), vec![])
            .err()
            .unwrap()
            .code,
        "backpressure"
    );
    assert_eq!(tiny.collect().unwrap(), HandoffStatus::default());
    let third = update(&bounded, Some(second), 3, vec![]);
    assert_eq!(value(&bounded.capture(&third).unwrap()), 3);
}

#[test]
fn physical_call_capacity_remains_charged_until_confirmed_return() {
    let runtime = runtime(HandoffConfig {
        max_calls: 1,
        ..Default::default()
    });
    let (entered, waiting) = mpsc::channel();
    let (release, released) = mpsc::channel();
    let released = Mutex::new(released);
    runtime
        .register_host("slow", vec![], Type::U64, move |_| {
            entered.send(()).unwrap();
            released
                .lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(10))
                .unwrap();
            Ok(Value::U64(7))
        })
        .unwrap();
    let first = runtime
        .publish(
            runtime
                .prepare(
                    "hot",
                    None,
                    "fluxr 1\npub value 0 uint ret host slow uint 0",
                    vec![1; 8],
                )
                .unwrap(),
        )
        .unwrap();
    let pin = runtime.capture(&first).unwrap();
    let worker = thread::spawn(move || pin.call("value", &[], &[], Limits::default()));
    waiting.recv_timeout(Duration::from_secs(3)).unwrap();
    let second = update(&runtime, Some(first.clone()), 2, vec![]);
    let pin = runtime.capture(&second).unwrap();
    let rejected = pin.call("value", &[], &[], Limits::default());
    assert_eq!(rejected.error.unwrap().code, "backpressure");
    assert!(rejected.executed.is_none());
    assert_eq!(runtime.collect().unwrap().in_flight, 1);
    release.send(()).unwrap();
    let receipt = worker.join().unwrap();
    assert_eq!(receipt.executed, Some(first));
    assert_eq!(value(&pin), 2);
    assert_eq!(runtime.collect().unwrap().in_flight, 0);
}

#[test]
fn competing_preparations_have_one_reserved_owner_and_bounded_accounting() {
    use std::sync::Barrier;
    let runtime = runtime(HandoffConfig {
        max_generations: 2,
        ..Default::default()
    });
    let mut current = update(&runtime, None, 0, vec![0]);
    for i in 1..=16 {
        let barrier = Arc::new(Barrier::new(3));
        let workers: Vec<_> = (0..2)
            .map(|_| {
                let runtime = runtime.clone();
                let expected = current.clone();
                let barrier = Arc::clone(&barrier);
                thread::spawn(move || {
                    barrier.wait();
                    runtime.prepare("hot", Some(expected), &pure(i), vec![i as u8])
                })
            })
            .collect();
        barrier.wait();
        let mut results: Vec<_> = workers
            .into_iter()
            .map(|worker| worker.join().unwrap())
            .collect();
        assert_eq!(results.iter().filter(|result| result.is_ok()).count(), 1);
        assert_eq!(
            results
                .iter()
                .find_map(|result| result.as_ref().err())
                .unwrap()
                .code,
            "backpressure"
        );
        let held = runtime.collect().unwrap();
        assert_eq!(held.retained_generations, 1);
        assert_eq!(held.staged_generations, 1);
        assert_eq!(held.state_bytes, 2);
        current = runtime
            .publish(results.drain(..).find_map(Result::ok).unwrap())
            .unwrap();
        assert_eq!(value(&runtime.capture(&current).unwrap()), i);
    }
    assert_eq!(current.revision, 17);
}

#[test]
fn native_body_charge_is_frozen_and_configuration_is_bounded() {
    let runtime = runtime(HandoffConfig::default());
    let stage = runtime
        .prepare(
            "hot",
            None,
            "fluxr 1\npub value 2 a uint b uint uint ret add a b",
            vec![],
        )
        .unwrap();
    let before = runtime.collect().unwrap();
    let pin = runtime.publish(stage).unwrap();
    let pin = runtime.capture(&pin).unwrap();
    let result = pin.call(
        "value",
        &[],
        &[Value::U64(3), Value::U64(4)],
        Limits::default(),
    );
    assert_eq!(result.result.unwrap().value, Value::U64(7));
    let after = runtime.collect().unwrap();
    assert_eq!(before.native_code_bytes, after.native_code_bytes);
    assert_eq!(before.accounted_code_bytes, after.accounted_code_bytes);
    #[cfg(all(
        feature = "typed-jit",
        target_arch = "x86_64",
        any(target_os = "windows", all(target_os = "linux", target_env = "gnu"))
    ))]
    assert!(after.native_code_bytes > 0);
    assert!(
        ContinuousRuntime::with_config(
            RuntimeConfig::default(),
            HandoffConfig {
                max_generations: 0,
                ..Default::default()
            }
        )
        .is_err()
    );
    assert!(
        ContinuousRuntime::with_config(
            RuntimeConfig::default(),
            HandoffConfig {
                max_calls: 0,
                ..Default::default()
            }
        )
        .is_err()
    );
}
