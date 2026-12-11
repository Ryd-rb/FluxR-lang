//! Resident Northstar scroll processing and relayout, excluding drawing and I/O.
use fluxr::ui::{
    Rect, layout,
    live::{LiveUi, UiEvent},
};
use serde_json::json;
use std::{hint::black_box, time::Instant};
fn main() {
    let path =
        std::env::var("FLUXR_SCROLL_SAMPLE").unwrap_or_else(|_| "examples/ui/trading.fluxr".into());
    let source = std::fs::read_to_string(path).unwrap();
    let viewport = Rect::new(0.0, 44.0, 1280.0, 629.0);
    for cached in [false, true] {
        let mut ui = LiveUi::from_source(&source).unwrap();
        let mut samples = Vec::new();
        for i in 0..2048 {
            let time = Instant::now();
            let offset = if i % 24 < 12 { i % 24 + 1 } else { 23 - i % 24 };
            ui.event(UiEvent {
                expected_revision: ui.document().revision(),
                id: "trading-desk".into(),
                event: "scroll".into(),
                value: json!(offset * 32),
            })
            .unwrap();
            let frame = if cached {
                ui.frame_layout(viewport).unwrap()
            } else {
                layout(ui.document(), viewport).unwrap()
            };
            black_box(frame);
            if i >= 128 {
                samples.push(time.elapsed().as_nanos());
            }
        }
        samples.sort_unstable();
        println!(
            "{} scroll event + layout: p50 {} ns p95 {} ns, {} samples (128 warmups)",
            if cached { "retained" } else { "remeasure" },
            samples[samples.len() / 2],
            samples[samples.len() * 95 / 100],
            samples.len()
        );
    }
}
