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
        .replace("do 3 ignored unit position list float rng uint 4\n", "do 4 ignored unit position list float rng uint cue uint 5\n  set cue host game_audio_play uint 2 uint host game_asset_lookup uint 1 uint 8u float 0f\n")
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
    let path = cue_manifest();
    let (m, a, _) = manager();
    let parent = m.create(&a, &path, 17).unwrap();
    m.configure_checkpoints(&a, &parent, schema("production@v1"), BTreeMap::new(), false)
        .unwrap();
    exercise_muted_worlds(&m, &a, &parent, &path);
}

#[test]
fn imported_startup_requires_reserved_workspace_and_retained_generation_capacity() {
    let path = cue_manifest();
    for (jobs, bytes) in [(0, 4 << 20), (1, 1024)] {
        let mut budget = fluxr_game_host::author_transport::local_budget();
        budget.native_jobs = jobs;
        budget.asset_bytes = bytes;
        let m = fluxr_game_host::experiments::Manager::new(
            BTreeMap::from([("native".into(), b"local-budget-contract".to_vec())]),
            budget,
        )
        .unwrap();
        let a = m.authenticate("native", b"local-budget-contract").unwrap();
        assert_eq!(
            m.create(&a, &path, 17).err().unwrap().code,
            "resource_limit"
        );
    }
}
fn cue_manifest() -> std::path::PathBuf {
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
    path
}
fn exercise_muted_worlds(
    m: &fluxr_game_host::experiments::Manager,
    a: &fluxr_game_host::experiments::Client,
    parent: &fluxr_game_host::experiments::World,
    path: &std::path::Path,
) {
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
    // Establish the fixed simulation configuration before observing the rejected
    // frame's base; first-time configuration itself publishes a revision.
    m.reset(&a, &failed).unwrap();
    m.pause(&a, &failed, false).unwrap();
    let before = pin(&m, &a, &failed);
    let rejected = m.step(&a, &failed, &[Default::default()]).unwrap();
    assert_eq!(rejected.completed_ticks, 0);
    assert!(rejected.fault.is_some());
    assert!(rejected.ticks.is_empty());
    assert_eq!(pin(&m, &a, &failed), before);
    assert_eq!(decoded(&m, &a, &failed).effect_watermark, 0);
    cue_step(&m, &a, &parent);
}

#[test]
#[ignore = "real mesh/audio projection and target render on a private never-switched desktop"]
fn authenticated_render_projection_replacement_and_capture_retirement_are_draw_only() {
    use fluxr_game_host::{
        author_transport::{self, Session},
        inspection::{CaptureStore, Project, Tools},
    };
    use macroquad::prelude::*;
    use serde_json::{Value as Json, json};
    let path = cue_manifest();
    let storage = path.parent().unwrap().join("capture-admission");
    std::fs::create_dir(&storage).unwrap();
    let credentials = BTreeMap::from([("native".into(), b"local-presentation-contract".to_vec())]);
    let m = fluxr_game_host::experiments::Manager::new(
        credentials.clone(),
        author_transport::local_budget(),
    )
    .unwrap();
    let completed = std::rc::Rc::new(std::cell::Cell::new(false));
    let observed = completed.clone();
    macroquad::Window::from_config(
        Conf {
            window_title: "FluxR composed projection contracts".into(),
            window_width: 256,
            window_height: 256,
            sample_count: 1,
            ..Default::default()
        },
        async move {
            let tools = Tools::new(
                &m,
                BTreeMap::from([(
                    "game".into(),
                    Project {
                        manifest: path.clone(),
                        checkpoint_schema: Some(schema("production@v1")),
                        conformance_checkpoints: false,
                    },
                )]),
                Some(CaptureStore::open(&storage).unwrap()),
                true,
            )
            .unwrap();
            let mut session = Session::new(&m, tools, &credentials);
            fn call(s: &mut Session<'_>, action: Json) -> Json {
                let raw = serde_json::to_vec(&json!({"protocol":author_transport::PROTOCOL,
                    "request_id":"native_contract","author":"native",
                    "credential_hex": b"local-presentation-contract".iter().map(|b|format!("{b:02x}")).collect::<String>(),
                    "action":action})).unwrap();
                let response = s.handle(&raw, 1);
                assert!(response.error.is_none(), "{:?}", response.error);
                response.result.unwrap()
            }
            fn tool(s: &mut Session<'_>, op: Json) -> Json {
                call(
                    s,
                    json!({"kind":"tools","request":{"protocol":"fluxr-game-agent-tools-v1",
                    "request_id":"native_tool","operation":op}}),
                )
            }
            fn author(s: &mut Session<'_>, op: Json) -> Json {
                call(s, json!({"kind":"author","operation":op}))
            }
            fn tick(s: &mut Session<'_>, pin: &Json) -> Json {
                let id = tool(s, json!({"op":"step","expected":pin,"ticks":1}))["ticket"]
                    .as_u64()
                    .unwrap();
                assert!(s.tools.advance(2, None));
                let result = tool(s, json!({"op":"poll","ticket":id}));
                assert_eq!(result["status"], "completed");
                assert_eq!(result["fault"], Json::Null);
                assert_eq!(result["ticks"][0]["cues"]["delivery"], "muted_recorded");
                assert_eq!(result["ticks"][0]["cues"]["intents"][0]["asset_id"], 8);
                assert_eq!(result["ticks"][0]["cues"]["irreversible_ids"], json!([]));
                tool(s, json!({"op":"release","ticket":id}));
                result["world"].clone()
            }
            call(&mut session, json!({"kind":"connect"}));
            let initial = tool(
                &mut session,
                json!({"op":"spawn","project":"game","seed":17}),
            )["world"]
                .clone();
            let mut pin = tick(&mut session, &initial);
            let mut effects = Effects::rendered();
            next_frame().await;
            session.tools.acknowledge_render_boundary().unwrap();
            for replacement in [false, true] {
                if replacement {
                    std::fs::write(path.parent().unwrap().join("assets/arena.glb"), mesh(0.9))
                        .unwrap();
                    let ticket = author(
                        &mut session,
                        json!({"op":"asset","expected":pin,
                        "operation":{"op":"request","asset_id":7,"source":{"path":"arena.glb",
                            "format":"Glb","semantic":true,"clips":[],"anchors":[]}}}),
                    )["ticket"]
                        .clone();
                    let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
                    loop {
                        let r = author(
                            &mut session,
                            json!({"op":"asset","expected":pin,"operation":{"op":"observe","ticket":ticket}}),
                        );
                        if r["receipt"]["status"] != "Loading" {
                            assert_eq!(r["receipt"]["status"], "Ready", "{r}");
                            break;
                        }
                        assert!(std::time::Instant::now() < until);
                        next_frame().await;
                        session.tools.acknowledge_render_boundary().unwrap();
                    }
                    let new = author(&mut session, json!({"op":"asset","expected":pin,"operation":{"op":"publish","ticket":ticket}}))["world"].clone();
                    assert_ne!(new["asset_revision"], pin["asset_revision"]);
                    assert_ne!(new["resource_generation"], pin["resource_generation"]);
                    pin = tick(&mut session, &new);
                }
                let saved = pin.clone();
                let capture = tool(&mut session, json!({"op":"capture","expected":pin,
                    "name":if replacement {"replacement-target"} else {"initial-target"},"width":128,"height":96}))["ticket"].as_u64().unwrap();
                assert!(session.tools.advance(3, Some(&mut effects)));
                let staging = tool(&mut session, json!({"op":"poll","ticket":capture}));
                assert_eq!(staging["awaiting_asset_projection"], true, "{staging}");
                assert_eq!(staging["gpu_retirement_pending"], false);
                next_frame().await;
                session.tools.acknowledge_render_boundary().unwrap();
                assert!(session.tools.advance(4, Some(&mut effects)));
                let rendered = tool(&mut session, json!({"op":"poll","ticket":capture}));
                assert_eq!(rendered["awaiting_asset_projection"], false, "{rendered}");
                assert_eq!(rendered["awaiting_presentation_boundary"], true);
                assert_eq!(rendered["gpu_retirement_pending"], true);
                assert_eq!(rendered["artifact"], Json::Null);
                let cancelled = tool(&mut session, json!({"op":"cancel","ticket":capture}));
                assert_eq!(cancelled["status"], "cancelled");
                next_frame().await;
                session.tools.acknowledge_render_boundary().unwrap();
                tool(&mut session, json!({"op":"release","ticket":capture}));
                assert_eq!(
                    tool(&mut session, json!({"op":"observe","world":pin}))["world"],
                    saved
                );
            }
            call(&mut session, json!({"kind":"disconnect"}));
            println!(
                "FLUXR_COMPOSED_NATIVE_COMPLETE authenticated=true projections=2 mesh_replacement=true cpu_audio=muted target_renders=2 readback=not_executed pin_preserved=true"
            );
            observed.set(true);
        },
    );
    assert!(completed.get());
}
