//! Manual product demonstration, not an image test. Run on a real graphics
//! target, then inspect the returned artifact visually. No image assertions.
use fluxr_game_host::{
    experiments::{Budget, Manager},
    inspection::{CaptureStore, Operation, Project, Tools},
    simulation::Effects,
};
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::PathBuf};

fn main() {
    let root = PathBuf::from(
        std::env::args_os()
            .nth(1)
            .expect("new external demonstration directory"),
    );
    std::fs::create_dir(&root).expect("dedicated new directory");
    std::fs::create_dir(root.join("assets")).unwrap();
    std::fs::create_dir(root.join("captures")).unwrap();
    std::fs::write(
        root.join("game.fluxr"),
        include_bytes!("minimal/game.fluxr"),
    )
    .unwrap();
    std::fs::write(
        root.join("assets/catalog.json"),
        include_bytes!("minimal/assets/catalog.json"),
    )
    .unwrap();
    let mut manifest: Value = serde_json::from_slice(include_bytes!("minimal/game.json")).unwrap();
    manifest["frame_cells"] = 8192.into();
    std::fs::write(
        root.join("game.json"),
        serde_json::to_vec(&manifest).unwrap(),
    )
    .unwrap();
    macroquad::Window::from_config(
        macroquad::miniquad::conf::Conf {
            window_title: "FluxR committed agent capture".into(),
            window_width: 640,
            window_height: 480,
            high_dpi: false,
            sample_count: 1,
            ..Default::default()
        },
        async move {
            // Establish the native presentation boundary before enabling capture.
            macroquad::prelude::next_frame().await;
            let m = Manager::new(
                BTreeMap::from([("manual".into(), b"manual-local-process-authority".to_vec())]),
                Budget::default(),
            )
            .unwrap();
            let client = m
                .authenticate("manual", b"manual-local-process-authority")
                .unwrap();
            let p = Project {
                manifest: root.join("game.json"),
                checkpoint_schema: None,
                conformance_checkpoints: false,
            };
            let store = CaptureStore::open(&root.join("captures")).unwrap();
            let mut tools =
                Tools::new(&m, BTreeMap::from([("game".into(), p)]), Some(store), true).unwrap();
            tools.acknowledge_render_boundary().unwrap();
            let spawned = tools
                .execute(
                    &client,
                    Operation::Spawn {
                        project: "game".into(),
                        seed: 7,
                    },
                    0,
                )
                .unwrap();
            let pin = serde_json::from_value(spawned["world"].clone()).unwrap();
            let stepped = tools
                .execute(
                    &client,
                    Operation::Step {
                        expected: pin,
                        ticks: 1,
                    },
                    1,
                )
                .unwrap();
            let id = stepped["ticket"].as_u64().unwrap();
            tools.advance(2, None);
            let progress = tools
                .execute(&client, Operation::Poll { ticket: id }, 3)
                .unwrap();
            println!("{}", json!({"committed_simulation":progress}));
            tools
                .execute(&client, Operation::Release { ticket: id }, 4)
                .unwrap();
            let mut effects = Effects::rendered();
            let pin = serde_json::from_value(progress["world"].clone()).unwrap();
            // Request the actual native surface, including the platform's DPI/window
            // sizing policy. The product adapter rejects any dimension mismatch.
            let (width, height) = macroquad::miniquad::window::screen_size();
            let submitted = tools
                .execute(
                    &client,
                    Operation::Capture {
                        expected: pin,
                        name: "committed-scene".into(),
                        width: width as u32,
                        height: height as u32,
                    },
                    5,
                )
                .unwrap();
            let id = submitted["ticket"].as_u64().unwrap();
            tools.advance(6, Some(&mut effects));
            macroquad::prelude::next_frame().await;
            tools.acknowledge_render_boundary().unwrap();
            tools.advance(7, Some(&mut effects));
            let captured = tools
                .execute(&client, Operation::Poll { ticket: id }, 8)
                .unwrap();
            println!("{}", json!({"manual_capture":captured}));
            macroquad::prelude::next_frame().await;
            tools
                .execute(&client, Operation::Release { ticket: id }, 9)
                .unwrap();
        },
    );
}
