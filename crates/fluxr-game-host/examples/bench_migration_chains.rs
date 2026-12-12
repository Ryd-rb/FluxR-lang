//! Matched two-step upgrades with a retained old reader and a reversible checkpoint.
//! The sequential arm deliberately exposes v2. The chain publishes v3 once.
#[path = "../../../examples/live_support/meter.rs"]
mod meter;
use fluxr::structured::Value;
use fluxr_game_host::{
    Host,
    checkpoint::{Data, RollbackMode},
    migration::{Cancellation, Migration, MigrationChain, Progress},
    publication::{Bounds, Coordinator},
    state_schema::{Field, Schema, Shape},
};
use serde_json::{Value as Json, json};
use std::{path::Path, time::Instant};

#[global_allocator]
static ALLOCATOR: meter::Live<true> = meter::Live;

const V2: &str = include_str!("state-migration/new.fluxr");
const V3: &str = include_str!("state-migration/v3.fluxr");
const SECOND: &str = include_str!("state-migration/game-migration-v3.fluxr");

fn schema(version: u8) -> Schema {
    let names: &[&str] = match version {
        1 => &["progress", "roll"],
        2 => &["score", "roll", "bonus"],
        3 => &["score", "roll", "bonus", "level"],
        _ => unreachable!(),
    };
    Schema {
        id: format!("counter@v{version}"),
        shape: Shape::Record(
            names
                .iter()
                .map(|&name| Field {
                    name: name.into(),
                    shape: if name == "roll" {
                        Shape::U64
                    } else {
                        Shape::I64
                    },
                })
                .collect(),
        ),
    }
}

fn edge(version: u8) -> Migration {
    let source = if version == 1 {
        include_str!("state-migration/game-migration.fluxr")
    } else {
        SECOND
    };
    Migration::prepare(
        source,
        "migrate",
        schema(version),
        schema(version + 1),
        Default::default(),
    )
    .unwrap()
}

fn run(ticks: usize, chain: bool) -> Json {
    let mut host = Host::new();
    let game = host
        .load(&Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/state-migration/game.json"))
        .unwrap();
    let mut c = Coordinator::new(game, Bounds::default()).unwrap();
    c.configure_checkpoints(schema(1), Default::default())
        .unwrap();
    c.simulate(Default::default(), |sim| {
        let mut effects = fluxr_game_host::simulation::Effects::headless();
        for _ in 0..ticks {
            let frame = sim.step(&[Default::default()], &mut effects);
            assert!(frame.fault.is_none());
            assert_eq!(frame.completed_ticks, 1);
        }
    })
    .unwrap();
    let old = c.generation();
    let pin = old.world.pin().clone();
    let cp = c.checkpoint().unwrap();
    let before = Data::decode(cp.value.bytes()).unwrap();
    let mut pauses = Vec::with_capacity(2);
    let mut preparations = Vec::with_capacity(2);
    let mut temp = Vec::with_capacity(2);
    let mut pending = Vec::with_capacity(2);
    let mut held = Vec::with_capacity(2);
    let mut live = Vec::with_capacity(2);
    let mut publications = Vec::with_capacity(2);
    let cancel = Cancellation::default();
    for version in if chain { 2..=2 } else { 1..=2 } {
        let progress = Progress::default();
        let initial = meter::begin_window();
        let t = Instant::now();
        let capture = c.transition_capture().unwrap();
        let plan = if chain {
            capture
                .prepare_chain(
                    V3,
                    MigrationChain::prepare(vec![edge(1), edge(2)]).unwrap(),
                    Default::default(),
                )
                .unwrap()
        } else {
            capture
                .prepare(
                    if version == 1 { V2 } else { V3 },
                    edge(version),
                    Default::default(),
                )
                .unwrap()
        };
        preparations.push(t.elapsed().as_nanos());
        let peak = meter::peak();
        let reserved = c.inspect().prepared_state_reservation_bytes;
        assert!(reserved > 0);
        pending.push(reserved);
        let staged = meter::begin_window();
        held.push(staged - initial);
        let t = Instant::now();
        let receipt = c.migrate(plan, &cancel, &progress).unwrap();
        pauses.push(t.elapsed().as_nanos());
        temp.push((peak - initial, meter::peak() - staged));
        assert_eq!(progress.inspect().0, "committed");
        let view = c.inspect();
        assert_eq!(view.prepared_state_reservation_bytes, 0);
        assert_eq!(view.world.state_schema_id, schema(version + 1).id);
        assert_eq!(view.world.publication_epoch, receipt.publication_epoch);
        assert!(receipt.irreversible_effects_since_checkpoint.is_empty());
        assert_eq!(old.world.pin(), &pin);
        publications.push(view.world.state_schema_id);
        live.push(view.retained_generations);
    }
    let final_pin = c.inspect().world;
    let after = Data::decode(c.checkpoint().unwrap().value.bytes()).unwrap();
    assert_eq!(before.world.rng, after.world.rng);
    assert_eq!(before.events, after.events);
    assert_eq!(before.world.input, after.world.input);
    assert_eq!(before.world.event_cursor, after.world.event_cursor);
    let Value::Record(first) = &before.world.state else {
        panic!()
    };
    let Value::Record(last) = &after.world.state else {
        panic!()
    };
    assert_eq!(&last[..2], first.as_ref());
    assert_eq!(first[0], Value::I64(ticks as i64));
    assert_eq!(last[2], Value::I64(9));
    assert_eq!(last[3], Value::I64(3));
    // Independently time both checked calls, outside the publication window.
    let a = edge(1);
    let b = edge(2);
    let t = Instant::now();
    let mid = a.run(&before.world.state, &cancel).unwrap();
    let reference = b.run(&mid, &cancel).unwrap();
    let checked = t.elapsed().as_nanos();
    assert_eq!(reference, after.world.state);
    let t = Instant::now();
    let restored = c.rollback(&cp, RollbackMode::RequireReversible).unwrap();
    let restore = t.elapsed().as_nanos();
    assert!(
        restored.publication_epoch.parse::<u64>().unwrap()
            > final_pin.publication_epoch.parse().unwrap()
    );
    assert_eq!(restored.restored_tick, ticks as u64);
    let again = Data::decode(c.checkpoint().unwrap().value.bytes()).unwrap();
    assert_eq!(before.world.state, again.world.state);
    assert_eq!(before.world.rng, again.world.rng);
    assert_eq!(before.schema, again.schema);
    assert_eq!(before.events, again.events);
    json!({"ticks":ticks,"chain":chain,"prepare_ns":preparations,"pause_ns":pauses,"checked_ns":checked,
     "restore_ns":restore,"peak_bytes":temp,"staged_bytes":held,"reservation_bytes":pending,
     "versions":live,"publications":publications,"restored":restored.restored_tick})
}
fn main() {
    fluxr::telemetry::configure("off").unwrap();
    let n = std::env::args()
        .nth(1)
        .map(|s| s.parse::<usize>().unwrap())
        .unwrap_or(24);
    assert!((1..=128).contains(&n));
    let mut samples = Vec::with_capacity(n * 2);
    for i in 0..n {
        for chain in [i % 2 == 0, i % 2 != 0] {
            samples.push(run(1 + i % 8, chain));
        }
    }
    println!("{}", json!({"samples":samples}));
}
