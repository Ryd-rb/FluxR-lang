//! Deterministic owner/quota/state oracles. Barriers hold worker leases; clocks
//! are explicit logical seconds. No image tests or timing sleeps.
use fluxr::{
    runtime::{ModulePin, Runtime},
    tasks::{
        admission::Quotas,
        control::*,
        step::{State, StateSchema},
        tickets::{Cancellation, Effect, State as TicketState},
        transport::{NetworkLimits, Server},
        *,
    },
};
use std::{
    collections::BTreeMap,
    io::{BufRead, BufReader, Write},
    net::TcpStream,
    sync::{Arc, Barrier},
    thread,
    time::Duration,
};
const SOURCE: &str = include_str!("../examples/tasks/bounded_counter.fluxr");
/// Each test owns a fresh child even when a caller supplies a shared root.
/// Cleanup removes only our known file and then the empty owned directory.
struct TaskFixtureDirectory {
    path: std::path::PathBuf,
    config: std::path::PathBuf,
}
impl TaskFixtureDirectory {
    fn new() -> Self {
        let parent = std::env::var_os("FLUXR_GAME_TEST_ROOT")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        Self::in_parent(&parent)
    }
    fn in_parent(parent: &std::path::Path) -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        std::fs::create_dir_all(parent).unwrap();
        for _ in 0..1000 {
            let path = parent.join(format!(
                "fluxr-task-control-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match std::fs::create_dir(&path) {
                Ok(()) => {
                    return Self {
                        config: path.join("bootstrap.json"),
                        path,
                    };
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("cannot create isolated task fixture: {e}"),
            }
        }
        panic!("cannot allocate a unique task fixture directory")
    }
    fn write(&self, data: &[u8]) {
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&self.config)
            .unwrap()
            .write_all(data)
            .unwrap();
    }
}
impl Drop for TaskFixtureDirectory {
    fn drop(&mut self) {
        match std::fs::symlink_metadata(&self.config) {
            Ok(m) if m.is_file() && !m.file_type().is_symlink() => {
                let _ = std::fs::remove_file(&self.config);
            }
            Ok(_) => return, // Never follow an unexpected entry or sweep a root.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return,
        }
        let _ = std::fs::remove_dir(&self.path); // Fails safely on unknown contents.
    }
}
#[test]
fn task_fixture_directories_are_isolated_and_preserve_the_override_parent() {
    let parent = TaskFixtureDirectory::in_parent(&std::env::temp_dir());
    parent.write(b"keep parent");
    let first = TaskFixtureDirectory::in_parent(&parent.path);
    let second = TaskFixtureDirectory::in_parent(&parent.path);
    assert_ne!(first.path, second.path);
    first.write(b"one");
    second.write(b"two");
    let (a, b) = (first.path.clone(), second.path.clone());
    drop(first);
    drop(second);
    assert!(!a.exists() && !b.exists());
    assert_eq!(std::fs::read(&parent.config).unwrap(), b"keep parent");
}
fn schema() -> StateSchema {
    StateSchema {
        id: "counter@v1".into(),
        tag: 17,
        cells: 1,
    }
}
fn world(pin: ModulePin, id: &str) -> WorldPin {
    WorldPin {
        session_id: "session".into(),
        world_id: id.into(),
        code_revision: CodeRevision {
            program_snapshot: "a".repeat(64),
            modules: vec![pin],
        },
        publication_epoch: 0,
        state_revision: 0,
        tick: 0,
        state_schema_id: schema().id,
        asset_revision: "b".repeat(64),
        resource_generation: 0,
        abi_version: "fluxr-game-abi-v1".into(),
    }
}
fn fixture(q: Quotas) -> (Arc<Runtime>, Control, WorldPin) {
    fixture_with_limits(q, None)
}
fn fixture_with_limits(q: Quotas, limits: Option<TaskLimits>) -> (Arc<Runtime>, Control, WorldPin) {
    let rt = Arc::new(Runtime::new());
    let pin = ModulePin::from(&rt.install("task", None, SOURCE).unwrap());
    let w = world(pin, "world");
    let mut policy = limits.unwrap_or_default();
    policy.step.instructions = 10_000;
    let c = Control::with_limits(rt.clone(), q, policy).unwrap();
    c.register_world(
        "alice".into(),
        w.clone(),
        schema(),
        BTreeMap::from([("counter".into(), 0)]),
    )
    .unwrap();
    (rt, c, w)
}
fn request(w: &WorldPin, id: &str, export: &str) -> Request {
    Request {
        protocol: PROTOCOL.into(),
        request_id: id.into(),
        input: RequestContext {
            world: w.clone(),
            task: None,
        },
        operation: Operation::Submit {
            module: "task".into(),
            export: export.into(),
            state: Blob::from_state(&State {
                schema_id: schema().id,
                cells: vec![0],
            }),
            input: vec![1],
        },
    }
}
fn raw(r: &Request) -> Vec<u8> {
    let mut raw = serde_json::to_vec(r).unwrap();
    raw.push(b'\n');
    raw
}
fn submit(c: &Control, w: &WorldPin, id: &str, export: &str) -> Admission {
    let current = c.inspect_world("alice", &w.world_id).unwrap().0;
    let r = request(&current, id, export);
    c.submit("alice", &r, &raw(&r)).unwrap()
}
fn submit_racing(c: &Control, w: &WorldPin, id: &str, export: &str) -> ControlResult<Admission> {
    for attempt in 0..32 {
        let current = c.inspect_world("alice", &w.world_id)?.0;
        let r = request(&current, &format!("{id}_{attempt}"), export);
        match c.submit("alice", &r, &raw(&r)) {
            Err("conflict_world") => continue,
            out => return out,
        }
    }
    Err("race_exhausted")
}
fn activate(c: &Control, a: &Admission) {
    c.acknowledge(&a.owner, &a.context.task.task_id).unwrap();
}
fn task_id(a: &Admission) -> &str {
    &a.context.task.task_id
}
#[test]
fn admission_is_inert_and_duplicate_receipts_are_immutable_and_exact() {
    let (_, c, w) = fixture(Quotas::default());
    let r = request(&w, "request", "done");
    let bytes = raw(&r);
    let a = c.submit("alice", &r, &bytes).unwrap();
    assert!(c.dispatch().is_none());
    assert_eq!(c.status("alice", task_id(&a)).unwrap().lifecycle, "queued");
    assert_eq!(c.submit("alice", &r, &bytes).unwrap().context, a.context);
    let mut different = bytes.clone();
    different.insert(0, b' ');
    assert_eq!(
        c.submit("alice", &r, &different).unwrap_err(),
        "conflict_request"
    );
    assert_eq!(
        c.submit("invented_agent", &r, &bytes).unwrap_err(),
        "unauthorized"
    );
    activate(&c, &a);
    c.dispatch().unwrap().run(7);
    let before = c.status("alice", task_id(&a)).unwrap();
    assert_eq!(before.lifecycle, "done");
    assert_eq!(c.submit("alice", &r, &bytes).unwrap().context, a.context);
    let after = c.cancel("alice", task_id(&a), 8).unwrap();
    assert_eq!(before.task, after.task);
    assert_eq!(after.lifecycle, "done");
}
#[test]
fn concurrent_duplicate_and_capacity_admission_is_atomic() {
    let (_, c, w) = fixture(Quotas {
        tasks: 3,
        tasks_per_owner: 3,
        ..Default::default()
    });
    let barrier = Arc::new(Barrier::new(17));
    let mut threads = vec![];
    for _ in 0..16 {
        let c = c.clone();
        let w = w.clone();
        let b = barrier.clone();
        threads.push(thread::spawn(move || {
            b.wait();
            let r = request(&w, "same", "done");
            c.submit("alice", &r, &raw(&r)).unwrap()
        }));
    }
    barrier.wait();
    let ids = threads
        .into_iter()
        .map(|t| t.join().unwrap().context.task.task_id)
        .collect::<Vec<_>>();
    assert!(ids.iter().all(|id| id == &ids[0]));
    let barrier = Arc::new(Barrier::new(17));
    let mut threads = vec![];
    for n in 0..16 {
        let c = c.clone();
        let w = w.clone();
        let b = barrier.clone();
        threads.push(thread::spawn(move || {
            b.wait();
            submit_racing(&c, &w, &format!("request_{n}"), "done")
        }));
    }
    barrier.wait();
    let admitted = threads
        .into_iter()
        .filter(|t| t.thread().id() != thread::current().id())
        .map(|t| t.join().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(admitted.iter().filter(|r| r.is_ok()).count(), 2);
    assert!(
        admitted
            .iter()
            .filter_map(|r| r.as_ref().err())
            .all(|e| *e == "busy")
    );
}
#[test]
fn blocked_worker_cannot_block_admission_status_or_cancel() {
    let (_, c, w) = fixture(Quotas {
        running: 1,
        ..Default::default()
    });
    let a = submit(&c, &w, "blocked", "bounded");
    activate(&c, &a);
    let lease = c.dispatch().unwrap();
    let reached = Arc::new(Barrier::new(2));
    let release = Arc::new(Barrier::new(2));
    let worker = {
        let reached = reached.clone();
        let release = release.clone();
        thread::spawn(move || {
            reached.wait();
            release.wait();
            lease.run(20);
        })
    };
    reached.wait();
    let b = submit(&c, &w, "other", "done");
    assert_ne!(task_id(&a), task_id(&b));
    let status = c.status("alice", task_id(&a)).unwrap();
    assert!(status.execution_pending);
    assert!(c.dispatch().is_none());
    assert_eq!(c.status("bob", task_id(&a)).unwrap_err(), "unauthorized");
    let pending = c.cancel("alice", task_id(&a), 10).unwrap();
    assert_eq!(pending.lifecycle, "cancel_requested");
    assert!(pending.execution_pending);
    assert_eq!(pending.task.task_generation, 1);
    assert_eq!(
        c.cancel("alice", task_id(&a), 11).unwrap().task,
        pending.task
    );
    assert_eq!(c.release("alice", task_id(&a)).unwrap_err(), "busy");
    release.wait();
    worker.join().unwrap();
    let stopped = c.status("alice", task_id(&a)).unwrap();
    assert_eq!(stopped.lifecycle, "cancelled");
    assert!(!stopped.execution_pending);
    assert_eq!(stopped.state.bytes_hex, "0000000000000000");
}
#[test]
fn captured_snapshot_survives_replace_remove_and_recreate_before_dispatch() {
    let (rt, c, w) = fixture(Default::default());
    let a = submit(&c, &w, "old", "bounded");
    activate(&c, &a);
    let captured = Arc::new(Barrier::new(2));
    let replaced = Arc::new(Barrier::new(2));
    let worker = {
        let captured = captured.clone();
        let replaced = replaced.clone();
        let c = c.clone();
        thread::spawn(move || {
            captured.wait();
            replaced.wait();
            c.dispatch().unwrap().run(1);
        })
    };
    captured.wait();
    let old = w.code_revision.modules[0].clone();
    rt.remove("task", old.revision).unwrap();
    let changed = SOURCE.replace("100", "101");
    let newer = ModulePin::from(&rt.install("task", None, &changed).unwrap());
    assert_ne!(old, newer);
    replaced.wait();
    worker.join().unwrap();
    let s = c.status("alice", task_id(&a)).unwrap();
    assert_eq!(s.admission.context.world.code_revision.modules[0], old);
    assert_eq!(s.state.bytes_hex, "6400000000000000");
    let r = request(&w, "stale", "bounded");
    assert_eq!(
        c.submit("alice", &r, &raw(&r)).unwrap_err(),
        "conflict_world"
    );
    let next = world(newer.clone(), "later");
    c.register_world("alice".into(), next.clone(), schema(), BTreeMap::new())
        .unwrap();
    let b = submit(&c, &next, "new", "bounded");
    activate(&c, &b);
    c.cancel("alice", task_id(&a), 2).unwrap();
    c.dispatch().unwrap().run(3);
    assert_eq!(
        c.status("alice", task_id(&b)).unwrap().state.bytes_hex,
        "6500000000000000"
    );
}
#[test]
fn fair_opportunities_across_owners_worlds_and_tasks() {
    let (_, c, w) = fixture(Quotas {
        running: 1,
        ..Default::default()
    });
    let a = submit(&c, &w, "a", "bounded");
    activate(&c, &a);
    for name in ["two", "three"] {
        let x = WorldPin {
            world_id: name.into(),
            ..w.clone()
        };
        c.register_world("alice".into(), x.clone(), schema(), BTreeMap::new())
            .unwrap();
        activate(&c, &submit(&c, &x, name, "bounded"));
    }
    let bob = WorldPin {
        world_id: "bobworld".into(),
        ..w.clone()
    };
    c.register_world("bob".into(), bob.clone(), schema(), BTreeMap::new())
        .unwrap();
    let r = request(&bob, "b", "bounded");
    let b = c.submit("bob", &r, &raw(&r)).unwrap();
    activate(&c, &b);
    let mut owners = vec![];
    let mut worlds = vec![];
    for _ in 0..12 {
        let work = c.dispatch().unwrap();
        let id = work.context().task.task_id.clone();
        let owner = if id == task_id(&b) { "bob" } else { "alice" };
        owners.push(owner);
        worlds.push(work.context().world.world_id.clone());
        work.run(1);
    }
    assert_eq!(
        owners,
        vec![
            "alice", "bob", "alice", "bob", "alice", "bob", "alice", "bob", "alice", "bob",
            "alice", "bob"
        ]
    );
    assert_eq!(worlds.iter().filter(|w| *w == "two").count(), 2);
    assert_eq!(worlds.iter().filter(|w| *w == "three").count(), 2);
}
#[test]
fn terminal_expiry_releases_task_capacity_but_never_the_request_tombstone() {
    let (_, c, w) = fixture(Quotas {
        tasks: 1,
        request_keys: 1,
        terminal_ttl: 10,
        ..Default::default()
    });
    let r = request(&w, "once", "done");
    let a = c.submit("alice", &r, &raw(&r)).unwrap();
    activate(&c, &a);
    c.dispatch().unwrap().run(100);
    c.expire(109);
    assert!(c.status("alice", task_id(&a)).is_ok());
    c.expire(110);
    assert_eq!(c.status("alice", task_id(&a)).unwrap_err(), "not_found");
    assert_eq!(c.submit("alice", &r, &raw(&r)).unwrap().context, a.context);
    assert!(c.dispatch().is_none());
    let mut next = request(&w, "another", "done");
    next.input.world.state_revision = 2;
    assert_eq!(c.submit("alice", &next, &raw(&next)).unwrap_err(), "busy");
}
#[test]
fn output_overflow_and_checked_trap_preserve_state_and_first_failure() {
    let (_, c, w) = fixture_with_limits(
        Default::default(),
        Some(TaskLimits {
            max_output_bytes: 0,
            ..Default::default()
        }),
    );
    let a = submit(&c, &w, "overflow", "bounded");
    activate(&c, &a);
    c.dispatch().unwrap().run(2);
    let s = c.status("alice", task_id(&a)).unwrap();
    assert_eq!(s.lifecycle, "fault");
    assert!(s.failure.unwrap().contains("output bytes"));
    assert_eq!(s.task.step_sequence, 0);
    assert_eq!(s.state.bytes_hex, "0000000000000000");
    let (_, c, w) = fixture(Default::default());
    let a = submit(&c, &w, "fuel", "spin");
    activate(&c, &a);
    c.dispatch().unwrap().run(3);
    let s = c.status("alice", task_id(&a)).unwrap();
    assert_eq!(s.lifecycle, "fault");
    assert!(s.failure.is_some());
    assert_eq!(s.task.step_sequence, 0);
}
#[test]
fn event_history_is_bounded_and_pages_report_gaps() {
    let (_, c, w) = fixture(Quotas {
        events_per_task: 3,
        ..Default::default()
    });
    let a = submit(&c, &w, "events", "bounded");
    activate(&c, &a);
    for n in 0..10 {
        c.dispatch().unwrap().run(n);
    }
    let Reply::Events {
        events,
        oldest,
        next,
    } = c.events("alice", task_id(&a), 0, 2).unwrap()
    else {
        panic!()
    };
    assert_eq!(events.len(), 2);
    assert_eq!(oldest, 18);
    assert_eq!(next, 20);
    assert_eq!(events[0].sequence, 18);
    assert!(c.events("alice", task_id(&a), 0, 65).is_err());
}
#[test]
fn strict_framing_unknown_duplicate_and_noncanonical_counters_reject_before_admission() {
    let (_, c, w) = fixture(Default::default());
    let r = request(&w, "decode", "done");
    let bytes = raw(&r);
    let text = String::from_utf8(bytes.clone()).unwrap();
    for broken in [
        text.trim_end().to_string(),
        text.replacen('{', "{\"extra\":true,", 1),
        text.replacen('{', "{\"protocol\":\"fluxr-task-control-v1\",", 1),
        text.replace("\"state_revision\":\"0\"", "\"state_revision\":\"00\""),
        text.replace("\"state_revision\":\"0\"", "\"state_revision\":0"),
    ] {
        assert!(c.handle("alice", broken.as_bytes(), 0).error.is_some());
    }
    assert!(c.dispatch().is_none());
    let a = c.submit("alice", &r, &bytes).unwrap();
    assert_eq!(a.acceptance_sequence, 1);
}
#[test]
fn byte_quota_and_world_quota_refuse_without_allocating_identity() {
    let (_, c, w) = fixture(Quotas {
        retained_bytes: 100_000,
        ..Default::default()
    });
    let r = request(&w, "bytes", "done");
    assert_eq!(c.submit("alice", &r, &raw(&r)).unwrap_err(), "busy");
    let (_, c, w) = fixture(Quotas {
        tasks_per_world: 1,
        ..Default::default()
    });
    let a = submit(&c, &w, "one", "done");
    let current = c.inspect_world("alice", &w.world_id).unwrap().0;
    let r = request(&current, "two", "done");
    assert_eq!(c.submit("alice", &r, &raw(&r)).unwrap_err(), "busy");
    assert_eq!(a.acceptance_sequence, 1);
}
#[test]
fn waiting_event_identity_is_consumed_once_and_old_ticket_cannot_wake_again() {
    let (_, c, w) = fixture(Default::default());
    let a = submit(&c, &w, "waiter", "waitagain");
    activate(&c, &a);
    c.dispatch().unwrap().run(1);
    let s = c.status("alice", task_id(&a)).unwrap();
    let ticket = s.wake.unwrap();
    assert_eq!(s.lifecycle, "waiting");
    let event = Input::Event {
        ticket: ticket.clone(),
        payload: vec![3],
    };
    c.wake("alice", task_id(&a), event.clone()).unwrap();
    assert_eq!(
        c.wake("alice", task_id(&a), event.clone()).unwrap_err(),
        "stale_event"
    );
    c.dispatch().unwrap().run(2);
    assert_eq!(
        c.wake("alice", task_id(&a), event).unwrap_err(),
        "stale_event"
    );
}
#[test]
fn native_timeout_cancel_failure_late_completion_and_reservations_are_truthful() {
    let (_, c, w) = fixture(Quotas {
        tickets: 1,
        ..Default::default()
    });
    let a = submit(&c, &w, "native", "waitagain");
    activate(&c, &a);
    c.dispatch().unwrap().run(1);
    let t = c
        .start_ticket(
            "alice",
            task_id(&a),
            10,
            20,
            1024,
            Cancellation::NonCancellableUntilComplete,
            Effect::NonIdempotent,
        )
        .unwrap();
    assert_eq!(
        c.start_ticket(
            "alice",
            task_id(&a),
            10,
            20,
            1,
            Cancellation::Cooperative,
            Effect::ReadOnly
        )
        .unwrap_err(),
        "busy"
    );
    assert_eq!(
        c.poll_ticket("alice", t.id, 20).unwrap().state,
        TicketState::CompletionUnknown
    );
    assert_eq!(c.release_ticket("alice", t.id).unwrap_err(), "busy");
    assert_eq!(
        c.complete_ticket("alice", t.id, t.generation, &t.context, true, 20)
            .unwrap()
            .state,
        TicketState::LateDiscarded
    );
    c.release_ticket("alice", t.id).unwrap();
    let t = c
        .start_ticket(
            "alice",
            task_id(&a),
            21,
            30,
            1,
            Cancellation::Cooperative,
            Effect::ReadOnly,
        )
        .unwrap();
    assert_eq!(
        c.cancel_ticket("alice", t.id).unwrap().state,
        TicketState::CancelRequested
    );
    assert_eq!(c.release_ticket("alice", t.id).unwrap_err(), "busy");
    assert_eq!(
        c.ticket_stopped("alice", t.id).unwrap().state,
        TicketState::Cancelled
    );
    c.release_ticket("alice", t.id).unwrap();
    let t = c
        .start_ticket(
            "alice",
            task_id(&a),
            22,
            30,
            1,
            Cancellation::Cooperative,
            Effect::Idempotent,
        )
        .unwrap();
    assert_eq!(
        c.complete_ticket("alice", t.id, 0, &t.context, false, 22)
            .unwrap()
            .state,
        TicketState::Failed
    );
    assert_eq!(
        c.complete_ticket("alice", t.id, 0, &t.context, true, 22)
            .unwrap()
            .state,
        TicketState::Failed
    );
}
fn exchange(address: std::net::SocketAddr, r: &Request) -> serde_json::Value {
    let mut s = TcpStream::connect(address).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    s.write_all(b"secret\n").unwrap();
    s.write_all(&raw(r)).unwrap();
    let mut line = String::new();
    BufReader::new(s).read_line(&mut line).unwrap();
    serde_json::from_str(&line).unwrap()
}
#[test]
fn slow_submission_clients_and_blocked_worker_leave_reserved_control_lane_available() {
    let (_, c, w) = fixture(Quotas {
        running: 1,
        ..Default::default()
    });
    let a = submit(&c, &w, "blocked", "bounded");
    activate(&c, &a);
    let held = c.dispatch().unwrap();
    let (server, reserved) = Server::start(
        c.clone(),
        "127.0.0.1:0".parse().unwrap(),
        "127.0.0.1:0".parse().unwrap(),
        BTreeMap::from([("secret".into(), "alice".into())]),
        NetworkLimits {
            clients: 2,
            control_reserve: 2,
            ..Default::default()
        },
    )
    .unwrap();
    let mut slow = vec![];
    for _ in 0..2 {
        let mut s = TcpStream::connect(server.address()).unwrap();
        s.write_all(b"secret\n{\"protocol\":").unwrap();
        slow.push(s);
    }
    let mut r = request(&w, "status", "done");
    r.input.task = Some(a.context.task.clone());
    r.operation = Operation::Status;
    let status = exchange(reserved, &r);
    assert_eq!(status["result"]["lifecycle"], "running");
    r.operation = Operation::Cancel;
    let cancelled = exchange(reserved, &r);
    assert_eq!(cancelled["result"]["lifecycle"], "cancel_requested");
    drop(held);
    drop(slow);
    drop(server);
}
#[test]
fn socket_admission_flush_precedes_execution_and_blocked_worker_allows_other_receipt() {
    let (_, c, w) = fixture(Quotas {
        running: 1,
        ..Default::default()
    });
    let a = submit(&c, &w, "held", "bounded");
    activate(&c, &a);
    let held = c.dispatch().unwrap();
    let (server, _) = Server::start(
        c.clone(),
        "127.0.0.1:0".parse().unwrap(),
        "127.0.0.1:0".parse().unwrap(),
        BTreeMap::from([("secret".into(), "alice".into())]),
        Default::default(),
    )
    .unwrap();
    let reply = exchange(
        server.address(),
        &request(
            &c.inspect_world("alice", &w.world_id).unwrap().0,
            "other",
            "done",
        ),
    );
    assert_eq!(reply["result"]["kind"], "admitted");
    assert_eq!(reply["result"]["owner"], "alice");
    drop(held);
    drop(server);
}
#[test]
fn dropped_work_settles_without_retry_or_leaked_capacity() {
    let (_, c, w) = fixture(Quotas {
        running: 1,
        ..Default::default()
    });
    let a = submit(&c, &w, "drop", "bounded");
    activate(&c, &a);
    drop(c.dispatch().unwrap());
    assert_eq!(
        c.status("alice", task_id(&a)).unwrap().lifecycle,
        "cancelled"
    );
    let b = submit(&c, &w, "next", "done");
    activate(&c, &b);
    c.dispatch().unwrap().run(2);
    assert_eq!(c.status("alice", task_id(&b)).unwrap().lifecycle, "done");
}
#[test]
fn absolute_fake_clock_expires_slow_client_without_extending_on_fragments() {
    use std::io::Read;
    use std::sync::atomic::{AtomicU64, Ordering};
    let (_, c, w) = fixture(Default::default());
    let a = submit(&c, &w, "queued", "done");
    let now = Arc::new(AtomicU64::new(0));
    let clock = now.clone();
    let (server, reserved) = Server::start_with_clock(
        c,
        "127.0.0.1:0".parse().unwrap(),
        "127.0.0.1:0".parse().unwrap(),
        BTreeMap::from([("secret".into(), "alice".into())]),
        Default::default(),
        Arc::new(move || Duration::from_secs(clock.load(Ordering::Acquire))),
    )
    .unwrap();
    let mut slow = TcpStream::connect(server.address()).unwrap();
    slow.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    slow.write_all(b"secret\n{").unwrap();
    let mut r = request(&w, "check", "done");
    r.input.task = Some(a.context.task.clone());
    r.operation = Operation::Status;
    assert_eq!(exchange(reserved, &r)["result"]["lifecycle"], "queued");
    // The successful reserved response synchronizes a completed reactor turn;
    // the ordinary socket was accepted first and owns an absolute deadline.
    slow.write_all(b" ").unwrap();
    now.store(10, Ordering::Release);
    let mut b = [0];
    let closed = slow.read(&mut b);
    assert!(
        matches!(closed, Ok(0))
            || closed.is_err_and(|e| e.kind() == std::io::ErrorKind::ConnectionReset)
    );
    assert_eq!(exchange(reserved, &r)["result"]["lifecycle"], "queued");
    drop(server);
}
#[test]
fn response_overflow_retains_inert_receipt_and_reports_versioned_error() {
    let (rt, c, mut w) = fixture(Default::default());
    w.world_id = "largeworld".into();
    let mut modules = Vec::new();
    for name in ["extra_a", "extra_b", "extra_c", "extra_d"] {
        modules.push(ModulePin::from(&rt.install(name, None, SOURCE).unwrap()));
    }
    modules.append(&mut w.code_revision.modules);
    w.code_revision.modules = modules;
    c.register_world("alice".into(), w.clone(), schema(), BTreeMap::new())
        .unwrap();
    let (server, _) = Server::start(
        c.clone(),
        "127.0.0.1:0".parse().unwrap(),
        "127.0.0.1:0".parse().unwrap(),
        BTreeMap::from([("secret".into(), "alice".into())]),
        NetworkLimits {
            response_bytes: 1024,
            ..Default::default()
        },
    )
    .unwrap();
    let r = request(&w, "overflow", "done");
    let response = exchange(server.address(), &r);
    assert_eq!(response["error"], "output_limit");
    assert_eq!(response["protocol"], PROTOCOL);
    let admission = c.submit("alice", &r, &raw(&r)).unwrap();
    assert_eq!(
        c.status("alice", task_id(&admission)).unwrap().lifecycle,
        "queued"
    );
    assert!(c.dispatch().is_none());
    drop(server);
}
#[test]
fn concurrent_native_tickets_respect_shared_count_and_byte_reservations() {
    let (_, c, w) = fixture(Quotas {
        tickets: 3,
        tickets_per_owner: 3,
        tickets_per_world: 3,
        ..Default::default()
    });
    let a = submit(&c, &w, "waiting", "waitagain");
    activate(&c, &a);
    c.dispatch().unwrap().run(0);
    let barrier = Arc::new(Barrier::new(9));
    let mut workers = vec![];
    for _ in 0..8 {
        let c = c.clone();
        let id = task_id(&a).to_string();
        let barrier = barrier.clone();
        workers.push(thread::spawn(move || {
            barrier.wait();
            c.start_ticket(
                "alice",
                &id,
                1,
                100,
                1024,
                Cancellation::NonCancellableUntilComplete,
                Effect::NonIdempotent,
            )
        }));
    }
    barrier.wait();
    let results = workers
        .into_iter()
        .map(|w| w.join().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 3);
    let cancelled = c.cancel("alice", task_id(&a), 2).unwrap();
    assert_eq!(cancelled.native_pending, 3);
    for ticket in results.into_iter().filter_map(|r| r.ok()) {
        assert_eq!(
            c.poll_ticket("alice", ticket.id, 2).unwrap().state,
            TicketState::CompletionUnknown
        );
        assert_eq!(c.release_ticket("alice", ticket.id).unwrap_err(), "busy");
    }
}
#[test]
fn real_cli_task_endpoint_bootstraps_without_changing_legacy_serve() {
    use std::process::{Command, Stdio};
    let (_, _, w) = fixture(Default::default());
    let directory = TaskFixtureDirectory::new();
    let config = &directory.config;
    let bootstrap = serde_json::json!({"listen":"127.0.0.1:0","control_listen":"127.0.0.1:0","credentials":{"secret":"alice"},"modules":[{"name":"task","source":SOURCE}],"worlds":[{"owner":"alice","pin":w,"schema":schema(),"memory":{"counter":0}}]});
    directory.write(&serde_json::to_vec(&bootstrap).unwrap());
    let mut child = Command::new(env!("CARGO_BIN_EXE_fluxr-cli"))
        .args(["serve-tasks", config.to_str().unwrap()])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut out = BufReader::new(child.stdout.take().unwrap());
    let mut line = String::new();
    out.read_line(&mut line).unwrap();
    let startup: serde_json::Value = serde_json::from_str(&line).unwrap();
    let address = startup["address"].as_str().unwrap().parse().unwrap();
    let response = exchange(address, &request(&w, "cli", "done"));
    drop(child.stdin.take());
    let result = child.wait_with_output().unwrap();
    drop(directory);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(startup["protocol"], PROTOCOL);
    assert_eq!(response["result"]["owner"], "alice");
    assert_eq!(
        response["result"]["context"]["world"]["code_revision"]["modules"][0]["source_sha256"],
        w.code_revision.modules[0].source_sha256
    );
}
#[test]
fn concurrent_byte_admission_and_native_reservations_share_one_budget() {
    let (_, c, w) = fixture(Quotas {
        retained_bytes: 2_500_000,
        ..Default::default()
    });
    let barrier = Arc::new(Barrier::new(9));
    let mut workers = vec![];
    for n in 0..8 {
        let c = c.clone();
        let w = w.clone();
        let barrier = barrier.clone();
        workers.push(thread::spawn(move || {
            barrier.wait();
            submit_racing(&c, &w, &format!("byte_{n}"), "waitagain")
        }));
    }
    barrier.wait();
    let admitted = workers
        .into_iter()
        .map(|w| w.join().unwrap())
        .filter_map(|r| r.ok())
        .collect::<Vec<_>>();
    assert_eq!(admitted.len(), 2);
    for a in &admitted {
        activate(&c, a);
    }
    c.dispatch().unwrap().run(1);
    let waiting = admitted
        .iter()
        .find(|a| c.status("alice", task_id(a)).unwrap().lifecycle == "waiting")
        .unwrap();
    assert_eq!(
        c.start_ticket(
            "alice",
            task_id(waiting),
            1,
            100,
            1_000_000,
            Cancellation::Cooperative,
            Effect::ReadOnly
        )
        .unwrap_err(),
        "busy"
    );
}
#[test]
fn newly_ready_task_joins_fifo_without_replaying_old_dispatch_rounds() {
    let (_, c, w) = fixture(Default::default());
    let a = submit(&c, &w, "first", "bounded");
    activate(&c, &a);
    for _ in 0..5 {
        c.dispatch().unwrap().run(1);
    }
    let current = c.status("alice", task_id(&a)).unwrap().observed.world;
    let b = submit(&c, &current, "second", "bounded");
    activate(&c, &b);
    let mut ids = vec![];
    for _ in 0..6 {
        let work = c.dispatch().unwrap();
        ids.push(work.context().task.task_id.clone());
        work.run(1);
    }
    assert_eq!(
        ids,
        vec![
            task_id(&a),
            task_id(&b),
            task_id(&a),
            task_id(&b),
            task_id(&a),
            task_id(&b)
        ]
    );
}
#[test]
fn all_commands_stage_before_memory_or_task_state_can_publish() {
    let (_, c, w) = fixture(Default::default());
    let a = submit(&c, &w, "effects", "missingobject");
    activate(&c, &a);
    c.dispatch().unwrap().run(1);
    let s = c.status("alice", task_id(&a)).unwrap();
    assert_eq!(s.lifecycle, "fault");
    assert_eq!(s.state.bytes_hex, "0000000000000000");
    assert_eq!(c.inspect_world("alice", "world").unwrap().1["counter"], 0);
    let observed = c.last_attempt("alice", task_id(&a)).unwrap().unwrap();
    assert_eq!(observed.input, a.context);
    assert_eq!(observed.executed, w.code_revision.modules[0]);
    assert_eq!(observed.attempt.export, "missingobject");
    assert!(observed.failure.is_some());
    assert_eq!(observed.attempt.arguments_sha256.len(), 64);
}
#[test]
fn a_later_world_transaction_invalidates_work_without_retry_or_relabeling() {
    let (_, c, w) = fixture(Default::default());
    let a = submit(&c, &w, "first", "bounded");
    activate(&c, &a);
    let work = c.dispatch().unwrap();
    let _b = submit(&c, &w, "later", "done");
    work.run(1);
    let status = c.status("alice", task_id(&a)).unwrap();
    assert_eq!(status.lifecycle, "cancelled");
    assert_eq!(status.failure.as_deref(), Some("stale_result"));
    assert_eq!(status.state.bytes_hex, "0000000000000000");
    let observed = c.last_attempt("alice", task_id(&a)).unwrap().unwrap();
    assert_eq!(observed.outcome, AttemptOutcome::Stale);
    assert_eq!(observed.input, a.context);
    assert!(observed.input.world.state_revision < status.observed.world.state_revision);
    assert!(c.dispatch().is_none());
}
#[test]
fn completion_deadline_is_enforced_even_without_a_prior_timeout_poll() {
    let (_, c, w) = fixture(Default::default());
    let a = submit(&c, &w, "native", "waitagain");
    activate(&c, &a);
    c.dispatch().unwrap().run(0);
    let t = c
        .start_ticket(
            "alice",
            task_id(&a),
            1,
            10,
            1,
            Cancellation::NonCancellableUntilComplete,
            Effect::NonIdempotent,
        )
        .unwrap();
    assert_eq!(
        c.complete_ticket("alice", t.id, 0, &t.context, true, 10)
            .unwrap()
            .state,
        TicketState::LateDiscarded
    );
    assert_eq!(
        c.complete_ticket("alice", t.id, 0, &t.context, false, 11)
            .unwrap()
            .state,
        TicketState::LateDiscarded
    );
    assert_eq!(
        c.status("alice", task_id(&a)).unwrap().task.step_sequence,
        1
    );
}
