//! Compare ordinary checkpoint forks with pinned, muted trial continuations.
//! A single owner visits siblings in a fixed rotating order. All charged work
//! and resource retention are handled by Manager.
#[path = "experiments/fixture.rs"]
mod fixture;
#[path = "../../../examples/live_support/meter.rs"]
mod meter;
use fixture::{SOURCE, client, edit, fixture, manager, schema};
use fluxr::structured::Value;
use fluxr_game_host::{
    experiments::{Budget, Client, ForkProvider, Manager, World, trials::Trial},
    input::{BoundaryEvent, InputSnapshot},
};
use serde_json::{Value as Json, json};
use std::{path::Path, time::Instant};

#[global_allocator]
static ALLOCATOR: meter::Live<true> = meter::Live;
enum Sibling {
    Fork(World),
    Trial(Trial),
}
fn input(sequence: u64) -> InputSnapshot {
    let held = sequence % 2;
    InputSnapshot {
        held,
        pressed: held,
        released: 1 - held,
        events: vec![BoundaryEvent {
            sequence,
            kind: "advance".into(),
            value: 1,
        }],
        ..Default::default()
    }
}
fn start(m: &Manager, c: &Client, path: &Path, seed: u64) -> World {
    let w = m.create(c, path, seed).unwrap();
    m.configure_checkpoints(c, &w, schema(), Default::default(), true)
        .unwrap();
    m.pause(c, &w, false).unwrap();
    assert_eq!(m.step(c, &w, &[input(1)]).unwrap().completed_ticks, 1);
    w
}
fn sample(path: &Path, seed: u64, width: usize, trials: bool) -> Json {
    let mut b = Budget {
        native_jobs: 0,
        worlds: width + 1,
        worlds_per_agent: width + 1,
        ..Budget::default()
    };
    b.task_admission.tasks_per_owner = b.coordinator.tasks * b.worlds;
    b.bytes_per_agent = b.world_reservation() * b.worlds;
    let reservation = b.world_reservation();
    let m = manager(b);
    let a = client(&m, 0);
    let original = start(&m, &a, path, seed);
    let first = m.inspect(&a, &original).unwrap();
    let cp_start = Instant::now();
    let cp = m.checkpoint(&a, &original).unwrap();
    let snapshot_ns = cp_start.elapsed().as_nanos();
    let mut fork_ns = Vec::with_capacity(width);
    let mut disposal_ns = Vec::with_capacity(width);
    let mut dispatch_ns = Vec::with_capacity(width * 8);
    let mut children = Vec::with_capacity(width);
    let mut progress = vec![0usize; width];
    let initial = meter::begin_window();
    for _ in 0..width {
        let t = Instant::now();
        let child = if trials {
            let trial = m.trial(&a, &cp, ForkProvider::QualifiedCheckpoint).unwrap();
            assert_eq!(trial.base(), &first.world);
            Sibling::Trial(trial)
        } else {
            let fork = m.fork(&a, &cp).unwrap();
            m.pause(&a, &fork, false).unwrap();
            Sibling::Fork(fork)
        };
        fork_ns.push(t.elapsed().as_nanos());
        children.push(child);
    }
    let post_fork = meter::live() - initial;
    let high = m.pressure().unwrap();
    assert_eq!(high.worlds, width + 1);
    assert_eq!(high.reserved_bytes, reservation * (width + 1));
    assert!(m.fork(&a, &cp).is_err());
    for (i, s) in children.iter().enumerate() {
        let draft = match s {
            Sibling::Trial(t) => m.trial_draft(&a, t).unwrap(),
            Sibling::Fork(w) => m
                .capture(&a, &m.grant_proposals(&a, w, &a).unwrap())
                .unwrap(),
        };
        let patch = draft.prepare(edit(2 + i as i64), [1; 32]).unwrap();
        assert!(m.promote(&a, patch).unwrap().accepted);
    }
    let mut last_rng = 0;
    let mut max_gap = 0;
    for turn in 0..8 {
        let mut same = None;
        for offset in 0..width {
            let i = (offset + turn + seed as usize) % width;
            let events = vec![input(turn as u64 + 2)];
            let start = Instant::now();
            let step = match &children[i] {
                Sibling::Fork(w) => m.step(&a, w, &events).unwrap(),
                Sibling::Trial(t) => {
                    let batch = m.trial_inputs(&a, t, events).unwrap();
                    m.replay_trial(&a, t, batch).unwrap()
                }
            };
            dispatch_ns.push(start.elapsed().as_nanos());
            assert_eq!(step.completed_ticks, 1);
            assert!(step.fault.is_none());
            progress[i] += 1;
            max_gap = max_gap.max(progress.iter().max().unwrap() - progress.iter().min().unwrap());
            let now = match &children[i] {
                Sibling::Fork(w) => m.inspect(&a, w),
                Sibling::Trial(t) => m.inspect_trial(&a, t),
            }
            .unwrap();
            let Value::Record(state) = now.state else {
                panic!()
            };
            assert_eq!(
                state[0],
                Value::I64(1 + (2 + i as i64) * progress[i] as i64)
            );
            assert_eq!(now.effects, "muted_recorded");
            if let Some(other) = same {
                assert_eq!(now.rng, other);
            }
            same = Some(now.rng);
            last_rng = now.rng;
        }
    }
    assert!(max_gap <= 1);
    assert!(progress.iter().all(|v| *v == 8));
    for child in children.drain(..) {
        let t = Instant::now();
        match child {
            Sibling::Fork(w) => {
                m.destroy(&a, &w).unwrap();
                drop(w);
            }
            Sibling::Trial(t) => m.discard_trial(&a, t).unwrap(),
        }
        disposal_ns.push(t.elapsed().as_nanos());
    }
    let after = m.pressure().unwrap();
    assert_eq!(
        (after.worlds, after.reserved_bytes, after.outstanding_quanta),
        (1, reservation, 0)
    );
    let after_bytes = meter::live() - initial;
    let peak = meter::peak() - initial;
    let unchanged = m.inspect(&a, &original).unwrap();
    assert_eq!(unchanged.world, first.world);
    assert_eq!((unchanged.rng, unchanged.state), (first.rng, first.state));
    // Advance the live game only after disposal. The checked random stream
    // must catch up to the exact held sibling cursor.
    for tick in 2..=9 {
        assert_eq!(
            m.step(&a, &original, &[input(tick)])
                .unwrap()
                .completed_ticks,
            1
        );
    }
    assert_eq!(m.inspect(&a, &original).unwrap().rng, last_rng);
    drop(cp);
    m.destroy(&a, &original).unwrap();
    drop(original);
    let end = m.pressure().unwrap();
    assert_eq!(
        (end.worlds, end.reserved_bytes, end.outstanding_quanta),
        (0, 0, 0)
    );
    json!({"trial":trials,"width":width,"seed":seed,"fork_ns":fork_ns,"snapshot_ns":snapshot_ns,"tick_ns":dispatch_ns,
      "dispose_ns":disposal_ns,"reserved":high.reserved_bytes,"live_after_forks":post_fork,"live_after_disposal":after_bytes,
      "peak_delta":peak,"last_rng":last_rng,"progress":progress,"max_gap":max_gap,"final_worlds":end.worlds})
}
fn main() {
    fluxr::telemetry::configure("off").unwrap();
    let repeats = std::env::args()
        .nth(1)
        .map(|s| s.parse::<usize>().unwrap())
        .unwrap_or(8);
    assert!((1..=32).contains(&repeats));
    let root = std::env::var_os("FLUXR_GAME_TEST_ROOT").expect("external fixture root");
    let path = fixture(Path::new(&root), SOURCE);
    let mut samples = Vec::new();
    for r in 0..repeats {
        for w in 0..3 {
            let width = [1, 4, 7][(w + r) % 3];
            let first = (w + r) % 2 == 0;
            for trials in [first, !first] {
                samples.push(sample(&path, 23 + r as u64, width, trials));
            }
        }
    }
    println!("{}", json!({"samples":samples}));
}
