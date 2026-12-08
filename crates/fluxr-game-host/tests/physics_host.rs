use fluxr::{
    game_api::{Owner, ServiceLifecycle},
    structured::Value,
};
use fluxr_game_host::{
    Host, replay,
    simulation::{Configuration, Effects, Simulation},
};
use serde_json::json;
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};
const SOURCE: &str = include_str!("physics_script.fluxr");
static NEXT: AtomicU64 = AtomicU64::new(1);
fn fixture(source: &str) -> PathBuf {
    let root =
        PathBuf::from(std::env::var_os("FLUXR_GAME_TEST_ROOT").expect("external fixture root"));
    assert!(root.is_absolute() && !root.starts_with(env!("CARGO_MANIFEST_DIR")));
    let root = root.join(format!(
        "physics-host-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(root.join("assets")).unwrap();
    std::fs::write(root.join("game.fluxr"), source).unwrap();
    std::fs::write(
        root.join("assets/catalog.json"),
        include_bytes!("../examples/minimal/assets/catalog.json"),
    )
    .unwrap();
    let mut m: serde_json::Value =
        serde_json::from_str(include_str!("../examples/minimal/game.json")).unwrap();
    m["required_capabilities"] = json!([
        "render.primitives",
        "game_entity_create",
        "game_entity_snapshot",
        "game_character_move",
        "game_physics_box",
        "game_physics_capsule"
    ]);
    m["state_schema_id"] = json!("physics-host@v1");
    m["state_entities"] = json!([[0]]);
    std::fs::write(
        root.join("game.json"),
        serde_json::to_vec_pretty(&m).unwrap(),
    )
    .unwrap();
    root.join("game.json")
}
#[test]
fn native_and_checked_state_reject_together_on_vm_or_draw_failure() {
    for source in [
        SOURCE.replace("sub field state health 1", "div field state health 0"),
        SOURCE.replace("1084293119", "-1"),
    ] {
        let mut host = Host::new();
        let mut game = host.load(&fixture(&source)).unwrap();
        let mut sim = Simulation::new(&mut game, Configuration::default()).unwrap();
        let before = sim.semantic_hash();
        let native = sim.world().physics().semantic.clone();
        let state = sim.world().state().clone();
        let receipt = sim.step(&[Default::default()], &mut Effects::headless());
        assert_eq!(receipt.completed_ticks, 0);
        assert!(receipt.fault.is_some());
        assert_eq!(sim.world().tick(), 0);
        assert_eq!(sim.world().state(), &state);
        assert_eq!(sim.world().physics().semantic, native);
        assert_eq!(sim.semantic_hash(), before);
    }
}
#[test]
fn separate_host_runs_and_reset_have_equivalent_logical_state_with_fresh_tokens() {
    let path = fixture(SOURCE);
    let mut traces = vec![];
    for _ in 0..2 {
        let mut host = Host::new();
        let mut game = host.load(&path).unwrap();
        let mut sim = Simulation::new(&mut game, Configuration::default()).unwrap();
        let initial = sim.semantic_hash();
        let old = sim.world().physics().logical_resources.clone();
        let receipt = sim.step(&vec![Default::default(); 16], &mut Effects::headless());
        assert!(receipt.fault.is_none(), "{:?}", receipt.fault);
        traces.push(
            receipt
                .ticks
                .iter()
                .map(|t| t.semantic_hash.clone())
                .collect::<Vec<_>>(),
        );
        sim.reset().unwrap();
        assert_ne!(sim.world().physics().logical_resources, old);
        assert_eq!(sim.semantic_hash(), initial);
        let receipt = sim.step(&vec![Default::default(); 16], &mut Effects::headless());
        assert!(receipt.fault.is_none());
        assert_eq!(
            traces.last().unwrap(),
            &receipt
                .ticks
                .iter()
                .map(|t| t.semantic_hash.clone())
                .collect::<Vec<_>>()
        );
    }
    assert_eq!(traces[0], traces[1]);
}
#[test]
fn state_projection_and_restore_remap_only_explicit_entity_cells_atomically() {
    let path = fixture(SOURCE);
    let mut host = Host::new();
    let game = host.load(&path).unwrap();
    let token = game.world.physics().logical_resources[&2];
    let mut state = Value::Record(Arc::new(vec![Value::U64(token), Value::U64(token)]));
    let before = state.clone();
    replay::remap_state(&mut state, &[vec![0]], &BTreeMap::from([(token, 7)])).unwrap();
    assert_eq!(
        state,
        Value::Record(Arc::new(vec![Value::U64(7), Value::U64(token)]))
    );
    state = before.clone();
    assert!(
        replay::remap_state(
            &mut state,
            &[vec![0], vec![9]],
            &BTreeMap::from([(token, 7)])
        )
        .is_err()
    );
    assert_eq!(state, before);
    assert!(replay::remap_state(&mut state, &[vec![0]], &BTreeMap::new()).is_err());
    assert_eq!(state, before);
    // Schema-directed event result remapping preserves an ordinary tick uint
    // even when it happens to equal a valid entity token.
    let restored = fluxr_game_host::physics::Physics::stage_restore(
        &game.world.physics().snapshot,
        Owner {
            session_id: "mapping".into(),
            world_id: "other".into(),
            resource_generation: 1,
        },
        1024 * 1024,
    )
    .unwrap();
    let mut result = Value::List(Arc::new(vec![
        Value::U64(token),
        Value::U64(token),
        Value::U64(token),
        Value::U64(1),
        Value::U64(1),
    ]));
    let new_token = restored.translation[&token];
    fluxr::game_api::remap_service_result(
        "game_physics_events",
        &mut result,
        &BTreeMap::from([(token, new_token)]),
    )
    .unwrap();
    let Value::List(result) = result else {
        panic!("list");
    };
    assert_eq!(result[0], Value::U64(token));
    assert_eq!(result[1], Value::U64(new_token));
    assert_eq!(result[2], Value::U64(new_token));
}
