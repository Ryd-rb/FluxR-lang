use super::interactive_worker::Worker;
use super::{Fault, Game, Segment, emit, run_frames};
use fluxr::dev_overlay::{
    Delivery,
    protocol::{ErrorCode, Problem, next_counter},
};
use fluxr::native_runtime::development::GameCommand;
use fluxr::native_runtime::development::Panel;
use fluxr_game_host::overlay_controls::{Action, Controls, Request, Update};
use fluxr_game_host::{
    publication::{Bounds, Coordinator, overlay_snapshot as snapshot},
    simulation::Effects,
};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::path::Path;
pub(super) enum ControlInput {
    Start(GameCommand, fluxr_game_host::WorldPin),
    Continue,
    Cancel,
}

fn configure_control_schema(owner: &mut Coordinator) -> Result<bool, Fault> {
    use std::{fs::File, io::Read};
    let Some(path) = std::env::var_os("FLUXR_OVERLAY_CHECKPOINT_SCHEMA") else {
        return Ok(false);
    };
    let read_error =
        |e: std::io::Error| Fault::new("overlay_config", "checkpoint schema", e.to_string());
    let mut bytes = Vec::new();
    File::open(path)
        .map_err(read_error)?
        .take(65_537)
        .read_to_end(&mut bytes)
        .map_err(read_error)?;
    if bytes.len() > 65_536 {
        return Err(Fault::new(
            "resource_limit",
            "checkpoint schema",
            "Maximum schema size is 65536 bytes",
        ));
    }
    let schema = serde_json::from_slice(&bytes)
        .map_err(|e| Fault::new("overlay_config", "checkpoint schema", e.to_string()))?;
    owner.configure_checkpoints(schema, Default::default())?;
    Ok(true)
}

struct GameControls {
    owner_controls: Controls,
    serial: u64,
}
impl GameControls {
    fn service(
        &mut self,
        input: ControlInput,
        owner: &mut Coordinator,
        effects: &mut Effects,
    ) -> Result<Update, Fault> {
        match input {
            ControlInput::Cancel | ControlInput::Start(GameCommand::Cancel, _) => {
                self.owner_controls.cancel()
            }
            ControlInput::Start(command, expected) => {
                self.serial = next_counter(self.serial)
                    .map_err(|e| Fault::new("resource_limit", "control", e))?;
                let action = match command {
                    GameCommand::Step(n) => Action::Step(n),
                    GameCommand::Replay => Action::Replay,
                    GameCommand::Checkpoint => Action::Checkpoint,
                    GameCommand::RestoreCode => Action::RestoreCode,
                    GameCommand::RestoreState => Action::RestoreState,
                    GameCommand::Cancel => unreachable!(),
                };
                let artifact = match command {
                    GameCommand::RestoreCode | GameCommand::RestoreState | GameCommand::Replay => {
                        self.owner_controls.latest_artifact()
                    }
                    _ => None,
                };
                self.owner_controls.submit(Request {
                    id: self.serial,
                    expected,
                    action,
                    artifact,
                })?;
            }
            ControlInput::Continue => {}
        }
        self.owner_controls.service(owner, effects)
    }
}
fn problem(fault: Fault) -> Problem {
    let code = match fault.code.as_str() {
        "cancelled" => ErrorCode::Cancelled,
        "code_conflict" => ErrorCode::StaleCode,
        "state_conflict" => ErrorCode::StaleState,
        "resource_limit" | "busy" | "capacity" => ErrorCode::ResourceLimit,
        _ => ErrorCode::Validation,
    };
    Problem::new(code, &fault.to_string())
}
fn producer(owner: &Coordinator) -> Option<fluxr::dev_overlay::inspection::SourceRef> {
    let generation = owner.generation();
    let code = snapshot(generation.world.pin()).ok()?.code;
    let [module] = generation.code.revision.modules.as_slice() else {
        return None;
    };
    let doc = fluxr::structured::SourceDocument::parse_named(&module.name, &generation.code.source)
        .ok()?;
    fluxr::dev_overlay::inspection::SourceRef::producer(&module.name, &doc, "game_frame", &code)
}

pub(super) async fn run(game: Game, manifest: &Path) -> Result<(Game, Result<bool, Fault>), Fault> {
    let mut panel=Panel::new(std::path::absolute(manifest).unwrap_or_else(|_|manifest.into()).display().to_string(),"game",
        r#"Send a JSON PrepareRequest with checked FluxR function body edits, e.g. {"edits":[{"name":"game_frame","tail":"ret ..."}]}. Preserve the game's state schema and capabilities. See crates/fluxr-game-host/PUBLICATION.md."#.into())
        .map_err(|e|Fault::new("overlay_config","load",e))?;
    emit(
        "session_started",
        json!({"world":game.world.pin(),"state":game.world.state()}),
    );
    let mut owner = Coordinator::new(game, Bounds::default())?;
    if panel.session.config.preview_protocol == 2 {
        panel.set_producer(producer(&owner));
    }
    let state_enabled = configure_control_schema(&mut owner).unwrap_or_else(|e| {
        panel.progress("Checkpoint schema unavailable", &e.to_string());
        false
    });
    let mut controls = GameControls {
        owner_controls: Controls::new(state_enabled),
        serial: 0,
    };
    let compiler = Sha256::digest(env!("FLUXR_RUNTIME_ID").as_bytes()).into();
    let mut saved = Default::default();
    let mut checkpoint_frame: Option<(u64, std::sync::Arc<Vec<fluxr::structured::Value>>)> = None;
    let mut effects = Effects::rendered();
    let mut worker = Worker::default();
    let mut pending: Option<Delivery> = None;
    let result = loop {
        let control_pending = controls.owner_controls.pending();
        panel.configure_game_controls(
            controls.owner_controls.supported_state(),
            controls.owner_controls.latest_artifact().is_some(),
            control_pending,
        );
        let segment = owner
            .interactive_segment(async |sim| {
                sim.swap_presentation(&mut saved);
                let result =
                    run_frames(sim, &mut effects, &mut panel, &worker, control_pending).await;
                sim.swap_presentation(&mut saved);
                result
            })
            .await;
        match segment {
            Ok(Ok(Segment::Control(command))) => {
                let before = owner.generation().world.pin().clone();
                let receipt = match controls.service(command, &mut owner, &mut effects) {
                    Ok(update) => {
                        let artifact = update.receipt["artifact"].as_u64();
                        if update.receipt["action"] == "checkpoint"
                            && update.receipt["result"]["state_saved"] == true
                            && update.receipt["accepted"] == true
                            && update.receipt["duplicate"] != true
                            && let Some(id) = artifact
                        {
                            checkpoint_frame = Some((id, saved.1.clone()));
                        }
                        let restored = update.receipt["action"] == "restore_state"
                            && update.receipt["accepted"] == true
                            || (update.receipt["action"] == "replay"
                                && before.publication_epoch
                                    != owner.generation().world.pin().publication_epoch);
                        let restored_frame = if restored && update.receipt["duplicate"] != true {
                            checkpoint_frame
                                .as_ref()
                                .filter(|(id, _)| Some(*id) == artifact)
                                .map(|(_, draws)| draws.clone())
                        } else {
                            None
                        };
                        let changed = before != *owner.generation().world.pin();
                        let draws = update.draws.or(restored_frame).or_else(|| {
                            if !changed {
                                return None;
                            }
                            panel.progress(
                                "Presentation unavailable",
                                "The owner changed without supplying a new draw list.",
                            );
                            Some(std::sync::Arc::default())
                        });
                        if let Some(draws) = draws {
                            saved.0 = 0;
                            saved.1 = draws;
                            if before.code_revision != owner.generation().world.pin().code_revision
                            {
                                panel.set_producer(producer(&owner));
                            }
                            panel.update_components(
                                &saved.1,
                                &[],
                                None,
                                owner.generation().world.tick(),
                            );
                        }
                        update.receipt
                    }
                    Err(e) => {
                        json!({"id":controls.serial,"phase":"rejected","accepted":false,"duplicate":false,"error":e,"observed":owner.generation().world.pin()})
                    }
                };
                panel.progress("Game control", &receipt.to_string());
                emit("game_control", receipt);
            }
            Ok(Ok(Segment::Preview)) => {
                if let Some(prepared) = worker.take() {
                    let delivery = pending.take().expect("single worker owns a delivery");
                    let outcome = (|| {
                        if worker.token().is_cancelled() {
                            return Err(Problem::new(
                                ErrorCode::Cancelled,
                                "Game preview cancelled",
                            ));
                        }
                        let patch = prepared.map_err(problem)?;
                        let live = snapshot(owner.generation().world.pin())
                            .map_err(|e| Problem::new(ErrorCode::Unsupported, &e))?;
                        delivery.recheck(&live)?;
                        if delivery.request().is_some() {
                            next_counter(live.code.generation)
                                .map_err(|e| Problem::new(ErrorCode::ResourceLimit, &e))?;
                        }
                        delivery
                            .mark_prepared()
                            .map_err(|e| Problem::new(ErrorCode::Delivery, &e))?;
                        saved.1 = owner
                            .admit_interactive_patch(patch, &mut effects, worker.token())
                            .map_err(problem)?;
                        if delivery.request().is_some() {
                            Ok(Some(
                                snapshot(owner.generation().world.pin())
                                    .map_err(|e| Problem::new(ErrorCode::Unknown, &e))?
                                    .code,
                            ))
                        } else {
                            Ok(None)
                        }
                    })();
                    let activated = outcome.is_ok();
                    let result = panel.session.finish_candidate(delivery, outcome);
                    if activated {
                        if panel.session.config.preview_protocol == 2 {
                            panel.set_producer(producer(&owner));
                        }
                        panel.update_components(
                            &saved.1,
                            &[],
                            None,
                            owner.generation().world.tick(),
                        );
                    }
                    panel.feedback(result);
                } else {
                    match panel
                        .session
                        .begin_candidate(|_| snapshot(owner.generation().world.pin()))
                    {
                        Ok(Some(delivery)) => {
                            let start = worker.start(
                                owner.capture(),
                                delivery.payload().into(),
                                delivery.request().map(|r| r.state.clone()),
                                compiler,
                            );
                            match start {
                                Ok(()) => {
                                    pending = Some(delivery);
                                    panel.progress(
                                        "Preparing game preview",
                                        "Ctrl+F9 cancels this attempt",
                                    );
                                }
                                Err(e) => {
                                    let result =
                                        panel.session.finish_candidate(delivery, Err(problem(e)));
                                    panel.feedback(result);
                                }
                            }
                        }
                        Ok(None) => {
                            panel.progress("Preview receipt replayed", "Existing outcome delivered")
                        }
                        Err(e) => panel.feedback(Err(e)),
                    }
                }
            }
            Ok(Ok(Segment::Closed(close))) => break Ok(close),
            Ok(Err(fault)) | Err(fault) => break Err(fault),
        }
    };
    worker.shutdown();
    if let Some(delivery) = pending {
        let _ = panel.session.finish_candidate(
            delivery,
            Err(Problem::new(ErrorCode::Cancelled, "Game session closed")),
        );
    }
    Ok((owner.finish_interactive(), result))
}

#[cfg(test)]
#[test]
fn inspection_game_producer_is_the_admitted_frame_declaration() {
    let mut host = fluxr_game_host::Host::new();
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/live-patch/game.json");
    let game = host.load(&path).unwrap();
    let owner = Coordinator::new(game, Bounds::default()).unwrap();
    let location = producer(&owner).unwrap();
    let code = owner.generation().code.clone();
    assert_eq!(
        location.source_sha256,
        code.revision.modules[0].source_sha256
    );
    assert_eq!(location.declaration, "game_frame");
    assert!(code.source[location.start_byte..location.end_byte].contains("game_frame"));
}

#[cfg(test)]
#[test]
#[ignore = "requires a native rendering surface"]
fn active_overlay_step_presents_the_controlled_world_without_an_extra_tick() {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    let complete = Arc::new(AtomicBool::new(false));
    let observed = complete.clone();
    macroquad::Window::from_config(
        macroquad::miniquad::conf::Conf {
            window_title: "Game control observation".into(),
            window_width: 360,
            window_height: 260,
            sample_count: 1,
            ..Default::default()
        },
        async move {
            let mut host = fluxr_game_host::Host::new();
            let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/minimal/game.json");
            let game = host.load(&path).unwrap();
            let mut owner = Coordinator::new(game, Bounds::default()).unwrap();
            let before = owner.generation().world.pin().clone();
            let mut effects = Effects::rendered_muted();
            let mut controls = GameControls {
                owner_controls: Controls::new(false),
                serial: 0,
            };
            let result = controls
                .service(
                    ControlInput::Start(GameCommand::Step(1), before.clone()),
                    &mut owner,
                    &mut effects,
                )
                .unwrap();
            assert_eq!(owner.generation().world.tick(), 1);
            assert!(result.receipt["accepted"] == true);
            let draws = result.draws.unwrap();
            assert!(!draws.is_empty());
            let mut saved = (0, draws);
            owner
                .interactive_segment(async |sim| {
                    sim.swap_presentation(&mut saved);
                    assert_eq!(sim.world().pin().world_id, before.world_id);
                    assert_eq!(sim.world().tick(), 1);
                    let rng = sim.rng();
                    let started = std::time::Instant::now();
                    sim.present(&mut effects).unwrap();
                    let submitted = std::time::Instant::now();
                    macroquad::prelude::next_frame().await;
                    if std::env::var_os("FLUXR_OVERLAY_MEASURE").is_some() {
                        println!(
                            "OVERLAY_PRESENT_NS {} {}",
                            submitted.duration_since(started).as_nanos(),
                            submitted.elapsed().as_nanos()
                        );
                    }
                    assert_eq!((sim.world().tick(), sim.rng()), (1, rng));
                    sim.swap_presentation(&mut saved);
                })
                .await
                .unwrap();
            observed.store(true, Ordering::SeqCst);
        },
    );
    assert!(complete.load(Ordering::SeqCst));
}
