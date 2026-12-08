//! Actual checked GAME.json route, with CPU roots in ordinary tests and the
//! existing renderer on a private native desktop for the opt-in device test.
#[allow(dead_code)]
mod support;
use fluxr::native_runtime::asset_data;
use fluxr_game_host::{
    Host, replay,
    simulation::{Configuration, Effects, Simulation},
};
use serde_json::json;
use std::{
    fs,
    path::{Path, PathBuf},
};

fn checked_source() -> String {
    support::game_source()
        .replace("new Placement 6 0", "new Placement 6 1")
        .replace("do 1 axes list float 2", "do 2 axes list float cue uint 3")
        .replace("set axes host game_input_snapshot list float 0", "set axes host game_input_snapshot list float 0\nset cue host game_audio_play uint 2 uint host game_asset_lookup uint 1 uint 2u float 0f")
}
fn fixture(source: &str) -> PathBuf {
    let root = support::root();
    fs::create_dir(root.join("assets")).unwrap();
    fs::write(root.join("assets/mesh.glb"), support::glb(0.7, 3)).unwrap();
    fs::write(root.join("assets/cue.wav"), support::wav(441)).unwrap();
    fs::write(
        root.join("assets/catalog.json"),
        serde_json::to_vec(&json!({
            "schema":"fluxr-game-assets-v1","resources":["unit-box"],"imports":{
                "1":{"path":"mesh.glb","format":"Glb","semantic":true},
                "2":{"path":"cue.wav","format":"Audio","semantic":true}
            }
        }))
        .unwrap(),
    )
    .unwrap();
    fs::write(root.join("game.fluxr"), source).unwrap();
    let mut manifest: serde_json::Value =
        serde_json::from_str(include_str!("../examples/minimal/game.json")).unwrap();
    manifest["required_capabilities"] = json!([
        "render.primitives",
        "game_input_snapshot",
        "assets.catalog",
        "game_asset_lookup",
        "game_audio_play"
    ]);
    fs::write(
        root.join("game.json"),
        serde_json::to_vec(&manifest).unwrap(),
    )
    .unwrap();
    root
}
fn load(root: &Path) -> (Host, fluxr_game_host::Game) {
    let mut host = Host::new();
    let game = host.load(&root.join("game.json")).unwrap();
    (host, game)
}

#[test]
fn normal_manifest_imports_mesh_and_records_checked_cues_without_a_device() {
    let root = fixture(&checked_source());
    let (_host, mut game) = load(&root);
    let mut simulation = Simulation::new(&mut game, Configuration::default()).unwrap();
    let mut effects = Effects::headless();
    let result = simulation.step(&[Default::default()], &mut effects);
    assert_eq!(result.completed_ticks, 1, "{:?}", result.fault);
    let cue = &result.ticks[0].cues;
    assert_eq!(cue.delivery, "muted_recorded");
    assert_eq!(cue.intents.len(), 1);
    assert_eq!(cue.intents[0].asset_id, 2);
    assert!(cue.irreversible_ids.is_empty());
    assert_eq!(simulation.effect_watermark().unwrap(), 0);
    let before = simulation.semantic_hash();
    simulation.present(&mut effects).unwrap();
    assert_eq!(simulation.semantic_hash(), before);
    assert_eq!(simulation.effect_watermark().unwrap(), 0);
}

#[test]
fn trap_invalid_draw_missing_asset_and_invalid_gain_reject_without_cues() {
    for source in [
        checked_source().replace("ret new Frame 3 add state 1", "ret new Frame 3 div state 0"),
        checked_source().replace("new Placement 6 1", "new Placement 6 999"),
        checked_source().replace("uint 2u float 0f", "uint 99u float 0f"),
        checked_source().replace("uint 2u float 0f", "uint 2u float 2f"),
        checked_source().replace("uint 2u float 0f", "uint 1u float 0f"),
    ] {
        let root = fixture(&source);
        let (_host, mut game) = load(&root);
        let original = game.world.state().clone();
        let mut simulation = Simulation::new(&mut game, Configuration::default()).unwrap();
        let mut effects = Effects::headless();
        let result = simulation.step(&[Default::default()], &mut effects);
        assert_eq!(result.completed_ticks, 0);
        assert!(result.fault.is_some());
        assert_eq!(simulation.world().state(), &original);
        assert_eq!(simulation.effect_watermark().unwrap(), 0);
        assert!(effects.cue_receipt().intents.is_empty());
    }
}

#[test]
fn preview_and_stale_candidate_cannot_emit_or_replay_a_cue() {
    let root = fixture(&checked_source());
    let (_host, mut game) = load(&root);
    let observed = game.world.clone();
    let mut prepared = game.code.prepare(Default::default()).unwrap();
    let preview = prepared.evaluate(&observed).unwrap();
    drop(preview);
    assert_eq!(game.effect_watermark().unwrap(), 0);
    let candidate = prepared.evaluate(&game.world).unwrap();
    let duplicate = prepared.evaluate(&game.world).unwrap();
    drop(prepared);
    game.world.commit(candidate).unwrap();
    assert!(game.world.commit(duplicate).is_err());
    assert_eq!(game.effect_watermark().unwrap(), 0);
    // A later actual tick records only its own cue; committed-but-unrouted old
    // CPU intents are discarded at the next evaluation, never external playback.
    let mut simulation = Simulation::new(&mut game, Configuration::default()).unwrap();
    let mut effects = Effects::headless();
    let result = simulation.step(&[Default::default()], &mut effects);
    assert_eq!(result.completed_ticks, 1);
    assert_eq!(result.ticks[0].cues.intents.len(), 1);
    assert_eq!(simulation.effect_watermark().unwrap(), 0);
}

#[test]
fn cue_intents_and_semantic_hash_replay_across_fresh_owned_handles() {
    let root = fixture(&checked_source());
    let mut observed = vec![];
    let mut expected = None;
    for _ in 0..2 {
        let (_host, mut game) = load(&root);
        let mut simulation = Simulation::new(&mut game, Configuration::default()).unwrap();
        let trace = replay::Trace {
            schema: replay::TRACE_SCHEMA.into(),
            provenance: simulation.provenance().clone(),
            inputs: vec![Default::default(), Default::default()],
        };
        if let Some(expected) = &expected {
            simulation.validate_replay(expected).unwrap();
        } else {
            expected = Some(trace.clone());
        }
        let result = simulation.replay(&trace, &mut Effects::headless());
        assert_eq!(result.completed_ticks, 2);
        assert!(
            result
                .ticks
                .iter()
                .all(|t| t.cues.delivery == "muted_recorded")
        );
        observed.push((
            simulation.semantic_hash(),
            serde_json::to_value(result.ticks.iter().map(|t| &t.cues).collect::<Vec<_>>()).unwrap(),
        ));
    }
    assert_eq!(observed[0], observed[1]);
}

#[test]
fn manifest_requires_catalog_capability_and_preserves_checked_failure() {
    let root = fixture(&checked_source());
    let mut manifest: serde_json::Value =
        serde_json::from_slice(&fs::read(root.join("game.json")).unwrap()).unwrap();
    manifest["required_capabilities"] = json!([
        "render.primitives",
        "game_input_snapshot",
        "game_asset_lookup",
        "game_audio_play"
    ]);
    fs::write(
        root.join("game.json"),
        serde_json::to_vec(&manifest).unwrap(),
    )
    .unwrap();
    assert_eq!(
        Host::new()
            .load(&root.join("game.json"))
            .err()
            .unwrap()
            .code,
        "capability"
    );
}

#[test]
fn manifest_rejects_unqualified_catalog_entries_and_duplicate_ids() {
    for (imports, expected) in [
        (
            r#""0":{"path":"mesh.glb","format":"Glb","semantic":true}"#,
            "capability",
        ),
        (
            r#""512":{"path":"mesh.glb","format":"Glb","semantic":true}"#,
            "capability",
        ),
        (
            r#""1":{"path":"mesh.glb","format":"Glb","semantic":false}"#,
            "capability",
        ),
        (
            r#""1":{"path":"mesh.glb","format":"Texture","semantic":true}"#,
            "capability",
        ),
        (
            r#""1":{"path":"mesh.glb","format":"Glb","semantic":true},"1":{"path":"mesh.glb","format":"Glb","semantic":true}"#,
            "assets",
        ),
    ] {
        let root = fixture(&checked_source());
        fs::write(root.join("assets/catalog.json"), format!(r#"{{"schema":"fluxr-game-assets-v1","resources":["unit-box"],"imports":{{{imports}}}}}"#)).unwrap();
        assert_eq!(
            Host::new()
                .load(&root.join("game.json"))
                .err()
                .unwrap()
                .code,
            expected
        );
    }
}

#[test]
#[ignore = "real native renderer/audio; run on an owned private never-switched desktop"]
fn native_checked_game_projects_mesh_and_dispatches_only_new_committed_audio() {
    use macroquad::prelude::*;
    let root = fixture(&checked_source());
    let (_host, mut game) = load(&root);
    let complete = std::rc::Rc::new(std::cell::Cell::new(false));
    let observed = complete.clone();
    macroquad::Window::from_config(
        Conf {
            window_title: "FluxR checked presentation qualification".into(),
            window_width: 256,
            window_height: 256,
            sample_count: 1,
            ..Default::default()
        },
        async move {
            let mut simulation = Simulation::new(&mut game, Configuration::default()).unwrap();
            let mut effects = Effects::rendered();
            let counters = asset_data::stage_counts();
            let mut preparations = 0;
            while !simulation.prepare_presentation(&mut effects).unwrap() {
                preparations += 1;
                assert!(preparations < 64);
                next_frame().await;
            }
            assert_eq!(asset_data::stage_counts(), counters);
            let result = simulation.step(&[Default::default()], &mut effects);
            assert_eq!(result.completed_ticks, 1, "{:?}", result.fault);
            assert_eq!(result.ticks[0].cues.delivery, "played");
            assert_eq!(result.ticks[0].cues.irreversible_ids.len(), 1);
            assert!(result.ticks[0].camera.unwrap());
            assert_eq!(result.ticks[0].mesh_draws, Some(1));
            next_frame().await;
            let watermark = simulation.effect_watermark().unwrap();
            for _ in 0..3 {
                simulation.present(&mut effects).unwrap();
                next_frame().await;
                assert_eq!(simulation.effect_watermark().unwrap(), watermark);
            }
            assert_eq!(asset_data::stage_counts(), counters);
            println!(
                "FLUXR_CHECKED_PRESENTATION_COMPLETE tick={} effects={} preparations={} mesh=committed audio=postcommit repeated_present=draw_only",
                simulation.world().tick(),
                watermark,
                preparations
            );
            observed.set(true);
        },
    );
    assert!(complete.get());
}

#[test]
#[ignore = "spawns actual normal GAME.json host; run on an owned private desktop"]
fn native_regular_game_json_dispatches_checked_cues_in_the_shipped_entry_path() {
    use std::{
        process::{Command, Stdio},
        time::{Duration, Instant},
    };
    let source = checked_source();
    let (prefix, _) = source.rsplit_once("false").expect("last close expression");
    let source = format!("{prefix}le 2 state\n");
    let root = fixture(&source);
    let log = fs::File::create(root.join("normal-host.log")).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_fluxr-game-host"));
    command
        .arg(root.join("game.json"))
        .env("PATH", "")
        .stdin(Stdio::null())
        .stdout(log.try_clone().unwrap())
        .stderr(log);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    let mut child = command.spawn().unwrap();
    let start = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if start.elapsed() > Duration::from_secs(30) {
            child.kill().unwrap();
            let _ = child.wait();
            panic!("normal game did not close at its checked limit");
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let text = fs::read_to_string(root.join("normal-host.log")).unwrap();
    assert!(status.success(), "{text}");
    let events: Vec<serde_json::Value> = text
        .lines()
        .filter(|line| line.starts_with('{'))
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let frames: Vec<_> = events
        .iter()
        .filter(|event| event["event"] == "frame_completed")
        .collect();
    assert_eq!(frames.len(), 3, "{text}");
    for (n, frame) in frames.iter().enumerate() {
        assert_eq!(frame["data"]["mesh_draws"], 1);
        assert_eq!(frame["data"]["cues"]["delivery"], "played");
        assert_eq!(frame["data"]["cues"]["intents"][0]["asset_id"], 2);
        assert_eq!(frame["data"]["cues"]["irreversible_ids"][0], (n + 1) as u64);
    }
    assert!(events.iter().all(|e| e["pid"] == events[0]["pid"]));
    assert!(!root.join("Cargo.toml").exists());
    println!(
        "FLUXR_NORMAL_GAME_PRESENTATION_COMPLETE frames=3 checked_cues=3 executable={} root={}",
        env!("CARGO_BIN_EXE_fluxr-game-host"),
        root.display()
    );
}

#[test]
#[ignore = "real audio and rollback on a private never-switched desktop"]
fn native_emitted_audio_ids_survive_logical_rollback_without_old_cue_replay() {
    use fluxr_game_host::{
        checkpoint::{Data, RollbackMode},
        publication::{Bounds, Coordinator},
        state_schema::{Schema, Shape},
    };
    use macroquad::prelude::*;
    let root = fixture(&checked_source());
    let (_host, game) = load(&root);
    let mut owner = Coordinator::new(game, Bounds::default()).unwrap();
    owner
        .configure_checkpoints(
            Schema {
                id: "minimal-counter@v1".into(),
                shape: Shape::I64,
            },
            Default::default(),
        )
        .unwrap();
    let saved = owner.checkpoint().unwrap();
    let complete = std::rc::Rc::new(std::cell::Cell::new(false));
    let observed = complete.clone();
    macroquad::Window::from_config(
        Conf {
            window_title: "FluxR audio rollback contract".into(),
            window_width: 256,
            window_height: 256,
            sample_count: 1,
            ..Default::default()
        },
        async move {
            let mut effects = Effects::rendered();
            for expected in [1u64, 2] {
                let mut attempts = 0;
                while !owner
                    .simulate(Default::default(), |sim| {
                        sim.prepare_presentation(&mut effects)
                    })
                    .unwrap()
                    .unwrap()
                {
                    attempts += 1;
                    assert!(attempts < 64);
                    next_frame().await;
                }
                let result = owner
                    .simulate(Default::default(), |sim| {
                        sim.step(&[Default::default()], &mut effects)
                    })
                    .unwrap();
                assert!(result.fault.is_none(), "{:?}", result.fault);
                assert_eq!(result.ticks[0].cues.delivery, "played");
                assert_eq!(result.ticks[0].mesh_draws, Some(1));
                assert_eq!(result.ticks[0].cues.irreversible_ids, vec![expected]);
                assert_eq!(result.ticks[0].world.tick, "1");
                next_frame().await;
                let before = owner.generation().world.pin().clone();
                assert_eq!(
                    owner
                        .rollback(&saved, RollbackMode::RequireReversible)
                        .err()
                        .unwrap()
                        .code,
                    "irreversible_effects"
                );
                assert_eq!(owner.generation().world.pin(), &before);
                let receipt = owner.rollback(&saved, RollbackMode::LogicalState).unwrap();
                assert_eq!(
                    receipt.irreversible_effects_since_checkpoint,
                    (1..=expected).collect::<Vec<_>>()
                );
                assert_eq!(
                    Data::decode(owner.checkpoint().unwrap().value.bytes())
                        .unwrap()
                        .effect_watermark,
                    expected
                );
            }
            println!(
                "FLUXR_AUDIO_ROLLBACK_COMPLETE played_ids=1,2 strict_rollback=rejected logical_rollback=accepted old_cues=replay_impossible ledger=nonrewindable"
            );
            observed.set(true);
        },
    );
    assert!(complete.get());
}
