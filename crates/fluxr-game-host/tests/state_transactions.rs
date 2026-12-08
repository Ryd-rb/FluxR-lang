use fluxr::{
    structured::{Limits, Value},
    tasks::{
        self,
        step::{State, StateSchema},
    },
};
use fluxr_game_host::{
    Host,
    checkpoint::{Data, RollbackMode},
    migration::{Cancellation, Migration, Progress},
    publication::{Bounds, Coordinator, TaskMigration},
    state_schema::{Field, Schema, Shape},
};
use std::{
    collections::BTreeMap,
    fs,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

const OLD: &str = include_str!("../examples/state-migration/old.fluxr");
const NEW: &str = include_str!("../examples/state-migration/new.fluxr");
const GM: &str = include_str!("../examples/state-migration/game-migration.fluxr");
const TM: &str = include_str!("../examples/state-migration/task-migration.fluxr");
static NEXT: AtomicU64 = AtomicU64::new(0);
fn fixture(source: &str, id: &str) -> PathBuf {
    let root =
        PathBuf::from(std::env::var_os("FLUXR_GAME_TEST_ROOT").expect("external fixture root"))
            .join(format!(
                "checkpoint-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
    assert!(root.is_absolute() && !root.starts_with(env!("CARGO_MANIFEST_DIR")));
    fs::create_dir_all(root.join("assets")).unwrap();
    fs::write(root.join("game.fluxr"), source).unwrap();
    fs::write(
        root.join("assets/catalog.json"),
        include_bytes!("../examples/minimal/assets/catalog.json"),
    )
    .unwrap();
    let mut m: serde_json::Value =
        serde_json::from_str(include_str!("../examples/minimal/game.json")).unwrap();
    m["state_schema_id"] = id.into();
    m["required_capabilities"] = serde_json::json!(["render.primitives", "game_random_next"]);
    fs::write(root.join("game.json"), serde_json::to_vec(&m).unwrap()).unwrap();
    root.join("game.json")
}
fn record(id: &str, fields: Vec<(&str, Shape)>) -> Schema {
    Schema {
        id: id.into(),
        shape: Shape::Record(
            fields
                .into_iter()
                .map(|(name, shape)| Field {
                    name: name.into(),
                    shape,
                })
                .collect(),
        ),
    }
}
fn old_schema() -> Schema {
    record(
        "counter@v1",
        vec![("progress", Shape::I64), ("roll", Shape::U64)],
    )
}
fn new_schema() -> Schema {
    record(
        "counter@v2",
        vec![
            ("score", Shape::I64),
            ("roll", Shape::U64),
            ("bonus", Shape::I64),
        ],
    )
}
fn task_old() -> Schema {
    record("counter@v1", vec![("progress", Shape::I64)])
}
fn task_new() -> Schema {
    record(
        "counter@v2",
        vec![("score", Shape::I64), ("bonus", Shape::I64)],
    )
}
fn setup() -> (Host, Coordinator, String) {
    let mut host = Host::new();
    let game = host.load(&fixture(OLD, "counter@v1")).unwrap();
    let mut c = Coordinator::new(game, Bounds::default()).unwrap();
    let id = c
        .admit_task(
            "step".into(),
            StateSchema {
                id: "counter@v1".into(),
                tag: 17,
                cells: 1,
            },
            State {
                schema_id: "counter@v1".into(),
                cells: vec![0],
            },
            Default::default(),
        )
        .unwrap();
    c.configure_checkpoints(old_schema(), BTreeMap::from([(id.clone(), task_old())]))
        .unwrap();
    (host, c, id)
}
fn tick(c: &mut Coordinator) -> String {
    c.simulate(Default::default(), |s| {
        let r = s.step(
            &[Default::default()],
            &mut fluxr_game_host::simulation::Effects::headless(),
        );
        assert!(r.fault.is_none(), "{:?}", r.fault);
        assert_eq!(r.completed_ticks, 1);
        s.semantic_hash()
    })
    .unwrap()
}
fn step(c: &mut Coordinator, id: &str, n: i64) {
    let p = c
        .begin_task(id, tasks::Input::Ready(vec![n]), Default::default())
        .unwrap()
        .execute();
    let commit = c.prepare_task(id, p).unwrap();
    c.publish_task(id, commit).unwrap();
}
fn plan(
    c: &mut Coordinator,
    id: &str,
    gm: &str,
    limits: Limits,
) -> fluxr_game_host::publication::Transition {
    let capture = c.transition_capture().unwrap();
    let id = id.to_string();
    let gm = gm.to_string();
    std::thread::spawn(move || {
        capture
            .prepare(
                NEW,
                Migration::prepare(&gm, "migrate", old_schema(), new_schema(), limits).unwrap(),
                BTreeMap::from([(
                    id,
                    TaskMigration {
                        migration: Migration::prepare(
                            TM,
                            "migrate",
                            task_old(),
                            task_new(),
                            Default::default(),
                        )
                        .unwrap(),
                        schema: StateSchema {
                            id: "counter@v2".into(),
                            tag: 18,
                            cells: 2,
                        },
                    },
                )]),
            )
            .unwrap()
    })
    .join()
    .unwrap()
}
#[test]
fn boundary_capture_preserves_newer_game_task_rng_and_event_progress() {
    let (_host, mut c, id) = setup();
    tick(&mut c);
    step(&mut c, &id, 4);
    let t = plan(&mut c, &id, GM, Default::default());
    // Both game and task advance AFTER off-thread preparation.
    c.simulate(Default::default(), |s| {
        let input = fluxr_game_host::input::InputSnapshot {
            events: vec![
                fluxr_game_host::input::BoundaryEvent {
                    sequence: 1,
                    kind: "first".into(),
                    value: 7,
                },
                fluxr_game_host::input::BoundaryEvent {
                    sequence: 2,
                    kind: "second".into(),
                    value: 8,
                },
            ],
            ..Default::default()
        };
        let r = s.step(
            &[input],
            &mut fluxr_game_host::simulation::Effects::headless(),
        );
        assert!(r.fault.is_none(), "{:?}", r.fault);
    })
    .unwrap();
    step(&mut c, &id, 6);
    let obsolete = c
        .begin_task(&id, tasks::Input::Ready(vec![99]), Default::default())
        .unwrap()
        .execute();
    let charged = c.task(&id).unwrap().charged_instructions();
    let before = Data::decode(c.checkpoint().unwrap().value.bytes()).unwrap();
    let progress = Progress::default();
    c.migrate(t, &Cancellation::default(), &progress).unwrap();
    assert_eq!(progress.inspect(), ("committed", 2));
    let after = Data::decode(c.checkpoint().unwrap().value.bytes()).unwrap();
    let Value::Record(old) = before.world.state else {
        panic!()
    };
    let Value::Record(new) = after.world.state else {
        panic!()
    };
    assert_eq!(&new[..2], old.as_ref());
    assert_eq!(new[0], Value::I64(2));
    assert_eq!(new[2], Value::I64(9));
    assert_eq!(after.world.rng, before.world.rng);
    assert_eq!(after.world.input, before.world.input);
    assert_eq!(after.events, before.events);
    assert_eq!(after.world.event_cursor, before.world.event_cursor);
    assert_eq!(after.world.event_cursor, 2);
    assert_eq!(
        after
            .world
            .input
            .events
            .iter()
            .map(|e| e.sequence)
            .collect::<Vec<_>>(),
        vec![1, 2]
    );
    assert_eq!(c.task(&id).unwrap().state().cells, vec![10, 7]);
    assert!(c.task(&id).unwrap().charged_instructions() >= charged);
    assert!(c.prepare_task(&id, obsolete).is_err());
    step(&mut c, &id, 5);
    assert_eq!(c.task(&id).unwrap().state().cells, vec![15, 7]);
    assert_eq!(
        c.generation().events,
        vec![
            ("ordered".into(), 1),
            ("ordered".into(), 1),
            ("ordered".into(), 2)
        ]
    );
    tick(&mut c);
}
#[test]
fn rejection_keeps_old_generation_and_running_attempt_eligible() {
    for (source, limits, expected) in [
        (
            GM.replace("field state progress", "div 1 0"),
            Limits::default(),
            "invalid or overflowing integer arithmetic",
        ),
        (
            GM.to_string(),
            Limits {
                instructions: 1,
                ..Default::default()
            },
            "instruction budget",
        ),
        (
            GM.replace(
                "ret new New 3 field state progress field state roll 9",
                "do 0 2 while true 0 ret new New 3 field state progress field state roll 9",
            ),
            Limits {
                instructions: 50,
                ..Default::default()
            },
            "instruction budget",
        ),
    ] {
        let (_host, mut c, id) = setup();
        let t = plan(&mut c, &id, &source, limits);
        let work = c
            .begin_task(&id, tasks::Input::Ready(vec![4]), Default::default())
            .unwrap();
        let before = c.generation();
        let p = Progress::default();
        let e = c.migrate(t, &Cancellation::default(), &p).unwrap_err();
        assert!(e.to_string().to_lowercase().contains(expected), "{e}");
        assert_eq!(p.inspect().0, "failed");
        assert_eq!(c.generation().world.pin(), before.world.pin());
        assert_eq!(c.generation().world.state(), before.world.state());
        let commit = c.prepare_task(&id, work.execute()).unwrap();
        c.publish_task(&id, commit).unwrap();
        assert_eq!(c.task(&id).unwrap().state().cells, vec![4]);
        // A failed schema preparation may have staged another interface, but a
        // subsequent code-only edit is checked against the still-active code.
        let patch = c
            .capture()
            .prepare_request(
                fluxr_game_host::publication::PrepareRequest {
                    edits: vec![fluxr_game_host::publication::BodyEdit {
                        receiver: None,
                        name: "game_init".into(),
                        tail: "ret new Game 2 0 1u".into(),
                    }],
                    state_revision: None,
                },
                [1; 32],
            )
            .unwrap();
        c.queue(patch).unwrap();
        assert!(c.activate_next().unwrap().accepted);
        tick(&mut c);
    }
}
#[test]
fn stale_sensitive_plan_and_cancelled_plan_preserve_progress() {
    let (_host, mut c, id) = setup();
    let read = c.generation().world.pin().state_revision.clone();
    let t = plan(&mut c, &id, GM, Default::default()).require_state_revision(read);
    tick(&mut c);
    let before = c.generation();
    assert_eq!(
        c.migrate(t, &Cancellation::default(), &Progress::default())
            .unwrap_err()
            .code,
        "state_conflict"
    );
    assert_eq!(c.generation().world.pin(), before.world.pin());
    drop(before);
    let t = plan(&mut c, &id, GM, Default::default());
    let cancel = Cancellation::default();
    cancel.cancel();
    let before = c.generation();
    assert_eq!(
        c.migrate(t, &cancel, &Progress::default())
            .unwrap_err()
            .code,
        "cancelled"
    );
    assert_eq!(c.generation().world.pin(), before.world.pin());
}
#[test]
fn rollback_is_new_publication_replays_and_rejects_old_work() {
    let (_host, mut c, id) = setup();
    tick(&mut c);
    step(&mut c, &id, 4);
    let cp = c.checkpoint().unwrap();
    let expected = tick(&mut c);
    let work = c
        .begin_task(&id, tasks::Input::Ready(vec![99]), Default::default())
        .unwrap();
    let proposal = work.execute();
    let old = c.generation();
    let mut prepared = old.code.prepare(Default::default()).unwrap();
    let frame = prepared.evaluate(&old.world).unwrap();
    let before = c.generation().world.pin().clone();
    let receipt = c.rollback(&cp, RollbackMode::RequireReversible).unwrap();
    assert_eq!(receipt.restored_tick, 1);
    assert!(
        receipt.publication_epoch.parse::<u64>().unwrap()
            > before.publication_epoch.parse().unwrap()
    );
    assert!(
        c.generation()
            .world
            .pin()
            .resource_generation
            .parse::<u64>()
            .unwrap()
            > before.resource_generation.parse().unwrap()
    );
    assert!(c.prepare_task(&id, proposal).is_err());
    assert!(c.commit_frame(frame).is_err());
    assert_eq!(c.task(&id).unwrap().state().cells, vec![4]);
    assert_eq!(tick(&mut c), expected);
    step(&mut c, &id, 2);
    assert_eq!(c.task(&id).unwrap().state().cells, vec![6]);
}
#[test]
fn corrupt_abi_and_deep_checkpoints_reject_without_mutation() {
    let (_host, mut c, _) = setup();
    let cp = c.checkpoint().unwrap();
    let before = c.generation();
    let mut corrupt = cp.value.bytes().to_vec();
    corrupt[10] ^= 1;
    assert!(
        c.restore_checkpoint_bytes(&cp, &corrupt, RollbackMode::LogicalState)
            .is_err()
    );
    let mut data = Data::decode(cp.value.bytes()).unwrap();
    data.world.pin.abi_version = "future-abi".into();
    assert!(data.encode().is_err());
    assert!(Data::decode(format!("{}0{}", "[".repeat(100), "]".repeat(100)).as_bytes()).is_err());
    assert!(
        Data::decode(format!(" {}", String::from_utf8_lossy(cp.value.bytes())).as_bytes()).is_err()
    );
    assert_eq!(c.generation().world.pin(), before.world.pin());
    tick(&mut c);
}
#[test]
fn irreversible_effects_remain_emitted_and_strict_rollback_rejects() {
    let (_host, mut c, _) = setup();
    let cp = c.checkpoint().unwrap();
    let effect = c.note_irreversible_effect().unwrap();
    let before = c.generation();
    assert_eq!(
        c.rollback(&cp, RollbackMode::RequireReversible)
            .unwrap_err()
            .code,
        "irreversible_effects"
    );
    assert_eq!(c.generation().world.pin(), before.world.pin());
    let receipt = c.rollback(&cp, RollbackMode::LogicalState).unwrap();
    assert_eq!(receipt.irreversible_effects_since_checkpoint, vec![effect]);
    assert!(c.note_irreversible_effect().unwrap() > effect);
}
#[test]
fn repeated_checkpoints_plateau_and_pinned_history_reports_pressure() {
    let (_host, mut c, _) = setup();
    c.set_checkpoint_limits(2, 32 * 1024 * 1024).unwrap();
    for _ in 0..40 {
        let patch = c
            .capture()
            .prepare_request(
                fluxr_game_host::publication::PrepareRequest {
                    edits: vec![fluxr_game_host::publication::BodyEdit {
                        receiver: None,
                        name: "game_init".into(),
                        tail: "ret new Game 2 0 1u".into(),
                    }],
                    state_revision: None,
                },
                [1; 32],
            )
            .unwrap();
        c.queue(patch).unwrap();
        assert!(c.activate_next().unwrap().accepted);
        tick(&mut c);
        drop(c.checkpoint().unwrap());
        assert!(c.checkpoint_pressure().reachable_entries <= 2);
    }
    let a = c.checkpoint().unwrap();
    tick(&mut c);
    let b = c.checkpoint().unwrap();
    let e = c.checkpoint().err().unwrap();
    assert_eq!(e.code, "retention_pressure");
    let p = c.checkpoint_pressure();
    assert_eq!(p.reachable_entries, 2);
    assert_eq!(p.pinned_retired, 2);
    assert_eq!(p.refusals, 1);
    drop((a, b));
    assert!(c.checkpoint().is_ok());
}
#[test]
fn only_one_transition_preparation_has_a_reservation() {
    let (_host, mut c, _) = setup();
    let capture = c.transition_capture().unwrap();
    assert_eq!(c.transition_capture().err().unwrap().code, "busy");
    drop(capture);
    assert!(c.transition_capture().is_ok());
}
#[test]
fn nested_marked_handles_remap_without_rewriting_equal_integers() {
    use fluxr::game_api::{Client, Kind, Owner, conformance::MemoryService};
    let owner = Owner {
        session_id: "nested".into(),
        world_id: "world".into(),
        resource_generation: 1,
    };
    let mut service = MemoryService::new(owner.clone(), 1).unwrap();
    let old = Client::new(&mut service)
        .invoke(
            "game_entity_create",
            &[Value::I64(0), Value::F32(0), Value::F32(0), Value::F32(0)],
        )
        .unwrap();
    let Value::U64(token) = old else { panic!() };
    let staged = MemoryService::stage_restore(
        &service.snapshot(65536).unwrap(),
        Owner {
            resource_generation: 2,
            ..owner
        },
        65536,
        None,
    )
    .unwrap();
    let shape = record(
        "nested@v1",
        vec![(
            "payload",
            Shape::List {
                item: Box::new(Shape::Variant(vec![Some(Box::new(Shape::Record(vec![
                    Field {
                        name: "entity".into(),
                        shape: Shape::Handle(Kind::Entity),
                    },
                    Field {
                        name: "ordinary".into(),
                        shape: Shape::U64,
                    },
                ])))])),
                max: 4,
            },
        )],
    );
    let value = Value::Record(
        vec![Value::List(Arc::new(vec![Value::Variant(
            0,
            Some(Arc::new(Value::Record(
                vec![Value::U64(token), Value::U64(token)].into(),
            ))),
        )]))]
        .into(),
    );
    let result = shape.remap(&value, &staged.translation).unwrap();
    assert_ne!(result, value);
    let Value::Record(root) = result else {
        panic!()
    };
    let Value::List(items) = &root[0] else {
        panic!()
    };
    let Value::Variant(_, Some(payload)) = &items[0] else {
        panic!()
    };
    let Value::Record(fields) = payload.as_ref() else {
        panic!()
    };
    assert_eq!(fields[0], Value::U64(staged.translation[&token]));
    assert_eq!(fields[1], Value::U64(token));
    assert!(shape.remap(&value, &BTreeMap::new()).is_err());
    assert!(
        Schema {
            id: "unknown@v1".into(),
            shape: Shape::UnsupportedReference
        }
        .validate(&Value::U64(token))
        .is_err()
    );
}

fn native(c: &mut Coordinator, source: &str, args: &[Value]) -> fluxr_game_host::Result<Value> {
    c.conformance_step(|runtime| {
        runtime.install("provider-test", None, source)?;
        runtime
            .call("provider-test", "op", &[], args, Default::default())
            .map(|r| r.value)
    })
}
const CREATE: &str =
    "fluxr 1\npub op 0 uint ret host game_entity_create uint 4 int 41 float 1f float 0f float 0f";
const DESTROY: &str =
    "fluxr 1\npub op 1 entity uint unit ret host game_entity_destroy unit 1 uint entity";
const COUNTER: &str = "fluxr 1\npub op 2 entity uint amount int int ret host game_counter_add int 2 uint entity int amount";
const REQUEST: &str = "fluxr 1\npub op 0 uint ret host game_asset_request uint 1 uint 77u";
const POLL: &str = "fluxr 1\npub op 1 ticket uint uint ret host game_job_poll uint 1 uint ticket";
const RANDOM: &str = "fluxr 1\npub op 0 uint ret host game_random_next uint 0";
const DIAGNOSTIC: &str =
    "fluxr 1\npub op 1 event uint unit ret host game_diagnostic unit 1 uint event";
const EVENTS: &str = "fluxr 1\npub op 0 list uint ret host game_events_take list uint 1 uint 1u";
fn uint(value: Value) -> u64 {
    let Value::U64(n) = value else { panic!() };
    n
}

#[test]
fn coordinator_conformance_continuity_and_nonrewindable_handles_and_tickets() {
    use fluxr::game_api::{Handle, Kind};
    let mut host = Host::new();
    let game = host.load(&fixture(OLD, "counter@v1")).unwrap();
    let mut c = Coordinator::new(game, Default::default()).unwrap();
    c.enable_conformance_checkpoints().unwrap();
    let deleted = uint(native(&mut c, CREATE, &[]).unwrap());
    native(&mut c, DESTROY, &[Value::U64(deleted)]).unwrap();
    let saved = uint(native(&mut c, CREATE, &[]).unwrap());
    assert_eq!(deleted & 65535, saved & 65535);
    assert_ne!(deleted, saved);
    let ticket = uint(native(&mut c, REQUEST, &[]).unwrap());
    let pin = c.generation().world.pin().clone();
    c.conformance_complete_job(Handle::from_wire(ticket), &pin)
        .unwrap();
    let id = c
        .admit_task(
            "step".into(),
            StateSchema {
                id: "counter@v1".into(),
                tag: 17,
                cells: 3,
            },
            State {
                schema_id: "counter@v1".into(),
                cells: vec![saved as i64, ticket as i64, saved as i64],
            },
            Default::default(),
        )
        .unwrap();
    let refs = record(
        "counter@v1",
        vec![
            ("entity", Shape::Handle(Kind::Entity)),
            ("ticket", Shape::Handle(Kind::Ticket)),
            ("ordinary", Shape::I64),
        ],
    );
    c.configure_checkpoints(old_schema(), BTreeMap::from([(id.clone(), refs)]))
        .unwrap();
    native(&mut c, DIAGNOSTIC, &[Value::U64(7)]).unwrap();
    native(&mut c, DIAGNOSTIC, &[Value::U64(8)]).unwrap();
    let cp = c.checkpoint().unwrap();
    let event = native(&mut c, EVENTS, &[]).unwrap();
    assert_eq!(event, Value::List(Arc::new(vec![Value::U64(7)])));
    let random = native(&mut c, RANDOM, &[]).unwrap();
    assert_eq!(
        native(&mut c, COUNTER, &[Value::U64(saved), Value::I64(5)]).unwrap(),
        Value::I64(46)
    );
    native(&mut c, DESTROY, &[Value::U64(saved)]).unwrap();
    let replaced = uint(native(&mut c, CREATE, &[]).unwrap());
    assert_eq!(replaced & 65535, saved & 65535);
    let pending = uint(native(&mut c, REQUEST, &[]).unwrap());
    let pre_rollback_pin = c.generation().world.pin().clone();
    let r = c.rollback(&cp, RollbackMode::LogicalState).unwrap();
    assert_eq!(r.handles_reissued, 2);
    let cells = c.task(&id).unwrap().state().cells.clone();
    let restored = cells[0] as u64;
    let restored_ticket = cells[1] as u64;
    assert_eq!(cells[2], saved as i64);
    assert_ne!(restored, saved);
    assert_ne!(restored_ticket, ticket);
    assert_eq!(native(&mut c, RANDOM, &[]).unwrap(), random);
    assert_eq!(native(&mut c, EVENTS, &[]).unwrap(), event);
    assert_eq!(
        native(&mut c, EVENTS, &[]).unwrap(),
        Value::List(Arc::new(vec![Value::U64(8)]))
    );
    assert_eq!(
        native(&mut c, COUNTER, &[Value::U64(restored), Value::I64(5)]).unwrap(),
        Value::I64(46)
    );
    for h in [deleted, saved, replaced] {
        assert!(native(&mut c, COUNTER, &[Value::U64(h), Value::I64(100)]).is_err());
    }
    assert!(native(&mut c, POLL, &[Value::U64(ticket)]).is_err());
    assert_eq!(
        native(&mut c, POLL, &[Value::U64(restored_ticket)]).unwrap(),
        Value::U64(1)
    );
    assert_eq!(
        c.conformance_complete_job(Handle::from_wire(pending), &pre_rollback_pin)
            .unwrap_err()
            .code,
        "stale_result"
    );
    // Even against a fresh outer pin the old native incarnation is invalid.
    let fresh_pin = c.generation().world.pin().clone();
    assert!(
        c.conformance_complete_job(Handle::from_wire(pending), &fresh_pin)
            .is_err()
    );
    native(&mut c, DESTROY, &[Value::U64(restored)]).unwrap();
    let recreated = uint(native(&mut c, CREATE, &[]).unwrap());
    assert_eq!(recreated & 65535, restored & 65535);
    assert_ne!(recreated, restored);
    assert!(native(&mut c, COUNTER, &[Value::U64(restored), Value::I64(1)]).is_err());
}

#[test]
fn invalid_migrated_handle_and_unavailable_providers_are_explicit() {
    use fluxr::game_api::Kind;
    let (_host, mut c, id) = setup();
    let capture = c.transition_capture().unwrap();
    let mut target = new_schema();
    let Shape::Record(fields) = &mut target.shape else {
        panic!()
    };
    fields[2].shape = Shape::Handle(Kind::Entity);
    let t = capture
        .prepare(
            NEW,
            Migration::prepare(GM, "migrate", old_schema(), target, Default::default()).unwrap(),
            BTreeMap::from([(
                id.clone(),
                TaskMigration {
                    migration: Migration::prepare(
                        TM,
                        "migrate",
                        task_old(),
                        task_new(),
                        Default::default(),
                    )
                    .unwrap(),
                    schema: StateSchema {
                        id: "counter@v2".into(),
                        tag: 18,
                        cells: 2,
                    },
                },
            )]),
        )
        .unwrap();
    let work = c
        .begin_task(&id, tasks::Input::Ready(vec![3]), Default::default())
        .unwrap();
    let before = c.generation();
    assert_eq!(
        c.migrate(t, &Cancellation::default(), &Progress::default())
            .unwrap_err()
            .code,
        "state_schema"
    );
    assert_eq!(c.generation().world.pin(), before.world.pin());
    let commit = c.prepare_task(&id, work.execute()).unwrap();
    c.publish_task(&id, commit).unwrap();
    for provider in ["physics", "audio", "assets"] {
        let image = fluxr_game_host::checkpoint::ProviderImage {
            provider: provider.into(),
            payload_version: "unknown".into(),
            sha256: String::new(),
            bytes: vec![],
        };
        assert_eq!(
            image
                .restore(fluxr::game_api::Owner {
                    session_id: "s".into(),
                    world_id: "w".into(),
                    resource_generation: 2
                })
                .err()
                .unwrap()
                .code,
            "unsupported_checkpoint_capability"
        );
    }
}

#[test]
fn task_incarnations_and_budget_floors_survive_disappearance_and_reintroduction() {
    let mut host = Host::new();
    let game = host.load(&fixture(OLD, "counter@v1")).unwrap();
    let mut c = Coordinator::new(
        game,
        Bounds {
            tasks: 1,
            ..Default::default()
        },
    )
    .unwrap();
    c.configure_checkpoints(old_schema(), BTreeMap::new())
        .unwrap();
    let empty = c.checkpoint().unwrap();
    let id = c
        .admit_task(
            "step".into(),
            StateSchema {
                id: "counter@v1".into(),
                tag: 17,
                cells: 1,
            },
            State {
                schema_id: "counter@v1".into(),
                cells: vec![0],
            },
            Default::default(),
        )
        .unwrap();
    c.configure_checkpoints(old_schema(), BTreeMap::from([(id.clone(), task_old())]))
        .unwrap();
    let saved = c.checkpoint().unwrap();
    step(&mut c, &id, 3);
    let charged = c.task(&id).unwrap().charged_instructions();
    let sequence = c.task(&id).unwrap().pin().step_sequence;
    c.rollback(&saved, RollbackMode::LogicalState).unwrap();
    let generation = c.task(&id).unwrap().pin().task_generation;
    c.rollback(&empty, RollbackMode::LogicalState).unwrap();
    assert!(c.task(&id).is_none());
    assert_eq!(
        c.admit_task(
            "step".into(),
            StateSchema {
                id: "counter@v1".into(),
                tag: 17,
                cells: 1
            },
            State {
                schema_id: "counter@v1".into(),
                cells: vec![0]
            },
            Default::default()
        )
        .unwrap_err()
        .code,
        "busy"
    );
    c.rollback(&saved, RollbackMode::LogicalState).unwrap();
    let task = c.task(&id).unwrap();
    assert!(task.pin().task_generation > generation);
    assert!(task.charged_instructions() >= charged);
    assert!(task.pin().step_sequence >= sequence);
    assert_eq!(task.state().cells, vec![0]);
}

#[test]
fn waiting_wake_and_terminal_outcomes_restore_without_reactivating_old_tickets() {
    let task_source = include_str!("../../../examples/tasks/bounded_counter.fluxr")
        .strip_prefix("fluxr 1")
        .unwrap();
    let source = format!(
        "{}{}",
        OLD.split("rec TaskState").next().unwrap(),
        task_source
    );
    let mut host = Host::new();
    let game = host.load(&fixture(&source, "counter@v1")).unwrap();
    let mut c = Coordinator::new(game, Default::default()).unwrap();
    let mut admit = |export: &str, value| {
        c.admit_task(
            export.into(),
            StateSchema {
                id: "counter@v1".into(),
                tag: 17,
                cells: 1,
            },
            State {
                schema_id: "counter@v1".into(),
                cells: vec![value],
            },
            Default::default(),
        )
        .unwrap()
    };
    let waiting = admit("wait", 0);
    let done = admit("done", 7);
    for id in [&waiting, &done] {
        let p = c
            .begin_task(id, tasks::Input::Ready(vec![]), Default::default())
            .unwrap()
            .execute();
        let commit = c.prepare_task(id, p).unwrap();
        c.publish_task(id, commit).unwrap();
    }
    assert_eq!(
        c.task(&waiting).unwrap().lifecycle(),
        tasks::Lifecycle::Waiting
    );
    assert_eq!(c.task(&done).unwrap().lifecycle(), tasks::Lifecycle::Done);
    let old_ticket = c.task(&waiting).unwrap().wake().unwrap().clone();
    c.configure_checkpoints(
        old_schema(),
        BTreeMap::from([(waiting.clone(), task_old()), (done.clone(), task_old())]),
    )
    .unwrap();
    let cp = c.checkpoint().unwrap();
    tick(&mut c);
    c.rollback(&cp, RollbackMode::RequireReversible).unwrap();
    assert_eq!(
        c.task(&done).unwrap().terminal_result().unwrap().cells,
        vec![7]
    );
    assert!(
        c.begin_task(
            &waiting,
            tasks::Input::Event {
                ticket: old_ticket,
                payload: vec![]
            },
            Default::default()
        )
        .is_err()
    );
    let ticket = c.task(&waiting).unwrap().wake().unwrap().clone();
    let p = c
        .begin_task(
            &waiting,
            tasks::Input::Event {
                ticket,
                payload: vec![],
            },
            Default::default(),
        )
        .unwrap()
        .execute();
    let commit = c.prepare_task(&waiting, p).unwrap();
    c.publish_task(&waiting, commit).unwrap();
    assert_eq!(c.task(&waiting).unwrap().state().cells, vec![2]);
}

#[test]
fn capture_rejects_pending_native_jobs_and_classified_missing_resources() {
    use fluxr::game_api::Kind;
    let (_host, mut c, id) = setup();
    c.enable_conformance_checkpoints().unwrap();
    let pending = uint(native(&mut c, REQUEST, &[]).unwrap());
    assert!(c.checkpoint().is_err());
    let pin = c.generation().world.pin().clone();
    c.conformance_complete_job(fluxr::game_api::Handle::from_wire(pending), &pin)
        .unwrap();
    assert!(c.checkpoint().is_ok());
    let (_host, mut other, task) = setup();
    let before = other.generation();
    // Schema marks this ordinary zero cell as a native entity reference; zero
    // is not an admitted handle and cannot silently become an unclassified uint.
    let shape = record("counter@v1", vec![("entity", Shape::Handle(Kind::Entity))]);
    assert!(
        other
            .configure_checkpoints(old_schema(), BTreeMap::from([(task, shape)]))
            .is_err()
    );
    assert_eq!(other.generation().world.pin(), before.world.pin());
    assert_eq!(c.task(&id).unwrap().state().cells, vec![0]);
}

#[test]
fn unqueued_prepared_tiers_and_initial_state_have_explicit_bounds() {
    let mut host = Host::new();
    let game = host.load(&fixture(OLD, "counter@v1")).unwrap();
    assert!(
        Coordinator::new(
            game,
            Bounds {
                retained_state_bytes: 1,
                ..Default::default()
            }
        )
        .is_err()
    );
    let (_host, mut c, _) = setup();
    let capture = c.capture();
    let prepare = || {
        capture.prepare_request(
            fluxr_game_host::publication::PrepareRequest {
                edits: vec![fluxr_game_host::publication::BodyEdit {
                    receiver: None,
                    name: "game_init".into(),
                    tail: "ret new Game 2 0 1u".into(),
                }],
                state_revision: None,
            },
            [1; 32],
        )
    };
    let mut held = Vec::new();
    for _ in 0..5 {
        held.push(prepare().unwrap());
    }
    assert_eq!(c.inspect().prepared_code_reservations, 5);
    assert_eq!(prepare().err().unwrap().code, "retention_pressure");
    drop(held.pop());
    assert!(prepare().is_ok());
    drop(held);
    assert_eq!(c.inspect().prepared_code_reservations, 0);
    // A native conformance deletion can advance the shared resource floor.
    // Committing a retained pure frame must not lower it back to the empty
    // production backend's older bookkeeping generation.
    c.enable_conformance_checkpoints().unwrap();
    let token = native(&mut c, CREATE, &[]).unwrap();
    native(&mut c, DESTROY, &[token]).unwrap();
    let root = c.generation();
    let floor = root.world.pin().resource_generation.parse::<u64>().unwrap();
    let frame = root
        .code
        .prepare(Default::default())
        .unwrap()
        .evaluate(&root.world)
        .unwrap();
    c.commit_frame(frame).unwrap();
    assert!(
        c.generation()
            .world
            .pin()
            .resource_generation
            .parse::<u64>()
            .unwrap()
            >= floor
    );
}

#[test]
fn schema_identity_cannot_silently_change_descriptor() {
    let (_host, mut c, id) = setup();
    let before = c.generation();
    let renamed = record("counter@v1", vec![("silently-renamed", Shape::I64)]);
    assert_eq!(
        c.configure_checkpoints(old_schema(), BTreeMap::from([(id.clone(), renamed)]))
            .unwrap_err()
            .code,
        "schema_identity_conflict"
    );
    assert_eq!(c.generation().world.pin(), before.world.pin());
    c.configure_checkpoints(old_schema(), BTreeMap::from([(id, task_old())]))
        .unwrap();
    assert!(
        Schema {
            id: "unversioned".into(),
            shape: Shape::I64
        }
        .fingerprint()
        .is_err()
    );
    let second = c
        .admit_task(
            "step".into(),
            StateSchema {
                id: "counter@v1".into(),
                tag: 99,
                cells: 1,
            },
            State {
                schema_id: "counter@v1".into(),
                cells: vec![0],
            },
            Default::default(),
        )
        .unwrap();
    let first = c
        .generation()
        .tasks
        .keys()
        .find(|t| *t != &second)
        .unwrap()
        .clone();
    assert_eq!(
        c.configure_checkpoints(
            old_schema(),
            BTreeMap::from([(first, task_old()), (second, task_old())])
        )
        .unwrap_err()
        .code,
        "schema_identity_conflict"
    );
}
