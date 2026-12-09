//! Single-job preparation for development application hosts. Device and database
//! owners retain the delivery identity and perform the final admission.
use crate::dev_overlay::protocol::{ErrorCode, Problem};
use std::sync::{
    Arc,
    atomic::{AtomicU8, Ordering},
};
use std::thread::{Builder, JoinHandle};

#[derive(Clone, Default)]
pub struct Control(Arc<std::sync::Mutex<Option<Fence>>>);
impl Control {
    pub fn cancel(&self) -> bool {
        self.0.lock().unwrap().as_ref().is_some_and(Fence::cancel)
    }
}
#[derive(Clone, Default)]
pub struct Fence(Arc<AtomicU8>);
impl Fence {
    pub fn cancel(&self) -> bool {
        self.0
            .compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }
    pub fn check(&self) -> Result<(), Problem> {
        if self.0.load(Ordering::Acquire) == 0 {
            Ok(())
        } else {
            Err(Problem::new(
                ErrorCode::Cancelled,
                "Preview closed or cancelled",
            ))
        }
    }
    pub fn commit(&self) -> Result<(), Problem> {
        self.0
            .compare_exchange(0, 2, Ordering::AcqRel, Ordering::Acquire)
            .map(|_| ())
            .map_err(|_| Problem::new(ErrorCode::Cancelled, "Preview cancelled before activation"))
    }
}

pub struct Worker<I, T> {
    job: Option<(I, JoinHandle<Result<T, Problem>>)>,
    fence: Fence,
    control: Control,
}
impl<I, T> Default for Worker<I, T> {
    fn default() -> Self {
        Self {
            job: None,
            fence: Default::default(),
            control: Default::default(),
        }
    }
}
impl<I, T> Worker<I, T> {
    pub fn control(&self) -> Control {
        self.control.clone()
    }
    pub fn pending(&self) -> bool {
        self.job.is_some()
    }
    pub fn fence(&self) -> Fence {
        self.fence.clone()
    }
    pub fn start(
        &mut self,
        identity: I,
        run: impl FnOnce(Fence) -> Result<T, Problem> + Send + 'static,
    ) -> Result<(), (I, Problem)>
    where
        T: Send + 'static,
    {
        if self.pending() {
            return Err((
                identity,
                Problem::new(ErrorCode::ResourceLimit, "Another preview is preparing"),
            ));
        }
        self.fence = Default::default();
        *self.control.0.lock().unwrap() = Some(self.fence.clone());
        let token = self.fence.clone();
        let job = Builder::new()
            .name("fluxr-app-preview".into())
            .spawn(move || {
                token.check()?;
                let result = run(token.clone());
                token.check()?;
                result
            });
        match job {
            Ok(job) => {
                self.job = Some((identity, job));
                Ok(())
            }
            Err(e) => Err((
                identity,
                Problem::new(ErrorCode::ResourceLimit, &e.to_string()),
            )),
        }
    }
    pub fn take(&mut self) -> Option<(I, Result<T, Problem>)> {
        if self.job.as_ref().is_none_or(|(_, job)| !job.is_finished()) {
            return None;
        }
        self.job.take().map(|(id, job)| {
            (
                id,
                job.join().unwrap_or_else(|_| {
                    Err(Problem::new(
                        ErrorCode::Unknown,
                        "Preview preparation worker stopped",
                    ))
                }),
            )
        })
    }
    pub fn settle(&self) {
        self.control.0.lock().unwrap().take();
    }
    pub fn close(&mut self) -> Option<I> {
        self.settle();
        self.fence.cancel();
        self.job.take().map(|(id, job)| {
            let _ = job.join();
            id
        })
    }
}
impl<I, T> Drop for Worker<I, T> {
    fn drop(&mut self) {
        self.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{sync::mpsc::sync_channel, time::Duration};
    #[test]
    fn closing_a_busy_worker_joins_and_invalidates_its_admission_token() {
        let mut worker = Worker::default();
        let (entered, started) = sync_channel(0);
        let (release, gate) = sync_channel(0);
        worker
            .start(11, move |fence| {
                entered.send(()).unwrap();
                gate.recv().unwrap();
                fence.check()?;
                Ok(41)
            })
            .unwrap();
        started.recv_timeout(Duration::from_secs(3)).unwrap();
        let token = worker.fence();
        assert_eq!(
            worker.start(12, |_| Ok(42)).unwrap_err().1.code,
            ErrorCode::ResourceLimit
        );
        assert!(worker.take().is_none());
        assert!(worker.control().cancel());
        release.send(()).unwrap();
        assert_eq!(worker.close(), Some(11));
        assert!(worker.take().is_none());
        assert_eq!(token.commit().unwrap_err().code, ErrorCode::Cancelled);
        assert!(!worker.control().cancel());
    }
}
