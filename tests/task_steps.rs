//! Explicit state/effect/revision oracles. No image tests or timing thresholds.
use fluxr::runtime::{ModulePin, Runtime};
use fluxr::structured::{Invocation, Limits, Value, Workspace};
use fluxr::tasks::{step::*, *};
use std::{collections::BTreeMap, sync::Arc};

const SOURCE: &str = include_str!("../examples/tasks/bounded_counter.fluxr");
fn schema() -> StateSchema {
    StateSchema {
        id: "counter@v1".into(),
        tag: 17,
        cells: 1,
    }
}
fn state(n: i64) -> State {
    State {
        schema_id: schema().id,
        cells: vec![n],
    }
}
fn context(pin: ModulePin, id: &str) -> Context {
    Context {
        world: WorldPin {
            session_id: "session".into(),
            world_id: "world".into(),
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
        },
        task: TaskPin {
            task_id: id.into(),
            task_generation: 0,
            step_sequence: 0,
        },
    }
}
fn fixture(export: &str, limits: TaskLimits) -> (Runtime, Task, Context) {
    let runtime = Runtime::new();
    let pin = ModulePin::from(&runtime.install("task", None, SOURCE).unwrap());
    let c = context(pin.clone(), "one");
    let task = Task::new(
        runtime.capture_pinned(&pin).unwrap(),
        export.into(),
        c.clone(),
        schema(),
        state(0),
        limits,
    )
    .unwrap();
    (runtime, task, c)
}
fn advance(c: &mut Context, task: &Task) {
    c.task = task.pin().clone();
    c.world.state_revision += 1;
}
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Effects {
    counters: BTreeMap<String, i32>,
    events: Vec<String>,
}
impl Effects {
    fn stage(&self, commands: &[Command]) -> Result<Self> {
        let mut next = self.clone();
        for (index, c) in commands.iter().enumerate() {
            assert_eq!(c.command_index, index as u64);
            match c.op {
                CommandOp::MemoryAdd => {
                    let value = next
                        .counters
                        .get_mut(&c.logical_id)
                        .ok_or(Failure::Invalid("missing object"))?;
                    *value = value
                        .checked_add(c.value)
                        .ok_or(Failure::Limit("counter overflow"))?;
                }
                CommandOp::EventEmit => {
                    if next.events.len() >= 4 {
                        return Err(Failure::Limit("pending events"));
                    }
                    next.events.push(c.logical_id.clone());
                }
            }
        }
        Ok(next)
    }
}
fn run(
    task: &mut Task,
    c: &mut Context,
    input: Input,
    effects: &mut Effects,
) -> StepReceipt<Effects> {
    let proposal = task
        .begin(c.clone(), input, task.limits().step)
        .unwrap()
        .execute();
    let commit = task
        .prepare_commit(proposal, c, |commands| effects.stage(commands))
        .unwrap();
    let receipt = task.publish(commit, c).unwrap();
    if let Some(next) = &receipt.effects {
        *effects = next.clone();
    }
    advance(c, task);
    receipt
}

#[test]
fn recurrence_pauses_interleaves_and_retains_exact_saved_state_and_revision() {
    let (runtime, mut task, mut c) = fixture("step", TaskLimits::default());
    let mut second_c = context(task.code_pin(), "two");
    let mut second = Task::new(
        runtime.capture_pinned(&task.code_pin()).unwrap(),
        "step".into(),
        second_c.clone(),
        schema(),
        state(0),
        TaskLimits::default(),
    )
    .unwrap();
    let mut effects = Effects {
        counters: BTreeMap::from([("counter".into(), 0)]),
        events: vec![],
    };
    let pin = task.code_pin();
    let mut reference = 0;
    for i in 0..2000 {
        let delta = i % 7 - 3;
        let saved = task.state().bytes();
        // Nothing runs between invocations. Another task remains runnable.
        run(
            &mut second,
            &mut second_c,
            Input::Ready(vec![1]),
            &mut effects,
        );
        assert_eq!(task.state().bytes(), saved);
        let r = run(&mut task, &mut c, Input::Ready(vec![delta]), &mut effects);
        reference += delta;
        assert_eq!(task.state(), &state(reference));
        assert_eq!(r.executed, pin);
        assert_eq!(r.input.task.step_sequence, i as u64);
        assert_eq!(r.interface_sha256, task.interface_sha256());
        assert_eq!(r.attempt.export, "step");
        assert_eq!(r.attempt.arguments_sha256.len(), 64);
        assert_eq!(
            r.attempt.limits.instructions,
            task.limits().step.instructions
        );
    }
    assert_eq!(task.pin().step_sequence, 2000);
    assert_eq!(second.state(), &state(2000));
    assert_eq!(effects.counters["counter"], 4000);
}

#[test]
fn fuel_is_original_terminal_error_and_never_resumes_or_repeats_commands() {
    let (runtime, mut task, mut c) = fixture("fuelafter", TaskLimits::default());
    let mut effects = Effects {
        counters: BTreeMap::from([("counter".into(), 0)]),
        events: vec![],
    };
    run(&mut task, &mut c, Input::Ready(vec![5]), &mut effects);
    assert_eq!(task.state(), &state(5));
    assert_eq!(effects.counters["counter"], 1);
    let quantum = Limits {
        instructions: 100,
        ..Limits::default()
    };
    let snapshot = runtime.snapshot("task").unwrap();
    let args = [
        schema().value(&state(5)).unwrap(),
        Value::List(Arc::new(vec![Value::I64(0)])),
    ];
    let oracle = snapshot
        .module()
        .run_portable_with(
            Invocation {
                export: "fuelafter",
                inputs: &[],
                arguments: &args,
                limits: quantum,
            },
            &mut Workspace::default(),
        )
        .unwrap_err();
    let proposal = task
        .begin(c.clone(), Input::Ready(vec![0]), quantum)
        .unwrap()
        .execute();
    let commit = task
        .prepare_commit(proposal, &c, |_| -> Result<()> {
            panic!("a trap cannot stage commands")
        })
        .unwrap();
    let r = task.publish(commit, &c).unwrap();
    let Some(Failure::Checked(error)) = r.failure else {
        panic!("original checked error required")
    };
    assert_eq!(*error, oracle);
    assert_eq!(error.diagnostic(), oracle.diagnostic());
    assert_eq!(error.to_string(), "module instruction budget exhausted");
    assert_eq!(task.lifecycle(), Lifecycle::Fault);
    assert_eq!(task.state(), &state(5));
    assert_eq!(task.pin().step_sequence, 1);
    assert_eq!(task.charged_instructions(), 50_100);
    assert_eq!(effects.counters["counter"], 1);
    advance(&mut c, &task);
    assert!(matches!(
        task.begin(c, Input::Ready(vec![]), Limits::default()),
        Err(Failure::NotRunnable)
    ));
}

#[test]
fn schema_malformed_commands_and_preconditions_reject_whole_step() {
    for (export, expected) in [
        ("wrongschema", Failure::Invalid("incompatible_schema")),
        ("badcommand", Failure::Invalid("command opcode")),
        ("malformed", Failure::Invalid("step outcome")),
        ("step", Failure::Invalid("missing object")),
    ] {
        let (_, mut task, mut c) = fixture(export, TaskLimits::default());
        let mut effects = Effects::default();
        let r = run(&mut task, &mut c, Input::Ready(vec![5]), &mut effects);
        assert_eq!(r.failure, Some(expected));
        assert_eq!(effects, Effects::default());
        assert_eq!(task.state(), &state(0));
        assert_eq!(task.pin().step_sequence, 0);
        assert_eq!(task.lifecycle(), Lifecycle::Fault);
    }
    let (runtime, task, c) = fixture("step", TaskLimits::default());
    assert!(matches!(
        Task::new(
            runtime.capture_pinned(&task.code_pin()).unwrap(),
            "step".into(),
            c,
            schema(),
            State {
                schema_id: "other@v1".into(),
                cells: vec![0]
            },
            TaskLimits::default()
        ),
        Err(Failure::Invalid("incompatible_schema"))
    ));
    for value in [
        Value::Unit,
        Value::Variant(99, Some(Arc::new(Value::Unit))),
        Value::Variant(0, None),
    ] {
        assert!(decode(&value, &schema(), MAX_BYTES).is_err());
    }
    let (_, mut task, mut c) = fixture("missingobject", TaskLimits::default());
    let mut effects = Effects {
        counters: BTreeMap::from([("counter".into(), 5)]),
        events: vec![],
    };
    let r = run(&mut task, &mut c, Input::Ready(vec![]), &mut effects);
    assert_eq!(r.failure, Some(Failure::Invalid("missing object")));
    assert_eq!(effects.counters["counter"], 5); // first staged command was discarded
    assert_eq!(task.state(), &state(0));
}

#[test]
fn host_effects_and_runtime_budget_bypasses_are_rejected_at_admission() {
    use fluxr::runtime::{RuntimeConfig, Type};
    use std::sync::atomic::{AtomicU64, Ordering};
    let runtime = Runtime::new();
    let count = Arc::new(AtomicU64::new(0));
    let calls = count.clone();
    runtime
        .register_host("bump", vec![], Type::U64, move |_| {
            Ok(Value::U64(calls.fetch_add(1, Ordering::SeqCst)))
        })
        .unwrap();
    let pin = ModulePin::from(
        &runtime
            .install(
                "task",
                None,
                "fluxr 1\npub step 0 uint ret host bump uint 0",
            )
            .unwrap(),
    );
    assert!(matches!(
        Task::new(
            runtime.capture_pinned(&pin).unwrap(),
            "step".into(),
            context(pin, "one"),
            schema(),
            state(0),
            TaskLimits::default()
        ),
        Err(Failure::Invalid(
            "tasks require checked code with returned command intents"
        ))
    ));
    assert_eq!(count.load(Ordering::SeqCst), 0);

    let runtime = Runtime::with_config(RuntimeConfig {
        max_instructions: 100,
        ..RuntimeConfig::default()
    })
    .unwrap();
    let pin = ModulePin::from(&runtime.install("task", None, SOURCE).unwrap());
    assert!(matches!(
        Task::new(
            runtime.capture_pinned(&pin).unwrap(),
            "step".into(),
            context(pin, "one"),
            schema(),
            state(0),
            TaskLimits::default()
        ),
        Err(Failure::Invalid("step exceeds retained runtime ceilings"))
    ));
}

#[test]
fn code_identity_rosters_obey_shared_contract_bounds_at_admission() {
    let (runtime, task, c) = fixture("step", TaskLimits::default());
    let captured = runtime.capture_pinned(&task.code_pin()).unwrap();
    let mut oversized = c.clone();
    oversized.world.code_revision.modules = (0..256)
        .map(|i| ModulePin {
            name: format!("m{i:03}"),
            ..task.code_pin()
        })
        .chain([task.code_pin()])
        .collect();
    assert!(matches!(
        Task::new(
            captured.clone(),
            "step".into(),
            oversized,
            schema(),
            state(0),
            TaskLimits::default()
        ),
        Err(Failure::Invalid("task context"))
    ));
    for mut other in [
        ModulePin {
            name: "bad name".into(),
            ..task.code_pin()
        },
        ModulePin {
            source_sha256: "wrong".into(),
            ..task.code_pin()
        },
        ModulePin {
            native_digest: Some("wrong".into()),
            ..task.code_pin()
        },
    ] {
        if other.name == "task" {
            other.name = "other".into();
        }
        let mut wrong = c.clone();
        wrong.world.code_revision.modules.insert(0, other);
        assert!(matches!(
            Task::new(
                captured.clone(),
                "step".into(),
                wrong,
                schema(),
                state(0),
                TaskLimits::default()
            ),
            Err(Failure::Invalid("task context"))
        ));
    }
}

#[test]
fn event_and_timer_wakes_are_bound_to_task_generation_sequence_and_consumed_once() {
    let (_, mut task, mut c) = fixture("wait", TaskLimits::default());
    let mut effects = Effects::default();
    run(&mut task, &mut c, Input::Ready(vec![]), &mut effects);
    assert_eq!(task.lifecycle(), Lifecycle::Waiting);
    let ticket = task.wake().unwrap().clone();
    let mut wrong = ticket.clone();
    wrong.task.task_id = "other".into();
    assert!(matches!(
        task.begin(
            c.clone(),
            Input::Event {
                ticket: wrong,
                payload: vec![]
            },
            task.limits().step
        ),
        Err(Failure::Stale)
    ));
    assert!(matches!(
        task.begin(c.clone(), Input::Tick { tick: 9 }, task.limits().step),
        Err(Failure::Stale)
    ));
    run(
        &mut task,
        &mut c,
        Input::Event {
            ticket: ticket.clone(),
            payload: vec![7],
        },
        &mut effects,
    );
    assert_eq!(task.state(), &state(2));
    assert!(task.wake().is_none());
    assert!(matches!(
        task.begin(
            c,
            Input::Event {
                ticket,
                payload: vec![]
            },
            task.limits().step
        ),
        Err(Failure::Stale)
    ));

    let (_, mut task, mut c) = fixture("wait", TaskLimits::default());
    run(&mut task, &mut c, Input::Ready(vec![]), &mut effects);
    c.world.tick = 10;
    run(&mut task, &mut c, Input::Tick { tick: 10 }, &mut effects);
    assert_eq!(task.state(), &state(2));

    let (_, mut task, mut c) = fixture("waitagain", TaskLimits::default());
    run(&mut task, &mut c, Input::Ready(vec![]), &mut effects);
    let old = task.wake().unwrap().clone();
    run(
        &mut task,
        &mut c,
        Input::Event {
            ticket: old.clone(),
            payload: vec![],
        },
        &mut effects,
    );
    assert_ne!(task.wake(), Some(&old));
    assert!(matches!(
        task.begin(
            c,
            Input::Event {
                ticket: old,
                payload: vec![]
            },
            task.limits().step
        ),
        Err(Failure::Stale)
    ));
}

#[test]
fn cancellation_and_full_context_recheck_close_both_publication_races() {
    let (_, mut task, c) = fixture("done", TaskLimits::default());
    let proposal = task
        .begin(c.clone(), Input::Ready(vec![]), task.limits().step)
        .unwrap()
        .execute();
    let commit = task.prepare_commit(proposal, &c, |_| Ok(())).unwrap();
    assert!(task.cancel().unwrap());
    assert!(matches!(task.publish(commit, &c), Err(Failure::Stale)));
    assert_eq!(task.lifecycle(), Lifecycle::Cancelled);
    assert_eq!(task.pin().task_generation, 1);
    assert_eq!(task.state(), &state(0));

    let (_, mut task, c) = fixture("done", TaskLimits::default());
    let proposal = task
        .begin(c.clone(), Input::Ready(vec![]), task.limits().step)
        .unwrap()
        .execute();
    assert!(task.cancel().unwrap());
    assert!(matches!(
        task.prepare_commit(proposal, &c, |_| Ok(())),
        Err(Failure::Stale)
    ));

    let (_, mut task, mut c) = fixture("done", TaskLimits::default());
    run(
        &mut task,
        &mut c,
        Input::Ready(vec![]),
        &mut Effects::default(),
    );
    assert_eq!(task.lifecycle(), Lifecycle::Done);
    assert_eq!(task.terminal_result(), Some(&state(0)));
    assert!(!task.cancel().unwrap());

    for field in 0..4 {
        let (_, mut task, c) = fixture("done", TaskLimits::default());
        let proposal = task
            .begin(c.clone(), Input::Ready(vec![]), task.limits().step)
            .unwrap()
            .execute();
        let commit = task.prepare_commit(proposal, &c, |_| Ok(())).unwrap();
        let mut changed = c.clone();
        match field {
            0 => changed.world.state_revision += 1,
            1 => changed.world.resource_generation += 1,
            2 => changed.world.code_revision.program_snapshot = "c".repeat(64),
            _ => changed.task.step_sequence += 1,
        }
        assert!(matches!(
            task.publish(commit, &changed),
            Err(Failure::Stale)
        ));
        assert_eq!(task.state(), &state(0));
        task.cancel().unwrap();
    }
}

#[test]
fn aggregate_limits_and_state_input_bounds_have_explicit_outcomes() {
    for (limits, expected) in [
        (
            TaskLimits {
                max_steps: 1,
                ..TaskLimits::default()
            },
            Failure::Limit("committed steps"),
        ),
        (
            TaskLimits {
                max_instructions: 50_000,
                ..TaskLimits::default()
            },
            Failure::Limit("lifetime instructions"),
        ),
    ] {
        let (_, mut task, mut c) = fixture("waitagain", limits);
        run(
            &mut task,
            &mut c,
            Input::Ready(vec![]),
            &mut Effects::default(),
        );
        let ticket = task.wake().unwrap().clone();
        assert!(
            matches!(task.begin(c, Input::Event { ticket, payload: vec![] }, limits.step), Err(ref e) if *e == expected)
        );
        assert_eq!(task.failure(), Some(&expected));
        assert_eq!(task.lifecycle(), Lifecycle::Fault);
        assert_eq!(task.pin().step_sequence, 1);
        assert_eq!(task.state(), &state(0));
    }
    let (_, mut task, mut c) = fixture(
        "step",
        TaskLimits {
            max_output_bytes: 0,
            ..TaskLimits::default()
        },
    );
    let mut effects = Effects {
        counters: BTreeMap::from([("counter".into(), 0)]),
        events: vec![],
    };
    let r = run(&mut task, &mut c, Input::Ready(vec![1]), &mut effects);
    assert_eq!(r.failure, Some(Failure::Limit("output bytes")));
    assert_eq!(effects.counters["counter"], 0);
    assert_eq!(task.state(), &state(0));
    let (_, mut task, c) = fixture(
        "step",
        TaskLimits {
            max_input_bytes: 0,
            ..TaskLimits::default()
        },
    );
    assert!(matches!(
        task.begin(c, Input::Ready(vec![1]), task.limits().step),
        Err(Failure::Limit("input bytes"))
    ));
    assert_eq!(task.lifecycle(), Lifecycle::Runnable);
    let (runtime, task, c) = fixture("step", TaskLimits::default());
    assert!(matches!(
        Task::new(
            runtime.capture_pinned(&task.code_pin()).unwrap(),
            "step".into(),
            c,
            schema(),
            state(0),
            TaskLimits {
                max_state_bytes: 0,
                ..TaskLimits::default()
            }
        ),
        Err(Failure::Limit("state bytes"))
    ));
}

#[test]
fn replacement_keeps_old_tasks_pinned_and_new_tasks_use_new_behavior() {
    let (runtime, mut old, mut c) = fixture("step", TaskLimits::default());
    let pin = old.code_pin();
    let new_source = SOURCE.replace("at eventdata 0u", "add at eventdata 0u 10");
    let new_pin = ModulePin::from(
        &runtime
            .install("task", Some(pin.revision), &new_source)
            .unwrap(),
    );
    assert_ne!(pin, new_pin);
    let mut new_c = context(new_pin.clone(), "new");
    let mut new_task = Task::new(
        runtime.capture_pinned(&new_pin).unwrap(),
        "step".into(),
        new_c.clone(),
        schema(),
        state(0),
        TaskLimits::default(),
    )
    .unwrap();
    let mut effects = Effects {
        counters: BTreeMap::from([("counter".into(), 0)]),
        events: vec![],
    };
    for _ in 0..3 {
        assert_eq!(
            run(&mut old, &mut c, Input::Ready(vec![1]), &mut effects).executed,
            pin
        );
        assert_eq!(
            run(
                &mut new_task,
                &mut new_c,
                Input::Ready(vec![1]),
                &mut effects
            )
            .executed,
            new_pin
        );
    }
    assert_eq!(old.state(), &state(3));
    assert_eq!(new_task.state(), &state(33));
}

#[test]
fn checked_bounded_loop_matches_portable_and_prepared_results() {
    let (runtime, mut task, mut c) = fixture("bounded", TaskLimits::default());
    let snapshot = runtime.snapshot("task").unwrap();
    let args = [
        schema().value(&state(0)).unwrap(),
        Value::List(Arc::new(vec![])),
    ];
    let portable = snapshot
        .module()
        .run_portable_with(
            Invocation {
                export: "bounded",
                inputs: &[],
                arguments: &args,
                limits: Limits::default(),
            },
            &mut Workspace::default(),
        )
        .unwrap();
    let prepared = snapshot
        .prepare_export("bounded")
        .unwrap()
        .call(&[], &args, Limits::default())
        .unwrap();
    assert_eq!(portable, prepared.value);
    let r = run(
        &mut task,
        &mut c,
        Input::Ready(vec![]),
        &mut Effects::default(),
    );
    assert_eq!(
        r.returned,
        Some(decode(&portable, &schema(), MAX_BYTES).unwrap())
    );
    assert_eq!(task.state(), &state(100));
}

#[test]
fn invalid_wake_deadlines_identifiers_and_command_bounds_fail_before_staging() {
    let (_, mut task, mut c) = fixture("wait", TaskLimits::default());
    c.world.tick = 10;
    let proposal = task
        .begin(c.clone(), Input::Ready(vec![]), task.limits().step)
        .unwrap()
        .execute();
    let commit = task
        .prepare_commit(proposal, &c, |_| -> Result<()> {
            panic!("invalid wake cannot stage")
        })
        .unwrap();
    let r = task.publish(commit, &c).unwrap();
    assert_eq!(
        r.failure,
        Some(Failure::Invalid(
            "wake deadline must be a future simulation tick"
        ))
    );
    assert_eq!(task.state(), &state(0));

    let rec = |v: Vec<Value>| Value::Record(v.into());
    let list = |v: Vec<Value>| Value::List(Arc::new(v));
    let command = rec(vec![
        Value::U64(0),
        list(vec![Value::U64(b'x' as u64)]),
        Value::I64(1),
    ]);
    let value = Value::Variant(
        0,
        Some(Arc::new(rec(vec![
            schema().value(&state(0)).unwrap(),
            list(vec![command.clone(); 257]),
        ]))),
    );
    assert_eq!(
        decode(&value, &schema(), MAX_BYTES),
        Err(Failure::Limit("command count"))
    );
    let unknown = Value::Variant(
        99,
        Some(Arc::new(rec(vec![
            schema().value(&state(0)).unwrap(),
            list(vec![]),
        ]))),
    );
    assert_eq!(
        decode(&unknown, &schema(), MAX_BYTES),
        Err(Failure::Invalid("step outcome"))
    );
    let invalid_id = rec(vec![
        Value::U64(0),
        list(vec![Value::U64(0)]),
        Value::I64(1),
    ]);
    let value = Value::Variant(
        0,
        Some(Arc::new(rec(vec![
            schema().value(&state(0)).unwrap(),
            list(vec![invalid_id]),
        ]))),
    );
    assert_eq!(
        decode(&value, &schema(), MAX_BYTES),
        Err(Failure::Invalid("identifier"))
    );
    let value = Value::Variant(
        0,
        Some(Arc::new(rec(vec![
            schema().value(&state(0)).unwrap(),
            list(vec![command]),
        ]))),
    );
    assert_eq!(
        decode(&value, &schema(), 0),
        Err(Failure::Limit("state bytes"))
    );
}
