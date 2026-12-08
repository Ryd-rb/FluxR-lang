//! Actual render calls and bounded pass/depth/layout/gameplay contracts only.
//! No readback, image object, screenshot, encoding or image metadata assertions.
use fluxr::native_runtime::game_renderer::Renderer;
use fluxr_game_host::{
    Host,
    experiments::{Budget, Manager},
    inspection::{CaptureStore, Operation, Project, Tools},
    simulation::{Effects, Simulation},
};
use macroquad::prelude::*;
use std::{collections::BTreeMap, path::PathBuf};

fn main() {
    let root = PathBuf::from(
        std::env::args_os()
            .nth(1)
            .expect("new external fixture root"),
    );
    std::fs::create_dir(&root).unwrap();
    std::fs::create_dir(root.join("assets")).unwrap();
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
    let mut manifest: serde_json::Value =
        serde_json::from_slice(include_bytes!("minimal/game.json")).unwrap();
    manifest["frame_cells"] = 8192.into();
    std::fs::write(
        root.join("game.json"),
        serde_json::to_vec(&manifest).unwrap(),
    )
    .unwrap();
    macroquad::Window::from_config(
        macroquad::miniquad::conf::Conf {
            window_title: "FluxR explicit target contracts".into(),
            window_width: 640,
            window_height: 480,
            sample_count: 1,
            ..Default::default()
        },
        async move {
            let mut host = Host::new();
            let mut game = host.load_seeded(&root.join("game.json"), 7).unwrap();
            let mut sim = Simulation::new(&mut game, Default::default()).unwrap();
            let receipt = sim.step(&[Default::default()], &mut Effects::headless());
            assert!(receipt.fault.is_none());
            assert_eq!(receipt.completed_ticks, 1);
            let pin = sim.world().pin().clone();
            let state = sim.world().state().clone();
            let rng = sim.rng();
            let semantic = sim.semantic_hash();
            let mut draws = receipt.ticks[0].draws.as_ref().clone();
            // Two perspective passes, a clear inside the second pass, two overlays.
            draws.extend([
                draws[1].clone(),
                draws[2].clone(),
                draws[0].clone(),
                draws[2].clone(),
                draws[3].clone(),
            ]);
            let target = render_target_ex(
                320,
                180,
                RenderTargetParams {
                    sample_count: 1,
                    depth: true,
                },
            );
            let mut renderer = Renderer::default();
            for _ in 0..6 {
                let previous = Camera3D {
                    position: vec3(0., 0., 9.),
                    target: Vec3::ZERO,
                    up: Vec3::Y,
                    fovy: 1.,
                    z_near: 0.1,
                    z_far: 100.,
                    aspect: Some(1.),
                    viewport: Some((7, 11, 101, 83)),
                    ..Default::default()
                };
                set_camera(&previous);
                let (pass, depth, viewport, matrix) = unsafe {
                    let gl = get_internal_gl();
                    (
                        gl.quad_gl.get_active_render_pass(),
                        gl.quad_gl.is_depth_test_enabled(),
                        gl.quad_gl.get_viewport(),
                        gl.quad_gl.get_projection_matrix(),
                    )
                };
                let (scene, surface) = renderer
                    .prepare(&draws)
                    .unwrap()
                    .dispatch_to_target(&target)
                    .unwrap();
                assert!(scene.camera);
                assert_eq!(scene.mesh_draws, 0);
                assert_eq!(surface.camera_passes, 2);
                assert_eq!(surface.clears, 2);
                assert_eq!(surface.overlays, 2);
                assert_eq!(surface.transitions, 7);
                assert_eq!(surface.verified_transitions, 7);
                unsafe {
                    let gl = get_internal_gl();
                    assert_eq!(gl.quad_gl.get_active_render_pass(), pass);
                    assert_eq!(gl.quad_gl.is_depth_test_enabled(), depth);
                    assert_eq!(gl.quad_gl.get_viewport(), viewport);
                    assert_eq!(gl.quad_gl.get_projection_matrix(), matrix);
                    if matches!(
                        gl.quad_context.info().backend,
                        macroquad::miniquad::Backend::OpenGl
                    ) {
                        assert_eq!(macroquad::miniquad::gl::glGetError(), 0);
                    }
                }
                assert_eq!(sim.world().pin(), &pin);
                assert_eq!(sim.world().state(), &state);
                assert_eq!(sim.rng(), rng);
                assert_eq!(sim.semantic_hash(), semantic);
                set_default_camera();
                next_frame().await;
            }
            println!(
                "FLX024_TARGET_CONTRACT_COMPLETE presentations=6 cameras=12 clears=12 overlays=12 state_rng_preserved=true readback=not_executed"
            );
            // Exercise the real render queue's cancellation and retirement.
            // Stop before readback; no artifact/image/encoding is created.
            std::fs::create_dir(root.join("capture-admission")).unwrap();
            let manager = Manager::new(
                BTreeMap::from([(
                    "native".into(),
                    b"local-contract-session-credential".to_vec(),
                )]),
                Budget::default(),
            )
            .unwrap();
            let client = manager
                .authenticate("native", b"local-contract-session-credential")
                .unwrap();
            let mut tools = Tools::new(
                &manager,
                BTreeMap::from([(
                    "game".into(),
                    Project {
                        manifest: root.join("game.json"),
                        checkpoint_schema: None,
                        conformance_checkpoints: false,
                    },
                )]),
                Some(CaptureStore::open(&root.join("capture-admission")).unwrap()),
                true,
            )
            .unwrap();
            tools.acknowledge_render_boundary().unwrap();
            let world = tools
                .execute(
                    &client,
                    Operation::Spawn {
                        project: "game".into(),
                        seed: 7,
                    },
                    0,
                )
                .unwrap();
            let pin = serde_json::from_value(world["world"].clone()).unwrap();
            let job = tools
                .execute(
                    &client,
                    Operation::Step {
                        expected: pin,
                        ticks: 1,
                    },
                    1,
                )
                .unwrap()["ticket"]
                .as_u64()
                .unwrap();
            tools.advance(2, None);
            let committed = tools
                .execute(&client, Operation::Poll { ticket: job }, 3)
                .unwrap();
            tools
                .execute(&client, Operation::Release { ticket: job }, 4)
                .unwrap();
            let pin = serde_json::from_value(committed["world"].clone()).unwrap();
            assert_eq!(
                tools
                    .execute(
                        &client,
                        Operation::Capture {
                            expected: pin,
                            name: "excessive-reservation".into(),
                            width: 1920,
                            height: 1080,
                        },
                        5
                    )
                    .unwrap_err()
                    .code,
                "capacity"
            );
            let pin = serde_json::from_value(committed["world"].clone()).unwrap();
            let job = tools
                .execute(
                    &client,
                    Operation::Capture {
                        expected: pin,
                        name: "cancel-before-readback".into(),
                        width: 320,
                        height: 180,
                    },
                    6,
                )
                .unwrap()["ticket"]
                .as_u64()
                .unwrap();
            let mut effects = Effects::rendered();
            tools.advance(7, Some(&mut effects));
            let pending = tools
                .execute(&client, Operation::Poll { ticket: job }, 8)
                .unwrap();
            assert_eq!(pending["status"], "pending");
            assert_eq!(pending["awaiting_presentation_boundary"], true);
            assert_eq!(pending["gpu_retirement_pending"], true);
            let cancelled = tools
                .execute(&client, Operation::Cancel { ticket: job }, 9)
                .unwrap();
            assert_eq!(cancelled["status"], "cancelled");
            assert_eq!(cancelled["completed_ticks"], 0);
            assert_eq!(
                tools
                    .execute(&client, Operation::Release { ticket: job }, 10)
                    .unwrap_err()
                    .code,
                "capacity"
            );
            next_frame().await;
            tools.acknowledge_render_boundary().unwrap();
            tools
                .execute(&client, Operation::Release { ticket: job }, 11)
                .unwrap();
            let pin = serde_json::from_value(committed["world"].clone()).unwrap();
            let observed = tools
                .execute(&client, Operation::Observe { world: pin }, 12)
                .unwrap();
            assert_eq!(observed["world"], committed["world"]);
            let pin = serde_json::from_value(committed["world"].clone()).unwrap();
            tools
                .execute(&client, Operation::Destroy { expected: pin }, 13)
                .unwrap();
            println!(
                "FLX024_CAPTURE_LIFECYCLE_COMPLETE actual_target_render=true cancellation_before_readback=true bounded_retirement=true exact_world_preserved=true"
            );
        },
    );
}
