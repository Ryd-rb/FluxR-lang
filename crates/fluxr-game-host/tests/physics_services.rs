use fluxr::game_api::{ApiError, FromWire, Handle, IntoWire, Owner, ServiceLifecycle};
use fluxr::runtime::Value;
use fluxr_game_host::physics::{MAX_BYTES, MAX_ENTITIES, Physics};
use std::sync::Arc;

fn owner(world: &str, generation: u64) -> Owner {
    Owner {
        session_id: "physics-tests".into(),
        world_id: world.into(),
        resource_generation: generation,
    }
}
fn world(name: &str) -> Physics {
    Physics::new(owner(name, 1)).unwrap()
}
fn call(w: &mut Physics, name: &str, args: Vec<Value>) -> Value {
    w.invoke(name, &args).unwrap()
}
fn create(w: &mut Physics, p: [f32; 3]) -> Handle {
    Handle::from_wire(
        u64::from_wire(call(
            w,
            "game_entity_create",
            vec![
                0i64.into_wire(),
                p[0].into_wire(),
                p[1].into_wire(),
                p[2].into_wire(),
            ],
        ))
        .unwrap(),
    )
}
fn box_at(
    w: &mut Physics,
    p: [f32; 3],
    half: [f32; 3],
    group: u64,
    filter: u64,
    sensor: bool,
) -> Handle {
    let h = create(w, p);
    call(
        w,
        "game_physics_box",
        vec![
            h.into_wire(),
            half[0].into_wire(),
            half[1].into_wire(),
            half[2].into_wire(),
            group.into_wire(),
            filter.into_wire(),
            (sensor as u64).into_wire(),
        ],
    );
    h
}
fn capsule(w: &mut Physics, p: [f32; 3]) -> Handle {
    let h = create(w, p);
    call(
        w,
        "game_physics_capsule",
        vec![
            h.into_wire(),
            0.5f32.into_wire(),
            0.5f32.into_wire(),
            1u64.into_wire(),
            (u32::MAX as u64).into_wire(),
        ],
    );
    h
}
fn movement(w: &mut Physics, h: Handle, d: [f32; 3]) {
    call(
        w,
        "game_character_move",
        vec![
            vec![h].into_wire(),
            vec![d[0]].into_wire(),
            vec![d[1]].into_wire(),
            vec![d[2]].into_wire(),
        ],
    );
}
fn position(w: &mut Physics, h: Handle) -> Vec<f32> {
    Vec::<f32>::from_wire(call(w, "game_entity_snapshot", vec![h.into_wire()])).unwrap()
}
fn ray(w: &mut Physics, p: [f32; 3], d: [f32; 3], mask: u64) -> Vec<Handle> {
    Vec::<Handle>::from_wire(call(
        w,
        "game_physics_ray",
        vec![
            p[0].into_wire(),
            p[1].into_wire(),
            p[2].into_wire(),
            d[0].into_wire(),
            d[1].into_wire(),
            d[2].into_wire(),
            100f32.into_wire(),
            mask.into_wire(),
        ],
    ))
    .unwrap()
}
fn fixture(name: &str) -> (Physics, Handle) {
    let mut w = world(name);
    box_at(
        &mut w,
        [0., -0.5, 0.],
        [10., 0.5, 10.],
        1,
        u32::MAX as u64,
        false,
    );
    box_at(
        &mut w,
        [2., 2., 0.],
        [0.1, 2., 10.],
        1,
        u32::MAX as u64,
        false,
    );
    let h = capsule(&mut w, [0., 2., 0.]);
    (w, h)
}
#[test]
fn capsule_floor_wall_slide_grounding_obstacle_and_repeated_trace() {
    let (mut a, ha) = fixture("trace-a");
    let (mut b, hb) = fixture("trace-b");
    for _ in 0..80 {
        movement(&mut a, ha, [0.1, -0.1, 0.025]);
        movement(&mut b, hb, [0.1, -0.1, 0.025]);
        a.step().unwrap();
        b.step().unwrap();
        assert_eq!(
            fluxr_game_host::digest(&a.semantic_state().unwrap()),
            fluxr_game_host::digest(&b.semantic_state().unwrap())
        );
    }
    let p = position(&mut a, ha);
    assert!((p[0] - 1.39).abs() < 0.03, "wall: {p:?}");
    assert!((p[1] - 1.01).abs() < 0.03, "floor: {p:?}");
    assert!((p[2] - 2.).abs() < 0.05, "slide: {p:?}");
    assert_eq!(
        call(&mut a, "game_character_grounded", vec![ha.into_wire()]),
        1u64.into_wire()
    );
    box_at(
        &mut a,
        [1., 1., 3.5],
        [0.5, 1., 0.1],
        1,
        u32::MAX as u64,
        false,
    );
    for _ in 0..20 {
        movement(&mut a, ha, [0., -0.1, 0.1]);
        a.step().unwrap();
    }
    assert!(position(&mut a, ha)[2] < 2.92, "obstacle must stop capsule");
}
#[test]
fn rays_closest_miss_tie_identity_layers_and_recreation() {
    let mut w = world("rays");
    let far = box_at(&mut w, [0., 0., 8.], [1.; 3], 2, u32::MAX as u64, false);
    let near = box_at(&mut w, [0., 0., 3.], [1.; 3], 1, u32::MAX as u64, false);
    let tie = box_at(&mut w, [0., 0., 3.], [1.; 3], 1, u32::MAX as u64, false);
    assert_eq!(ray(&mut w, [0.; 3], [0., 0., 2.], 3), vec![near]);
    assert_eq!(ray(&mut w, [0.; 3], [0., 0., 1.], 2), vec![far]);
    assert!(ray(&mut w, [0.; 3], [1., 0., 0.], 3).is_empty());
    call(&mut w, "game_entity_destroy", vec![near.into_wire()]);
    assert_eq!(ray(&mut w, [0.; 3], [0., 0., 1.], 3), vec![tie]);
    let new = create(&mut w, [0.; 3]);
    assert_ne!(new, near);
    assert_eq!(w.validate_handle(near), Err(ApiError::StaleHandle));
    assert_eq!(w.validate_handle(new), Ok(()));
}
#[test]
fn triggers_begin_end_order_filters_and_no_stale_contact_handles() {
    let mut w = world("triggers");
    let sensor = box_at(&mut w, [0., 1., 0.], [1.; 3], 1, 1, true);
    let filtered = box_at(&mut w, [0., 1., 0.], [1.; 3], 2, 2, true);
    let h = capsule(&mut w, [0., 1., 0.]);
    w.step().unwrap();
    let events = w.events().clone();
    assert_eq!(events.len(), 1, "filtered sensor has no event");
    assert!(events[0].began && events[0].pair.trigger);
    assert_eq!((events[0].pair.a, events[0].pair.b), (1, 3));
    call(
        &mut w,
        "game_entity_move",
        vec![
            vec![h].into_wire(),
            vec![5f32].into_wire(),
            vec![1f32].into_wire(),
            vec![0f32].into_wire(),
        ],
    );
    w.step().unwrap();
    assert_eq!(w.events().len(), 2);
    assert!(!w.events()[1].began);
    let values =
        Vec::<u64>::from_wire(call(&mut w, "game_physics_events", vec![1u64.into_wire()])).unwrap();
    assert_eq!(values, vec![1, sensor.to_wire(), h.to_wire(), 1, 1]);
    assert_eq!(
        call(&mut w, "game_physics_event_count", vec![]),
        1u64.into_wire()
    );
    call(&mut w, "game_entity_destroy", vec![h.into_wire()]);
    assert!(w.events().is_empty());
    let replacement = capsule(&mut w, [0., 1., 0.]);
    assert_ne!(replacement, h);
    w.step().unwrap();
    let values =
        Vec::<u64>::from_wire(call(&mut w, "game_physics_events", vec![51u64.into_wire()]))
            .unwrap();
    assert_eq!(values[2], replacement.to_wire());
    assert!(!values.contains(&filtered.to_wire()));
}
#[test]
fn invalid_shapes_values_masks_foreign_stale_capacity_and_batches_are_atomic() {
    let mut w = world("invalid");
    let h = create(&mut w, [0.; 3]);
    let mut other = world("foreign");
    let foreign = create(&mut other, [0.; 3]);
    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        let before = w.semantic_state().unwrap();
        assert_eq!(
            w.invoke(
                "game_entity_create",
                &[
                    0i64.into_wire(),
                    bad.into_wire(),
                    0f32.into_wire(),
                    0f32.into_wire()
                ]
            ),
            Err(ApiError::NonFinite)
        );
        assert_eq!(w.semantic_state().unwrap(), before);
    }
    let before = w.semantic_state().unwrap();
    for (half, mask, error) in [
        (0f32, 1, ApiError::Shape),
        (-1., 1, ApiError::Shape),
        (1., u64::MAX, ApiError::Oversized),
    ] {
        assert_eq!(
            w.invoke(
                "game_physics_box",
                &[
                    h.into_wire(),
                    half.into_wire(),
                    1f32.into_wire(),
                    1f32.into_wire(),
                    mask.into_wire(),
                    1u64.into_wire(),
                    0u64.into_wire()
                ]
            ),
            Err(error)
        );
        assert_eq!(w.semantic_state().unwrap(), before);
    }
    assert_eq!(
        w.invoke(
            "game_entity_move",
            &[
                vec![h, foreign].into_wire(),
                vec![1f32, 2.].into_wire(),
                vec![0f32, 0.].into_wire(),
                vec![0f32, 0.].into_wire()
            ]
        ),
        Err(ApiError::ForeignWorld)
    );
    assert_eq!(w.semantic_state().unwrap(), before);
    assert_eq!(
        w.invoke(
            "game_entity_move",
            &[
                vec![h, h].into_wire(),
                vec![1f32, 2.].into_wire(),
                vec![0f32, 0.].into_wire(),
                vec![0f32, 0.].into_wire()
            ]
        ),
        Err(ApiError::Shape)
    );
    assert_eq!(w.semantic_state().unwrap(), before);
    for _ in 1..MAX_ENTITIES {
        create(&mut w, [0.; 3]);
    }
    let before = w.semantic_state().unwrap();
    assert_eq!(
        w.invoke(
            "game_entity_create",
            &[
                0i64.into_wire(),
                0f32.into_wire(),
                0f32.into_wire(),
                0f32.into_wire()
            ]
        ),
        Err(ApiError::Busy)
    );
    assert_eq!(w.semantic_state().unwrap(), before);
}
#[test]
fn event_overflow_rejects_complete_tick_without_partial_native_mutation() {
    let mut w = world("overflow");
    // 48 mutually overlapping sensors produce 1128 pair transitions, exceeding
    // the 1024 queue without requiring any timing or image assertion.
    for _ in 0..48 {
        box_at(&mut w, [0.; 3], [1.; 3], 1, 1, true);
    }
    let before = w.semantic_state().unwrap();
    assert_eq!(w.step(), Err(ApiError::Busy));
    assert_eq!(w.semantic_state().unwrap(), before);
    assert!(w.events().is_empty());
}
#[test]
fn full_solver_snapshot_continuation_fresh_handles_and_isolated_clone() {
    let (mut original, h) = fixture("original");
    for _ in 0..20 {
        movement(&mut original, h, [0.05, -0.1, 0.02]);
        original.step().unwrap();
    }
    // Capture pending backend removal/recreation bookkeeping as well as an
    // established contact state; transforms alone cannot reproduce this.
    let wall = Handle::from_wire(original.logical_resources()[&2]);
    call(&mut original, "game_entity_destroy", vec![wall.into_wire()]);
    box_at(
        &mut original,
        [2., 2., 0.],
        [0.1, 2., 10.],
        1,
        u32::MAX as u64,
        false,
    );
    let snapshot = original.snapshot(MAX_BYTES).unwrap();
    assert_eq!(original.snapshot(1), Err(ApiError::Oversized));
    assert!(Physics::stage_restore(&snapshot, owner("original", 1), MAX_BYTES).is_err());
    let restored = Physics::stage_restore(&snapshot, owner("original", 3), MAX_BYTES).unwrap();
    let rh = Handle::from_wire(restored.translation[&h.to_wire()]);
    let authored = Value::Record(Arc::from(vec![h.into_wire(), h.into_wire()]));
    let mut restored_authored = authored.clone();
    fluxr_game_host::replay::remap_state(&mut restored_authored, &[vec![0]], &restored.translation)
        .unwrap();
    let mut restored = restored.world;
    assert_ne!(h, rh);
    assert_eq!(restored.validate_handle(h), Err(ApiError::ForeignWorld));
    let fork = original.fork(owner("fork", 1), MAX_BYTES).unwrap();
    let fh = Handle::from_wire(fork.translation[&h.to_wire()]);
    let mut fork_authored = authored.clone();
    fluxr_game_host::replay::remap_state(&mut fork_authored, &[vec![0]], &fork.translation)
        .unwrap();
    let mut fork = fork.world;
    assert_eq!(
        original.semantic_state().unwrap(),
        restored.semantic_state().unwrap()
    );
    for _ in 0..70 {
        for (w, h) in [(&mut original, h), (&mut restored, rh), (&mut fork, fh)] {
            movement(w, h, [0.03, -0.1, 0.01]);
            w.step().unwrap();
        }
        assert_eq!(
            fluxr_game_host::digest(&original.semantic_state().unwrap()),
            fluxr_game_host::digest(&restored.semantic_state().unwrap())
        );
        assert_eq!(
            original.semantic_state().unwrap(),
            fork.semantic_state().unwrap()
        );
        let project = |state: &Value, world: &Physics| {
            fluxr_game_host::replay::project_state(state, &[vec![0]], &world.logical_resources())
                .unwrap()
        };
        assert_eq!(
            project(&authored, &original),
            project(&restored_authored, &restored)
        );
        assert_eq!(
            project(&authored, &original),
            project(&fork_authored, &fork)
        );
    }
    let before = original.semantic_state().unwrap();
    call(&mut fork, "game_entity_destroy", vec![fh.into_wire()]);
    assert_eq!(original.semantic_state().unwrap(), before);
    assert!(original.validate_handle(h).is_ok());
    let mut corrupted = snapshot.clone();
    corrupted.extend([0]);
    assert!(Physics::stage_restore(&corrupted, owner("corrupt", 1), MAX_BYTES).is_err());
    fork.cleanup();
    fork.cleanup();
    assert_eq!(fork.validate_handle(fh), Err(ApiError::ExpiredSession));
}
#[test]
fn discarded_and_stale_transactions_cannot_overwrite_a_committed_world() {
    let mut w = world("staging");
    let before = w.semantic_state().unwrap();
    let mut a = w.prepare();
    let mut b = w.prepare();
    let args = [
        0i64.into_wire(),
        1f32.into_wire(),
        2f32.into_wire(),
        3f32.into_wire(),
    ];
    a.invoke("game_entity_create", &args).unwrap();
    b.invoke("game_entity_create", &args).unwrap();
    assert_eq!(w.semantic_state().unwrap(), before);
    w.commit(a).unwrap();
    let after = w.semantic_state().unwrap();
    assert_eq!(w.commit(b), Err(ApiError::StaleResult));
    assert_eq!(w.semantic_state().unwrap(), after);
}
