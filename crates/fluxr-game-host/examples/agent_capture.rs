//! Manual product demonstration, not an image test. Run on a real graphics
//! target, then inspect the returned artifact visually. No image assertions.
use fluxr_game_host::{
    experiments::{Budget, Manager},
    input::InputSnapshot,
    inspection::{CaptureStore, Check, Operation, Project, Query, QueryKind, Tools},
    simulation::Effects,
};
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::PathBuf};
#[path = "inspection/fixture.rs"]
mod fixture;

fn main() {
    let root = PathBuf::from(
        std::env::args_os()
            .nth(1)
            .expect("new external demonstration directory"),
    );
    let supplied_manifest = std::env::args_os().nth(2).map(PathBuf::from);
    std::fs::create_dir(&root).expect("dedicated new directory");
    let root = root
        .canonicalize()
        .expect("external demonstration directory");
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
    // The shared scripted session covers qualified conformance spawn/fork,
    // pause/input/step, inspect/assert/replay, headless capture rejection and
    // cleanup. The native session below then captures a real committed scene.
    println!(
        "{}",
        json!({"headless_agent_scenario":fixture::scenario(&root)})
    );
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
                manifest: supplied_manifest.unwrap_or_else(|| root.join("game.json")),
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
            let paused = tools
                .execute(
                    &client,
                    Operation::Pause {
                        expected: pin,
                        paused: true,
                    },
                    1,
                )
                .unwrap();
            let pin = serde_json::from_value(paused["world"].clone()).unwrap();
            let input = tools
                .execute(
                    &client,
                    Operation::Input {
                        expected: pin,
                        tick: "1".into(),
                        input: InputSnapshot::default(),
                    },
                    2,
                )
                .unwrap();
            let pin = serde_json::from_value(input["world"].clone()).unwrap();
            let stepped = tools
                .execute(
                    &client,
                    Operation::Step {
                        expected: pin,
                        ticks: 1,
                    },
                    3,
                )
                .unwrap();
            let id = stepped["ticket"].as_u64().unwrap();
            tools.advance(4, None);
            let progress = tools
                .execute(&client, Operation::Poll { ticket: id }, 5)
                .unwrap();
            println!("{}", json!({"committed_simulation":progress}));
            tools
                .execute(&client, Operation::Release { ticket: id }, 6)
                .unwrap();
            let pin = serde_json::from_value(progress["world"].clone()).unwrap();
            let inspected = tools
                .execute(
                    &client,
                    Operation::Inspect {
                        expected: pin,
                        query: Query {
                            kind: QueryKind::State,
                            path: vec![],
                            offset: 0,
                            limit: 1,
                        },
                    },
                    7,
                )
                .unwrap();
            let pin = serde_json::from_value(progress["world"].clone()).unwrap();
            let checked = tools
                .execute(
                    &client,
                    Operation::Assert {
                        expected: pin,
                        checks: vec![Check {
                            path: vec![],
                            equals: fluxr::structured::Value::I64(1),
                        }],
                    },
                    8,
                )
                .unwrap();
            println!(
                "{}",
                json!({"committed_inspection":inspected,"state_assertion":checked})
            );
            let mut effects = Effects::rendered();
            let pin = serde_json::from_value(progress["world"].clone()).unwrap();
            // Explicit capture extent is independent of window/DPI dimensions.
            let submitted = tools
                .execute(
                    &client,
                    Operation::Capture {
                        expected: pin,
                        name: "committed-scene".into(),
                        width: 640,
                        height: 480,
                    },
                    9,
                )
                .unwrap();
            let id = submitted["ticket"].as_u64().unwrap();
            tools.advance(10, Some(&mut effects));
            macroquad::prelude::next_frame().await;
            tools.acknowledge_render_boundary().unwrap();
            tools.advance(11, Some(&mut effects));
            let captured = tools
                .execute(&client, Operation::Poll { ticket: id }, 12)
                .unwrap();
            println!("{}", json!({"manual_capture":captured}));
            macroquad::prelude::next_frame().await;
            tools
                .execute(&client, Operation::Release { ticket: id }, 13)
                .unwrap();
            let pin = serde_json::from_value(progress["world"].clone()).unwrap();
            let destroyed = tools
                .execute(&client, Operation::Destroy { expected: pin }, 14)
                .unwrap();
            println!("{}", json!({"cleanup":destroyed}));
        },
    );
}
