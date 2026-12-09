use super::interactive_worker::Worker;
use super::{Fault, Game, Segment, emit, run_frames};
use fluxr::dev_overlay::{
    Delivery,
    protocol::{ErrorCode, Problem, next_counter},
};
use fluxr::native_runtime::development::Panel;
use fluxr_game_host::{
    publication::{Bounds, Coordinator, overlay_snapshot as snapshot},
    simulation::Effects,
};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::path::Path;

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
    let compiler = Sha256::digest(env!("FLUXR_RUNTIME_ID").as_bytes()).into();
    let mut saved = Default::default();
    let mut effects = Effects::rendered();
    let mut worker = Worker::default();
    let mut pending: Option<Delivery> = None;
    let result = loop {
        let segment = owner
            .interactive_segment(async |sim| {
                sim.swap_presentation(&mut saved);
                let result = run_frames(sim, &mut effects, &mut panel, &worker).await;
                sim.swap_presentation(&mut saved);
                result
            })
            .await;
        match segment {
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
