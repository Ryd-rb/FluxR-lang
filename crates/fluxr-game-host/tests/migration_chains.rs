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
    migration::{Cancellation, Migration, MigrationChain, Progress},
    publication::{Bounds, Coordinator, TaskMigration, Transition},
    state_schema::{Field, Schema, Shape},
};
use std::{
    collections::BTreeMap,
    fs,
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
};

const OLD: &str = include_str!("../examples/state-migration/old.fluxr");
const NEW: &str = include_str!("../examples/state-migration/new.fluxr");
const V3: &str = include_str!("../examples/state-migration/v3.fluxr");
const GM: &str = include_str!("../examples/state-migration/game-migration.fluxr");
const GM3: &str = include_str!("../examples/state-migration/game-migration-v3.fluxr");
const TM: &str = include_str!("../examples/state-migration/task-migration.fluxr");
const TM3: &str = "fluxr 1\nrec Old 2 score int bonus int\nrec New 3 score int bonus int level int\npub migrate 1 state record Old record New ret new New 3 field state score field state bonus 3\n";
static NEXT: AtomicU64 = AtomicU64::new(0);

fn schema(version: usize, task: bool) -> Schema {
    let fields = if task {
        match version {
            1 => vec![("progress", Shape::I64)],
            2 => vec![("score", Shape::I64), ("bonus", Shape::I64)],
            _ => vec![
                ("score", Shape::I64),
                ("bonus", Shape::I64),
                ("level", Shape::I64),
            ],
        }
    } else {
        match version {
            1 => vec![("progress", Shape::I64), ("roll", Shape::U64)],
            2 => vec![
                ("score", Shape::I64),
                ("roll", Shape::U64),
                ("bonus", Shape::I64),
            ],
            _ => vec![
                ("score", Shape::I64),
                ("roll", Shape::U64),
                ("bonus", Shape::I64),
                ("level", Shape::I64),
            ],
        }
    };
    Schema {
        id: format!("counter@v{version}"),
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
fn fixture(source: &str) -> PathBuf {
    let root =
        PathBuf::from(std::env::var_os("FLUXR_GAME_TEST_ROOT").expect("external fixture root"))
            .join(format!(
                "chains-{}-{}",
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
    m["state_schema_id"] = "counter@v1".into();
    m["required_capabilities"] = serde_json::json!(["render.primitives", "game_random_next"]);
    fs::write(root.join("game.json"), serde_json::to_vec(&m).unwrap()).unwrap();
    root.join("game.json")
}
fn setup(bounds: Bounds) -> (Host, Coordinator, String) {
    setup_source(bounds, OLD)
}
fn setup_source(bounds: Bounds, source: &str) -> (Host, Coordinator, String) {
    let mut host = Host::new();
    let game = host.load(&fixture(source)).unwrap();
    let mut c = Coordinator::new(game, bounds).unwrap();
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
    c.configure_checkpoints(
        schema(1, false),
        BTreeMap::from([(id.clone(), schema(1, true))]),
    )
    .unwrap();
    (host, c, id)
}

#[test]
fn empty_oversized_and_cyclic_chains_reject() {
    assert_eq!(
        MigrationChain::prepare(vec![]).err().unwrap().code,
        "migration_budget"
    );
    let source = "fluxr 1\npub migrate 1 value int int ret value\n";
    let scalar = |n| Schema {
        id: format!("scalar@v{n}"),
        shape: Shape::I64,
    };
    let steps = (1..=17)
        .map(|n| {
            Migration::prepare(
                source,
                "migrate",
                scalar(n),
                scalar(n + 1),
                Default::default(),
            )
            .unwrap()
        })
        .collect();
    assert_eq!(
        MigrationChain::prepare(steps).err().unwrap().code,
        "migration_budget"
    );
    let steps = vec![
        Migration::prepare(source, "migrate", scalar(1), scalar(2), Default::default()).unwrap(),
        Migration::prepare(source, "migrate", scalar(2), scalar(1), Default::default()).unwrap(),
    ];
    assert_eq!(
        MigrationChain::prepare(steps).err().unwrap().code,
        "state_schema"
    );
}

#[test]
fn terminal_task_state_and_result_cross_every_version() {
    let (_host, mut c, id) = setup_source(
        Bounds::default(),
        &OLD.replace("ret wrap TaskOutcome Continue", "ret wrap TaskOutcome Done"),
    );
    let proposal = c
        .begin_task(&id, tasks::Input::Ready(vec![4]), Default::default())
        .unwrap()
        .execute();
    let commit = c.prepare_task(&id, proposal).unwrap();
    c.publish_task(&id, commit).unwrap();
    assert_eq!(c.generation().tasks[&id].state, vec![0]);
    assert_eq!(
        c.generation().tasks[&id].terminal_result.as_deref(),
        Some([4].as_slice())
    );
    let t = plan(&mut c, &id, GM3, Default::default());
    c.migrate(t, &Cancellation::default(), &Progress::default())
        .unwrap();
    let root = c.generation();
    assert_eq!(root.tasks[&id].lifecycle, "done");
    assert_eq!(root.tasks[&id].state, vec![0, 7, 3]);
    assert_eq!(
        root.tasks[&id].terminal_result.as_deref(),
        Some([4, 7, 3].as_slice())
    );
}
fn tick(c: &mut Coordinator) {
    let r = c
        .simulate(Default::default(), |s| {
            s.step(
                &[Default::default()],
                &mut fluxr_game_host::simulation::Effects::headless(),
            )
        })
        .unwrap();
    assert!(r.fault.is_none(), "{:?}", r.fault);
    assert_eq!(r.completed_ticks, 1);
}
fn game_chain(second: &str, limits: Limits) -> MigrationChain {
    MigrationChain::prepare(vec![
        Migration::prepare(GM, "migrate", schema(1, false), schema(2, false), limits).unwrap(),
        Migration::prepare(
            second,
            "migrate",
            schema(2, false),
            schema(3, false),
            limits,
        )
        .unwrap(),
    ])
    .unwrap()
}
fn task_chain() -> Vec<TaskMigration> {
    [(TM, 1, 2, 18), (TM3, 2, 3, 19)]
        .into_iter()
        .map(|(source, from, to, tag)| TaskMigration {
            migration: Migration::prepare(
                source,
                "migrate",
                schema(from, true),
                schema(to, true),
                Default::default(),
            )
            .unwrap(),
            schema: StateSchema {
                id: format!("counter@v{to}"),
                tag,
                cells: to,
            },
        })
        .collect()
}
fn plan(c: &mut Coordinator, id: &str, second: &str, limits: Limits) -> Transition {
    c.transition_capture()
        .unwrap()
        .prepare_chain(
            V3,
            game_chain(second, limits),
            BTreeMap::from([(id.into(), task_chain())]),
        )
        .unwrap()
}
fn logical(c: &mut Coordinator) -> serde_json::Value {
    let saved = c.checkpoint().unwrap();
    serde_json::to_value(Data::decode(saved.value.bytes()).unwrap()).unwrap()
}

#[test]
fn two_step_publication_is_atomic_retains_concurrent_reader_and_restores() {
    let (_host, mut c, id) = setup(Bounds::default());
    tick(&mut c);
    let saved = c.checkpoint().unwrap();
    let t = plan(&mut c, &id, GM3, Default::default());
    tick(&mut c); // Preparation did not freeze the old schema's live progress.
    let work = c
        .begin_task(&id, tasks::Input::Ready(vec![4]), Default::default())
        .unwrap();
    let old = c.generation();
    let old_pin = old.world.pin().clone();
    let old_state = old.world.state().clone();
    let rng = logical(&mut c)["world"]["rng"].clone();
    let (release, wait) = std::sync::mpsc::channel();
    let code = old.code.clone();
    let world = old.world.clone();
    let reader = std::thread::spawn(move || {
        wait.recv().unwrap();
        code.prepare(Default::default())
            .unwrap()
            .evaluate(&world)
            .unwrap()
    });
    let progress = Progress::default();
    let receipt = c.migrate(t, &Cancellation::default(), &progress).unwrap();
    assert_eq!(progress.inspect(), ("committed", 4));
    assert_eq!(
        receipt.publication_epoch.parse::<u64>().unwrap(),
        old_pin.publication_epoch.parse::<u64>().unwrap() + 1
    );
    assert_eq!(c.generation().world.pin().state_schema_id, "counter@v3");
    assert_eq!(c.generation().world.tick(), 2);
    assert_eq!(logical(&mut c)["world"]["rng"], rng);
    let Value::Record(before) = &old_state else {
        panic!()
    };
    assert_eq!(
        c.generation().world.state(),
        &Value::Record(
            vec![
                before[0].clone(),
                before[1].clone(),
                Value::I64(9),
                Value::I64(3)
            ]
            .into()
        )
    );
    assert_eq!(c.task(&id).unwrap().state().cells, vec![0, 7, 3]);
    assert!(c.prepare_task(&id, work.execute()).is_err());
    release.send(()).unwrap();
    let frame = reader.join().unwrap();
    assert_eq!(old.world.pin(), &old_pin);
    assert_eq!(old.world.state(), &old_state);
    assert!(c.commit_frame(frame).is_err());
    assert_eq!(c.inspect().retained_generations, 3); // checkpoint + old reader + current
    assert_eq!(c.inspect().prepared_state_reservation_bytes, 0);
    assert_eq!(c.inspect().prepared_code_reservations, 0);
    let restored = c.rollback(&saved, RollbackMode::RequireReversible).unwrap();
    assert_eq!(restored.restored_tick, 1);
    assert_eq!(c.generation().world.pin().state_schema_id, "counter@v1");
    tick(&mut c);
    assert_eq!(c.generation().world.state(), &old_state);
}

#[test]
fn later_trap_and_fuel_exhaustion_preserve_logical_state_effects_rng_and_work() {
    for (second, limits, message) in [
        (
            GM3.replace("field state score", "div 1 0"),
            Limits::default(),
            "invalid or overflowing integer arithmetic",
        ),
        (
            GM3.into(),
            Limits {
                instructions: 1,
                ..Default::default()
            },
            "instruction budget",
        ),
    ] {
        let (_host, mut c, id) = setup(Bounds::default());
        tick(&mut c);
        let mut chain = game_chain(&second, Default::default());
        if limits.instructions == 1 {
            chain = MigrationChain::prepare(vec![
                Migration::prepare(
                    GM,
                    "migrate",
                    schema(1, false),
                    schema(2, false),
                    Default::default(),
                )
                .unwrap(),
                Migration::prepare(
                    &second,
                    "migrate",
                    schema(2, false),
                    schema(3, false),
                    limits,
                )
                .unwrap(),
            ])
            .unwrap();
        }
        let t = c
            .transition_capture()
            .unwrap()
            .prepare_chain(V3, chain, BTreeMap::from([(id.clone(), task_chain())]))
            .unwrap();
        let work = c
            .begin_task(&id, tasks::Input::Ready(vec![4]), Default::default())
            .unwrap();
        let before = logical(&mut c);
        let progress = Progress::default();
        let e = c
            .migrate(t, &Cancellation::default(), &progress)
            .unwrap_err();
        assert!(e.to_string().to_lowercase().contains(message), "{e}");
        assert_eq!(progress.inspect(), ("failed", 2));
        assert_eq!(logical(&mut c), before);
        assert_eq!(c.inspect().prepared_state_reservation_bytes, 0);
        let commit = c.prepare_task(&id, work.execute()).unwrap();
        c.publish_task(&id, commit).unwrap();
        assert_eq!(c.task(&id).unwrap().state().cells, vec![4]);
        assert_eq!(c.note_irreversible_effect().unwrap(), 1);
    }
}

#[test]
fn preflight_rejects_gaps_changed_export_descriptors_and_missing_tasks() {
    let (_host, mut c, id) = setup(Bounds::default());
    let before = logical(&mut c);
    let mut wrong = Migration::prepare(
        GM,
        "migrate",
        schema(1, false),
        schema(2, false),
        Default::default(),
    )
    .unwrap();
    wrong.from = schema(2, false); // Public metadata cannot replace admitted input type.
    assert!(MigrationChain::prepare(vec![wrong]).is_err());
    let disconnected = Migration::prepare(
        GM3,
        "migrate",
        Schema {
            id: "counter@v9".into(),
            ..schema(2, false)
        },
        schema(3, false),
        Default::default(),
    )
    .unwrap();
    assert!(
        MigrationChain::prepare(vec![
            Migration::prepare(
                GM,
                "migrate",
                schema(1, false),
                schema(2, false),
                Default::default()
            )
            .unwrap(),
            disconnected
        ])
        .is_err()
    );
    assert!(
        c.transition_capture()
            .unwrap()
            .prepare_chain(V3, game_chain(GM3, Default::default()), BTreeMap::new())
            .is_err()
    );
    let mut tasks = task_chain();
    tasks.pop();
    assert!(
        c.transition_capture()
            .unwrap()
            .prepare_chain(
                V3,
                game_chain(GM3, Default::default()),
                BTreeMap::from([(id, tasks)])
            )
            .is_err()
    );
    assert_eq!(logical(&mut c), before);
    assert_eq!(c.inspect().prepared_state_reservation_bytes, 0);
}

#[test]
fn stale_base_and_cancelled_chain_release_reservations_without_mutation() {
    let (_host, mut c, id) = setup(Bounds::default());
    let revision = c.generation().world.pin().state_revision.clone();
    let stale = plan(&mut c, &id, GM3, Default::default()).require_state_revision(revision);
    tick(&mut c);
    let before = logical(&mut c);
    assert_eq!(
        c.migrate(stale, &Cancellation::default(), &Progress::default())
            .unwrap_err()
            .code,
        "state_conflict"
    );
    assert_eq!(logical(&mut c), before);
    let t = plan(&mut c, &id, GM3, Default::default());
    let cancel = Cancellation::default();
    cancel.cancel();
    assert_eq!(
        c.migrate(t, &cancel, &Progress::default())
            .unwrap_err()
            .code,
        "cancelled"
    );
    assert_eq!(logical(&mut c), before);
    assert_eq!(c.inspect().prepared_state_reservation_bytes, 0);
}

#[test]
fn aggregate_fuel_and_retained_modules_are_bounded_before_publication() {
    let (_host, mut c, id) = setup(Bounds::default());
    let before = logical(&mut c);
    let limit = Limits {
        instructions: 1_000_000,
        ..Default::default()
    };
    let mut tasks = task_chain();
    for (i, t) in tasks.iter_mut().enumerate() {
        t.migration = Migration::prepare(
            if i == 0 { TM } else { TM3 },
            "migrate",
            schema(i + 1, true),
            schema(i + 2, true),
            limit,
        )
        .unwrap();
    }
    let err = c
        .transition_capture()
        .unwrap()
        .prepare_chain(
            V3,
            game_chain(GM3, limit),
            BTreeMap::from([(id.clone(), tasks)]),
        )
        .err()
        .unwrap();
    assert_eq!(err.code, "migration_budget");
    let pad = |s: &str| format!("{s}{}", " ".repeat(1024 * 1024 - s.len()));
    let game = MigrationChain::prepare(vec![
        Migration::prepare(
            &pad(GM),
            "migrate",
            schema(1, false),
            schema(2, false),
            Default::default(),
        )
        .unwrap(),
        Migration::prepare(
            &pad(GM3),
            "migrate",
            schema(2, false),
            schema(3, false),
            Default::default(),
        )
        .unwrap(),
    ])
    .unwrap();
    let mut tasks = task_chain();
    for (i, t) in tasks.iter_mut().enumerate() {
        t.migration = Migration::prepare(
            &pad(if i == 0 { TM } else { TM3 }),
            "migrate",
            schema(i + 1, true),
            schema(i + 2, true),
            Default::default(),
        )
        .unwrap();
    }
    let err = c
        .transition_capture()
        .unwrap()
        .prepare_chain(V3, game, BTreeMap::from([(id, tasks)]))
        .err()
        .unwrap();
    assert_eq!(err.code, "migration_budget");
    assert_eq!(logical(&mut c), before);
    assert_eq!(c.inspect().prepared_state_reservation_bytes, 0);
}

#[test]
fn invalid_intermediate_task_width_rejects_during_preflight() {
    let (_host, mut c, id) = setup(Bounds::default());
    let before = logical(&mut c);
    let mut tasks = task_chain();
    tasks[0].schema.cells = 1; // v2 produces two cells, v3 would otherwise replace this descriptor.
    assert_eq!(
        c.transition_capture()
            .unwrap()
            .prepare_chain(
                V3,
                game_chain(GM3, Default::default()),
                BTreeMap::from([(id, tasks)])
            )
            .err()
            .unwrap()
            .code,
        "state_schema"
    );
    assert_eq!(logical(&mut c), before);
}

#[test]
fn invalid_intermediate_marked_reference_is_not_hidden_by_later_step() {
    let (_host, mut c, id) = setup(Bounds::default());
    let before = logical(&mut c);
    let mut mid = schema(2, false);
    let Shape::Record(fields) = &mut mid.shape else {
        panic!()
    };
    fields[2].shape = Shape::Handle(fluxr::game_api::Kind::Entity);
    let chain = MigrationChain::prepare(vec![
        Migration::prepare(
            GM,
            "migrate",
            schema(1, false),
            mid.clone(),
            Default::default(),
        )
        .unwrap(),
        Migration::prepare(
            &GM3.replace("field state bonus", "9"),
            "migrate",
            mid,
            schema(3, false),
            Default::default(),
        )
        .unwrap(),
    ])
    .unwrap();
    let t = c
        .transition_capture()
        .unwrap()
        .prepare_chain(V3, chain, BTreeMap::from([(id, task_chain())]))
        .unwrap();
    assert_eq!(
        c.migrate(t, &Cancellation::default(), &Progress::default())
            .unwrap_err()
            .code,
        "state_schema"
    );
    assert_eq!(logical(&mut c), before);
}

#[test]
fn committed_intermediate_id_is_bound_and_strict_restore_respects_effects() {
    let (_host, mut c, id) = setup(Bounds::default());
    let saved = c.checkpoint().unwrap();
    let t = plan(&mut c, &id, GM3, Default::default());
    c.migrate(t, &Cancellation::default(), &Progress::default())
        .unwrap();
    assert_eq!(c.note_irreversible_effect().unwrap(), 1);
    let before = logical(&mut c);
    assert_eq!(
        c.rollback(&saved, RollbackMode::RequireReversible)
            .unwrap_err()
            .code,
        "irreversible_effects"
    );
    assert_eq!(logical(&mut c), before);
    assert_eq!(
        c.rollback(&saved, RollbackMode::LogicalState)
            .unwrap()
            .irreversible_effects_since_checkpoint,
        vec![1]
    );
    let mut mid = schema(2, false);
    let Shape::Record(fields) = &mut mid.shape else {
        panic!()
    };
    fields[0].name = "renamed".into();
    let chain = MigrationChain::prepare(vec![
        Migration::prepare(
            &GM.replace("score", "renamed"),
            "migrate",
            schema(1, false),
            mid.clone(),
            Default::default(),
        )
        .unwrap(),
        Migration::prepare(
            &GM3.replace("rec Old 3 score", "rec Old 3 renamed")
                .replace("field state score", "field state renamed"),
            "migrate",
            mid,
            schema(3, false),
            Default::default(),
        )
        .unwrap(),
    ])
    .unwrap();
    assert_eq!(
        c.transition_capture()
            .unwrap()
            .prepare_chain(V3, chain, BTreeMap::from([(id, task_chain())]))
            .err()
            .unwrap()
            .code,
        "schema_identity_conflict"
    );
    assert_eq!(c.note_irreversible_effect().unwrap(), 2);
}

#[test]
fn explicitly_supplied_reverse_transform_uses_new_publication() {
    let (_host, mut c, id) = setup(Bounds::default());
    let t = plan(&mut c, &id, GM3, Default::default());
    c.migrate(t, &Cancellation::default(), &Progress::default())
        .unwrap();
    let epoch = c
        .generation()
        .world
        .pin()
        .publication_epoch
        .parse::<u64>()
        .unwrap();
    let gm = "fluxr 1\nrec Old 4 score int roll uint bonus int level int\nrec New 3 score int roll uint bonus int\npub migrate 1 state record Old record New ret new New 3 field state score field state roll field state bonus\n";
    let tm = "fluxr 1\nrec Old 3 score int bonus int level int\nrec New 2 score int bonus int\npub migrate 1 state record Old record New ret new New 2 field state score field state bonus\n";
    let chain = MigrationChain::prepare(vec![
        Migration::prepare(
            gm,
            "migrate",
            schema(3, false),
            schema(2, false),
            Default::default(),
        )
        .unwrap(),
    ])
    .unwrap();
    let tasks = BTreeMap::from([(
        id.clone(),
        vec![TaskMigration {
            migration: Migration::prepare(
                tm,
                "migrate",
                schema(3, true),
                schema(2, true),
                Default::default(),
            )
            .unwrap(),
            schema: StateSchema {
                id: "counter@v2".into(),
                tag: 18,
                cells: 2,
            },
        }],
    )]);
    let t = c
        .transition_capture()
        .unwrap()
        .prepare_chain(NEW, chain, tasks)
        .unwrap();
    c.migrate(t, &Cancellation::default(), &Progress::default())
        .unwrap();
    assert_eq!(
        c.generation()
            .world
            .pin()
            .publication_epoch
            .parse::<u64>()
            .unwrap(),
        epoch + 1
    );
    assert_eq!(c.generation().world.pin().state_schema_id, "counter@v2");
    assert_eq!(c.task(&id).unwrap().state().cells, vec![0, 7]);
}
