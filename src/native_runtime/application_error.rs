//! Terminal native application outcome. The first application failure wins.
use serde_json::{Value, json};
use std::{cell::RefCell, error::Error, fmt, future::Future, rc::Rc};

pub(super) type Result<T> = std::result::Result<T, Box<dyn Error>>;

#[derive(Default)]
pub(super) struct Context {
    pub stage: &'static str,
    pub tick: Option<u64>,
    pub committed: bool,
    pub committed_tick: Option<u64>,
    pub export: Option<String>,
    pub pending: Option<Value>,
    pub request_id: Option<Value>,
}

impl Context {
    pub fn stage(&mut self, stage: &'static str) {
        self.stage = stage;
        self.export = None;
    }

    pub fn fault(&self, cause: Box<dyn Error>) -> ApplicationError {
        ApplicationError {
            stage: self.stage,
            tick: self.tick,
            committed: self.committed,
            committed_tick: self.committed_tick,
            export: self.export.clone(),
            request_id: self.request_id.clone(),
            cause,
            reply_failure: None,
        }
    }

    // Take before writing: an ambiguous/partial write must never trigger a retry.
    pub fn reply(&mut self, write: impl FnOnce(Value) -> Result<()>) -> Result<()> {
        if let Some(id) = self.pending.take() {
            write(id)?;
        }
        Ok(())
    }
}

/// A native application failure, preserving its original cause and known context.
#[derive(Debug)]
pub struct ApplicationError {
    pub stage: &'static str,
    pub tick: Option<u64>,
    pub committed: bool,
    pub committed_tick: Option<u64>,
    pub export: Option<String>,
    pub request_id: Option<Value>,
    cause: Box<dyn Error>,
    pub reply_failure: Option<String>,
}

impl ApplicationError {
    pub(super) fn data(&self) -> Value {
        let mut data =
            json!({"kind":"application_fault", "stage":self.stage, "committed":self.committed});
        if let Some(tick) = self.tick {
            data["tick"] = tick.into();
        }
        if let Some(tick) = self.committed_tick {
            data["committed_tick"] = tick.into();
        }
        if let Some(export) = &self.export {
            data["export"] = export.clone().into();
        }
        data
    }

    pub(super) fn deliver(&mut self, send: impl FnOnce(&Self) -> Result<()>) {
        if let Err(error) = send(self)
            && self.reply_failure.is_none()
        {
            self.reply_failure = Some(error.to_string().chars().take(1024).collect());
        }
    }
}

impl fmt::Display for ApplicationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "application failed at {}", self.stage)?;
        if let Some(tick) = self.tick {
            write!(f, " (tick {tick})")?;
        }
        write!(f, " (committed={}", self.committed)?;
        if let Some(tick) = self.committed_tick {
            write!(f, ", committed tick {tick}")?;
        }
        write!(f, ")")?;
        if let Some(export) = &self.export {
            write!(f, " [{export}]")?;
        }
        if let Some(id) = &self.request_id {
            write!(f, " (request {id})")?;
        }
        write!(f, ": {}", self.cause)?;
        if let Some(error) = &self.reply_failure {
            write!(f, "; inspection reply failed: {error}")?;
        }
        Ok(())
    }
}

impl Error for ApplicationError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        Some(self.cause.as_ref())
    }
}

/// `None` after the backend returns means the user closed the window while the
/// future was suspended. Completed futures retain their exact terminal result.
#[derive(Clone, Default)]
pub(super) struct Completion(Rc<RefCell<Option<Result<()>>>>);

impl Completion {
    pub async fn run(self, future: impl Future<Output = Result<()>>) {
        let result = future.await;
        *self.0.borrow_mut() = Some(result);
    }

    pub fn take(&self) -> Result<()> {
        self.0.borrow_mut().take().unwrap_or(Ok(()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        pin::pin,
        task::{Context as TaskContext, Poll, Waker},
    };

    #[test]
    fn completion_retains_failures_and_normal_close() {
        for cause in [
            "unknown mesh index",
            "checked division by zero",
            "audio preparation",
            "draw failure",
        ] {
            let completion = Completion::default();
            let result: Result<()> = Err(cause.into());
            let mut future = pin!(completion.clone().run(std::future::ready(result)));
            assert!(matches!(
                future
                    .as_mut()
                    .poll(&mut TaskContext::from_waker(Waker::noop())),
                Poll::Ready(())
            ));
            assert_eq!(completion.take().unwrap_err().to_string(), cause);
        }
        let completion = Completion::default();
        let mut future = pin!(completion.clone().run(std::future::pending()));
        assert!(
            future
                .as_mut()
                .poll(&mut TaskContext::from_waker(Waker::noop()))
                .is_pending()
        );
        assert!(completion.take().is_ok());
        let completion = Completion::default();
        let mut future = pin!(completion.clone().run(std::future::ready(Ok(()))));
        assert!(
            future
                .as_mut()
                .poll(&mut TaskContext::from_waker(Waker::noop()))
                .is_ready()
        );
        assert!(completion.take().is_ok());
    }

    #[test]
    fn primary_cause_survives_reply_failure_without_retry() {
        let mut context = Context {
            stage: "vm",
            tick: Some(3),
            committed: false,
            committed_tick: None,
            export: Some("app_frame".into()),
            pending: Some(json!(7)),
            request_id: Some(json!(7)),
        };
        let mut fault = context.fault(std::io::Error::other("checked trap").into());
        let mut attempts = 0;
        fault.deliver(|_| {
            context.reply(|id| {
                assert_eq!(id, json!(7));
                attempts += 1;
                Err("broken pipe".into())
            })
        });
        context
            .reply(|_| {
                attempts += 1;
                Ok(())
            })
            .unwrap();
        assert_eq!(attempts, 1);
        assert_eq!(fault.source().unwrap().to_string(), "checked trap");
        assert_eq!(fault.reply_failure.as_deref(), Some("broken pipe"));
        fault.deliver(|_| Err("second delivery error".into()));
        assert_eq!(fault.reply_failure.as_deref(), Some("broken pipe"));
        assert_eq!(
            fault.data(),
            json!({"kind":"application_fault","stage":"vm","tick":3,"export":"app_frame","committed":false})
        );
        let startup = Context {
            stage: "audio_prepare",
            ..Default::default()
        }
        .fault("absent sound".into());
        assert_eq!(
            startup.data(),
            json!({"kind":"application_fault","stage":"audio_prepare","committed":false})
        );
    }
}
