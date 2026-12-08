//! Run the already-built example directly; source preparation needs no toolchain.
use fluxr::{
    structured::Value,
    tasks::{
        self,
        step::{State, StateSchema},
    },
};
use fluxr_game_host::{
    Host, Result,
    checkpoint::{Data, RollbackMode},
    migration::{Cancellation, Migration, Progress},
    publication::{Coordinator, TaskMigration},
    state_schema::{Field, Schema, Shape},
};
use std::{collections::BTreeMap, path::Path};
fn schema(id: &str, fields: &[(&str, Shape)]) -> Schema {
    Schema {
        id: id.into(),
        shape: Shape::Record(
            fields
                .iter()
                .map(|(name, shape)| Field {
                    name: (*name).into(),
                    shape: shape.clone(),
                })
                .collect(),
        ),
    }
}
fn tick(c: &mut Coordinator) -> Result<()> {
    let r = c.simulate(Default::default(), |s| {
        s.step(
            &[Default::default()],
            &mut fluxr_game_host::simulation::Effects::headless(),
        )
    })?;
    if let Some(e) = r.fault {
        return Err(e);
    }
    Ok(())
}
fn run() -> Result<()> {
    let executable_before = std::env::current_exe()
        .ok()
        .and_then(|p| std::fs::read(p).ok())
        .map(|b| fluxr_game_host::digest(&b));
    let mut host = Host::new();
    let game = host.load(Path::new(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/examples/state-migration/game.json"
    )))?;
    let mut c = Coordinator::new(game, Default::default())?;
    let id = c.admit_task(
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
    )?;
    let old = schema(
        "counter@v1",
        &[("progress", Shape::I64), ("roll", Shape::U64)],
    );
    let new = schema(
        "counter@v2",
        &[
            ("score", Shape::I64),
            ("roll", Shape::U64),
            ("bonus", Shape::I64),
        ],
    );
    let task_old = schema("counter@v1", &[("progress", Shape::I64)]);
    let task_new = schema(
        "counter@v2",
        &[("score", Shape::I64), ("bonus", Shape::I64)],
    );
    c.configure_checkpoints(
        old.clone(),
        BTreeMap::from([(id.clone(), task_old.clone())]),
    )?;
    tick(&mut c)?;
    let p = c
        .begin_task(&id, tasks::Input::Ready(vec![4]), Default::default())?
        .execute();
    let commit = c.prepare_task(&id, p)?;
    c.publish_task(&id, commit)?;
    let checkpoint = c.checkpoint()?;
    let capture = c.transition_capture()?;
    let plan = capture.prepare(
        include_str!("state-migration/new.fluxr"),
        Migration::prepare(
            include_str!("state-migration/game-migration.fluxr"),
            "migrate",
            old,
            new,
            Default::default(),
        )?,
        BTreeMap::from([(
            id.clone(),
            TaskMigration {
                migration: Migration::prepare(
                    include_str!("state-migration/task-migration.fluxr"),
                    "migrate",
                    task_old,
                    task_new,
                    Default::default(),
                )?,
                schema: StateSchema {
                    id: "counter@v2".into(),
                    tag: 18,
                    cells: 2,
                },
            },
        )]),
    )?;
    tick(&mut c)?; // progress after preparation must be preserved
    let receipt = c.migrate(plan, &Cancellation::default(), &Progress::default())?;
    let after = Data::decode(c.checkpoint()?.value.bytes())?;
    assert_eq!(
        after.world.state,
        Value::Record(vec![Value::I64(2), Value::U64(after.world.rng), Value::I64(9)].into())
    );
    assert_eq!(c.task(&id).unwrap().state().cells, vec![4, 7]);
    let rollback = c.rollback(&checkpoint, RollbackMode::RequireReversible)?;
    assert_eq!(c.task(&id).unwrap().state().cells, vec![4]);
    let executable_after = std::env::current_exe()
        .ok()
        .and_then(|p| std::fs::read(p).ok())
        .map(|b| fluxr_game_host::digest(&b));
    assert_eq!(executable_before, executable_after);
    println!(
        "{}",
        serde_json::json!({"pid":std::process::id(),"executable_sha256":executable_after,"migration":receipt,"rollback":rollback,"restored_task":c.task(&id).unwrap().state().cells,"execution_policy":"in-process checked preparation"})
    );
    Ok(())
}
fn main() {
    if let Err(e) = run() {
        eprintln!("{e}");
        std::process::exit(1);
    }
}
