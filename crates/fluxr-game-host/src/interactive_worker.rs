use fluxr::dev_overlay::protocol::StatePolicy;
use fluxr::structured::authoring::Cancellation;
use fluxr_game_host::{
    Fault,
    publication::{Capture, PrepareRequest, PreparedPatch},
};
use std::thread::{Builder, JoinHandle};

/// One preparation and one bounded result. The owner polls without waiting.
#[derive(Default)]
pub(super) struct Worker {
    job: Option<JoinHandle<Result<PreparedPatch, Fault>>>,
    cancel: Cancellation,
}

impl Worker {
    pub fn start(
        &mut self,
        capture: Capture,
        payload: String,
        policy: Option<StatePolicy>,
        compiler: [u8; 32],
    ) -> Result<(), Fault> {
        self.spawn(move |cancel| {
            let mut request: PrepareRequest = serde_json::from_str(&payload)
                .map_err(|e| Fault::new("request", "prepare", e.to_string()))?;
            if let Some(policy) = policy {
                let state = match policy {
                    StatePolicy::CodeIndependent {} => None,
                    StatePolicy::ExactState { state_revision } => Some(state_revision),
                };
                if request.state_revision.is_some() && state != request.state_revision {
                    return Err(Fault::new(
                        "state_conflict",
                        "prepare",
                        "Body fence differs from envelope",
                    ));
                }
                request.state_revision = state;
            }
            capture.prepare_request_cancellable(request, compiler, &cancel)
        })
    }
    fn spawn(
        &mut self,
        run: impl FnOnce(Cancellation) -> Result<PreparedPatch, Fault> + Send + 'static,
    ) -> Result<(), Fault> {
        if self.job.is_some() {
            return Err(Fault::new(
                "busy",
                "prepare",
                "One preparation is already pending",
            ));
        }
        self.cancel = Cancellation::default();
        let token = self.cancel.clone();
        self.job = Some(
            Builder::new()
                .name("fluxr-game-preview".into())
                .spawn(move || run(token))
                .map_err(|e| Fault::new("resource_limit", "prepare", e.to_string()))?,
        );
        Ok(())
    }
    pub fn pending(&self) -> bool {
        self.job.is_some()
    }
    pub fn finished(&self) -> bool {
        self.job.as_ref().is_some_and(JoinHandle::is_finished)
    }
    pub fn cancel(&self) {
        self.cancel.cancel()
    }
    pub fn token(&self) -> &Cancellation {
        &self.cancel
    }
    pub fn take(&mut self) -> Option<Result<PreparedPatch, Fault>> {
        if !self.finished() {
            return None;
        }
        self.job.take().map(|job| {
            job.join().unwrap_or_else(|_| {
                Err(Fault::new(
                    "worker",
                    "prepare",
                    "Preparation worker stopped",
                ))
            })
        })
    }
    pub fn shutdown(&mut self) {
        self.cancel();
        if let Some(job) = self.job.take() {
            let _ = job.join();
        }
    }
}
impl Drop for Worker {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::sync_channel;
    #[test]
    fn owner_remains_responsive_and_shutdown_releases_single_job() {
        let mut worker = Worker::default();
        let (entered, started) = sync_channel(0);
        let (release, gate) = sync_channel(0);
        let mut host = fluxr_game_host::Host::new();
        let game = host
            .load(std::path::Path::new(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/examples/live-patch/game.json"
            )))
            .unwrap();
        let mut owner =
            fluxr_game_host::publication::Coordinator::new(game, Default::default()).unwrap();
        let held = owner.capture();
        worker
            .spawn(move |token| {
                let _retained = held;
                entered.send(()).unwrap();
                gate.recv().unwrap();
                assert!(token.is_cancelled());
                Err(Fault::new("cancelled", "prepare", "test"))
            })
            .unwrap();
        started
            .recv_timeout(std::time::Duration::from_secs(3))
            .unwrap();
        assert!(worker.pending());
        for _ in 0..4 {
            assert!(!worker.finished());
            assert!(worker.take().is_none());
            let outcome = owner
                .simulate(Default::default(), |sim| {
                    sim.step(
                        &[Default::default()],
                        &mut fluxr_game_host::simulation::Effects::headless(),
                    )
                })
                .unwrap();
            assert!(outcome.fault.is_none());
            assert_eq!(outcome.completed_ticks, 1);
        }
        assert_eq!(owner.generation().world.tick(), 4);
        assert!(worker.spawn(|_| panic!("second job ran")).is_err());
        worker.cancel();
        release.send(()).unwrap();
        worker.shutdown();
        assert!(!worker.pending());
    }
}
