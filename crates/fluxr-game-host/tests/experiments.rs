#[path = "../examples/experiments/fixture.rs"]
mod fixture;
#[path = "../examples/experiments/provider_fixtures.rs"]
mod provider_fixtures;
use fixture::*;
use fluxr::{structured::Value, tasks::Input};
use fluxr_game_host::{experiments::Budget, simulation::Effects};
use std::{collections::BTreeMap, path::PathBuf};
fn root() -> PathBuf {
    std::env::var_os("FLUXR_GAME_TEST_ROOT")
        .expect("external fixture root")
        .into()
}

#[test]
fn four_authenticated_clients_overlap_in_one_process() {
    println!("{}", four_clients(&root()));
}

#[test]
fn trap_quota_destroy_and_nonblocking_control_are_independent() {
    let mut budget = Budget::default();
    budget.lifetime_instructions = 300_000;
    let m = manager(budget);
    let a = client(&m, 0);
    let b = client(&m, 1);
    let path = fixture(&root(), SOURCE);
    let wa = m.create(&a, &path, 1).unwrap();
    let wb = m.create(&b, &path, 2).unwrap();
    let trapped = task(&m, &a, &wa, "spin");
    let good = task(&m, &b, &wb, "step");
    let work = m
        .begin_task(&a, &wa, &trapped, Input::Ready(vec![1]))
        .unwrap();
    std::thread::scope(|s| {
        let t = s.spawn(|| work.execute());
        assert_eq!(m.inspect(&a, &wa).unwrap().world.tick, "0");
        m.pause(&a, &wa, true).unwrap();
        let result = m
            .begin_task(&b, &wb, &good, Input::Ready(vec![3]))
            .unwrap()
            .execute();
        assert!(m.finish_task(&b, &wb, result).unwrap());
        assert!(!m.finish_task(&a, &wa, t.join().unwrap()).unwrap());
    });
    m.pause(&a, &wa, false).unwrap();
    m.pause(&b, &wb, false).unwrap();
    assert_eq!(
        m.step(&a, &wa, &[Default::default()])
            .unwrap()
            .completed_ticks,
        1
    );
    assert_eq!(
        m.step(&a, &wa, &[Default::default()]).unwrap_err().code,
        "resource_limit"
    );
    assert_eq!(
        m.step(&b, &wb, &[Default::default()])
            .unwrap()
            .completed_ticks,
        1
    );
    m.destroy(&a, &wa).unwrap();
    assert!(m.inspect(&a, &wa).is_err());
    assert_eq!(m.inspect(&b, &wb).unwrap().world.tick, "1");
}

#[test]
fn fork_copies_provider_state_and_reissues_handles_without_reinitialization() {
    let m = manager(Budget::default());
    let a = client(&m, 0);
    let b = client(&m, 1);
    let path = fixture(&root(), SOURCE);
    let wa = m.create(&a, &path, 11).unwrap();
    m.configure_checkpoints(&a, &wa, schema(), BTreeMap::new(), true)
        .unwrap();
    let old = native(&m, &a, &wa, CREATE, &[]).unwrap();
    assert_eq!(
        native(&m, &a, &wa, COUNTER, &[old.clone(), Value::I64(7)]).unwrap(),
        Value::I64(48)
    );
    m.pause(&a, &wa, false).unwrap();
    m.step(&a, &wa, &[Default::default()]).unwrap();
    let checkpoint = m.checkpoint(&a, &wa).unwrap();
    assert!(m.fork(&b, &checkpoint).is_err());
    let fork = m.fork(&a, &checkpoint).unwrap();
    let child_checkpoint = m.checkpoint(&a, &fork).unwrap();
    let original = fluxr_game_host::checkpoint::Data::decode(checkpoint.bytes()).unwrap();
    let child = fluxr_game_host::checkpoint::Data::decode(child_checkpoint.bytes()).unwrap();
    use fluxr::game_api::ServiceLifecycle;
    let restore = |bytes: &[u8], name: &str| {
        fluxr_game_host::physics::Physics::stage_restore(
            bytes,
            fluxr::game_api::Owner {
                session_id: "fork-proof".into(),
                world_id: name.into(),
                resource_generation: 1,
            },
            fluxr_game_host::physics::MAX_BYTES,
        )
        .unwrap()
        .world
    };
    assert_eq!(
        restore(&original.world.empty_native, "old")
            .semantic_state()
            .unwrap(),
        restore(&child.world.empty_native, "new")
            .semantic_state()
            .unwrap()
    );
    let before = m.inspect(&a, &wa).unwrap();
    let copy = m.inspect(&a, &fork).unwrap();
    assert_eq!(copy.state, before.state);
    assert_eq!(copy.rng, before.rng);
    assert_ne!(copy.world.session_id, before.world.session_id);
    assert!(native(&m, &a, &fork, COUNTER, &[old.clone(), Value::I64(999)]).is_err());
    let Value::List(handles) = native(&m, &a, &fork, QUERY, &[]).unwrap() else {
        panic!()
    };
    let fresh = handles[0].clone();
    assert_ne!(fresh, old);
    assert_eq!(
        native(&m, &a, &fork, COUNTER, &[fresh.clone(), Value::I64(2)]).unwrap(),
        Value::I64(50)
    );
    assert_eq!(
        native(&m, &a, &wa, COUNTER, &[old.clone(), Value::I64(0)]).unwrap(),
        Value::I64(48)
    );
    native(&m, &a, &fork, DESTROY, &[fresh.clone()]).unwrap();
    let replacement = native(&m, &a, &fork, CREATE, &[]).unwrap();
    assert_ne!(replacement, fresh);
    assert!(native(&m, &a, &fork, COUNTER, &[fresh, Value::I64(1)]).is_err());
    assert!(native(&m, &a, &fork, COUNTER, &[Value::U64(1), Value::I64(1)]).is_err());
    assert!(m.inspect(&b, &wa).is_err());
    m.destroy(&a, &fork).unwrap();
    assert_eq!(
        native(&m, &a, &wa, COUNTER, &[old, Value::I64(1)]).unwrap(),
        Value::I64(49)
    );
}

#[test]
fn delayed_foreign_cancelled_destroyed_and_expired_task_results_reject() {
    let m = manager(Budget::default());
    let a = client(&m, 0);
    let b = client(&m, 1);
    let path = fixture(&root(), SOURCE);
    let wa = m.create(&a, &path, 1).unwrap();
    let wb = m.create(&b, &path, 2).unwrap();
    let id = task(&m, &a, &wa, "step");
    let work = m.begin_task(&a, &wa, &id, Input::Ready(vec![9])).unwrap();
    m.cancel_task(&a, &wa, &id).unwrap();
    assert!(m.finish_task(&a, &wa, work.execute()).is_err());
    let id = task(&m, &a, &wa, "step");
    let work = m.begin_task(&a, &wa, &id, Input::Ready(vec![9])).unwrap();
    assert!(m.finish_task(&b, &wb, work.execute()).is_err());
    let id = task(&m, &a, &wa, "step");
    let work = m.begin_task(&a, &wa, &id, Input::Ready(vec![9])).unwrap();
    m.pause(&a, &wa, false).unwrap();
    m.step(&a, &wa, &[Default::default()]).unwrap();
    assert!(m.finish_task(&a, &wa, work.execute()).is_err());
    let id = task(&m, &a, &wa, "step");
    let work = m.begin_task(&a, &wa, &id, Input::Ready(vec![9])).unwrap();
    m.revoke(&a).unwrap();
    assert!(m.finish_task(&a, &wa, work.execute()).is_err());
    assert!(m.inspect(&a, &wa).is_err());
    assert!(m.inspect(&b, &wb).is_ok());
    let id = task(&m, &b, &wb, "step");
    let work = m.begin_task(&b, &wb, &id, Input::Ready(vec![9])).unwrap();
    m.destroy(&b, &wb).unwrap();
    assert!(m.finish_task(&b, &wb, work.execute()).is_err());
}

#[test]
fn same_base_promotions_conflict_and_rebase_requires_new_validation() {
    let m = manager(Budget::default());
    let owner = client(&m, 0);
    let a = client(&m, 1);
    let b = client(&m, 2);
    let world = m.create(&owner, &fixture(&root(), SOURCE), 1).unwrap();
    let ta = m.grant_proposals(&owner, &world, &a).unwrap();
    let tb = m.grant_proposals(&owner, &world, &b).unwrap();
    assert!(m.capture(&b, &ta).is_err());
    assert!(m.inspect(&a, &world).is_err());
    let pa = m
        .capture(&a, &ta)
        .unwrap()
        .prepare(edit(7), [1; 32])
        .unwrap();
    let pb = m
        .capture(&b, &tb)
        .unwrap()
        .prepare(edit(9), [1; 32])
        .unwrap();
    assert!(m.promote(&a, pa).unwrap().accepted);
    let conflict = m.promote(&b, pb).unwrap();
    assert!(!conflict.accepted);
    assert!(conflict.conflict.is_some());
    let rebased = m
        .capture(&b, &tb)
        .unwrap()
        .prepare(edit(9), [1; 32])
        .unwrap();
    assert!(m.promote(&b, rebased).unwrap().accepted);
    m.pause(&owner, &world, false).unwrap();
    m.step(&owner, &world, &[Default::default()]).unwrap();
    let Value::Record(state) = m.inspect(&owner, &world).unwrap().state else {
        panic!()
    };
    assert_eq!(state[0], Value::I64(9));
}

#[test]
fn prolonged_lifecycle_global_and_retired_capabilities_remain_bounded() {
    let mut budget = Budget::default();
    budget.worlds = 2;
    let reserved = budget.world_reservation();
    budget.global_reserved_bytes = 2 * reserved;
    let m = manager(budget);
    let a = client(&m, 0);
    let b = client(&m, 1);
    let path = fixture(&root(), SOURCE);
    for _ in 0..60 {
        let w = m.create(&a, &path, 3).unwrap();
        m.configure_checkpoints(&a, &w, schema(), BTreeMap::new(), true)
            .unwrap();
        let checkpoint = m.checkpoint(&a, &w).unwrap();
        let fork = m.fork(&a, &checkpoint).unwrap();
        let target = m.grant_proposals(&a, &fork, &a).unwrap();
        let patch = m
            .capture(&a, &target)
            .unwrap()
            .prepare(edit(5), [2; 32])
            .unwrap();
        assert!(m.promote(&a, patch).unwrap().accepted);
        m.pause(&a, &fork, false).unwrap();
        m.step(&a, &fork, &[Default::default()]).unwrap();
        assert_eq!(m.pressure().unwrap().reserved_bytes, 2 * reserved);
        assert!(m.create(&b, &path, 1).is_err());
        m.destroy(&a, &fork).unwrap();
        m.destroy(&a, &w).unwrap();
        drop(fork);
        drop(target);
        drop(w);
        assert_eq!(m.pressure().unwrap().worlds, 1); // retained checkpoint still charged
        drop(checkpoint);
        assert_eq!(m.pressure().unwrap().reserved_bytes, 0);
    }
    assert_eq!(m.pressure().unwrap().rejected, 60);
}

#[test]
fn effects_are_muted_and_interactive_selection_is_explicit() {
    let m = manager(Budget::default());
    let a = client(&m, 0);
    let path = fixture(&root(), SOURCE);
    let wa = m.create(&a, &path, 1).unwrap();
    let wb = m.create(&a, &path, 2).unwrap();
    m.pause(&a, &wa, false).unwrap();
    m.pause(&a, &wb, false).unwrap();
    let receipt = m.step(&a, &wa, &[Default::default()]).unwrap();
    assert_eq!(receipt.ticks[0].draw_intents, 1);
    let state = m.inspect(&a, &wa).unwrap().state;
    let mut effects = Effects::headless();
    assert!(m.present(&a, &wa, &mut effects).is_err());
    m.select_interactive(&a, &wa).unwrap();
    m.present(&a, &wa, &mut effects).unwrap();
    assert_eq!(m.inspect(&a, &wa).unwrap().state, state);
    assert!(m.present(&a, &wb, &mut effects).is_err());
    m.select_interactive(&a, &wb).unwrap();
    m.present(&a, &wb, &mut effects).unwrap();
}

#[test]
fn unsupported_production_forks_reject_and_zero_native_jobs_is_enforced() {
    let m = manager(Budget::default());
    let a = client(&m, 0);
    let path = fixture(&root(), SOURCE);
    let w = m.create(&a, &path, 1).unwrap();
    m.configure_checkpoints(&a, &w, schema(), BTreeMap::new(), true)
        .unwrap();
    let request = "fluxr 1\npub op 0 uint ret host game_asset_request uint 1 uint 77u";
    assert!(
        native(&m, &a, &w, request, &[])
            .unwrap_err()
            .message
            .contains("game_permission")
    );
    let restored = m.checkpoint(&a, &w).unwrap();
    m.rollback(&a, &w, &restored).unwrap();
    assert!(
        native(&m, &a, &w, request, &[])
            .unwrap_err()
            .message
            .contains("game_permission")
    );
    for provider in [
        fluxr_game_host::experiments::ForkProvider::ProductionPhysics,
        fluxr_game_host::experiments::ForkProvider::ProductionAssets,
    ] {
        let cp = m.checkpoint(&a, &w).unwrap();
        assert_eq!(
            m.fork_with_provider(&a, &cp, provider).err().unwrap().code,
            "unsupported_checkpoint_capability"
        );
    }
    // FLX-019 excludes actual production service closures, even when a
    // conformance provider is attached. It cannot certify native physics.
    let source = SOURCE.replace("pub game_init 0 record Game ret new Game 2 0 1u", "pub game_init 0 record Game do 1 entity uint 2 set entity host game_entity_create uint 4 int 0 float 0f float 0f float 0f ret new Game 2 0 entity");
    let p = fixture(&root(), &source);
    let mut manifest: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&p).unwrap()).unwrap();
    manifest["required_capabilities"] = serde_json::json!([
        "render.primitives",
        "game_random_next",
        "game_entity_create"
    ]);
    std::fs::write(&p, serde_json::to_vec(&manifest).unwrap()).unwrap();
    let native_world = m.create(&a, &p, 2).unwrap();
    m.configure_checkpoints(&a, &native_world, schema(), BTreeMap::new(), true)
        .unwrap();
    assert_eq!(
        m.checkpoint(&a, &native_world).err().unwrap().code,
        "unsupported_checkpoint_capability"
    );
}

#[test]
fn shared_provider_fixture_uses_actual_conformance_and_rapier_bodies() {
    provider_fixtures::isolation::<fluxr::game_api::conformance::MemoryService>();
    provider_fixtures::isolation::<fluxr_game_host::physics::Physics>();
}

#[test]
fn actual_expiry_and_foreign_broker_capabilities_reject() {
    let mut budget = Budget::default();
    budget.session_ttl = std::time::Duration::from_secs(1);
    let m = manager(budget);
    let a = client(&m, 0);
    let w = m.create(&a, &fixture(&root(), SOURCE), 1).unwrap();
    let id = task(&m, &a, &w, "step");
    let work = m.begin_task(&a, &w, &id, Input::Ready(vec![99])).unwrap();
    let foreign = manager(Budget::default());
    assert!(foreign.inspect(&a, &w).is_err());
    std::thread::sleep(std::time::Duration::from_millis(1100));
    m.reap().unwrap();
    assert_eq!(
        m.finish_task(&a, &w, work.execute()).unwrap_err().code,
        "expired_session"
    );
    assert_eq!(m.inspect(&a, &w).unwrap_err().code, "expired_session");
}

#[test]
fn reset_preserves_other_world_and_invalidates_old_results() {
    let m = manager(Budget::default());
    let a = client(&m, 0);
    let path = fixture(&root(), SOURCE);
    let wa = m.create(&a, &path, 1).unwrap();
    let wb = m.create(&a, &path, 2).unwrap();
    let id = task(&m, &a, &wa, "step");
    let work = m.begin_task(&a, &wa, &id, Input::Ready(vec![1])).unwrap();
    m.pause(&a, &wa, false).unwrap();
    m.step(&a, &wa, &[Default::default()]).unwrap();
    m.reset(&a, &wa).unwrap();
    assert_eq!(m.inspect(&a, &wa).unwrap().world.tick, "0");
    assert!(m.finish_task(&a, &wa, work.execute()).is_err());
    assert_eq!(m.inspect(&a, &wb).unwrap().world.tick, "0");
}

#[test]
fn fork_copies_task_continuations_with_fresh_contexts_and_charge_floors() {
    let m = manager(Budget::default());
    let a = client(&m, 0);
    let path = fixture(&root(), SOURCE);
    let w = m.create(&a, &path, 3).unwrap();
    let id = task(&m, &a, &w, "step");
    let work = m.begin_task(&a, &w, &id, Input::Ready(vec![3])).unwrap();
    assert!(m.finish_task(&a, &w, work.execute()).unwrap());
    m.configure_checkpoints(
        &a,
        &w,
        schema(),
        BTreeMap::from([(id.clone(), task_schema())]),
        true,
    )
    .unwrap();
    let checkpoint = m.checkpoint(&a, &w).unwrap();
    let copy = m.fork(&a, &checkpoint).unwrap();
    let fork_checkpoint = m.checkpoint(&a, &copy).unwrap();
    let original_image = fluxr_game_host::checkpoint::Data::decode(checkpoint.bytes()).unwrap();
    let fork_image = fluxr_game_host::checkpoint::Data::decode(fork_checkpoint.bytes()).unwrap();
    assert_eq!(
        original_image
            .tasks
            .values()
            .next()
            .unwrap()
            .charged_instructions,
        fork_image
            .tasks
            .values()
            .next()
            .unwrap()
            .charged_instructions
    );
    let old = m.inspect(&a, &w).unwrap();
    let new = m.inspect(&a, &copy).unwrap();
    assert_ne!(old.world.session_id, new.world.session_id);
    assert!(new.tasks[0].task_generation > old.tasks[0].task_generation);
    let next = m
        .begin_task(&a, &copy, &new.tasks[0].task_id, Input::Ready(vec![8]))
        .unwrap();
    assert!(m.finish_task(&a, &copy, next.execute()).unwrap());
    assert_eq!(m.inspect(&a, &w).unwrap().tasks[0], old.tasks[0]);
}

#[test]
fn task_session_agent_revision_checkpoint_and_output_limits_are_enforced() {
    let path = fixture(&root(), SOURCE);
    let m = manager(Budget::default());
    let a = client(&m, 0);
    let oversized = fixture(
        &root(),
        &SOURCE.replace("ret new Game 2 0 1u", "ret new Game 2 div 1 0 1u"),
    );
    let mut declaration: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&oversized).unwrap()).unwrap();
    declaration["frame_cells"] = 65_537.into();
    std::fs::write(&oversized, serde_json::to_vec(&declaration).unwrap()).unwrap();
    assert_eq!(
        m.create(&a, &oversized, 1).err().unwrap().code,
        "resource_limit"
    );
    let mut budget = Budget::default();
    budget.sessions = 1;
    let m = manager(budget);
    let _a = client(&m, 0);
    assert!(m.authenticate("agent_1", b"fixture-only-secret-1").is_err());

    let mut budget = Budget::default();
    budget.worlds_per_agent = 1;
    budget.coordinator.tasks = 1;
    budget.task_admission.tasks_per_world = 1;
    budget.task_admission.tasks_per_owner = 1;
    budget.revisions = 1;
    budget.checkpoints = 1;
    let m = manager(budget);
    let a = client(&m, 0);
    let b = client(&m, 1);
    let wa = m.create(&a, &path, 1).unwrap();
    assert!(m.create(&a, &path, 2).is_err());
    let wb = m.create(&b, &path, 3).unwrap();
    let id = task(&m, &a, &wa, "step");
    assert!(
        m.admit_task(
            &a,
            &wa,
            "step".into(),
            fluxr::tasks::step::StateSchema {
                id: "counter@v1".into(),
                tag: 17,
                cells: 1
            },
            fluxr::tasks::step::State {
                schema_id: "counter@v1".into(),
                cells: vec![0]
            }
        )
        .is_err()
    );
    let target = m.grant_proposals(&a, &wa, &a).unwrap();
    let draft = m.capture(&a, &target).unwrap();
    drop(draft);
    assert!(m.capture(&a, &target).is_err());
    m.configure_checkpoints(
        &a,
        &wa,
        schema(),
        BTreeMap::from([(id, task_schema())]),
        false,
    )
    .unwrap();
    let checkpoint = m.checkpoint(&a, &wa).unwrap();
    assert!(m.checkpoint(&a, &wa).is_err());
    drop(checkpoint);
    assert!(m.inspect(&a, &wa).unwrap().rejected >= 2);
    assert_eq!(m.inspect(&b, &wb).unwrap().world.tick, "0");

    let mut budget = Budget::default();
    budget.output_bytes = 1024;
    let m = manager(budget);
    let a = client(&m, 0);
    let w = m.create(&a, &path, 1).unwrap();
    m.configure_checkpoints(&a, &w, schema(), BTreeMap::new(), false)
        .unwrap();
    m.pause(&a, &w, false).unwrap();
    assert_eq!(
        m.step(&a, &w, &[Default::default()]).unwrap_err().code,
        "resource_limit"
    );
    let cp = m.checkpoint(&a, &w).unwrap();
    assert_eq!(
        fluxr_game_host::checkpoint::Data::decode(cp.bytes())
            .unwrap()
            .world
            .pin
            .tick,
        0
    );
}

#[test]
fn manager_state_transition_reuses_qualified_migration_and_rejects_foreign_world() {
    use fluxr_game_host::{
        migration::{Cancellation, Migration, Progress},
        state_schema::{Field, Schema, Shape},
    };
    let m = manager(Budget::default());
    let a = client(&m, 0);
    let path = fixture(&root(), SOURCE);
    let w = m.create(&a, &path, 1).unwrap();
    let peer = m.create(&a, &path, 2).unwrap();
    m.configure_checkpoints(&a, &w, schema(), BTreeMap::new(), false)
        .unwrap();
    let new_schema = Schema {
        id: "counter@v2".into(),
        shape: Shape::Record(vec![
            Field {
                name: "score".into(),
                shape: Shape::I64,
            },
            Field {
                name: "roll".into(),
                shape: Shape::U64,
            },
            Field {
                name: "bonus".into(),
                shape: Shape::I64,
            },
        ]),
    };
    let prepare = || {
        Migration::prepare(
            include_str!("../examples/state-migration/game-migration.fluxr"),
            "migrate",
            schema(),
            new_schema.clone(),
            fluxr::structured::Limits {
                instructions: 1000,
                cells: 1024,
                frames: 64,
            },
        )
        .unwrap()
    };
    let plan = m
        .transition_capture(&a, &w)
        .unwrap()
        .prepare(
            include_str!("../examples/state-migration/new.fluxr"),
            prepare(),
            BTreeMap::new(),
        )
        .unwrap();
    assert!(
        m.migrate(
            &a,
            &peer,
            plan,
            &Cancellation::default(),
            &Progress::default()
        )
        .is_err()
    );
    let plan = m
        .transition_capture(&a, &w)
        .unwrap()
        .prepare(
            include_str!("../examples/state-migration/new.fluxr"),
            prepare(),
            BTreeMap::new(),
        )
        .unwrap();
    m.pause(&a, &w, false).unwrap();
    m.step(&a, &w, &[Default::default()]).unwrap();
    m.migrate(&a, &w, plan, &Cancellation::default(), &Progress::default())
        .unwrap();
    let value = m.inspect(&a, &w).unwrap();
    assert_eq!(value.world.state_schema_id, "counter@v2");
    let Value::Record(state) = value.state else {
        panic!()
    };
    assert_eq!(state[0], Value::I64(1));
    assert_eq!(state[2], Value::I64(9));
    assert_eq!(
        m.inspect(&a, &peer).unwrap().world.state_schema_id,
        "counter@v1"
    );
}

#[test]
fn one_principal_cannot_consume_all_quanta_or_bypass_quota_by_reauthenticating() {
    let m = manager(Budget::default());
    let a = client(&m, 0);
    let again = client(&m, 0);
    let b = client(&m, 1);
    let path = fixture(&root(), SOURCE);
    let wa = m.create(&a, &path, 1).unwrap();
    let second = m.create(&again, &path, 2).unwrap();
    let wb = m.create(&b, &path, 3).unwrap();
    let first = task(&m, &a, &wa, "step");
    let next = task(&m, &a, &wa, "step");
    let denied = task(&m, &again, &second, "step");
    let work1 = m
        .begin_task(&a, &wa, &first, Input::Ready(vec![1]))
        .unwrap();
    let work2 = m.begin_task(&a, &wa, &next, Input::Ready(vec![1])).unwrap();
    assert!(
        m.begin_task(&again, &second, &denied, Input::Ready(vec![1]))
            .is_err()
    );
    assert_eq!(m.pressure().unwrap().outstanding_quanta, 2);
    let observation = m.inspect(&a, &wa).unwrap();
    assert_eq!(observation.outstanding_quanta, 2);
    assert_eq!(observation.agent_outstanding_quanta, 2);
    let peer = task(&m, &b, &wb, "step");
    let work = m.begin_task(&b, &wb, &peer, Input::Ready(vec![1])).unwrap();
    assert!(m.finish_task(&b, &wb, work.execute()).unwrap());
    m.destroy(&a, &wa).unwrap();
    m.pause(&b, &wb, false).unwrap();
    assert_eq!(
        m.step(&b, &wb, &[Default::default()])
            .unwrap()
            .completed_ticks,
        1
    );
    assert!(m.finish_task(&a, &wa, work1.execute()).is_err());
    drop(work2);
    assert_eq!(m.pressure().unwrap().outstanding_quanta, 0);
}
