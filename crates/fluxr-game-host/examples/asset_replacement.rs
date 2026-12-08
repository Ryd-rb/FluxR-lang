// A real-device, no-build replacement fixture for FLX-027. Run the prebuilt
// example directly with an external FLUXR_GAME_TEST_ROOT; it edits only that root.
#[allow(dead_code)]
#[path = "../tests/support/mod.rs"]
mod support;
use fluxr::{
    native_runtime::{
        asset_data::{self, DeviceAsset, Format},
        game_renderer::Renderer,
    },
    structured::Value,
};
use fluxr_game_host::{
    Host,
    assets::{Assets, Budget, Status},
    simulation::{Configuration, Effects, Simulation},
};
use macroquad::prelude::*;
use serde_json::json;
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use support::*;
fn emit(event: &str, data: serde_json::Value) {
    println!(
        "{}",
        json!({"event":event,"pid":std::process::id(),"data":data})
    );
}
fn point(x: i64, y: i64, z: i64) -> Value {
    Value::Record(Arc::from(vec![Value::I64(x), Value::I64(y), Value::I64(z)]))
}
fn draws() -> Vec<Value> {
    vec![
        Value::Variant(0, Some(Arc::new(Value::I64(0x18202aff)))),
        Value::Variant(
            4,
            Some(Arc::new(Value::Record(Arc::from(vec![
                point(0, 0, 4),
                point(0, 0, 0),
                point(0, 1, 0),
                Value::F32(1f32.to_bits()),
                Value::F32(0.1f32.to_bits()),
                Value::F32(100f32.to_bits()),
            ])))),
        ),
        Value::Variant(
            8,
            Some(Arc::new(Value::Record(Arc::from(vec![
                Value::I64(0),
                point(0, 0, 0),
                Value::I64(0),
                Value::I64(1_000_000),
                Value::Bool(false),
                point(1, 1, 1),
            ])))),
        ),
        Value::Variant(7, None),
    ]
}
async fn wait_device(assets: &mut Assets, ticket: fluxr::game_api::Handle) -> Status {
    let start = Instant::now();
    loop {
        assets.publish_boundary().await.unwrap();
        let status = assets.receipt(ticket).unwrap().status;
        if status != Status::Loading {
            return status;
        }
        assert!(start.elapsed() < Duration::from_secs(10));
        next_frame().await;
    }
}
#[macroquad::main("FluxR asset replacement fixture")]
async fn main() {
    let root = root();
    fixture(&root);
    // Use the ordinary host's owner and deterministic simulation contract.
    std::fs::write(root.join("game.fluxr"), game_source()).unwrap();
    std::fs::create_dir(root.join("assets")).unwrap();
    std::fs::write(
        root.join("assets/catalog.json"),
        include_bytes!("minimal/assets/catalog.json"),
    )
    .unwrap();
    std::fs::write(root.join("game.json"), include_bytes!("minimal/game.json")).unwrap();
    let mut host = Host::new();
    let mut game = host.load(&root.join("game.json")).unwrap();
    let mut assets = Assets::for_game(&game, root.clone(), Budget::default(), true).unwrap();
    let mut tickets = Vec::new();
    for (id, path, format) in [
        (1, "mesh.glb", Format::Glb),
        (2, "texture.png", Format::Texture),
        (3, "tone.ogg", Format::Audio),
    ] {
        let ticket = assets.request(id, source(path, format)).unwrap();
        assert_eq!(wait_device(&mut assets, ticket).await, Status::Ready);
        emit("asset_ready", json!(assets.receipt(ticket).unwrap()));
        tickets.push(ticket);
    }
    game.admit_assets(&mut assets).unwrap();
    let mut simulation = Simulation::new(&mut game, Configuration::default()).unwrap();
    let mut effects = Effects::rendered();
    let trace = fluxr_game_host::replay::Trace {
        schema: fluxr_game_host::replay::TRACE_SCHEMA.into(),
        provenance: simulation.provenance().clone(),
        inputs: vec![],
    };
    simulation.validate_replay(&trace).unwrap();
    let mut renderer = Renderer::default();
    let scene = draws();
    let mut frames = 0;
    for edit in 0..6 {
        let old = assets.active(1).unwrap();
        let old_pin = assets.pin(old).unwrap();
        old_pin.bind_model(&mut renderer, 0).unwrap();
        // Request a material replacement while a prepared frame pins the old catalog.
        let prepared = renderer.prepare(&scene).unwrap();
        std::fs::write(root.join("mesh.glb"), glb(0.2 + edit as f32 * 0.1, 3)).unwrap();
        let ticket = assets.request(1, source("mesh.glb", Format::Glb)).unwrap();
        let before = asset_data::stage_counts();
        let receipt = prepared.dispatch().unwrap();
        assert!(receipt.camera && receipt.mesh_draws == 1);
        assert_eq!(asset_data::stage_counts(), before);
        next_frame().await;
        frames += 1;
        assert_eq!(wait_device(&mut assets, ticket).await, Status::Ready);
        emit("asset_reload", json!(assets.receipt(ticket).unwrap()));
        assets.retire();
        assert!(assets.pin(old).is_ok());
        drop(old_pin); // renderer still pins the queued generation
        let latest = assets.pin(assets.active(1).unwrap()).unwrap();
        latest.bind_model(&mut renderer, 0).unwrap();
        effects.bind_asset(&latest, 0).unwrap();
        assets.retire();
        assert!(assets.pin(old).is_err());
        let texture_pin = assets.pin(assets.active(2).unwrap()).unwrap();
        let sound_pin = assets.pin(assets.active(3).unwrap()).unwrap();
        let before = asset_data::stage_counts();
        let receipt = renderer.prepare(&scene).unwrap().dispatch().unwrap();
        assert_eq!(receipt.mesh_draws, 1);
        if let Some(DeviceAsset::Texture(texture)) = texture_pin.generation().device() {
            draw_texture(texture, 8., 8., WHITE);
        } else {
            panic!("texture not device ready")
        }
        if let Some(DeviceAsset::Audio(sound)) = sound_pin.generation().device() {
            macroquad::audio::play_sound_once(sound);
        } else {
            panic!("audio not device ready")
        }
        assert_eq!(asset_data::stage_counts(), before);
        next_frame().await;
        frames += 1;
        let state = simulation.step(&[Default::default()], &mut effects);
        assert_eq!(state.completed_ticks, 1);
        assert!(state.fault.is_none());
        assets.release_ticket(ticket).unwrap();
    }
    let old_audio = assets.active(3).unwrap();
    let audio_pin = assets.pin(old_audio).unwrap();
    let playing = audio_pin.play_audio(0.1, true).unwrap();
    let replacement = assets
        .request(3, source("sound.wav", Format::Audio))
        .unwrap();
    assert_eq!(wait_device(&mut assets, replacement).await, Status::Ready);
    emit("audio_reload", json!(assets.receipt(replacement).unwrap()));
    drop(audio_pin);
    assets.retire();
    assert!(assets.pin(old_audio).is_ok());
    drop(playing);
    assets.retire();
    assert!(assets.pin(old_audio).is_err());
    assets.release_ticket(replacement).unwrap();
    for (id, path, format) in [
        (1, "mesh.glb", Format::Glb),
        (2, "texture.png", Format::Texture),
        (3, "tone.ogg", Format::Audio),
    ] {
        let old = assets.active(id).unwrap();
        std::fs::write(root.join(path), b"corrupt").unwrap();
        let ticket = assets.request(id, source(path, format)).unwrap();
        assert_eq!(wait_device(&mut assets, ticket).await, Status::Failed);
        assert_eq!(assets.active(id).unwrap(), old);
        emit(
            "failed_reload_retained",
            json!(assets.receipt(ticket).unwrap()),
        );
        assets.release_ticket(ticket).unwrap();
    }
    // Sources are now corrupt. Render all previous valid resources again.
    let before = asset_data::stage_counts();
    assert_eq!(
        renderer
            .prepare(&scene)
            .unwrap()
            .dispatch()
            .unwrap()
            .mesh_draws,
        1
    );
    assert_eq!(asset_data::stage_counts(), before);
    next_frame().await;
    frames += 1;
    for ticket in tickets {
        assets.release_ticket(ticket).unwrap();
    }
    renderer.clear_assets();
    assets.retire();
    emit(
        "asset_fixture_complete",
        json!({"frames":frames,"semantic_hash":simulation.semantic_hash(),"used":assets.used(),"root":root,"draw_source_reads":0,"draw_cpu_decodes":0,"manual_visual_review":false}),
    );
}
