//! Run the already-built binary directly; no compiler or subprocess is used.
//! Real rendering is qualified by semantic receipts, with no image assertions.
use fluxr::{
    game_api::{FromWire, Handle, Owner, ServiceLifecycle},
    structured::Value,
};
use fluxr_game_host::{
    Host,
    physics::{MAX_BYTES, Physics},
    simulation::{Configuration, Effects, Simulation},
};
use macroquad::prelude::*;
use serde_json::json;
use std::{path::PathBuf, sync::Arc};

const SOURCE: &str = include_str!("../tests/physics_script.fluxr");
fn fixture(variant: usize) -> PathBuf {
    let root =
        PathBuf::from(std::env::var_os("FLUXR_GAME_TEST_ROOT").expect("external fixture root"));
    assert!(root.is_absolute() && !root.starts_with(env!("CARGO_MANIFEST_DIR")));
    let root = root.join(format!(
        "physics-qualification-{}-{variant}",
        std::process::id()
    ));
    std::fs::create_dir_all(root.join("assets")).unwrap();
    let source = if variant == 0 {
        SOURCE.to_owned()
    } else {
        SOURCE
            .replace("0.03f", "0.06f")
            .replace("sub field state health 1", "sub field state health 2")
            .replace("le 0.3f x", "le 0.6f x")
    };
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
    m["state_schema_id"] = json!("physics-qualification@v1");
    m["state_entities"] = json!([[0]]);
    std::fs::write(
        root.join("game.json"),
        serde_json::to_vec_pretty(&m).unwrap(),
    )
    .unwrap();
    root.join("game.json")
}
async fn run(rendered: bool) {
    let executable = std::env::current_exe().unwrap();
    let before = fluxr_game_host::digest(&std::fs::read(&executable).unwrap());
    let mut host = Host::new();
    for variant in 0..2 {
        let path = fixture(variant);
        let mut game = host.load(&path).unwrap();
        let provenance =
            fluxr_game_host::replay::Provenance::for_game(&game, Configuration::default());
        let mut simulation = Simulation::new(&mut game, Configuration::default()).unwrap();
        let mut effects = if rendered {
            Effects::rendered()
        } else {
            Effects::headless()
        };
        for _ in 0..16 {
            let result = simulation.step(&[Default::default()], &mut effects);
            assert!(result.fault.is_none(), "{:?}", result.fault);
            assert_eq!(result.completed_ticks, 1);
            assert_eq!(result.ticks[0].draw_intents, 4);
            if rendered {
                assert_eq!(result.ticks[0].camera, Some(true));
                simulation.present(&mut effects).unwrap();
                next_frame().await;
            }
            // Draw translation is exactly the authored snapshot, not inferred
            // from renderer placement. This contract checks no raster data.
            let Value::Record(state) = simulation.world().state() else {
                panic!("state");
            };
            let position = Vec::<f32>::from_wire(state[4].clone()).unwrap();
            let Value::Variant(5, Some(draw)) = &result.ticks[0].draws[2] else {
                panic!("box");
            };
            let Value::Record(draw) = draw.as_ref() else {
                panic!("box fields");
            };
            let Value::Record(at) = &draw[0] else {
                panic!("translation");
            };
            assert_eq!(
                at.as_ref(),
                position
                    .iter()
                    .map(|p| Value::F32(p.to_bits()))
                    .collect::<Vec<_>>()
                    .as_slice()
            );
        }
        let state = simulation.world().state().clone();
        let semantic_hash = simulation.semantic_hash();
        let native = simulation.world().physics().clone();
        drop(simulation);
        let Value::Record(state) = state else {
            panic!("state");
        };
        let dx = if variant == 0 { 0.03 } else { 0.06 };
        assert_eq!(state[1], Value::I64(16));
        assert_eq!(state[2], Value::I64(100 - 16 * (variant as i64 + 1)));
        assert_eq!(state[3], Value::I64(1));
        let checked_position = Vec::<f32>::from_wire(state[4].clone()).unwrap();
        assert!((checked_position[0] - dx * 15.).abs() < 0.005);
        let restored = Physics::stage_restore(
            &native.snapshot,
            Owner {
                session_id: "qualification".into(),
                world_id: "inspection".into(),
                resource_generation: 1,
            },
            MAX_BYTES,
        )
        .unwrap();
        let handle =
            Handle::from_wire(restored.translation[&u64::from_wire(state[0].clone()).unwrap()]);
        let mut physics = restored.world;
        let actual = Vec::<f32>::from_wire(
            physics
                .invoke("game_entity_snapshot", &[Value::U64(handle.to_wire())])
                .unwrap(),
        )
        .unwrap();
        assert!((actual[0] - dx * 16.).abs() < 0.005);
        println!(
            "{}",
            json!({"event":"physics_script_qualified","pid":std::process::id(),"rendered":rendered,"variant":variant,"ticks":16,"health":state[2],"pickup":state[3],"checked_position":checked_position,"native_position":actual,"native_semantic":fluxr_game_host::digest(&native.semantic),"semantic_hash":semantic_hash,"provenance":provenance,"executable":executable,"executable_sha256":before})
        );
        game.stop();
    }
    assert_eq!(
        before,
        fluxr_game_host::digest(&std::fs::read(executable).unwrap())
    );
}
fn main() {
    if std::env::args().any(|a| a == "--rendered") {
        macroquad::Window::from_config(
            Conf {
                window_title: "FluxR native physics qualification".into(),
                window_width: 640,
                window_height: 480,
                sample_count: 1,
                ..Default::default()
            },
            run(true),
        );
    } else {
        // Headless operations do not yield; poll once without a graphics context.
        struct Wake;
        impl std::task::Wake for Wake {
            fn wake(self: Arc<Self>) {}
        }
        let waker = std::task::Waker::from(Arc::new(Wake));
        let mut cx = std::task::Context::from_waker(&waker);
        let mut future = std::pin::pin!(run(false));
        assert!(std::future::Future::poll(future.as_mut(), &mut cx).is_ready());
    }
}
