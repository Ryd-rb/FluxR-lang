//! Linear frame admission/commit/dispatch. Dropping a plan cancels its tokens.
use super::application_error::{Context, Result};
use crate::structured::Value;
use std::{cell::RefCell, rc::Rc, sync::Arc};

pub(super) type GeometryKey = Option<Arc<Vec<Value>>>;

pub(super) struct PreparedFrame<R, A, P> {
    state: Value,
    key: GeometryKey,
    render: R,
    audio: A,
    peer: P,
}

impl<R, A, P> PreparedFrame<R, A, P> {
    pub fn prepare(
        context: &Rc<RefCell<Context>>,
        state: Value,
        key: GeometryKey,
        render: impl FnOnce() -> Result<R>,
        audio: impl FnOnce() -> Result<A>,
        peer: impl FnOnce() -> Result<P>,
    ) -> Result<Self> {
        {
            let mut context = context.borrow_mut();
            context.committed = false;
            context.stage("render_prepare");
        }
        let render = render()?;
        context.borrow_mut().stage("audio_prepare");
        let audio = audio()?;
        context.borrow_mut().stage("peer_admission");
        let peer = peer()?;
        Ok(Self {
            state,
            key,
            render,
            audio,
            peer,
        })
    }

    // Publication is infallible. Each dispatch closure is FnOnce, and this
    // method consumes the only plan. An error exits without replaying gameplay.
    pub fn commit<T>(
        mut self,
        context: &Rc<RefCell<Context>>,
        state: &mut Value,
        key: &mut GeometryKey,
        tick: &mut u64,
        publish: impl FnOnce(&mut R),
        peer: impl FnOnce(P) -> Result<()>,
        audio: impl FnOnce(A) -> Result<()>,
        render: impl FnOnce(R) -> Result<T>,
    ) -> Result<T> {
        context.borrow_mut().stage("frame_commit");
        let next_tick = tick.checked_add(1).ok_or("application tick exhausted")?;
        publish(&mut self.render);
        *state = self.state;
        *key = self.key;
        *tick = next_tick;
        {
            let mut context = context.borrow_mut();
            context.committed = true;
            context.committed_tick = Some(*tick);
        }
        context.borrow_mut().stage("peer_dispatch");
        peer(self.peer)?;
        context.borrow_mut().stage("audio_dispatch");
        audio(self.audio)?;
        context.borrow_mut().stage("render_dispatch");
        render(self.render)
    }
}

#[cfg(test)]
#[path = "frame_plan_tests.rs"]
mod tests;
