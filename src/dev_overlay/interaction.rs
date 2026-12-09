//! State shared by the development annotation adapters. The preview inbox has its own lifecycle.
use serde::Deserialize;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    #[default]
    Running,
    Selecting,
    Editing,
    Sending,
}
#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Open,
    Start,
    Choose,
    Send,
    Failed,
    Sent,
    Lost,
    Close,
    Repeat,
    Dispose,
}

impl Mode {
    pub fn next(self, event: Action) -> Self {
        match (self, event) {
            (_, Action::Close | Action::Dispose) | (Self::Sending, Action::Sent) => Self::Running,
            (Self::Running, Action::Open) | (Self::Selecting | Self::Editing, Action::Start) => {
                Self::Selecting
            }
            (Self::Editing | Self::Selecting, Action::Choose) | (Self::Sending, Action::Failed) => {
                Self::Editing
            }
            (Self::Editing, Action::Send) => Self::Sending,
            _ => self,
        }
    }
    pub fn open(self) -> bool {
        self != Self::Running
    }
}

/// Compare the actual application pause state after any owner transition.
/// Window routing and programmatic resume share the same reset edge.
#[derive(Default)]
pub struct PauseEdges(bool);
impl PauseEdges {
    pub fn changed(&mut self, paused: bool) -> bool {
        let changed = self.0 != paused;
        self.0 = paused;
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[derive(Deserialize)]
    struct Case {
        name: String,
        events: Vec<Action>,
        phases: Vec<Mode>,
    }
    #[test]
    fn shared_interaction_transitions() {
        let cases: Vec<Case> = serde_json::from_str(include_str!(
            "../../tests/fixtures/overlay-interactions.json"
        ))
        .unwrap();
        assert!(cases.len() >= 5);
        for case in cases {
            assert_eq!(case.events.len(), case.phases.len());
            let mut phase = Mode::Running;
            for (event, expected) in case.events.into_iter().zip(case.phases) {
                phase = phase.next(event);
                assert_eq!(phase, expected, "{}: {event:?}", case.name);
            }
        }
        let mut edges = PauseEdges::default();
        for (paused, changed) in [
            (false, false),
            (true, true),
            (true, false),
            (false, true),
            (false, false),
        ] {
            assert_eq!(edges.changed(paused), changed);
        }
    }
}
