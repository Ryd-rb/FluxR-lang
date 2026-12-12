//! Logical schedules over real controls; all effects stay in local memory.
use fluxr::{
    runtime::{ModulePin, Runtime},
    tasks::{
        CodeRevision, Context, Lifecycle, Task, TaskLimits, TaskPin, WorldPin,
        admission::Quotas,
        control::{Blob, Operation, PROTOCOL, Request, RequestContext},
        replay::{self, Action::*, *},
        step::{State, StateSchema},
        tickets::{Cancellation, Effect, State as TicketState},
    },
};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, sync::Arc};

const SOURCE: &str = include_str!("../examples/tasks/bounded_counter.fluxr");
fn schema() -> StateSchema {
    StateSchema {
        id: "private-schema@v1".into(),
        tag: 17,
        cells: 1,
    }
}
fn world(pin: ModulePin) -> WorldPin {
    WorldPin {
        session_id: "private_session".into(),
        world_id: "private_world".into(),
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
fn fixture(exports: &[&str], q: Quotas, limits: TaskLimits, with_checkpoint: bool) -> LocalAdapter {
    let rt = Arc::new(Runtime::new());
    let pin = ModulePin::from(&rt.install("task", None, SOURCE).unwrap());
    let w = world(pin.clone());
    let checkpoint = with_checkpoint.then(|| {
        Task::new(
            rt.capture_pinned(&pin).unwrap(),
            "bounded".into(),
            Context {
                world: w.clone(),
                task: TaskPin {
                    task_id: "private_checkpoint".into(),
                    task_generation: 0,
                    step_sequence: 0,
                },
            },
            schema(),
            State {
                schema_id: schema().id,
                cells: vec![0],
            },
            limits,
        )
        .unwrap()
    });
    let requests = exports
        .iter()
        .enumerate()
        .map(|(i, export)| Request {
            protocol: PROTOCOL.into(),
            request_id: format!("private_request_{i}"),
            input: RequestContext {
                world: WorldPin {
                    state_revision: i as u64,
                    ..w.clone()
                },
                task: None,
            },
            operation: Operation::Submit {
                module: "task".into(),
                export: (*export).into(),
                state: Blob::from_state(&State {
                    schema_id: schema().id,
                    cells: vec![0],
                }),
                input: vec![1],
            },
        })
        .collect();
    LocalAdapter::new(
        rt,
        "private_owner".into(),
        q,
        limits,
        vec![WorldFixture {
            pin: w,
            schema: schema(),
            memory: BTreeMap::from([("counter".into(), 0)]),
        }],
        requests,
        vec![TicketFixture {
            deadline_after: 100,
            bytes: 64,
            cancellation: Cancellation::Cooperative,
            effect: Effect::ReadOnly,
        }],
        checkpoint,
    )
    .unwrap()
}
fn standard(exports: &[&str]) -> LocalAdapter {
    fixture(exports, Quotas::default(), TaskLimits::default(), false)
}
fn record(adapter: &mut LocalAdapter, actions: &[Action]) -> Trace {
    let mut r = Recorder::new(0x5eed, 0, adapter).unwrap();
    for (i, action) in actions.iter().enumerate() {
        r.apply(i as u64, *action, adapter).unwrap();
    }
    r.finish()
}
fn roundtrip(trace: &Trace, adapter: &mut LocalAdapter) {
    let bytes = trace.encode().unwrap();
    assert_eq!(bytes.len(), 94 + trace.events.len() * 53);
    assert_eq!(Trace::decode(&bytes).unwrap(), *trace);
    replay::replay(&Trace::decode(&bytes).unwrap(), adapter).unwrap();
}
fn done_actions() -> Vec<Action> {
    vec![
        Submit {
            request: 0,
            task: 0,
        },
        Submit {
            request: 0,
            task: 0,
        },
        Acknowledge { task: 0 },
        Dispatch { lease: 0 },
        Execute { lease: 0 },
        Complete { lease: 0 },
        Release { task: 0 },
    ]
}

#[test]
fn duplicate_delivery_and_completion_replay_exactly_with_redacted_bounded_bytes() {
    let mut a = standard(&["done"]);
    let trace = record(&mut a, &done_actions());
    assert_eq!(a.admission(0).unwrap().acceptance_sequence, 1);
    assert_eq!(a.status(0).unwrap_err(), "not_found");
    assert_eq!(a.world(0).unwrap().1["counter"], 0);
    let bytes = trace.encode().unwrap();
    for secret in [
        "private_owner",
        "private_world",
        "private_session",
        "private_request",
        "private-schema",
        "counter",
        "fluxr 1",
    ] {
        assert!(!bytes.windows(secret.len()).any(|w| w == secret.as_bytes()));
    }
    roundtrip(&trace, &mut standard(&["done"]));
    println!(
        "done_duplicate_trace events={} bytes={}",
        trace.events.len(),
        bytes.len()
    );
}

#[test]
fn worker_loss_releases_physical_lease_and_rejects_late_duplicate_delivery() {
    let actions = [
        Submit {
            request: 0,
            task: 0,
        },
        Acknowledge { task: 0 },
        Dispatch { lease: 0 },
        Execute { lease: 0 },
        WorkerLost { lease: 0 },
        Complete { lease: 0 },
        Submit {
            request: 0,
            task: 1,
        },
        Dispatch { lease: 1 },
    ];
    let mut a = standard(&["step"]);
    let trace = record(&mut a, &actions);
    assert_eq!(a.status(0).unwrap().lifecycle, "cancelled");
    assert!(!a.status(0).unwrap().execution_pending);
    assert_eq!(
        a.admission(0).unwrap().context,
        a.admission(1).unwrap().context
    );
    assert_eq!(a.world(0).unwrap().1["counter"], 0);
    roundtrip(&trace, &mut standard(&["step"]));
}

#[test]
fn cancelled_late_completion_and_stale_release_preserve_unpublished_effects() {
    let actions = [
        Submit {
            request: 0,
            task: 0,
        },
        Acknowledge { task: 0 },
        Dispatch { lease: 0 },
        Execute { lease: 0 },
        Cancel { task: 0 },
        Release { task: 0 },
        Complete { lease: 0 },
        Complete { lease: 0 },
    ];
    let mut a = standard(&["step"]);
    let trace = record(&mut a, &actions);
    assert!(matches!(
        a.status(0).unwrap().lifecycle.as_str(),
        "cancelled"
    ));
    assert_eq!(a.status(0).unwrap().task.task_generation, 1);
    assert_eq!(a.status(0).unwrap().state.bytes_hex, "0000000000000000");
    assert_eq!(a.world(0).unwrap().1["counter"], 0);
    roundtrip(&trace, &mut standard(&["step"]));
}

#[test]
fn successful_local_effect_decision_and_checked_failure_are_distinct() {
    for (export, lifecycle, memory) in [
        ("step", "runnable", 1),
        ("badcommand", "fault", 0),
        ("missingobject", "fault", 0),
    ] {
        let mut a = standard(&[export]);
        let trace = record(
            &mut a,
            &[
                Submit {
                    request: 0,
                    task: 0,
                },
                Acknowledge { task: 0 },
                Dispatch { lease: 0 },
                Execute { lease: 0 },
                Complete { lease: 0 },
            ],
        );
        assert_eq!(a.status(0).unwrap().lifecycle, lifecycle);
        assert_eq!(a.world(0).unwrap().1["counter"], memory);
        roundtrip(&trace, &mut standard(&[export]));
    }
}

#[test]
fn admission_and_instruction_exhaustion_are_explicit_and_replayable() {
    let q = Quotas {
        tasks: 1,
        ..Quotas::default()
    };
    let mut a = fixture(&["done", "done"], q.clone(), TaskLimits::default(), false);
    let trace = record(
        &mut a,
        &[
            Submit {
                request: 0,
                task: 0,
            },
            Submit {
                request: 1,
                task: 1,
            },
        ],
    );
    assert!(a.admission(1).is_none());
    assert_eq!(a.world(0).unwrap().0.state_revision, 1);
    roundtrip(
        &trace,
        &mut fixture(&["done", "done"], q, TaskLimits::default(), false),
    );
    let limits = TaskLimits {
        max_instructions: 0,
        ..TaskLimits::default()
    };
    let mut a = fixture(&["bounded"], Quotas::default(), limits, false);
    let trace = record(
        &mut a,
        &[
            Submit {
                request: 0,
                task: 0,
            },
            Acknowledge { task: 0 },
            Dispatch { lease: 0 },
        ],
    );
    assert_eq!(a.status(0).unwrap().lifecycle, "fault");
    roundtrip(
        &trace,
        &mut fixture(&["bounded"], Quotas::default(), limits, false),
    );
}

#[test]
fn occupied_slot_rejection_precedes_admission() {
    let mut a = standard(&["done", "done"]);
    let trace = record(
        &mut a,
        &[
            Submit {
                request: 0,
                task: 0,
            },
            Submit {
                request: 1,
                task: 0,
            },
            Submit {
                request: 1,
                task: 1,
            },
        ],
    );
    assert_eq!(a.admission(0).unwrap().acceptance_sequence, 1);
    assert_eq!(a.admission(1).unwrap().acceptance_sequence, 2);
    assert_eq!(a.world(0).unwrap().0.state_revision, 2);
    roundtrip(&trace, &mut standard(&["done", "done"]));
}

#[test]
fn reservations_hold_capacity_until_physical_stop_and_late_receipts_are_discarded() {
    let q = Quotas {
        tickets: 1,
        ..Quotas::default()
    };
    let mut a = fixture(&["bounded"], q.clone(), TaskLimits::default(), false);
    let actions = [
        Submit {
            request: 0,
            task: 0,
        },
        Acknowledge { task: 0 },
        Dispatch { lease: 0 },
        StartTicket {
            task: 0,
            ticket: 0,
            spec: 0,
        },
        StartTicket {
            task: 0,
            ticket: 1,
            spec: 0,
        },
        CancelTicket { ticket: 0 },
        ReleaseTicket { ticket: 0 },
        CompleteTicket { ticket: 0 },
        CompleteTicket { ticket: 0 },
    ];
    let trace = record(&mut a, &actions);
    assert_eq!(
        a.ticket_status(0).unwrap().state,
        TicketState::LateDiscarded
    );
    assert_eq!(a.ticket_status(0).unwrap().reserved_bytes, 262_144 + 64);
    assert_eq!(a.ticket_status(1).unwrap_err(), "missing_ticket_slot");
    roundtrip(
        &trace,
        &mut fixture(&["bounded"], q.clone(), TaskLimits::default(), false),
    );
    let mut b = fixture(&["bounded"], q.clone(), TaskLimits::default(), false);
    let trace = record(
        &mut b,
        &[
            Submit {
                request: 0,
                task: 0,
            },
            Acknowledge { task: 0 },
            Dispatch { lease: 0 },
            StartTicket {
                task: 0,
                ticket: 0,
                spec: 0,
            },
            CancelTicket { ticket: 0 },
            StopTicket { ticket: 0 },
            ReleaseTicket { ticket: 0 },
            StartTicket {
                task: 0,
                ticket: 1,
                spec: 0,
            },
        ],
    );
    assert_eq!(b.ticket_status(1).unwrap().state, TicketState::Pending);
    assert_eq!(b.ticket_status(0).unwrap_err(), "not_found");
    roundtrip(
        &trace,
        &mut fixture(&["bounded"], q, TaskLimits::default(), false),
    );
}

#[test]
fn observations_do_not_expire_tickets_but_explicit_poll_and_expiry_do() {
    let mut a = standard(&["bounded"]);
    let mut r = Recorder::new(7, 0, &a).unwrap();
    for action in [
        Submit {
            request: 0,
            task: 0,
        },
        Acknowledge { task: 0 },
        Dispatch { lease: 0 },
        StartTicket {
            task: 0,
            ticket: 0,
            spec: 0,
        },
    ] {
        r.apply(0, action, &mut a).unwrap();
    }
    r.apply(100, Acknowledge { task: 0 }, &mut a).unwrap();
    assert_eq!(a.ticket_status(0).unwrap().state, TicketState::Pending);
    r.apply(100, PollTicket { ticket: 0 }, &mut a).unwrap();
    assert_eq!(
        a.ticket_status(0).unwrap().state,
        TicketState::CompletionUnknown
    );
    r.apply(101, CompleteTicket { ticket: 0 }, &mut a).unwrap();
    assert_eq!(
        a.ticket_status(0).unwrap().state,
        TicketState::LateDiscarded
    );
    roundtrip(&r.finish(), &mut standard(&["bounded"]));
}

#[test]
fn interrupted_checkpoint_restores_new_generation_and_preserves_charge_floors() {
    let mut a = fixture(&[], Quotas::default(), TaskLimits::default(), true);
    let mut r = Recorder::new(7, 0, &a).unwrap();
    for action in [
        CheckpointSave { image: 0 },
        CheckpointBegin,
        CheckpointSave { image: 1 },
        CheckpointExecute,
        CheckpointRestore { image: 1 },
        CheckpointPublish,
    ] {
        r.apply(0, action, &mut a).unwrap();
    }
    let t = a.checkpoint_task().unwrap();
    assert_eq!(t.lifecycle(), Lifecycle::Runnable);
    assert_eq!(t.pin().task_generation, 1);
    assert_eq!(t.state().cells, vec![0]);
    assert_eq!(t.charged_instructions(), t.limits().step.instructions);
    for action in [CheckpointBegin, CheckpointExecute, CheckpointPublish] {
        r.apply(0, action, &mut a).unwrap();
    }
    assert_eq!(a.checkpoint_task().unwrap().state().cells, vec![100]);
    r.apply(0, CheckpointRestore { image: 0 }, &mut a).unwrap();
    let t = a.checkpoint_task().unwrap();
    assert_eq!(t.pin().task_generation, 2);
    assert_eq!(t.pin().step_sequence, 1);
    assert_eq!(t.charged_instructions(), 2 * t.limits().step.instructions);
    roundtrip(
        &r.finish(),
        &mut fixture(&[], Quotas::default(), TaskLimits::default(), true),
    );
}

#[test]
fn first_divergence_is_identified_and_later_actions_are_unexecuted() {
    let mut trace = record(&mut standard(&["done"]), &done_actions());
    trace.events[2].outcome[0] ^= 1;
    trace.events[4].outcome[0] ^= 1;
    let trace = Trace::decode(&trace.encode().unwrap()).unwrap();
    let mut a = standard(&["done"]);
    assert!(matches!(
        replay::replay(&trace, &mut a),
        Err(Error::Divergence { index: 2, .. })
    ));
    assert_eq!(a.status(0).unwrap().lifecycle, "queued");
    assert!(!a.status(0).unwrap().execution_pending);
}

#[test]
fn same_status_alternative_action_diverges_at_its_first_input() {
    let mut trace = record(&mut standard(&["done"]), &done_actions());
    trace.events[2].action = Submit {
        request: 0,
        task: 0,
    };
    let trace = Trace::decode(&trace.encode().unwrap()).unwrap();
    let mut a = standard(&["done"]);
    assert!(matches!(
        replay::replay(&trace, &mut a),
        Err(Error::Divergence { index: 2, .. })
    ));
    assert_eq!(a.status(0).unwrap().lifecycle, "queued");
}

#[test]
fn initial_identity_binds_seed_clock_limits_and_quotas_before_execution() {
    let original = record(&mut standard(&["done"]), &done_actions());
    let mut changed = original.clone();
    changed.seed += 1;
    assert_eq!(
        replay::replay(&changed, &mut standard(&["done"])),
        Err(Error::InitialIdentity)
    );
    changed = original.clone();
    changed.start = 1;
    for e in &mut changed.events {
        e.clock += 1;
    }
    assert_eq!(
        replay::replay(&changed, &mut standard(&["done"])),
        Err(Error::InitialIdentity)
    );
    for (q, limits) in [
        (
            Quotas {
                terminal_ttl: 1,
                ..Quotas::default()
            },
            TaskLimits::default(),
        ),
        (
            Quotas::default(),
            TaskLimits {
                max_steps: 1,
                ..TaskLimits::default()
            },
        ),
    ] {
        let mut a = fixture(&["done"], q, limits, false);
        assert_eq!(
            replay::replay(&original, &mut a),
            Err(Error::InitialIdentity)
        );
        assert!(a.admission(0).is_none());
    }
    assert_eq!(
        replay::replay(&original, &mut standard(&["bounded"])),
        Err(Error::InitialIdentity)
    );
}

#[test]
fn recorder_rejects_swapped_adapters_skipped_steps_and_invalid_slots_before_mutation() {
    let mut a = standard(&["done"]);
    let mut other = standard(&["done"]);
    let mut r = Recorder::new(7, 0, &a).unwrap();
    assert_eq!(
        r.apply(
            0,
            Submit {
                request: 0,
                task: 0
            },
            &mut other
        ),
        Err(Error::Invalid("recording adapter changed"))
    );
    assert!(other.admission(0).is_none());
    assert_eq!(
        r.apply(
            0,
            Submit {
                request: 0,
                task: 64
            },
            &mut a
        ),
        Err(Error::Invalid("slot bound"))
    );
    assert_eq!(a.world(0).unwrap().0.state_revision, 0);
    a.apply(
        0,
        Submit {
            request: 0,
            task: 0,
        },
    )
    .unwrap();
    assert_eq!(
        r.apply(0, Acknowledge { task: 0 }, &mut a),
        Err(Error::Invalid("recording adapter changed"))
    );
    assert_eq!(a.status(0).unwrap().lifecycle, "queued");
}

fn reseal(bytes: &mut [u8]) {
    let end = bytes.len() - 32;
    let seal = Sha256::digest(&bytes[..end]);
    bytes[end..].copy_from_slice(&seal);
}
#[test]
fn codec_rejects_every_truncation_damage_incompatible_versions_and_malformed_fields() {
    let trace = record(&mut standard(&["done"]), &done_actions());
    let bytes = trace.encode().unwrap();
    for end in 0..bytes.len() {
        assert!(Trace::decode(&bytes[..end]).is_err(), "truncated at {end}");
    }
    for index in 0..bytes.len() {
        let mut damaged = bytes.clone();
        damaged[index] ^= 1;
        assert!(Trace::decode(&damaged).is_err(), "damaged at {index}");
    }
    for (offset, replacements) in [
        (8, vec![2]),
        (10, u32::MAX.to_le_bytes().to_vec()),
        (62 + 8, vec![255]),
        (62 + 9, 64u16.to_le_bytes().to_vec()),
        (62 + 13, vec![1]),
    ] {
        let mut invalid = bytes.clone();
        invalid[offset..offset + replacements.len()].copy_from_slice(&replacements);
        reseal(&mut invalid);
        assert!(Trace::decode(&invalid).is_err());
    }
    let mut extra = bytes.clone();
    extra.push(0);
    assert!(Trace::decode(&extra).is_err());
    let mut regressed = trace.clone();
    regressed.events[2].clock = 0;
    assert_eq!(regressed.encode(), Err(Error::Invalid("clock regressed")));
    let oversized = vec![0; MAX_TRACE_BYTES + 1];
    assert_eq!(Trace::decode(&oversized), Err(Error::Invalid("trace size")));
}

#[test]
fn exact_maximum_trace_roundtrips_and_an_extra_event_is_rejected() {
    let entry = Entry {
        clock: 0,
        action: Expire,
        outcome: [0; 32],
    };
    let mut trace = Trace {
        seed: u64::MAX,
        start: 0,
        initial: [0; 32],
        events: vec![entry.clone(); MAX_EVENTS],
    };
    let bytes = trace.encode().unwrap();
    assert_eq!(bytes.len(), MAX_TRACE_BYTES);
    assert_eq!(Trace::decode(&bytes).unwrap(), trace);
    trace.events.push(entry);
    assert_eq!(trace.encode(), Err(Error::Invalid("event bound")));
}

#[test]
fn oversized_initial_fixture_is_rejected_by_bounded_serialization() {
    let result = LocalAdapter::new(
        Arc::new(Runtime::new()),
        "x".repeat(MAX_FIXTURE_BYTES + 1),
        Quotas::default(),
        TaskLimits::default(),
        vec![],
        vec![],
        vec![],
        None,
    );
    assert!(matches!(result, Err(Error::Invalid("fixture byte bound"))));
}

#[test]
fn recorded_schedule_crosses_a_genuine_local_process_boundary() {
    use std::{
        io::Write,
        process::{Command, Stdio},
        time::{Duration, Instant},
    };
    let trace = record(&mut standard(&["done"]), &done_actions());
    let bytes = trace.encode().unwrap();
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "subprocess_playback_child",
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(&bytes).unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if child.try_wait().unwrap().is_some() {
            break;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("bounded replay child timed out");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("process_replay_ok"));
}
#[test]
#[ignore = "invoked only by the bounded parent process test with a trace on stdin"]
fn subprocess_playback_child() {
    use std::io::Read;
    let mut bytes = vec![];
    std::io::stdin()
        .take((MAX_TRACE_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .unwrap();
    let trace = Trace::decode(&bytes).unwrap();
    let mut a = standard(&["done"]);
    replay::replay(&trace, &mut a).unwrap();
    assert_eq!(a.status(0).unwrap_err(), "not_found");
    assert_eq!(a.world(0).unwrap().1["counter"], 0);
    println!(
        "process_replay_ok events={} bytes={}",
        trace.events.len(),
        bytes.len()
    );
}
