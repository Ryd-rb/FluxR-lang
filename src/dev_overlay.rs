//! Development-only annotation model. All coordinates use host client units.
use serde::{Deserialize, Serialize};
use std::{collections::VecDeque, path::PathBuf};

#[cfg(not(target_arch = "wasm32"))]
mod session;
#[cfg(not(target_arch = "wasm32"))]
pub use session::{Delivery, HostSnapshot, Session, executable_digest};
#[cfg(target_arch = "wasm32")]
mod browser;

pub const MAX_COMPONENTS: usize = 512;
pub mod inspection;
pub mod interaction;
pub(crate) mod note_budget;
pub mod protocol;
const PROMPT: &str = "Use the selected components and their recent events to understand the user's request. When applicable, inject a small checked FluxR change into this running session, inspect the receipt and visible result, then iterate. Consolidate the accepted feature or bug fix in the authored source and verify it. For an overlay request, edit the development overlay itself. Keep development tools out of release builds.";

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub preview_protocol: u8,
    pub pause_key: String,
    pub report_dir: PathBuf,
    pub history_limit: usize,
    pub sampled_draws: usize,
    pub sample_ms: u64,
    pub note_limit: usize,
    pub poll_ms: u64,
    pub touch_keyboard: bool,
    pub agent_instructions: String,
}
impl Default for Config {
    fn default() -> Self {
        Self {
            preview_protocol: 1,
            pause_key: "F12".into(),
            report_dir: ".fluxr-dev".into(),
            history_limit: 64,
            sampled_draws: 48,
            sample_ms: 250,
            note_limit: 4096,
            poll_ms: 200,
            touch_keyboard: true,
            agent_instructions: String::new(),
        }
    }
}
impl Config {
    fn validate(self) -> Result<Self, String> {
        if !matches!(self.preview_protocol, 1 | 2)
            || !(1..=12).any(|n| self.pause_key == format!("F{n}"))
            || self.history_limit > 512
            || self.sampled_draws > 256
            || !(50..=5000).contains(&self.sample_ms)
            || !(1..=16384).contains(&self.note_limit)
            || !(50..=5000).contains(&self.poll_ms)
            || self.report_dir.as_os_str().is_empty()
            || self.agent_instructions.len() > 4096
        {
            return Err("Invalid development overlay configuration".into());
        }
        Ok(self)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Region {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}
impl Region {
    pub fn from_points(a: (f32, f32), b: (f32, f32)) -> Self {
        Self {
            x: a.0.min(b.0),
            y: a.1.min(b.1),
            width: (a.0 - b.0).abs(),
            height: (a.1 - b.1).abs(),
        }
    }
    fn valid(self) -> bool {
        [
            self.x,
            self.y,
            self.width,
            self.height,
            self.x + self.width,
            self.y + self.height,
        ]
        .iter()
        .all(|n| n.is_finite())
            && self.width > 0.
            && self.height > 0.
    }
    pub fn intersects(self, b: Self) -> bool {
        self.valid()
            && b.valid()
            && self.x < b.x + b.width
            && b.x < self.x + self.width
            && self.y < b.y + b.height
            && b.y < self.y + self.height
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Component {
    pub id: String,
    pub kind: String,
    pub bounds: Region,
}

#[derive(Clone, Serialize, Deserialize)]
struct Event {
    sequence: u64,
    id: String,
    action: String,
}

#[derive(Default)]
struct History {
    sequence: u64,
    events: VecDeque<Event>,
}
impl History {
    fn range(&self) -> serde_json::Value {
        serde_json::json!({"first":self.events.front().map(|e| e.sequence), "last":self.sequence})
    }
    fn event(&mut self, limit: usize, id: &str, action: &str) {
        if limit == 0 {
            return;
        }
        self.sequence = self.sequence.saturating_add(1);
        if self.events.len() == limit {
            self.events.pop_front();
        }
        self.events.push_back(Event {
            sequence: self.sequence,
            id: id.chars().take(256).collect(),
            action: action.chars().take(256).collect(),
        });
    }
    fn report(
        &self,
        config: &Config,
        area: Region,
        note: &str,
        components: &[Component],
        target: &str,
    ) -> Result<serde_json::Value, String> {
        let budget = note_budget::NoteBudget::new(note, config.note_limit);
        if !budget.valid() {
            return Err(format!(
                "Enter a nonempty note within the limit ({})",
                budget.count()
            ));
        }
        let note = note_budget::submitted(note);
        if !area.valid() || !matches!(target, "app" | "overlay") {
            return Err("Select an area and enter a request within the note limit".into());
        }
        let (selected, more) = inspection::select(components, area);
        let events: Vec<_> = self
            .events
            .iter()
            .filter(|e| selected.iter().any(|c| c.id == e.id))
            .collect();
        Ok(
            serde_json::json!({"schema":"fluxr-development-report-v1","area":area,"request":note,"target":target,
            "components":selected,"more_components":more,"event_range":self.range(),"events":events,"agent_prompt":PROMPT,
            "additional_instructions":config.agent_instructions}),
        )
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod inspection_tests;

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn submitted_report_agrees_with_note_budget_fixtures() {
        let fixtures: Vec<serde_json::Value> =
            serde_json::from_str(include_str!("../tests/fixtures/overlay-note-budget.json"))
                .unwrap();
        let area = Region::from_points((0., 0.), (1., 1.));
        for case in fixtures {
            let config = Config {
                note_limit: case["limit"].as_u64().unwrap() as usize,
                ..Config::default()
            };
            let result = History::default().report(
                &config,
                area,
                case["draft"].as_str().unwrap(),
                &[],
                "app",
            );
            if case["valid"] == true {
                assert_eq!(result.unwrap()["request"], case["canonical"]);
            } else {
                assert!(result.is_err());
            }
        }
    }
    #[test]
    fn reversed_selection_reports_intersections_and_only_their_recent_events() {
        let mut h = History::default();
        for (id, action) in [("a", "old"), ("b", "selected"), ("a", "updated")] {
            h.event(2, id, action);
        }
        let area = Region::from_points((15., 20.), (5., 10.));
        let component = |id: &str, x| Component {
            id: id.into(),
            kind: "button".into(),
            bounds: Region {
                x,
                y: 10.,
                width: 4.,
                height: 5.,
            },
        };
        let report = h
            .report(
                &Config::default(),
                area,
                " fix ",
                &[component("a", 4.), component("b", 15.)],
                "app",
            )
            .unwrap();
        assert_eq!(report["request"], "fix");
        assert_eq!(report["components"].as_array().unwrap().len(), 1);
        assert_eq!(report["events"].as_array().unwrap().len(), 1);
        assert_eq!(report["events"][0]["action"], "updated");
        assert!(
            h.report(&Config::default(), Region::default(), "hello", &[], "app")
                .is_err()
        );
    }
}
