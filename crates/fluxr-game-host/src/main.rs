use fluxr::native_runtime::game_renderer::Renderer;
use fluxr_game_host::{Fault, Game, Host, capabilities};
use macroquad::prelude::*;
use serde_json::json;
use std::{cell::RefCell, path::PathBuf, rc::Rc};

fn emit(event: &str, data: serde_json::Value) {
    println!(
        "{}",
        json!({"event": event, "pid": std::process::id(), "data": data})
    );
}

async fn run_game(game: &mut Game) -> Result<bool, Fault> {
    emit(
        "session_started",
        json!({"world": game.world.pin(), "state": game.world.state()}),
    );
    let mut renderer = Renderer::default();
    let mut prepared = game.code.prepare(game.limits())?;
    loop {
        // A close request exits normally, releases this session, then closes the
        // host. A checked close flag stops just this game, permitting another.
        if is_quit_requested() || is_key_pressed(KeyCode::Escape) {
            return Ok(true);
        }
        let axis = |positive, negative| {
            (is_key_down(positive) as i32 - is_key_down(negative) as i32) as f32
        };
        game.begin_step([
            axis(KeyCode::D, KeyCode::A),
            axis(KeyCode::W, KeyCode::S),
            0.,
            0.,
        ])?;
        let candidate = prepared.evaluate(&game.world)?;
        let render = renderer.prepare(&candidate.draws).map_err(|e| {
            let mut fault = Fault::new("render_prepare", "render_prepare", e.to_string());
            fault.committed_tick = game.world.tick();
            fault
        })?;
        let close = game.world.commit(candidate)?;
        let receipt = render.dispatch().map_err(|e| {
            let mut fault = Fault::new("effect_dispatch", "render_dispatch", e.to_string());
            fault.committed = true;
            fault.committed_tick = game.world.tick();
            fault
        })?;
        // Completion means the real renderer was called and presentation was
        // reached. No image acquisition, assertions or capture path exists.
        next_frame().await;
        emit(
            "frame_completed",
            json!({"world_id": game.world.pin().world_id, "tick": game.world.tick().to_string(), "state": game.world.state(), "camera": receipt.camera, "mesh_draws": receipt.mesh_draws}),
        );
        if close {
            return Ok(false);
        }
    }
}

fn main() {
    let paths = std::env::args_os()
        .skip(1)
        .map(PathBuf::from)
        .collect::<Vec<_>>();
    if paths.len() == 1 && paths[0] == std::path::Path::new("--capabilities") {
        println!("{}", capabilities());
        return;
    }
    if paths.is_empty()
        || paths.len() > 256
        || paths.iter().any(|p| p.to_string_lossy().starts_with('-'))
    {
        emit(
            "fault",
            json!(Fault::new(
                "usage",
                "load",
                "usage: fluxr-game-host --capabilities | GAME.json [NEXT.json ...]"
            )),
        );
        std::process::exit(2);
    }
    let mut host = Host::new();
    emit(
        "host_started",
        json!({"session_id": host.session_id(), "capabilities": capabilities()}),
    );
    // Admission errors do not open a window or install a partially active game.
    let first = match host.load(&paths[0]) {
        Ok(game) => game,
        Err(fault) => {
            emit("fault", json!(fault));
            host.shutdown();
            emit("host_shutdown", json!({"failed": true}));
            std::process::exit(1);
        }
    };
    let completion = Rc::new(RefCell::new(None));
    let result = completion.clone();
    // Window/device lifetime encloses every game lifetime; never open a second
    // macroquad context. This main thread is the sole render-thread owner.
    macroquad::Window::from_config(
        Conf {
            window_title: "FluxR persistent game host".into(),
            window_width: 640,
            window_height: 480,
            sample_count: 1,
            ..Default::default()
        },
        async move {
            prevent_quit();
            let mut next = Some(first);
            let mut failed = false;
            for path in paths {
                let loaded = next.take().map(Ok).unwrap_or_else(|| host.load(&path));
                let mut game = match loaded {
                    Ok(game) => game,
                    Err(fault) => {
                        emit("fault", json!(fault));
                        failed = true;
                        continue;
                    }
                };
                let outcome = run_game(&mut game).await;
                let host_close = matches!(outcome, Ok(true));
                match outcome {
                    Ok(_) => emit(
                        "session_closed",
                        json!({"world": game.world.pin(), "state": game.world.state(), "reason": if host_close {"window_close"} else {"game_close"}}),
                    ),
                    Err(fault) => {
                        emit(
                            "runtime_failure",
                            json!({"fault": fault, "world": game.world.pin(), "state": game.world.state()}),
                        );
                        failed = true;
                    }
                }
                game.stop();
                emit(
                    "session_stopped",
                    json!({"world_id": game.world.pin().world_id, "resources_released": game.validate_resource(game.resource_handle()).is_err(), "retained_resource_bytes": game.retained_resource_bytes()}),
                );
                drop(game);
                if host_close {
                    break;
                }
            }
            host.shutdown();
            emit("host_shutdown", json!({"failed": failed}));
            *completion.borrow_mut() = Some(failed);
        },
    );
    match *result.borrow() {
        Some(false) => (),
        Some(true) => std::process::exit(1),
        None => {
            emit(
                "fault",
                json!(Fault::new(
                    "backend_closed",
                    "shutdown",
                    "native backend returned before host shutdown"
                )),
            );
            std::process::exit(1);
        }
    }
}
