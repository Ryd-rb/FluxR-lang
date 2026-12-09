use fluxr::game_api::{conformance::*, *};
use fluxr::runtime::{Limits, Runtime, Value};
use std::sync::{Arc, Mutex};

fn owner(world: &str, generation: u64) -> Owner {
    Owner {
        session_id: "session-test".into(),
        world_id: world.into(),
        resource_generation: generation,
    }
}
fn world(name: &str) -> MemoryService {
    MemoryService::new(owner(name, 1), 0x1234).unwrap()
}
fn create(world: &mut MemoryService) -> Handle {
    Client::new(world)
        .game_entity_create(7, 1., 2., 3.)
        .unwrap()
}
fn snapshot(world: &MemoryService) -> Vec<u8> {
    ServiceLifecycle::snapshot(world, MAX_CHECKPOINT_BYTES).unwrap()
}

#[test]
fn generated_catalog_lookup_observes_only_resolved_assets_without_allocating() {
    let mut w = world("catalog");
    assert_eq!(
        Client::new(&mut w).game_asset_lookup(44),
        Err(ApiError::StaleHandle)
    );
    let ticket = Client::new(&mut w).game_asset_request(44).unwrap();
    assert_eq!(
        Client::new(&mut w).game_asset_lookup(44),
        Err(ApiError::StaleHandle)
    );
    w.complete_job(ticket).unwrap();
    let asset = Client::new(&mut w).game_asset_resolve(ticket).unwrap();
    let before = snapshot(&w);
    assert_eq!(Client::new(&mut w).game_asset_lookup(44).unwrap(), asset);
    assert_eq!(
        Client::new(&mut w).game_asset_lookup(45),
        Err(ApiError::StaleHandle)
    );
    assert_eq!(snapshot(&w), before);
}

#[test]
fn generated_signatures_compile_and_register_and_checked_program_uses_them() {
    let runtime = Runtime::new();
    let staged = Arc::new(Mutex::new(world("checked")));
    register_staged(&runtime, staged.clone()).unwrap();
    // Every generated checked wrapper is admitted against its actual host registration.
    runtime
        .install(
            "generated",
            None,
            include_str!("../docs/game-api-v1/bindings.fluxr"),
        )
        .unwrap();
    let result = runtime
        .call(
            "generated",
            "game_entity_create",
            &[],
            &[
                Value::I64(4),
                1f32.into_wire(),
                2f32.into_wire(),
                3f32.into_wire(),
            ],
            Limits::default(),
        )
        .unwrap();
    let handle = if let Value::U64(h) = result.value {
        h
    } else {
        panic!("expected handle")
    };
    let move_args = [
        vec![handle].into_wire(),
        vec![8f32].into_wire(),
        vec![9f32].into_wire(),
        vec![10f32].into_wire(),
    ];
    runtime
        .call(
            "generated",
            "game_entity_move",
            &[],
            &move_args,
            Limits::default(),
        )
        .unwrap();
    let result = runtime
        .call(
            "generated",
            "game_entity_snapshot",
            &[],
            &[Value::U64(handle)],
            Limits::default(),
        )
        .unwrap();
    assert_eq!(result.value, vec![8f32, 9f32, 10f32].into_wire());
    // A checked invalid batch receives the stable typed game error, with no mutation.
    let before = snapshot(&staged.lock().unwrap());
    let error = runtime
        .call(
            "generated",
            "game_entity_move",
            &[],
            &[
                vec![handle].into_wire(),
                Vec::<f32>::new().into_wire(),
                vec![9f32].into_wire(),
                vec![10f32].into_wire(),
            ],
            Limits::default(),
        )
        .unwrap_err();
    assert!(
        error.to_string().contains(ApiError::Shape.code()),
        "{error}"
    );
    assert_eq!(snapshot(&staged.lock().unwrap()), before);
}

#[test]
fn handle_and_value_rejections_are_atomic_and_code_reload_preserves_identity() {
    let mut w = world("handles");
    let entity = create(&mut w);
    let mut other = world("other");
    let foreign = create(&mut other);
    let ticket = Client::new(&mut w).game_asset_request(44).unwrap();
    w.complete_job(ticket).unwrap();
    let asset = Client::new(&mut w).game_asset_resolve(ticket).unwrap();
    let before = snapshot(&w);
    for (handle, error) in [
        (asset, ApiError::WrongKind),
        (foreign, ApiError::ForeignWorld),
        (
            Handle::from_wire(entity.to_wire() ^ 1),
            ApiError::StaleHandle,
        ),
        (Handle::from_wire(0), ApiError::ForeignWorld),
    ] {
        assert_eq!(Client::new(&mut w).game_entity_snapshot(handle), Err(error));
        assert_eq!(snapshot(&w), before);
    }
    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        assert_eq!(
            Client::new(&mut w).game_entity_create(0, bad, 0., 0.),
            Err(ApiError::NonFinite)
        );
        assert_eq!(snapshot(&w), before);
    }
    assert_eq!(
        Client::new(&mut w).game_entity_move(
            vec![entity; 257],
            vec![0.; 257],
            vec![0.; 257],
            vec![0.; 257]
        ),
        Err(ApiError::Oversized)
    );
    assert_eq!(
        Client::new(&mut w).game_entity_move(
            vec![entity, entity],
            vec![4., 5.],
            vec![0., 0.],
            vec![0., 0.]
        ),
        Err(ApiError::Shape)
    );
    assert_eq!(snapshot(&w), before);
    assert_eq!(
        Client::new(&mut w).game_counter_add(entity, i64::MAX),
        Err(ApiError::Exhausted)
    );
    assert_eq!(snapshot(&w), before);
    // Code identity is outside the arena: replacing checked code leaves handles unchanged.
    let runtime = Runtime::new();
    runtime
        .install("code", None, "fluxr 1\npub value 0 uint ret 1u")
        .unwrap();
    runtime
        .install("code", Some(1), "fluxr 1\npub value 0 uint ret 2u")
        .unwrap();
    assert_eq!(
        Client::new(&mut w).game_entity_snapshot(entity).unwrap(),
        vec![1., 2., 3.]
    );
    Client::new(&mut w).game_entity_destroy(entity).unwrap();
    assert_eq!(w.owner().resource_generation, 2);
    let replacement = create(&mut w);
    assert_ne!(replacement, entity);
    assert_eq!(
        Client::new(&mut w).game_entity_snapshot(entity),
        Err(ApiError::StaleHandle)
    );
    w.cleanup();
    assert_eq!(
        Client::new(&mut w).game_entity_snapshot(replacement),
        Err(ApiError::ExpiredSession)
    );
}

#[test]
fn snapshot_restore_fork_preserve_events_rng_counters_and_only_marked_references() {
    let mut parent = world("parent");
    let old = create(&mut parent);
    {
        let mut c = Client::new(&mut parent);
        c.game_diagnostic(11).unwrap();
        c.game_diagnostic(22).unwrap();
        assert_eq!(c.game_events_take(1).unwrap(), vec![11]);
        c.game_random_next().unwrap();
    }
    // Retain both state fields alongside the service payload in the fixture.
    let checkpoint = serde_json::to_vec(&(
        snapshot(&parent),
        vec![Value::U64(old.to_wire()), Value::U64(old.to_wire())],
    ))
    .unwrap();
    let (bytes, saved_state): (Vec<u8>, Vec<Value>) = serde_json::from_slice(&checkpoint).unwrap();
    let restored =
        MemoryService::stage_restore(&bytes, owner("parent", 2), MAX_CHECKPOINT_BYTES, None)
            .unwrap();
    let fork = ServiceLifecycle::fork(&parent, owner("fork", 1), MAX_CHECKPOINT_BYTES).unwrap();
    assert!(restored.retained_memory().staged_bytes > 0);
    let mut restored_state = saved_state.clone();
    remap_fixture_state(&mut restored_state, &restored.translation).unwrap();
    assert_eq!(restored_state[1], Value::U64(old.to_wire()));
    assert_ne!(restored_state[0], saved_state[0]);
    let mut state = saved_state;
    remap_fixture_state(&mut state, &fork.translation).unwrap();
    let new = Handle::from_wire(fork.translation[&old.to_wire()]);
    assert_eq!(
        state,
        vec![Value::U64(new.to_wire()), Value::U64(old.to_wire())]
    );
    assert_ne!(new, old);
    let mut child = fork.root;
    let mut restored_world = restored.root;
    assert_eq!(
        Client::new(&mut child).game_entity_snapshot(old),
        Err(ApiError::ForeignWorld)
    );
    assert_eq!(
        Client::new(&mut parent).game_entity_snapshot(new),
        Err(ApiError::ForeignWorld)
    );
    let restored_handle = Handle::from_wire(restored.translation[&old.to_wire()]);
    assert_eq!(
        Client::new(&mut restored_world).game_entity_snapshot(old),
        Err(ApiError::ForeignWorld)
    );
    assert_eq!(
        Client::new(&mut restored_world).game_counter_add(restored_handle, 1),
        Ok(8)
    );
    assert_eq!(Client::new(&mut child).game_counter_add(new, 3), Ok(10));
    assert_eq!(Client::new(&mut parent).game_counter_add(old, 0), Ok(7));
    let expected_rng = Client::new(&mut parent).game_random_next().unwrap();
    assert_eq!(
        Client::new(&mut child).game_random_next().unwrap(),
        expected_rng
    );
    assert_eq!(
        Client::new(&mut restored_world).game_random_next().unwrap(),
        expected_rng
    );
    assert_eq!(
        Client::new(&mut child).game_events_take(256).unwrap(),
        vec![22]
    );
    assert_eq!(
        Client::new(&mut parent).game_events_take(256).unwrap(),
        vec![22]
    );
    assert_eq!(
        Client::new(&mut restored_world)
            .game_events_take(256)
            .unwrap(),
        vec![22]
    );
    let initial = state.clone();
    let missing = std::collections::BTreeMap::new();
    assert_eq!(
        remap_fixture_state(&mut state, &missing),
        Err(ApiError::StaleHandle)
    );
    assert_eq!(state, initial);
    let mut wrong_kind = std::collections::BTreeMap::new();
    wrong_kind.insert(
        old.to_wire(),
        (new.to_wire() & !(255u64 << 32)) | ((Kind::Asset as u64) << 32),
    );
    let mut marked = [Value::U64(old.to_wire()), Value::U64(old.to_wire())];
    assert_eq!(
        remap_fixture_state(&mut marked, &wrong_kind),
        Err(ApiError::WrongKind)
    );
    assert_eq!(
        marked,
        [Value::U64(old.to_wire()), Value::U64(old.to_wire())]
    );
}

#[test]
fn restore_is_bounded_staged_versioned_and_jobs_quiesce_cleanup_is_idempotent() {
    let mut w = world("lifecycle");
    let entity = create(&mut w);
    let ticket = Client::new(&mut w).game_asset_request(33).unwrap();
    assert_eq!(w.snapshot(MAX_CHECKPOINT_BYTES), Err(ApiError::Busy));
    assert!(w.retained_memory().job_reservations > 0);
    Client::new(&mut w).game_job_cancel(ticket).unwrap();
    assert_eq!(w.complete_job(ticket), Err(ApiError::StaleHandle));
    assert_eq!(w.retained_memory().job_reservations, 0);
    let bytes = snapshot(&w);
    assert_eq!(w.snapshot(bytes.len() - 1), Err(ApiError::Oversized));
    assert!(matches!(
        MemoryService::stage_restore(&bytes, owner("lifecycle", 1), MAX_CHECKPOINT_BYTES, None),
        Err(ApiError::StaleHandle)
    ));
    assert!(matches!(
        MemoryService::stage_restore(&bytes, owner("restored", 1), MAX_CHECKPOINT_BYTES, Some(1)),
        Err(ApiError::Busy)
    ));
    assert_eq!(snapshot(&w), bytes);
    assert_eq!(
        Client::new(&mut w).game_entity_snapshot(entity).unwrap(),
        vec![1., 2., 3.]
    );
    for field in ["version", "abi"] {
        let mut value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        value[field] = "unknown-v99".into();
        assert!(matches!(
            MemoryService::stage_restore(
                &serde_json::to_vec(&value).unwrap(),
                owner("restored", 1),
                MAX_CHECKPOINT_BYTES,
                None
            ),
            Err(ApiError::Incompatible)
        ));
    }
    let late = Client::new(&mut w).game_asset_request(55).unwrap();
    w.cleanup();
    w.cleanup();
    assert_eq!(w.complete_job(late), Err(ApiError::ExpiredSession));
    assert_eq!(w.retained_memory().logical_bytes, 0);
    assert_eq!(w.retained_memory().job_reservations, 0);
}

#[test]
fn bounded_catalog_all_services_permissions_and_call_budget() {
    let mut w = world("catalog");
    let entity = create(&mut w);
    w.set_input([1., 0., 0.5, 0.]).unwrap();
    {
        let mut c = Client::new(&mut w);
        c.game_camera_set(2., 3., 4.).unwrap();
        assert_eq!(c.game_input_snapshot().unwrap(), vec![1., 0., 0.5, 0.]);
        c.game_physics_impulse(entity, 2., 0., 0.).unwrap();
        assert_eq!(c.game_physics_query(1., 2., 3., 1.).unwrap(), vec![entity]);
    }
    let job = Client::new(&mut w).game_asset_request(123).unwrap();
    assert_eq!(Client::new(&mut w).game_job_poll(job), Ok(0));
    assert_eq!(
        Client::new(&mut w).game_asset_resolve(job),
        Err(ApiError::Busy)
    );
    w.complete_job(job).unwrap();
    let asset = Client::new(&mut w).game_asset_resolve(job).unwrap();
    {
        let mut c = Client::new(&mut w);
        assert_eq!(c.game_job_poll(job), Ok(1));
        c.game_render_bind(entity, asset).unwrap();
        let audio = c.game_audio_play(asset, 0.5).unwrap();
        assert_eq!(c.game_job_poll(audio), Ok(1));
        assert_eq!(c.game_asset_resolve(audio), Err(ApiError::WrongKind));
        assert_eq!(c.game_events_take(256).unwrap().len(), 1);
    }
    let before = snapshot(&w);
    assert_eq!(
        Client::new(&mut w).game_audio_play(asset, 2.),
        Err(ApiError::Shape)
    );
    assert_eq!(snapshot(&w), before);
    {
        let mut c = Client::new(&mut w);
        for _ in 0..256 {
            c.game_input_snapshot().unwrap();
        }
        assert_eq!(c.game_input_snapshot(), Err(ApiError::Busy));
    }
    w.set_permissions(["input".into()]).unwrap();
    assert_eq!(
        Client::new(&mut w).game_entity_destroy(entity),
        Err(ApiError::Permission)
    );
    assert_eq!(
        Client::new(&mut w).game_input_snapshot().unwrap(),
        vec![1., 0., 0.5, 0.]
    );
}

#[test]
fn checkpoint_rejects_duplicate_resources_dangling_references_and_corruption() {
    let mut w = world("corrupt");
    create(&mut w);
    let bytes = snapshot(&w);
    for corrupt in [0, 1, 2, 3] {
        let mut p: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        match corrupt {
            0 => {
                let duplicate = p["objects"][0].clone();
                p["objects"].as_array_mut().unwrap().push(duplicate);
            }
            1 => p["cursor"] = 9999.into(),
            2 => p["rng"] = "0000000000000000".into(),
            _ => p["objects"][0]["resource"]["Entity"]["asset"] = 99.into(),
        }
        assert!(
            MemoryService::stage_restore(
                &serde_json::to_vec(&p).unwrap(),
                owner("target", 1),
                MAX_CHECKPOINT_BYTES,
                None
            )
            .is_err()
        );
    }
    assert_eq!(snapshot(&w), bytes);
}

#[test]
fn checked_step_proposals_are_atomic_and_reject_late_publication() {
    let mut live = world("step");
    let before = snapshot(&live);
    let failed = live.prepare_checked(|runtime| {
        runtime.install(
            "step",
            None,
            include_str!("../docs/game-api-v1/example.fluxr"),
        )?;
        runtime.call("step", "trap", &[], &[], Limits::default())
    });
    assert!(failed.is_err());
    assert_eq!(snapshot(&live), before);
    let proposal = live
        .prepare_checked(|runtime| {
            runtime.install(
                "step",
                None,
                include_str!("../docs/game-api-v1/example.fluxr"),
            )?;
            runtime.call("step", "exercise", &[], &[], Limits::default())
        })
        .unwrap();
    assert_eq!(proposal.output().value, vec![8f32, 9f32, 10f32].into_wire());
    assert!(proposal.retained_memory().staged_bytes > 0);
    assert_eq!(snapshot(&live), before);
    proposal.commit(&mut live).unwrap();
    assert_ne!(snapshot(&live), before);
    let late = live
        .prepare_checked(|runtime| {
            runtime.install(
                "query",
                None,
                "fluxr 1\npub query 0 list float ret host game_input_snapshot list float 0",
            )?;
            runtime.call("query", "query", &[], &[], Limits::default())
        })
        .unwrap();
    Client::new(&mut live).game_diagnostic(99).unwrap();
    let current = snapshot(&live);
    assert!(matches!(late.commit(&mut live), Err(ApiError::StaleResult)));
    assert_eq!(snapshot(&live), current);
    let escaped_reader = live.prepare_checked(|runtime| {
        runtime.install(
            "query",
            None,
            "fluxr 1\npub query 0 list float ret host game_input_snapshot list float 0",
        )?;
        runtime.snapshot("query")
    });
    assert!(escaped_reader.is_err());
    assert_eq!(snapshot(&live), current);
}

#[test]
fn frozen_counter_projection_roundtrips_independently_of_richer_game_checkpoint() {
    use fluxr::game_api::counter_projection::*;
    let fixture: serde_json::Value =
        serde_json::from_str(include_str!("../docs/game-runtime-v1/scenario.json")).unwrap();
    fn find_snapshot(value: &serde_json::Value) -> Option<&serde_json::Value> {
        match value {
            serde_json::Value::Object(map) => map
                .get("service_snapshot")
                .or_else(|| map.values().find_map(find_snapshot)),
            serde_json::Value::Array(items) => items.iter().find_map(find_snapshot),
            _ => None,
        }
    }
    let original = find_snapshot(&fixture).unwrap();
    let bytes = serde_json::to_vec(original).unwrap();
    let decoded = CounterMapSnapshot::decode(&bytes, MAX_CHECKPOINT_BYTES).unwrap();
    let roundtrip: serde_json::Value =
        serde_json::from_slice(&decoded.encode(MAX_CHECKPOINT_BYTES).unwrap()).unwrap();
    assert_eq!(roundtrip, *original);
    let mut w = MemoryService::new(
        Owner {
            session_id: "session_one".into(),
            world_id: "live".into(),
            resource_generation: 0,
        },
        0x0123456789abcdef,
    )
    .unwrap();
    let entity = create(&mut w);
    Client::new(&mut w).game_diagnostic(17).unwrap();
    let projection = w
        .counter_projection(original["input"].clone(), MAX_CHECKPOINT_BYTES)
        .unwrap();
    let counter = CounterMapSnapshot::decode(&projection, MAX_CHECKPOINT_BYTES).unwrap();
    assert_eq!(counter.objects[0].counter, 7);
    assert_eq!(counter.events, vec!["event_0000000000000011"]);
    let rich = snapshot(&w);
    let rich_json: serde_json::Value = serde_json::from_slice(&rich).unwrap();
    assert_eq!(rich_json["version"], "fluxr-memory-game-state-v1");
    assert!(CounterMapSnapshot::decode(&rich, MAX_CHECKPOINT_BYTES).is_err());
    assert!(
        MemoryService::stage_restore(&projection, owner("target", 1), MAX_CHECKPOINT_BYTES, None)
            .is_err()
    );
    let mut restored =
        MemoryService::stage_restore(&rich, owner("target", 1), MAX_CHECKPOINT_BYTES, None)
            .unwrap();
    let translated = Handle::from_wire(restored.translation[&entity.to_wire()]);
    assert_eq!(
        Client::new(&mut restored.root)
            .game_entity_snapshot(translated)
            .unwrap(),
        vec![1., 2., 3.]
    );
    assert_eq!(
        Client::new(&mut restored.root).game_events_take(1).unwrap(),
        vec![17]
    );
}

#[test]
fn entity_job_event_quotas_reject_without_leaks_and_release_capacity() {
    let mut entities = world("quota_entities");
    for _ in 0..256 {
        create(&mut entities);
    }
    let before = snapshot(&entities);
    assert_eq!(
        Client::new(&mut entities).game_entity_create(0, 0., 0., 0.),
        Err(ApiError::Busy)
    );
    assert_eq!(snapshot(&entities), before);
    assert_eq!(
        Client::new(&mut entities)
            .game_physics_query(1., 2., 3., 1.)
            .unwrap()
            .len(),
        256
    );
    let mut jobs = world("quota_jobs");
    let mut tickets = Vec::new();
    for id in 0..8 {
        tickets.push(Client::new(&mut jobs).game_asset_request(id).unwrap());
    }
    assert_eq!(jobs.retained_memory().job_reservations, 8 * 64);
    assert_eq!(
        Client::new(&mut jobs).game_asset_request(9),
        Err(ApiError::Busy)
    );
    for ticket in tickets {
        Client::new(&mut jobs).game_job_cancel(ticket).unwrap();
    }
    let payload: serde_json::Value = serde_json::from_slice(&snapshot(&jobs)).unwrap();
    assert_eq!(payload["objects"].as_array().unwrap().len(), 8);
    assert_eq!(jobs.retained_memory().job_reservations, 0);
    assert!(Client::new(&mut jobs).game_asset_request(10).is_ok());
    let mut events = world("quota_events");
    for code in 0..1024 {
        Client::new(&mut events).game_diagnostic(code).unwrap();
    }
    let before = snapshot(&events);
    assert_eq!(
        Client::new(&mut events).game_diagnostic(1025),
        Err(ApiError::Busy)
    );
    assert_eq!(snapshot(&events), before);
    let mut all = Vec::new();
    for _ in 0..4 {
        all.extend(Client::new(&mut events).game_events_take(256).unwrap());
    }
    assert_eq!(all, (0..1024).collect::<Vec<_>>());
    Client::new(&mut events).game_diagnostic(1025).unwrap();
    assert_eq!(
        Client::new(&mut events).game_events_take(1).unwrap(),
        vec![1025]
    );
}
