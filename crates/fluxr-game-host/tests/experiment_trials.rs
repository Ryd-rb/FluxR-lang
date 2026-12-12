#[path = "../examples/experiments/fixture.rs"]
mod fixture;
use fixture::*;
use fluxr::{
    structured::Value,
    tasks::{
        Input,
        step::{State, StateSchema},
    },
};
use fluxr_game_host::{
    experiments::{Budget, Client, ForkProvider, Manager, trials::Trial},
    input::{BoundaryEvent, InputSnapshot},
};
use std::{collections::BTreeMap, path::PathBuf, sync::Arc};

fn root() -> PathBuf {
    std::env::var_os("FLUXR_GAME_TEST_ROOT")
        .expect("external fixture root")
        .into()
}
fn budget() -> Budget {
    let mut budget = Budget::default();
    budget.worlds_per_agent = 4;
    budget.bytes_per_agent = budget.global_reserved_bytes;
    budget.task_admission.tasks_per_owner = 32;
    budget
}
fn input(held: u64, previous: u64, sequence: u64) -> InputSnapshot {
    InputSnapshot {
        held,
        pressed: held & !previous,
        released: previous & !held,
        events: if sequence == 0 {
            vec![]
        } else {
            vec![BoundaryEvent {
                sequence,
                kind: "boundary".into(),
                value: 1,
            }]
        },
        ..Default::default()
    }
}
fn admit(m: &Manager, c: &Client, trial: &Trial) -> String {
    m.admit_trial_task(
        c,
        trial,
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
    )
    .unwrap()
}

#[test]
fn pinned_siblings_replay_and_abandoned_random_streams_leave_live_unchanged() {
    let m = manager(budget());
    let c = client(&m, 0);
    let live = m.create(&c, &fixture(&root(), SOURCE), 19).unwrap();
    m.configure_checkpoints(&c, &live, schema(), BTreeMap::new(), false)
        .unwrap();
    m.pause(&c, &live, false).unwrap();
    m.step(&c, &live, &[input(1, 0, 7)]).unwrap();
    let base = m.inspect(&c, &live).unwrap();
    let checkpoint = m.checkpoint(&c, &live).unwrap();
    m.step(&c, &live, &[input(1, 1, 8)]).unwrap();
    let live_before = m.inspect(&c, &live).unwrap();
    let a = m
        .trial(&c, &checkpoint, ForkProvider::QualifiedCheckpoint)
        .unwrap();
    let b = m
        .trial(&c, &checkpoint, ForkProvider::QualifiedCheckpoint)
        .unwrap();
    assert_eq!(a.base(), &base.world);
    assert_eq!(b.base(), &base.world);
    assert_ne!(a.base(), &live_before.world);
    let old = m.inspect_trial(&c, &a).unwrap();
    let read = m.inspect_trial(&c, &a).unwrap();
    let (Value::Record(x), Value::Record(y)) = (&old.state, &read.state) else {
        panic!()
    };
    assert!(Arc::ptr_eq(x, y)); // Read-only observations share the existing root.
    let patch = m
        .trial_draft(&c, &a)
        .unwrap()
        .prepare(edit(7), [3; 32])
        .unwrap();
    assert!(m.promote(&c, patch).unwrap().accepted);
    let replay = vec![input(1, 1, 8), input(0, 1, 9)];
    let pa = m.trial_inputs(&c, &a, replay.clone()).unwrap();
    let pb = m.trial_inputs(&c, &b, replay.clone()).unwrap();
    let ra = m.replay_trial(&c, &a, pa).unwrap();
    let rb = m.replay_trial(&c, &b, pb).unwrap();
    assert_eq!(ra.completed_ticks, 2);
    assert_eq!(rb.completed_ticks, 2);
    assert!(ra.ticks.iter().all(|t| t.draw_intents == 1));
    let va = m.inspect_trial(&c, &a).unwrap();
    let vb = m.inspect_trial(&c, &b).unwrap();
    assert_ne!(va.state, vb.state);
    assert_eq!(va.rng, vb.rng);
    assert_eq!(va.effects, "muted_recorded");
    assert_eq!(old.state, base.state); // Held observation is immutable after writes.
    let more = m.trial_inputs(&c, &a, vec![input(0, 0, 10)]).unwrap();
    m.replay_trial(&c, &a, more).unwrap();
    m.discard_trial(&c, a).unwrap();
    m.discard_trial(&c, b).unwrap();
    let live_after = m.inspect(&c, &live).unwrap();
    assert_eq!(live_after.world, live_before.world);
    assert_eq!(live_after.state, live_before.state);
    assert_eq!(live_after.rng, live_before.rng);
    let repeated = m
        .trial(&c, &checkpoint, ForkProvider::QualifiedCheckpoint)
        .unwrap();
    let plan = m.trial_inputs(&c, &repeated, replay).unwrap();
    let rr = m.replay_trial(&c, &repeated, plan).unwrap();
    assert_eq!(
        rb.ticks
            .iter()
            .map(|t| &t.semantic_hash)
            .collect::<Vec<_>>(),
        rr.ticks
            .iter()
            .map(|t| &t.semantic_hash)
            .collect::<Vec<_>>()
    );
    m.step(&c, &live, &[input(0, 1, 9)]).unwrap();
    let live_next = m.inspect(&c, &live).unwrap();
    assert_eq!(live_next.state, vb.state);
    assert_eq!(live_next.rng, vb.rng);
}

#[test]
fn continuation_batches_validate_all_inputs_and_hold_one_lease() {
    let m = manager(budget());
    let c = client(&m, 0);
    let live = m.create(&c, &fixture(&root(), SOURCE), 5).unwrap();
    m.configure_checkpoints(&c, &live, schema(), BTreeMap::new(), false)
        .unwrap();
    m.pause(&c, &live, false).unwrap();
    m.step(&c, &live, &[input(1, 0, 10)]).unwrap();
    let checkpoint = m.checkpoint(&c, &live).unwrap();
    let trial = m
        .trial(&c, &checkpoint, ForkProvider::QualifiedCheckpoint)
        .unwrap();
    let before = m.inspect_trial(&c, &trial).unwrap();
    assert_eq!(
        m.trial_inputs(&c, &trial, vec![input(1, 0, 11)])
            .err()
            .unwrap()
            .code,
        "input"
    );
    assert_eq!(
        m.trial_inputs(&c, &trial, vec![input(1, 1, 10)])
            .err()
            .unwrap()
            .code,
        "input"
    );
    assert_eq!(
        m.trial_inputs(&c, &trial, vec![input(1, 1, 11), input(0, 0, 12)])
            .err()
            .unwrap()
            .code,
        "input"
    );
    assert_eq!(
        m.trial_inputs(&c, &trial, vec![]).err().unwrap().code,
        "resource_limit"
    );
    assert_eq!(
        m.trial_inputs(&c, &trial, vec![Default::default(); 257])
            .err()
            .unwrap()
            .code,
        "resource_limit"
    );
    assert_eq!(
        m.trial_inputs(&c, &trial, vec![Default::default(); 161])
            .err()
            .unwrap()
            .code,
        "resource_limit"
    );
    let after = m.inspect_trial(&c, &trial).unwrap();
    assert_eq!(before.world, after.world);
    assert_eq!(before.charged_instructions, after.charged_instructions);
    let batch = vec![input(1, 1, 11), input(0, 1, 12)];
    let plan = m.trial_inputs(&c, &trial, batch.clone()).unwrap();
    assert_eq!(plan.start(), &before.world);
    assert_eq!(plan.len(), 2);
    assert!(!plan.is_empty());
    assert_eq!(
        m.trial_inputs(&c, &trial, batch.clone())
            .err()
            .unwrap()
            .code,
        "busy"
    );
    drop(plan);
    let plan = m.trial_inputs(&c, &trial, batch).unwrap();
    assert_eq!(m.replay_trial(&c, &trial, plan).unwrap().completed_ticks, 2);
    assert_eq!(m.inspect_trial(&c, &trial).unwrap().world.tick, "3");
    let next = m.trial_inputs(&c, &trial, vec![input(0, 0, 13)]).unwrap();
    assert_eq!(m.replay_trial(&c, &trial, next).unwrap().completed_ticks, 1);
}

#[test]
fn prepared_pin_and_world_are_exact_and_rejection_releases_lease() {
    let m = manager(budget());
    let c = client(&m, 0);
    let foreign = client(&m, 1);
    let live = m.create(&c, &fixture(&root(), SOURCE), 7).unwrap();
    m.configure_checkpoints(&c, &live, schema(), BTreeMap::new(), false)
        .unwrap();
    let checkpoint = m.checkpoint(&c, &live).unwrap();
    assert_eq!(
        m.trial(&foreign, &checkpoint, ForkProvider::QualifiedCheckpoint)
            .err()
            .unwrap()
            .code,
        "foreign_world"
    );
    let a = m
        .trial(&c, &checkpoint, ForkProvider::QualifiedCheckpoint)
        .unwrap();
    let b = m
        .trial(&c, &checkpoint, ForkProvider::QualifiedCheckpoint)
        .unwrap();
    assert_eq!(
        m.cancel_trial(&foreign, &a).unwrap_err().code,
        "foreign_world"
    );
    let plan = m.trial_inputs(&c, &a, vec![Default::default()]).unwrap();
    assert_eq!(
        m.replay_trial(&c, &b, plan).unwrap_err().code,
        "foreign_world"
    );
    let plan = m.trial_inputs(&c, &a, vec![Default::default()]).unwrap();
    let patch = m
        .trial_draft(&c, &a)
        .unwrap()
        .prepare(edit(3), [1; 32])
        .unwrap();
    assert!(m.promote(&c, patch).unwrap().accepted);
    let before = m.inspect_trial(&c, &a).unwrap();
    assert_eq!(
        m.replay_trial(&c, &a, plan).unwrap_err().code,
        "state_conflict"
    );
    let after = m.inspect_trial(&c, &a).unwrap();
    assert_eq!(after.world, before.world);
    assert_eq!(after.charged_instructions, before.charged_instructions);
    let plan = m.trial_inputs(&c, &a, vec![Default::default()]).unwrap();
    m.replay_trial(&c, &a, plan).unwrap();
    let patch = m
        .trial_draft(&c, &a)
        .unwrap()
        .prepare(edit(9), [1; 32])
        .unwrap();
    m.cancel_trial(&c, &a).unwrap();
    assert_eq!(m.promote(&c, patch).err().unwrap().code, "expired_world");
    assert_eq!(m.inspect(&c, &live).unwrap().world.tick, "0");
}

#[test]
fn cancelled_and_delayed_task_results_keep_reservations_until_drop() {
    let mut bounds = budget();
    bounds.worlds = 2;
    let reserved = bounds.world_reservation();
    let m = manager(bounds);
    let c = client(&m, 0);
    let peer = client(&m, 1);
    let path = fixture(&root(), SOURCE);
    let live = m.create(&c, &path, 3).unwrap();
    m.configure_checkpoints(&c, &live, schema(), BTreeMap::new(), false)
        .unwrap();
    let checkpoint = m.checkpoint(&c, &live).unwrap();
    let trial = m
        .trial(&c, &checkpoint, ForkProvider::QualifiedCheckpoint)
        .unwrap();
    let id = admit(&m, &c, &trial);
    let work = m
        .begin_trial_task(&c, &trial, &id, Input::Ready(vec![4]))
        .unwrap();
    m.cancel_trial_task(&c, &trial, &id).unwrap();
    assert!(m.finish_trial_task(&c, &trial, work.execute()).is_err());
    let id = admit(&m, &c, &trial);
    let work = m
        .begin_trial_task(&c, &trial, &id, Input::Ready(vec![5]))
        .unwrap();
    let plan = m
        .trial_inputs(&c, &trial, vec![Default::default()])
        .unwrap();
    m.cancel_trial(&c, &trial).unwrap();
    assert_eq!(
        m.replay_trial(&c, &trial, plan).unwrap_err().code,
        "expired_world"
    );
    assert_eq!(m.pressure().unwrap().outstanding_quanta, 1);
    assert_eq!(m.pressure().unwrap().reserved_bytes, 2 * reserved);
    let result = work.execute();
    assert_eq!(
        m.finish_trial_task(&c, &trial, result).unwrap_err().code,
        "expired_world"
    );
    let id = "unavailable";
    assert_eq!(
        m.begin_trial_task(&c, &trial, id, Input::Ready(vec![]))
            .err()
            .unwrap()
            .code,
        "expired_world"
    );
    drop(trial);
    assert_eq!(m.pressure().unwrap().worlds, 1);
    let trial = m
        .trial(&c, &checkpoint, ForkProvider::QualifiedCheckpoint)
        .unwrap();
    let id = admit(&m, &c, &trial);
    let work = m
        .begin_trial_task(&c, &trial, &id, Input::Ready(vec![6]))
        .unwrap();
    drop(trial); // Drop cancels, even without explicit disposal.
    assert_eq!(m.pressure().unwrap().worlds, 2);
    assert_eq!(
        m.create(&peer, &path, 4).err().unwrap().code,
        "resource_limit"
    );
    let result = work.execute();
    assert_eq!(m.pressure().unwrap().outstanding_quanta, 1);
    drop(result);
    assert_eq!(m.pressure().unwrap().outstanding_quanta, 0);
    assert_eq!(m.pressure().unwrap().worlds, 1);
    let plan_owner = m
        .trial(&c, &checkpoint, ForkProvider::QualifiedCheckpoint)
        .unwrap();
    let plan = m
        .trial_inputs(&c, &plan_owner, vec![Default::default()])
        .unwrap();
    drop(plan_owner);
    assert_eq!(m.pressure().unwrap().worlds, 2);
    drop(plan);
    assert_eq!(m.pressure().unwrap().worlds, 1);
    let grant_owner = m
        .trial(&c, &checkpoint, ForkProvider::QualifiedCheckpoint)
        .unwrap();
    let draft = m.trial_draft(&c, &grant_owner).unwrap();
    drop(grant_owner);
    assert_eq!(m.pressure().unwrap().worlds, 2);
    let proposal = draft.prepare(edit(9), [2; 32]).unwrap();
    assert_eq!(m.promote(&c, proposal).err().unwrap().code, "expired_world");
    assert_eq!(m.pressure().unwrap().worlds, 1);
    assert_eq!(m.inspect(&c, &live).unwrap().world.tick, "0");
}

#[test]
fn sibling_quota_exhaustion_preserves_other_principal_progress() {
    let mut bounds = budget();
    bounds.lifetime_instructions = 300_000;
    let m = manager(bounds);
    let c = client(&m, 0);
    let peer = client(&m, 1);
    let path = fixture(&root(), SOURCE);
    let live = m.create(&c, &path, 3).unwrap();
    let independent = m.create(&peer, &path, 4).unwrap();
    m.configure_checkpoints(&c, &live, schema(), BTreeMap::new(), false)
        .unwrap();
    let checkpoint = m.checkpoint(&c, &live).unwrap();
    let a = m
        .trial(&c, &checkpoint, ForkProvider::QualifiedCheckpoint)
        .unwrap();
    let b = m
        .trial(&c, &checkpoint, ForkProvider::QualifiedCheckpoint)
        .unwrap();
    let ia = admit(&m, &c, &a);
    let ib = admit(&m, &c, &b);
    let wa = m
        .begin_trial_task(&c, &a, &ia, Input::Ready(vec![1]))
        .unwrap();
    let wb = m
        .begin_trial_task(&c, &b, &ib, Input::Ready(vec![2]))
        .unwrap();
    assert_eq!(m.pressure().unwrap().outstanding_quanta, 2);
    let plan = m.trial_inputs(&c, &a, vec![Default::default()]).unwrap();
    assert_eq!(
        m.replay_trial(&c, &a, plan).unwrap_err().code,
        "resource_limit"
    );
    m.pause(&peer, &independent, false).unwrap();
    assert_eq!(
        m.step(&peer, &independent, &[Default::default()])
            .unwrap()
            .completed_ticks,
        1
    );
    assert!(m.finish_trial_task(&c, &a, wa.execute()).unwrap());
    assert!(m.finish_trial_task(&c, &b, wb.execute()).unwrap());
    let plan = m.trial_inputs(&c, &a, vec![Default::default()]).unwrap();
    assert_eq!(
        m.replay_trial(&c, &a, plan).unwrap_err().code,
        "resource_limit"
    );
    let plan = m.trial_inputs(&c, &b, vec![Default::default()]).unwrap();
    assert_eq!(m.replay_trial(&c, &b, plan).unwrap().completed_ticks, 1);
    assert_eq!(m.inspect(&c, &live).unwrap().world.tick, "0");
}

#[test]
fn trial_outcomes_require_fresh_validated_live_world_publication() {
    let m = manager(budget());
    let c = client(&m, 0);
    let live = m.create(&c, &fixture(&root(), SOURCE), 7).unwrap();
    m.configure_checkpoints(&c, &live, schema(), BTreeMap::new(), false)
        .unwrap();
    let checkpoint = m.checkpoint(&c, &live).unwrap();
    let trial = m
        .trial(&c, &checkpoint, ForkProvider::QualifiedCheckpoint)
        .unwrap();
    let patch = m
        .trial_draft(&c, &trial)
        .unwrap()
        .prepare(edit(7), [1; 32])
        .unwrap();
    assert!(m.promote(&c, patch).unwrap().accepted);
    let plan = m
        .trial_inputs(&c, &trial, vec![Default::default()])
        .unwrap();
    m.replay_trial(&c, &trial, plan).unwrap();
    assert_ne!(
        m.inspect_trial(&c, &trial).unwrap().state,
        m.inspect(&c, &live).unwrap().state
    );
    let target = m.grant_proposals(&c, &live, &c).unwrap();
    let stale = m
        .capture(&c, &target)
        .unwrap()
        .prepare(edit(7), [1; 32])
        .unwrap();
    let other = m
        .capture(&c, &target)
        .unwrap()
        .prepare(edit(3), [1; 32])
        .unwrap();
    assert!(m.promote(&c, other).unwrap().accepted);
    assert!(!m.promote(&c, stale).unwrap().accepted);
    let reviewed = m
        .capture(&c, &target)
        .unwrap()
        .prepare(edit(7), [1; 32])
        .unwrap();
    assert!(m.promote(&c, reviewed).unwrap().accepted);
    m.discard_trial(&c, trial).unwrap();
    m.pause(&c, &live, false).unwrap();
    m.step(&c, &live, &[Default::default()]).unwrap();
    let Value::Record(state) = m.inspect(&c, &live).unwrap().state else {
        panic!()
    };
    assert_eq!(state[0], Value::I64(7));
}
