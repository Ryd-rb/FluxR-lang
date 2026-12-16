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

fn physical_keys() -> u8 {
    fluxr_game_host::live_input::KEY_CODES
        .iter()
        .enumerate()
        .fold(0u8, |mask, (n, key)| {
            mask | ((is_key_down(*key) as u8) << n)
        })
}
fn read_input(held: u8, previous_held: u64) -> fluxr_game_host::input::InputSnapshot {
    let (x, y) = mouse_position();
    fluxr_game_host::live_input::snapshot(held, previous_held, [x.to_bits(), y.to_bits()])
}

#[cfg(windows)]
mod gamepad;
#[cfg(fluxr_dev_overlay)]
mod interactive;
#[cfg(fluxr_dev_overlay)]
mod interactive_worker;
enum Segment {
    Closed(bool),
    #[cfg(fluxr_dev_overlay)]
    Preview,
    #[cfg(fluxr_dev_overlay)]
    Control(interactive::ControlInput),
}

#[cfg(not(fluxr_dev_overlay))]
async fn run_game(game: &mut Game) -> Result<bool, Fault> {
    use fluxr_game_host::simulation::{Configuration, Effects, Simulation};
    emit(
        "session_started",
        json!({"world": game.world.pin(), "state": game.world.state()}),
    );
    let mut simulation = Simulation::new(game, Configuration::default())?;
    let Segment::Closed(close) = run_frames(&mut simulation, &mut Effects::rendered()).await?;
    Ok(close)
}

async fn run_frames(
    simulation: &mut fluxr_game_host::simulation::Simulation<'_>,
    effects: &mut fluxr_game_host::simulation::Effects,
    #[cfg(fluxr_dev_overlay)] panel: &mut fluxr::native_runtime::development::Panel,
    #[cfg(fluxr_dev_overlay)] worker: &interactive_worker::Worker,
    #[cfg(fluxr_dev_overlay)] control_pending: bool,
) -> Result<Segment, Fault> {
    #[cfg(fluxr_dev_overlay)]
    let mut presented = None;
    let mut previous = std::time::Instant::now();
    #[cfg(windows)]
    let mut pads = gamepad::Pads::default();
    loop {
        if is_quit_requested() {
            return Ok(Segment::Closed(true));
        }
        #[cfg(fluxr_dev_overlay)]
        if simulation.is_closed() {
            return Ok(Segment::Closed(false));
        }
        if !simulation.prepare_presentation(effects)? {
            next_frame().await;
            previous = std::time::Instant::now();
            continue;
        }
        let held = physical_keys();
        #[cfg(windows)]
        let held = held | pads.sample();
        #[cfg(fluxr_dev_overlay)]
        {
            if worker.pending()
                && is_key_pressed(KeyCode::F9)
                && (is_key_down(KeyCode::LeftControl) || is_key_down(KeyCode::RightControl))
            {
                worker.cancel();
            }
            if worker.finished()
                || (!control_pending && !worker.pending() && panel.session.patch_ready())
            {
                return Ok(Segment::Preview);
            }
            if panel.session.config.preview_protocol == 2 {
                let mut snapshot =
                    fluxr_game_host::publication::overlay_snapshot(simulation.world().pin())
                        .map_err(|e| Fault::new("identity", "overlay", e))?;
                snapshot.presentation = presented.clone();
                panel.session.bind_report(snapshot);
            }
            let consumed = panel.input(
                simulation.presentation(),
                &[],
                None,
                simulation.world().tick(),
            );
            if consumed || control_pending {
                panel.gameplay_keys(held, true);
                let command = panel.take_game_command();
                let control = if control_pending && !panel.is_open() {
                    Some(interactive::ControlInput::Cancel)
                } else if let Some(command) = command {
                    if worker.pending() {
                        panel.progress(
                            "Game control unavailable",
                            "A checked preview is still being prepared",
                        );
                        None
                    } else {
                        Some(interactive::ControlInput::Start(
                            command,
                            simulation.world().pin().clone(),
                        ))
                    }
                } else {
                    control_pending.then_some(interactive::ControlInput::Continue)
                };
                simulation.present(effects)?;
                panel.draw();
                next_frame().await;
                presented = (!simulation.presentation().is_empty()).then(|| {
                    format!(
                        "tick-{}-epoch-{}",
                        simulation.world().tick(),
                        simulation.world().pin().publication_epoch
                    )
                });
                previous = std::time::Instant::now();
                if let Some(c) = control {
                    return Ok(Segment::Control(c));
                }
                continue;
            }
        }
        if is_key_pressed(KeyCode::Escape) {
            return Ok(Segment::Closed(true));
        }
        let now = std::time::Instant::now();
        #[cfg(fluxr_dev_overlay)]
        let held = panel.gameplay_keys(held, false);
        let outcome = simulation.advance_realtime(
            now.duration_since(previous),
            read_input(held, simulation.input().held),
            effects,
        );
        previous = now;
        if outcome.discarded_tick_units > 0 {
            emit(
                "realtime_overload",
                json!({"discarded_tick_units":outcome.discarded_tick_units.to_string()}),
            );
        }
        // Preserve the first tick/dispatch fault; a later presentation attempt
        // must never replace it or perform more effects after rejection.
        if let Some(fault) = outcome.step.fault {
            return Err(fault);
        }
        // Re-present without ticking when display rate exceeds 60 Hz.
        simulation.present(effects)?;
        #[cfg(fluxr_dev_overlay)]
        panel.draw();
        next_frame().await;
        #[cfg(fluxr_dev_overlay)]
        {
            presented = (!simulation.presentation().is_empty()).then(|| {
                format!(
                    "tick-{}-epoch-{}",
                    simulation.world().tick(),
                    simulation.world().pin().publication_epoch
                )
            });
        }
        for tick in &outcome.step.ticks {
            emit(
                "frame_completed",
                json!({"world_id": tick.world.world_id, "tick": tick.world.tick,
                    "semantic_hash": tick.semantic_hash, "camera": tick.camera, "mesh_draws": tick.mesh_draws, "draw_intents": tick.draw_intents, "cues": tick.cues}),
            );
        }
        if outcome.step.ticks.last().is_some_and(|tick| tick.close) {
            return Ok(Segment::Closed(false));
        }
    }
}

fn replay_arguments(
    args: &[PathBuf],
) -> Result<(bool, PathBuf, fluxr_game_host::replay::Trace, usize), Fault> {
    if !(args.len() == 3 || args.len() == 5)
        || (args[0] != std::path::Path::new("--headless")
            && args[0] != std::path::Path::new("--replay"))
    {
        return Err(Fault::new(
            "usage",
            "load",
            "usage: --headless|--replay GAME.json TRACE.json [--render-every 1..8]",
        ));
    }
    let cadence = if args.len() == 5 && args[3] == std::path::Path::new("--render-every") {
        args[4]
            .to_string_lossy()
            .parse::<usize>()
            .ok()
            .filter(|n| (1..=8).contains(n))
            .ok_or_else(|| Fault::new("usage", "load", "presentation cadence must be 1..8"))?
    } else if args.len() == 3 {
        1
    } else {
        return Err(Fault::new("usage", "load", "unknown replay option"));
    };
    Ok((
        args[0] == std::path::Path::new("--headless"),
        args[1].clone(),
        fluxr_game_host::replay::Trace::read(&args[2])?,
        cadence,
    ))
}

async fn replay_rendered(
    game: &mut Game,
    trace: &fluxr_game_host::replay::Trace,
    cadence: usize,
) -> Result<(), Fault> {
    use fluxr_game_host::{
        input,
        simulation::{Effects, Simulation},
    };
    let mut simulation = Simulation::new(game, trace.provenance.configuration.clone())?;
    simulation.validate_replay(trace)?;
    let mut effects = Effects::rendered_muted();
    while !simulation.prepare_presentation(&mut effects)? {
        next_frame().await;
    }
    for (n, recorded) in trace.inputs.iter().enumerate() {
        let input = input::authoritative(recorded, || read_input(physical_keys(), 0));
        let result = simulation.step(&[input], &mut effects);
        emit("tick_completed", json!(&result));
        if let Some(fault) = result.fault {
            return Err(fault);
        }
        if (n + 1) % cadence == 0 {
            simulation.present(&mut effects)?;
            next_frame().await;
            emit(
                "presentation_completed",
                json!({"tick":simulation.world().tick()}),
            );
        }
    }
    simulation.present(&mut effects)?;
    next_frame().await;
    emit(
        "replay_completed",
        json!({"semantic_hash":simulation.semantic_hash(), "world":simulation.world().pin(), "state":simulation.world().state()}),
    );
    Ok(())
}

fn replay_main(args: &[PathBuf]) -> Result<(), Fault> {
    use fluxr_game_host::simulation::{Effects, Simulation};
    let (headless, path, trace, cadence) = replay_arguments(args)?;
    let mut host = Host::new();
    let mut game = host.load_seeded(&path, trace.provenance.seed)?;
    // Validate before window creation and before any replay tick executes.
    trace.validate(&fluxr_game_host::replay::Provenance::for_game(
        &game,
        trace.provenance.configuration.clone(),
    ))?;
    emit(
        "replay_started",
        json!({"headless":headless, "provenance":trace.provenance, "logical_resources":fluxr_game_host::replay::logical_resources(&game)}),
    );
    if headless {
        let mut simulation = Simulation::new(&mut game, trace.provenance.configuration.clone())?;
        let mut effects = Effects::headless();
        for input in &trace.inputs {
            let result = simulation.step(std::slice::from_ref(input), &mut effects);
            emit("tick_completed", json!(&result));
            if let Some(fault) = result.fault {
                return Err(fault);
            }
        }
        emit(
            "replay_completed",
            json!({"semantic_hash":simulation.semantic_hash(), "world":simulation.world().pin(), "state":simulation.world().state()}),
        );
        return Ok(());
    }
    let completion = Rc::new(RefCell::new(None));
    let result = completion.clone();
    macroquad::Window::from_config(
        Conf {
            window_title: "FluxR deterministic replay".into(),
            window_width: 640,
            window_height: 480,
            sample_count: 1,
            ..Default::default()
        },
        async move {
            let outcome = replay_rendered(&mut game, &trace, cadence).await;
            *completion.borrow_mut() = Some(outcome);
        },
    );
    result.borrow_mut().take().unwrap_or_else(|| {
        Err(Fault::new(
            "backend_closed",
            "shutdown",
            "replay backend closed before completion",
        ))
    })
}

fn main() {
    let paths = std::env::args_os()
        .skip(1)
        .map(PathBuf::from)
        .collect::<Vec<_>>();
    if paths
        .first()
        .is_some_and(|p| p == std::path::Path::new("--authoring"))
    {
        let rendered = paths.len() == 3 && paths[2] == std::path::Path::new("--render");
        let result = if paths.len() == 2 || rendered {
            fluxr_game_host::author_transport::serve(paths[1].clone(), rendered)
        } else {
            Err(Fault::new(
                "usage",
                "author_transport",
                "usage: --authoring CONFIG.json [--render]",
            ))
        };
        if let Err(fault) = result {
            emit("fault", json!(fault));
            std::process::exit(1);
        }
        return;
    }
    if paths
        .first()
        .is_some_and(|p| p == std::path::Path::new("--agent-tools"))
    {
        let outcome = if (2..=3).contains(&paths.len()) {
            fluxr_game_host::inspection_transport::serve(paths[1].clone(), paths.get(2).cloned())
        } else {
            Err(Fault::new(
                "invalid_argument",
                "agent_tools",
                "usage: --agent-tools GAME.json [STATE_SCHEMA.json]",
            ))
        };
        if let Err(fault) = outcome {
            emit("fault", json!(fault));
            std::process::exit(1);
        }
        return;
    }
    if paths.first().is_some_and(|p| {
        p == std::path::Path::new("--headless") || p == std::path::Path::new("--replay")
    }) {
        if let Err(fault) = replay_main(&paths) {
            emit("fault", json!(fault));
            std::process::exit(1);
        }
        return;
    }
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
                let game = match loaded {
                    Ok(game) => game,
                    Err(fault) => {
                        emit("fault", json!(fault));
                        failed = true;
                        continue;
                    }
                };
                #[cfg(not(fluxr_dev_overlay))]
                let (mut game, outcome) = {
                    let mut game = game;
                    let outcome = run_game(&mut game).await;
                    (game, outcome)
                };
                #[cfg(fluxr_dev_overlay)]
                let (mut game, outcome) = match interactive::run(game, &path).await {
                    Ok(value) => value,
                    Err(fault) => {
                        emit("fault", json!(fault));
                        failed = true;
                        continue;
                    }
                };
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
