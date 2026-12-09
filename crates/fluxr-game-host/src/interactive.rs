use super::{Fault, Game, Segment, emit, run_frames};
use fluxr::native_runtime::development::Panel;
use fluxr_game_host::{
    publication::{Bounds, Coordinator, PrepareRequest, overlay_snapshot as snapshot},
    simulation::Effects,
};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::path::Path;

pub(super) async fn run(game: Game, manifest: &Path) -> Result<(Game, Result<bool, Fault>), Fault> {
    let mut panel=Panel::new(std::path::absolute(manifest).unwrap_or_else(|_|manifest.into()).display().to_string(),"game",
        r#"Send a JSON PrepareRequest with checked FluxR function body edits, e.g. {"edits":[{"name":"game_frame","tail":"ret ..."}]}. Preserve the game's state schema and capabilities. See crates/fluxr-game-host/PUBLICATION.md."#.into())
        .map_err(|e|Fault::new("overlay_config","load",e))?;
    emit(
        "session_started",
        json!({"world":game.world.pin(),"state":game.world.state()}),
    );
    let mut owner = Coordinator::new(game, Bounds::default())?;
    let compiler = Sha256::digest(env!("FLUXR_RUNTIME_ID").as_bytes()).into();
    let mut saved = Default::default();
    let mut effects = Effects::rendered();
    let result = loop {
        let segment = owner
            .interactive_segment(async |sim| {
                sim.swap_presentation(&mut saved);
                let result = run_frames(sim, &mut effects, &mut panel).await;
                sim.swap_presentation(&mut saved);
                result
            })
            .await;
        match segment {
            Ok(Ok(Segment::Preview)) => {
                let live = snapshot(owner.generation().world.pin());
                let result = panel.session.apply_candidate(
                    |_| live,
                    |text, bound| {
                        let mut request: PrepareRequest =
                            serde_json::from_str(text).map_err(|e| e.to_string())?;
                        if let Some(r) = bound {
                            use fluxr::dev_overlay::protocol::{StatePolicy, next_counter};
                            next_counter(r.expected_code.generation)?;
                            let expected = match &r.state {
                                StatePolicy::CodeIndependent {} => None,
                                StatePolicy::ExactState { state_revision } => {
                                    Some(state_revision.clone())
                                }
                            };
                            if request.state_revision.is_some()
                                && request.state_revision != expected
                            {
                                return Err("Game body state fence differs from envelope".into());
                            }
                            request.state_revision = expected;
                        }
                        saved.1 = owner
                            .interactive_preview(request, compiler, &mut effects)
                            .map_err(|e| e.to_string())?;
                        if bound.is_some() {
                            Ok(Some(snapshot(owner.generation().world.pin())?.code))
                        } else {
                            Ok(None)
                        }
                    },
                );
                if result.is_ok() {
                    panel.update_components(&saved.1, &[], None, owner.generation().world.tick());
                }
                panel.feedback(result);
            }
            Ok(Ok(Segment::Closed(close))) => break Ok(close),
            Ok(Err(fault)) | Err(fault) => break Err(fault),
        }
    };
    Ok((owner.finish_interactive(), result))
}
