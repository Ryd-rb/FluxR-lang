//! Actual muted checked cues, semantic geometry/PCM, and production physics.
//! No device, image fixture, raster, encoding or image metadata assertions.
#[path = "../examples/experiments/production_provider_fixture.rs"]
mod fixture;
use fixture::*;
use fluxr_game_host::{experiments::ForkProvider, simulation::Effects};
use std::collections::BTreeMap;

fn checked_source() -> String {
    source()
        .replace("enum Draw 8", "rec Placement 6 asset int at record Point yaw int scale int ground bool light record Point\nenum Draw 9")
        .replace("Overlay none", "Overlay none Mesh record Placement")
        .replace("rng uint 4\n", "rng uint cue uint 5\n  set cue host game_audio_play uint 2 uint host game_asset_lookup uint 1 uint 8u float 0f\n")
        .replace("list enum Draw 4", "list enum Draw 5")
        .replace("tag Draw Overlay", "wrap Draw Mesh new Placement 6 7 new Point 3 0f 0f 0f 0 1000000 false new Point 3 1f 1f 1f\n      tag Draw Overlay")
}
fn cue_step(
    m: &fluxr_game_host::experiments::Manager,
    c: &fluxr_game_host::experiments::Client,
    w: &fluxr_game_host::experiments::World,
) -> String {
    m.pause(c, w, false).unwrap();
    let receipt = m.step(c, w, &[Default::default()]).unwrap();
    assert_eq!(receipt.completed_ticks, 1, "{:?}", receipt.fault);
    assert!(receipt.fault.is_none());
    let tick = &receipt.ticks[0];
    assert_eq!(tick.cues.delivery, "muted_recorded");
    assert_eq!(tick.cues.intents.len(), 1);
    assert_eq!(tick.cues.intents[0].asset_id, 8);
    assert!(tick.cues.irreversible_ids.is_empty());
    tick.semantic_hash.clone()
}
#[test]
fn actual_muted_cues_continue_after_asset_publication_rollback_and_fork() {
    let root = std::env::var_os("FLUXR_GAME_TEST_ROOT").unwrap();
    let path = manifest(std::path::Path::new(&root));
    std::fs::write(path.parent().unwrap().join("game.fluxr"), checked_source()).unwrap();
    std::fs::write(path.parent().unwrap().join("assets/catalog.json"),serde_json::to_vec(&serde_json::json!({"schema":"fluxr-game-assets-v1","resources":["unit-box"],"imports":{"7":{"path":"arena.glb","format":"Glb","semantic":true},"8":{"path":"cue.wav","format":"Audio","semantic":true}}})).unwrap()).unwrap();
    let mut manifest: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    manifest["required_capabilities"]
        .as_array_mut()
        .unwrap()
        .extend([
            "assets.catalog".into(),
            "game_asset_lookup".into(),
            "game_audio_play".into(),
        ]);
    std::fs::write(&path, serde_json::to_vec(&manifest).unwrap()).unwrap();
    let (m, a, _) = manager();
    let parent = m.create(&a, &path, 17).unwrap();
    m.configure_checkpoints(&a, &parent, schema("production@v1"), BTreeMap::new(), false)
        .unwrap();
    cue_step(&m, &a, &parent);
    let saved = m.checkpoint(&a, &parent).unwrap();
    let child = m
        .fork_with_provider(&a, &saved, ForkProvider::ProductionAssets)
        .unwrap();
    let old = m.semantic_asset_binding(&a, &parent, 8).unwrap().0;
    assert_ne!(old, m.semantic_asset_binding(&a, &child, 8).unwrap().0);
    for _ in 0..3 {
        cue_step(&m, &a, &parent);
        cue_step(&m, &a, &child);
        let p = decoded(&m, &a, &parent);
        let c = decoded(&m, &a, &child);
        assert_eq!(logical(&p.world.state), logical(&c.world.state));
        assert_eq!(p.world.rng, c.world.rng);
        assert_eq!(bodies(&p), bodies(&c));
        assert_eq!(p.effect_watermark, 0);
        assert_eq!(c.effect_watermark, 0);
    }
    m.select_interactive(&a, &parent).unwrap();
    let mut effects = Effects::headless();
    let before = decoded(&m, &a, &parent);
    for _ in 0..3 {
        m.present(&a, &parent, &mut effects).unwrap();
    }
    let after = decoded(&m, &a, &parent);
    assert_eq!(before.world.pin, after.world.pin);
    assert_eq!(before.world.state, after.world.state);
    assert_eq!(before.world.rng, after.world.rng);
    assert_eq!(after.effect_watermark, 0);
    std::fs::write(path.parent().unwrap().join("assets/arena.glb"), mesh(0.9)).unwrap();
    let (ticket, base) = prepare(
        &m,
        &a,
        &parent,
        7,
        "arena.glb",
        fluxr::native_runtime::asset_data::Format::Glb,
    );
    m.semantic_asset_publish(&a, &parent, &base, &ticket)
        .unwrap();
    assert!(m.validate_semantic_asset(&a, &parent, old).is_err());
    cue_step(&m, &a, &parent);
    m.rollback(&a, &parent, &saved).unwrap();
    let hash = cue_step(&m, &a, &parent);
    m.rollback(&a, &parent, &saved).unwrap();
    assert_eq!(cue_step(&m, &a, &parent), hash);
    m.destroy(&a, &child).unwrap();
    drop(child);
    cue_step(&m, &a, &parent);
    std::fs::write(
        path.parent().unwrap().join("game.fluxr"),
        checked_source().replace("add field state steps 1", "div field state steps 0"),
    )
    .unwrap();
    let failed = m.create(&a, &path, 17).unwrap();
    m.configure_checkpoints(&a, &failed, schema("production@v1"), BTreeMap::new(), false)
        .unwrap();
    let before = pin(&m, &a, &failed);
    m.pause(&a, &failed, false).unwrap();
    let rejected = m.step(&a, &failed, &[Default::default()]).unwrap();
    assert_eq!(rejected.completed_ticks, 0);
    assert!(rejected.fault.is_some());
    assert!(rejected.ticks.is_empty());
    assert_eq!(pin(&m, &a, &failed), before);
    assert_eq!(decoded(&m, &a, &failed).effect_watermark, 0);
    cue_step(&m, &a, &parent);
}
