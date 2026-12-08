//! Independent value/trap/effect/state expectations. Never image assertions.
use fluxr::{
    runtime::{ModulePin, Runtime, Type},
    structured::{ExecutionRoute, FallbackReason, Limits, Value, Workspace},
    tasks::{step::*, telemetry::*, *},
};
use std::{
    cell::Cell,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

struct FakeClock(Cell<u64>);
impl Clock for FakeClock {
    fn domain(&self) -> &str {
        "fixture"
    }
    fn now_ns(&self) -> Option<u64> {
        let n = self.0.get();
        self.0.set(n + 10);
        Some(n)
    }
}
struct NoClock;
impl Clock for NoClock {
    fn domain(&self) -> &str {
        "unsupported"
    }
    fn now_ns(&self) -> Option<u64> {
        None
    }
}
fn recorder(capacity: usize, every: u32) -> Recorder {
    Recorder::new(
        Box::new(FakeClock(Cell::new(0))),
        "fixture-build".into(),
        capacity,
        every,
    )
    .unwrap()
}
fn identity() -> Arc<Identity> {
    Identity {
        module: None,
        source_sha256: Some("a".repeat(64)),
        export: "fixture".into(),
        interface_sha256: None,
        context: None,
    }
    .bounded()
    .unwrap()
}
fn body(source: &str) -> (Runtime, fluxr::runtime::ModuleSnapshot) {
    let r = Runtime::new();
    r.install("test", None, source).unwrap();
    let s = r.snapshot("test").unwrap();
    (r, s)
}
const MATH: &str = "fluxr 1\npub calc 2 x int y int int ret add rem x y 7";

#[test]
fn actual_hits_traps_and_budget_replay_retain_revision_and_diagnostic() {
    let (runtime, snapshot) = body(MATH);
    let pin = snapshot.pin();
    runtime
        .install(
            "test",
            Some(pin.revision),
            "fluxr 1\npub calc 2 x int y int int ret 999",
        )
        .unwrap();
    let prepared = snapshot.prepare_export("calc").unwrap();
    let mut trace = recorder(32, 1);
    for (x, y, fuel, cells, frames, expected) in [
        (9, 2, 100, 100, 10, Ok(Value::I64(8))),
        (
            9,
            0,
            100,
            100,
            10,
            Err("invalid or overflowing integer arithmetic"),
        ),
        (
            9,
            0,
            3,
            100,
            10,
            Err("invalid or overflowing integer arithmetic"),
        ),
        (9, 2, 1, 100, 10, Err("module instruction budget exhausted")),
        (9, 2, 100, 0, 10, Err("module cell budget exhausted")),
        (9, 2, 100, 100, 0, Err("module frame limit exceeded")),
    ] {
        let limits = Limits {
            instructions: fuel,
            cells,
            frames,
        };
        let args = [Value::I64(x), Value::I64(y)];
        let off = prepared.call(&[], &args, limits);
        let on = prepared.call_observed(&[], &args, limits, &mut Workspace::default(), &mut trace);
        assert_eq!(off, on);
        match expected {
            Ok(v) => assert_eq!(on.unwrap().value, v),
            Err(e) => assert_eq!(on.unwrap_err().message, e),
        }
    }
    let mut cursor = 0;
    let mut events = Vec::new();
    loop {
        let page = trace.recent(cursor, 4);
        if page.events.is_empty() {
            break;
        }
        cursor = page.next_cursor;
        events.extend(page.events.into_iter().cloned());
    }
    assert_eq!(events.len(), 6);
    for (i, e) in events.iter().enumerate() {
        assert_eq!(e.sequence, i as u64 + 1);
        assert_eq!(e.identity.module.as_ref(), Some(&pin));
        assert_eq!(e.phase, Phase::StepExecution);
        assert_eq!(e.timestamp, Measurement::Measured(i as u64 * 20 + 10));
        assert_eq!(e.duration, Measurement::Measured(10));
        let a = e.attribution.unwrap();
        assert!(a.route.is_some());
        if i > 0 {
            assert_eq!(e.outcome, Outcome::Failure);
            assert_eq!(a.route, Some(ExecutionRoute::Portable));
            assert_eq!(
                e.diagnostic.as_ref().unwrap().code.as_str(),
                if i < 3 {
                    "FLX-ARITHMETIC"
                } else {
                    "FLX-RESOURCE"
                }
            );
        }
    }
    let native = cfg!(all(
        feature = "native-jit",
        target_os = "windows",
        target_arch = "x86_64"
    )) || cfg!(all(
        feature = "typed-jit",
        target_os = "linux",
        target_env = "gnu",
        target_arch = "x86_64"
    ));
    let success = events[0].attribution.unwrap();
    if native {
        assert!(matches!(
            success.route,
            Some(ExecutionRoute::NativeScalar | ExecutionRoute::TypedJit)
        ));
        assert!(success.native_attempts > 0);
        assert!(success.native_attempt_ns.is_some());
        assert_eq!(
            events[3].attribution.unwrap().fallback,
            Some(FallbackReason::InvocationDeclinedUnclassified)
        );
    } else {
        assert_eq!(success.route, Some(ExecutionRoute::Portable));
        assert!(matches!(
            success.fallback,
            Some(FallbackReason::FeatureDisabled | FallbackReason::PlatformUnsupported)
        ));
        assert_eq!(success.native_attempts, 0);
    }
    assert_eq!(trace.summary().producing_routes.iter().sum::<u64>(), 6);
}

#[test]
fn unsupported_shape_arity_and_disabled_tracing_are_not_native_witnesses() {
    let (_, s) = body("fluxr 1\npub value 0 float ret 0x3f800000f");
    let mut t = recorder(4, 1);
    let p = s.prepare_export("value").unwrap();
    assert_eq!(
        p.call_observed(
            &[],
            &[],
            Limits::default(),
            &mut Workspace::default(),
            &mut t
        )
        .unwrap()
        .value,
        Value::F32(0x3f800000)
    );
    let e = t.recent(0, 4).events[0];
    let a = e.attribution.unwrap();
    assert_eq!(a.route, Some(ExecutionRoute::Portable));
    assert_eq!(a.native_attempts, 0);
    assert!(matches!(
        a.fallback,
        Some(
            FallbackReason::FeatureDisabled
                | FallbackReason::PlatformUnsupported
                | FallbackReason::PreparationUnavailableUnclassified
        )
    ));
    let bad = p
        .call_observed(
            &[],
            &[Value::Unit],
            Limits::default(),
            &mut Workspace::default(),
            &mut t,
        )
        .unwrap_err();
    assert!(bad.message.contains("count differs"));
    assert_eq!(t.recent(1, 4).events[0].attribution.unwrap().route, None);
    struct PanicClock;
    impl Clock for PanicClock {
        fn domain(&self) -> &str {
            "panic"
        }
        fn now_ns(&self) -> Option<u64> {
            panic!("disabled clock read")
        }
    }
    let mut off = Recorder::new(Box::new(PanicClock), "fixture".into(), 4, 0).unwrap();
    assert_eq!(
        p.call(&[], &[], Limits::default()),
        p.call_observed(
            &[],
            &[],
            Limits::default(),
            &mut Workspace::default(),
            &mut off
        )
    );
    assert!(off.recent(0, 4).events.is_empty());
}

#[test]
fn effectful_calls_and_first_traps_are_identical_with_tracing() {
    let r = Runtime::new();
    let count = Arc::new(AtomicU64::new(0));
    let c = count.clone();
    r.register_host("bump", vec![], Type::I64, move |_| {
        c.fetch_add(1, Ordering::SeqCst);
        Ok(Value::I64(7))
    })
    .unwrap();
    r.install(
        "effects",
        None,
        "fluxr 1\npub call 0 int ret add host bump int 0 div 1 0",
    )
    .unwrap();
    let s = r.snapshot("effects").unwrap();
    let p = s.prepare_export("call").unwrap();
    for fuel in [0, 1, 2, 3, 4, 5, 6, 100] {
        let limits = Limits {
            instructions: fuel,
            ..Limits::default()
        };
        let before = count.load(Ordering::SeqCst);
        let off = p.call(&[], &[], limits);
        let delta = count.load(Ordering::SeqCst) - before;
        let mut t = recorder(4, 1);
        let before = count.load(Ordering::SeqCst);
        let on = p.call_observed(&[], &[], limits, &mut Workspace::default(), &mut t);
        assert_eq!(off, on);
        assert_eq!(count.load(Ordering::SeqCst) - before, delta);
        let e = t.recent(0, 4).events[0];
        let a = e.attribution.unwrap();
        assert_eq!(a.route, Some(ExecutionRoute::Portable));
        assert_eq!(a.fallback, Some(FallbackReason::HostEffectsForcedPortable));
        assert_eq!(a.native_attempts, 0);
        assert!(e.diagnostic.is_some());
        if fuel == 100 {
            assert_eq!(delta, 1);
            assert_eq!(
                e.diagnostic.as_ref().unwrap().code.as_str(),
                "FLX-ARITHMETIC"
            );
        }
    }
}

#[test]
fn host_success_and_outer_budget_rejection_preserve_effect_counts() {
    let r = Runtime::new();
    let count = Arc::new(AtomicU64::new(0));
    let c = count.clone();
    r.register_host("bump", vec![], Type::U64, move |_| {
        c.fetch_add(1, Ordering::SeqCst);
        Ok(Value::U64(7))
    })
    .unwrap();
    r.install(
        "effects",
        None,
        "fluxr 1\npub call 0 uint ret host bump uint 0",
    )
    .unwrap();
    let s = r.snapshot("effects").unwrap();
    let p = s.prepare_export("call").unwrap();
    let mut t = recorder(4, 1);
    assert_eq!(
        p.call(&[], &[], Limits::default()).unwrap().value,
        Value::U64(7)
    );
    assert_eq!(
        p.call_observed(
            &[],
            &[],
            Limits::default(),
            &mut Workspace::default(),
            &mut t
        )
        .unwrap()
        .value,
        Value::U64(7)
    );
    assert_eq!(count.load(Ordering::SeqCst), 2);
    let limits = Limits {
        instructions: 50_000_001,
        ..Limits::default()
    };
    assert_eq!(
        p.call(&[], &[], limits),
        p.call_observed(&[], &[], limits, &mut Workspace::default(), &mut t)
    );
    assert_eq!(count.load(Ordering::SeqCst), 2);
    let e = t.recent(1, 4).events[0];
    assert_eq!(e.outcome, Outcome::Rejected);
    assert_eq!(e.attribution.unwrap().route, None);
    assert_eq!(
        e.attribution.unwrap().fallback,
        Some(FallbackReason::InvocationRejected)
    );
    assert!(e.diagnostic.is_none());
}

#[test]
fn bounded_loss_sampling_zero_and_clock_domains_are_explicit() {
    let id = identity();
    let weak = Arc::downgrade(&id);
    let mut t = recorder(2, 1);
    for _ in 0..5 {
        let start = t.stamp();
        t.finish(
            id.clone(),
            Phase::QueueWait,
            start,
            Outcome::Success,
            None,
            None,
        );
    }
    let mut evict = recorder(1, 1);
    let oldest = identity();
    let weak_oldest = Arc::downgrade(&oldest);
    evict.finish(oldest, Phase::Admission, None, Outcome::Success, None, None);
    evict.finish(
        identity(),
        Phase::Admission,
        None,
        Outcome::Success,
        None,
        None,
    );
    assert!(weak_oldest.upgrade().is_none());
    assert_eq!(t.summary().dropped, 3);
    assert_eq!(t.summary().phases[1].duration_samples, 5);
    let page = t.recent(0, 4);
    assert!(page.cursor_gap);
    assert_eq!(page.events.len(), 2);
    assert_eq!(page.events[0].sequence, 4);
    let page = t.recent(4, 4);
    assert!(!page.cursor_gap);
    assert_eq!(page.next_cursor, 5);
    assert!(t.inspect_json(0, usize::MAX).unwrap().len() < MAX_REPORT_BYTES);
    let foreign = recorder(1, 1).stamp();
    t.finish(
        id.clone(),
        Phase::Publication,
        foreign,
        Outcome::Success,
        None,
        None,
    );
    assert_eq!(
        t.recent(5, 1).events[0].duration,
        Measurement::Unavailable(Unavailable::CrossClock)
    );
    t.record(
        id.clone(),
        Phase::FirstRenderFrame,
        Measurement::Measured(0),
        Measurement::Measured(0),
        Outcome::Success,
        None,
        None,
    );
    assert_eq!(t.recent(6, 1).events[0].duration, Measurement::Measured(0));
    let mut sampled = recorder(2, 2);
    for _ in 0..5 {
        sampled.finish(
            id.clone(),
            Phase::Admission,
            None,
            Outcome::Rejected,
            None,
            None,
        );
    }
    assert_eq!(sampled.summary().sampled_out, 2);
    assert_eq!(sampled.summary().dropped, 1);
    assert_eq!(sampled.summary().phases[0].events, 3);
    assert!(sampled.recent(0, 4).cursor_gap);
    let mut unsupported = Recorder::new(Box::new(NoClock), "fixture".into(), 1, 1).unwrap();
    let start = unsupported.stamp();
    unsupported.finish(
        id.clone(),
        Phase::Preparation,
        start,
        Outcome::Success,
        None,
        None,
    );
    assert_eq!(
        unsupported.recent(0, 1).events[0].duration,
        Measurement::Unavailable(Unavailable::Unsupported)
    );
    assert_eq!(unsupported.summary().phases[3].duration_samples, 0);
    assert_eq!(unsupported.summary().phases[8].events, 0); // absent producer, not zero latency
    drop(id);
    drop(t);
    drop(sampled);
    drop(unsupported);
    assert!(weak.upgrade().is_none());
    assert!(
        Identity {
            module: None,
            source_sha256: None,
            export: "x".repeat(MAX_IDENTITY_BYTES + 1),
            interface_sha256: None,
            context: None
        }
        .bounded()
        .is_err()
    );
    let mut zero = recorder(0, 1);
    zero.finish(
        identity(),
        Phase::Admission,
        None,
        Outcome::Success,
        None,
        None,
    );
    assert_eq!(zero.summary().dropped, 1);
}

#[test]
fn oversized_payloads_regressing_clocks_and_missing_samples_remain_visible() {
    struct Regress(Cell<u64>);
    impl Clock for Regress {
        fn domain(&self) -> &str {
            "regress"
        }
        fn now_ns(&self) -> Option<u64> {
            let n = self.0.get();
            self.0.set(n.saturating_sub(1));
            Some(n)
        }
    }
    let mut t = Recorder::new(Box::new(Regress(Cell::new(10))), "fixture".into(), 2, 1).unwrap();
    let start = t.stamp();
    t.finish(
        identity(),
        Phase::QueueWait,
        start,
        Outcome::Success,
        None,
        None,
    );
    assert_eq!(
        t.recent(0, 4).events[0].duration,
        Measurement::Unavailable(Unavailable::ClockRegression)
    );
    assert_eq!(t.summary().phases[1].duration_samples, 0);
    // Hooks cannot bypass the retained byte bound even by bypassing bounded().
    let huge = Arc::new(Identity {
        module: None,
        source_sha256: None,
        export: "x".repeat(MAX_IDENTITY_BYTES + 4096),
        interface_sha256: None,
        context: None,
    });
    let weak = Arc::downgrade(&huge);
    t.finish(huge, Phase::QueueWait, None, Outcome::Success, None, None);
    assert!(weak.upgrade().is_none());
    assert_eq!(t.summary().oversize, 1);
    assert_eq!(t.summary().dropped, 1);
    assert!(t.recent(1, 4).cursor_gap);
    assert_eq!(t.summary().phases[1].events, 1);
}

#[allow(dead_code)]
mod aot_fixture {
    include!("../examples/fixtures/control_flow_aot.rs");
    pub fn bind(r: &fluxr::runtime::Runtime) {
        r.bind_aot(
            "test",
            1,
            "walk",
            [
                209, 246, 134, 189, 246, 81, 14, 29, 9, 81, 152, 80, 120, 158, 0, 93, 53, 90, 73,
                143, 74, 12, 89, 71, 212, 34, 91, 52, 81, 213, 61, 4,
            ],
            kernel,
        )
        .unwrap();
    }
}
#[test]
fn aot_hit_and_decline_are_observed_without_fabricated_attempt_time() {
    let compact = include_str!("../examples/fixtures/control_flow.fluxr");
    let source =
        fluxr::runtime::import_source(fluxr::runtime::ImportKind::Compact, compact.as_bytes())
            .unwrap();
    let (r, s) = body(&source);
    aot_fixture::bind(&r);
    let p = s.prepare_export("walk").unwrap();
    let args = [
        Value::Record([Value::I64(7), Value::I64(-11)].into()),
        Value::I64(4),
        Value::I64(2),
    ];
    let mut t = recorder(4, 1);
    for limits in [
        Limits::default(),
        Limits {
            instructions: 1,
            ..Limits::default()
        },
    ] {
        assert_eq!(
            p.call(&[], &args, limits),
            p.call_observed(&[], &args, limits, &mut Workspace::default(), &mut t)
        );
    }
    let page = t.recent(0, 4);
    let hit = page.events[0].attribution.unwrap();
    let miss = page.events[1].attribution.unwrap();
    assert_eq!(hit.route, Some(ExecutionRoute::AheadOfTime));
    assert_eq!(hit.fallback, None);
    assert_eq!(miss.route, Some(ExecutionRoute::Portable));
    assert_eq!(
        miss.fallback,
        Some(FallbackReason::InvocationDeclinedUnclassified)
    );
    for a in [hit, miss] {
        assert_eq!(a.native_attempts, 1);
        assert_eq!(a.native_attempt_ns, None);
        assert_eq!(
            a.native_attempt_timing,
            fluxr::structured::AttemptTiming::Unsupported
        );
    }
    assert_eq!(
        page.events[1].diagnostic.as_ref().unwrap().code.as_str(),
        "FLX-RESOURCE"
    );
    assert_eq!(t.summary().producing_routes, [1, 1, 0, 0, 0]);
}

fn task_fixture(r: &Runtime, id: &str) -> (Task, Context) {
    let pin = ModulePin::from(&r.inspect("task").unwrap());
    let schema = StateSchema {
        id: "counter@v1".into(),
        tag: 17,
        cells: 1,
    };
    let c = Context {
        world: WorldPin {
            session_id: "session".into(),
            world_id: "world".into(),
            code_revision: CodeRevision {
                program_snapshot: "a".repeat(64),
                modules: vec![pin.clone()],
            },
            publication_epoch: 0,
            state_revision: 0,
            tick: 0,
            state_schema_id: schema.id.clone(),
            asset_revision: "b".repeat(64),
            resource_generation: 0,
            abi_version: "fluxr-game-abi-v1".into(),
        },
        task: TaskPin {
            task_id: id.into(),
            task_generation: 0,
            step_sequence: 0,
        },
    };
    let t = Task::new(
        r.capture_pinned(&pin).unwrap(),
        "step".into(),
        c.clone(),
        schema.clone(),
        State {
            schema_id: schema.id,
            cells: vec![0],
        },
        TaskLimits::default(),
    )
    .unwrap();
    (t, c)
}
#[test]
fn task_identity_phase_order_and_state_fuel_publication_are_preserved() {
    let r = Runtime::new();
    r.install(
        "task",
        None,
        include_str!("../examples/tasks/bounded_counter.fluxr"),
    )
    .unwrap();
    let (mut on, c) = task_fixture(&r, "one");
    let (mut off, d) = task_fixture(&r, "one");
    let mut t = recorder(16, 1);
    let quantum = on.limits().step;
    let work = on
        .begin_observed(c.clone(), Input::Ready(vec![3]), quantum, &mut t)
        .unwrap();
    let proposal = work.execute_observed(&mut t);
    let commit = on
        .prepare_commit(proposal, &c, |cmd| Ok(cmd.to_vec()))
        .unwrap();
    let receipt = on.publish_observed(commit, &c, &mut t).unwrap();
    let work = off
        .begin(d.clone(), Input::Ready(vec![3]), quantum)
        .unwrap();
    let proposal = work.execute();
    let commit = off
        .prepare_commit(proposal, &d, |cmd| Ok(cmd.to_vec()))
        .unwrap();
    let normal = off.publish(commit, &d).unwrap();
    assert_eq!(on.state(), off.state());
    assert_eq!(on.state().cells, vec![3]);
    assert_eq!(on.charged_instructions(), off.charged_instructions());
    assert_eq!(on.output_bytes(), off.output_bytes());
    assert_eq!(receipt.effects, normal.effects);
    assert_eq!(receipt.returned, normal.returned);
    let p = t.recent(0, 4);
    assert_eq!(
        p.events.iter().map(|e| e.phase).collect::<Vec<_>>(),
        [
            Phase::Admission,
            Phase::Preparation,
            Phase::StepExecution,
            Phase::Publication
        ]
    );
    for e in p.events {
        assert_eq!(e.identity.context.as_ref(), Some(&c));
        assert_eq!(e.identity.module, Some(on.code_pin()));
        assert_eq!(
            e.identity.interface_sha256.as_deref(),
            Some(on.interface_sha256())
        );
        assert_eq!(e.outcome, Outcome::Success);
    }
    // Publication does not count another completed invocation.
    assert_eq!(t.summary().producing_routes.iter().sum::<u64>(), 1);
    assert_eq!(t.summary().phases[8].events, 0);
}

#[test]
fn task_fault_keeps_first_diagnostic_and_does_not_commit_state() {
    let r = Runtime::new();
    r.install(
        "task",
        None,
        include_str!("../examples/tasks/bounded_counter.fluxr"),
    )
    .unwrap();
    let (mut task, c) = task_fixture(&r, "one");
    let mut t = recorder(16, 1);
    let before = task.state().clone();
    let quantum = Limits {
        instructions: 1,
        ..task.limits().step
    };
    let proposal = task
        .begin_observed(c.clone(), Input::Ready(vec![3]), quantum, &mut t)
        .unwrap()
        .execute_observed(&mut t);
    let commit = task.prepare_commit(proposal, &c, |_| Ok(())).unwrap();
    let receipt = task.publish_observed(commit, &c, &mut t).unwrap();
    assert!(matches!(receipt.failure, Some(Failure::Checked(_))));
    assert_eq!(task.state(), &before);
    assert_eq!(task.charged_instructions(), 1);
    let page = t.recent(0, 4);
    let e = page.events[2];
    assert_eq!(e.outcome, Outcome::Failure);
    assert_eq!(e.attribution.unwrap().route, Some(ExecutionRoute::Portable));
    assert_eq!(e.diagnostic.as_ref().unwrap().code.as_str(), "FLX-RESOURCE");
    assert_eq!(page.events[3].outcome, Outcome::Failure);
}

#[test]
#[ignore = "manual release overhead measurement; no timing pass threshold"]
fn measured_overhead() {
    let (_, s) = body(MATH);
    let p = s.prepare_export("calc").unwrap();
    let args = [Value::I64(9), Value::I64(2)];
    let mut ws = Workspace::default();
    for scope in ["prepared", "snapshot"] {
        for _ in 0..1000 {
            if scope == "prepared" {
                std::hint::black_box(p.call_with(&[], &args, Limits::default(), &mut ws).unwrap());
            } else {
                std::hint::black_box(
                    s.call_with("calc", &[], &args, Limits::default(), &mut ws)
                        .unwrap(),
                );
            }
        }
        for round in 0..5 {
            for mode in if round % 2 == 0 { [0, 1, 2] } else { [2, 1, 0] } {
                let mut t = Recorder::new(
                    Box::new(MonotonicClock::new("overhead".into())),
                    "fixture".into(),
                    64,
                    if mode == 0 { 0 } else { 1 },
                )
                .unwrap();
                let mut witnesses = [0u64; 5];
                let start = std::time::Instant::now();
                let n = 20_000;
                for _ in 0..n {
                    let (value, route) = if scope == "prepared" {
                        let r = if mode == 2 {
                            p.call_with(&[], &args, Limits::default(), &mut ws)
                        } else {
                            p.call_observed(&[], &args, Limits::default(), &mut ws, &mut t)
                        }
                        .unwrap();
                        (r.value, r.route)
                    } else if mode == 2 {
                        let r = s
                            .call_with("calc", &[], &args, Limits::default(), &mut ws)
                            .unwrap();
                        let route = match r.route.as_str() {
                            "vm" => ExecutionRoute::Portable,
                            "aot" => ExecutionRoute::AheadOfTime,
                            "native_scalar" => ExecutionRoute::NativeScalar,
                            "jit" => ExecutionRoute::TypedJit,
                            "precompiled_scan" => ExecutionRoute::PrecompiledScan,
                            _ => panic!("unknown producing route"),
                        };
                        (r.value, route)
                    } else {
                        let r = s
                            .call_observed("calc", &[], &args, Limits::default(), &mut ws, &mut t)
                            .unwrap();
                        (r.value, r.route)
                    };
                    assert_eq!(std::hint::black_box(value), Value::I64(8));
                    let i = match route {
                        ExecutionRoute::Portable => 0,
                        ExecutionRoute::AheadOfTime => 1,
                        ExecutionRoute::NativeScalar => 2,
                        ExecutionRoute::TypedJit => 3,
                        ExecutionRoute::PrecompiledScan => 4,
                    };
                    witnesses[i] += 1;
                }
                println!(
                    "OVERHEAD scope={scope} round={round} mode={mode} calls={n} total_ns={} witnesses={witnesses:?} sampled_routes={:?} attempts={} dropped={}",
                    start.elapsed().as_nanos(),
                    t.summary().producing_routes,
                    t.summary().native_attempts,
                    t.summary().dropped
                );
            }
        }
    }
}

#[test]
fn cli_inspection_emits_bounded_pages_on_success_and_failure() {
    let source =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/cookbook/gcd.fluxr");
    let binary = env!("CARGO_BIN_EXE_fluxr-cli");
    for (limits, success) in [
        (None, true),
        (Some(r#"{"instructions":0,"cells":100,"frames":10}"#), false),
    ] {
        let mut command = std::process::Command::new(binary);
        command.args([
            "observe-json",
            source.to_str().unwrap(),
            "run",
            r#"[{"u64":8},{"u64":12}]"#,
        ]);
        if let Some(limits) = limits {
            command.arg(limits);
        }
        let output = command.output().unwrap();
        assert_eq!(
            output.status.success(),
            success,
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(output.stdout.len() <= MAX_REPORT_BYTES + 1);
        let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(report["schema"], SCHEMA);
        assert_eq!(report["native_attempt_clock"], "std_instant_elapsed");
        assert!(
            report["build_identity"]
                .as_str()
                .unwrap()
                .starts_with("sha256:")
        );
        let events = report["events"].as_array().unwrap();
        assert_eq!(events.len(), 4);
        assert_eq!(events[0]["phase"], "parse_check");
        assert_eq!(events[1]["phase"], "publication");
        assert_eq!(events[2]["phase"], "preparation");
        assert_eq!(events[3]["phase"], "step_execution");
        assert_eq!(
            events[3]["outcome"],
            if success { "success" } else { "failure" }
        );
        assert_eq!(events[3]["identity"]["module"]["revision"], "1");
        if !success {
            assert_eq!(events[3]["diagnostic"]["code"], "FLX-RESOURCE");
        }
    }
    let malformed = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("examples/fixtures/control_flow.fluxr");
    let output = std::process::Command::new(binary)
        .args(["observe-json", malformed.to_str().unwrap(), "walk", "[]"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["events"].as_array().unwrap().len(), 1);
    assert_eq!(report["events"][0]["outcome"], "failure");
    assert!(report["events"][0]["identity"]["module"].is_null());
    assert!(report["events"][0]["attribution"].is_null());
}
#[test]
fn observed_install_preserves_source_diagnostics_conflicts_and_active_revision() {
    let normal = Runtime::new();
    let observed = Runtime::new();
    let mut t = recorder(16, 1);
    for (expected, source, diagnostic) in [
        (None, "fluxr 1\npub value 0 int ret 7", None),
        (
            Some(1),
            "fluxr 1\npub value 0 int ret div 1",
            Some("FLX-SYNTAX"),
        ),
        (
            Some(1),
            "fluxr 1\npub value 0 int ret true",
            Some("FLX-TYPE-MISMATCH"),
        ),
        (Some(0), "fluxr 1\npub value 0 int ret 9", None),
    ] {
        let before = t.recent(0, 4).next_cursor;
        let off = normal
            .install("module", expected, source)
            .map(|i| serde_json::to_value(i).unwrap());
        let on = observed
            .install_observed("module", expected, source, &mut t)
            .map(|i| serde_json::to_value(i).unwrap());
        assert_eq!(off, on);
        if let Some(code) = diagnostic {
            let events = t.recent(before, 4);
            let e = events.events.last().unwrap();
            assert_eq!(e.phase, Phase::ParseCheck);
            assert_eq!(e.outcome, Outcome::Failure);
            let d = e.diagnostic.as_ref().unwrap();
            assert_eq!(d.code.as_str(), code);
            assert!(d.primary.is_some());
            assert_eq!(
                e.identity.source_sha256.as_deref(),
                Some(d.primary.as_ref().unwrap().source.revision.as_str())
            );
            assert!(e.identity.module.is_none());
        }
    }
    assert_eq!(observed.inspect("module").unwrap().revision, 1);
    assert_eq!(
        observed
            .call("module", "value", &[], &[], Limits::default())
            .unwrap()
            .value,
        Value::I64(7)
    );
    assert_eq!(t.summary().producing_routes, [0; 5]);
}
#[test]
fn snapshot_observation_preserves_first_rejection_and_dynamic_host_path() {
    let (_, s) = body("fluxr 1\npub value 0 int ret 7");
    let mut t = recorder(32, 1);
    for (export, args, limits, expected) in [
        (
            "missing",
            vec![],
            Limits {
                instructions: 50_000_001,
                ..Limits::default()
            },
            "limits",
        ),
        ("missing", vec![], Limits::default(), "checked"),
        ("value", vec![Value::Unit], Limits::default(), "execution"),
    ] {
        let off = s.call(export, &[], &args, limits).unwrap_err();
        let on = s
            .call_observed(
                export,
                &[],
                &args,
                limits,
                &mut Workspace::default(),
                &mut t,
            )
            .unwrap_err();
        assert_eq!(off, on);
        assert_eq!(on.code, expected);
    }
    let r = Runtime::new();
    r.install_embedded(fluxr::runtime::EmbeddedSource {
        name: "late",
        source: "fluxr 1\npub value 0 uint ret host late uint 0",
        native_digest: "184bd7091a452cdfd323bc0e6916f1a01bd2753aa087485dc5429a73896a12de",
    })
    .unwrap();
    let s = r.snapshot("late").unwrap();
    let off = s.call("value", &[], &[], Limits::default()).unwrap_err();
    let on = s
        .call_observed(
            "value",
            &[],
            &[],
            Limits::default(),
            &mut Workspace::default(),
            &mut t,
        )
        .unwrap_err();
    assert_eq!(off, on);
    assert_eq!(on.code, "execution");
    assert!(on.message.contains("host_missing"));
    let mut disabled = recorder(4, 0);
    let off = s.call("missing", &[], &[], Limits::default()).unwrap_err();
    let on = s
        .call_observed(
            "missing",
            &[],
            &[],
            Limits::default(),
            &mut Workspace::default(),
            &mut disabled,
        )
        .unwrap_err();
    assert_eq!(off, on);
    assert!(disabled.recent(0, 4).events.is_empty());
}

#[test]
fn histogram_boundaries_count_real_samples_including_measured_zero() {
    let mut t = recorder(0, 1);
    for ns in [0, 1000, 1001, 5000, 50_000_000, 50_000_001] {
        t.record(
            identity(),
            Phase::StepExecution,
            Measurement::Measured(0),
            Measurement::Measured(ns),
            Outcome::Success,
            None,
            None,
        );
    }
    let p = &t.summary().phases[4];
    assert_eq!(p.duration_samples, 6);
    assert_eq!(p.latency_histogram, [2, 2, 0, 0, 0, 0, 0, 1, 1]);
    assert_eq!(
        t.summary().latency_upper_ns,
        [
            1000, 5000, 20000, 100000, 500000, 2000000, 10000000, 50000000
        ]
    );
}
#[cfg(all(
    feature = "typed-jit",
    target_arch = "x86_64",
    any(target_os = "windows", all(target_os = "linux", target_env = "gnu"))
))]
#[test]
fn typed_jit_and_precompiled_scan_remain_distinct_execution_witnesses() {
    let source = fluxr::runtime::import_source(
        fluxr::runtime::ImportKind::Compact,
        include_bytes!("../examples/fixtures/control_flow.fluxr"),
    )
    .unwrap();
    let (_, s) = body(&source);
    let p = s.prepare_export("walk").unwrap();
    let args = [
        Value::Record([Value::I64(7), Value::I64(-11)].into()),
        Value::I64(4),
        Value::I64(2),
    ];
    let mut t = recorder(8, 1);
    let r = p
        .call_observed(
            &[],
            &args,
            Limits::default(),
            &mut Workspace::default(),
            &mut t,
        )
        .unwrap();
    assert_eq!(
        r.value,
        Value::Record([Value::I64(6), Value::I64(-11)].into())
    );
    assert_eq!(r.route, ExecutionRoute::TypedJit);
    let source = fluxr::runtime::import_source(
        fluxr::runtime::ImportKind::Compact,
        b"v2 (pub scan (xs:[f32]) u64 = (minidx xs))",
    )
    .unwrap();
    let (_, s) = body(&source);
    let p = s.prepare_export("scan").unwrap();
    let args = [Value::List(Arc::new(vec![
        Value::F32(0x3f800000),
        Value::F32(0xbf800000),
    ]))];
    let r = p
        .call_observed(
            &[],
            &args,
            Limits::default(),
            &mut Workspace::default(),
            &mut t,
        )
        .unwrap();
    assert_eq!(r.value, Value::U64(1));
    assert_eq!(r.route, ExecutionRoute::PrecompiledScan);
    let limits = Limits {
        instructions: 1,
        ..Limits::default()
    };
    assert_eq!(
        p.call(&[], &args, limits),
        p.call_observed(&[], &args, limits, &mut Workspace::default(), &mut t)
    );
    assert_eq!(t.summary().producing_routes, [1, 0, 0, 1, 1]);
    let page = t.recent(0, 4);
    let declined = page.events[2].attribution.unwrap();
    assert_eq!(declined.route, Some(ExecutionRoute::Portable));
    assert_eq!(
        declined.fallback,
        Some(FallbackReason::InvocationDeclinedUnclassified)
    );
}

#[test]
fn retained_payloads_do_not_keep_caller_spare_capacity_or_source_arcs() {
    use fluxr::structured::diagnostics::{
        ByteSpan, DiagnosticCode, SourceIdentity, SourceLocation,
    };
    let mut export = String::with_capacity(1024 * 1024);
    export.push('x');
    let id = Arc::new(Identity {
        module: None,
        source_sha256: None,
        export,
        interface_sha256: None,
        context: None,
    });
    let old_id = Arc::downgrade(&id);
    let mut document = String::with_capacity(1024 * 1024);
    document.push('d');
    let source = Arc::new(SourceIdentity {
        document,
        revision: "a".repeat(64),
    });
    let old_source = Arc::downgrade(&source);
    let diagnostic = Some(DiagnosticRef {
        code: DiagnosticCode::Bounds,
        primary: Some(SourceLocation {
            source,
            span: ByteSpan { start: 0, end: 0 },
        }),
    });
    let mut t = recorder(1, 1);
    t.finish(
        id,
        Phase::StepExecution,
        None,
        Outcome::Failure,
        None,
        diagnostic,
    );
    assert!(old_id.upgrade().is_none());
    assert!(old_source.upgrade().is_none());
    let page = t.recent(0, 1);
    assert!(page.events[0].identity.export.capacity() < MAX_IDENTITY_BYTES);
    assert!(
        page.events[0]
            .diagnostic
            .as_ref()
            .unwrap()
            .primary
            .as_ref()
            .unwrap()
            .source
            .document
            .capacity()
            < MAX_IDENTITY_BYTES
    );
    let mut export = String::with_capacity(1024 * 1024);
    export.push('x');
    let id = Identity {
        module: None,
        source_sha256: None,
        export,
        interface_sha256: None,
        context: None,
    }
    .bounded()
    .unwrap();
    assert!(id.export.capacity() < MAX_IDENTITY_BYTES);
    let r = Runtime::new();
    r.install(
        "task",
        None,
        include_str!("../examples/tasks/bounded_counter.fluxr"),
    )
    .unwrap();
    let (_, mut context) = task_fixture(&r, "one");
    context.world.code_revision.modules.reserve(10000);
    let id = Identity {
        module: None,
        source_sha256: None,
        export: "step".into(),
        interface_sha256: None,
        context: Some(context),
    }
    .bounded()
    .unwrap();
    assert!(
        id.context
            .as_ref()
            .unwrap()
            .world
            .code_revision
            .modules
            .capacity()
            < 1024
    );
}
