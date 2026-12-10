//! A synthetic, demand-paged market feed with a live-editable FluxR view.
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU64, Ordering},
};
use std::time::Duration;

use fluxr::ui::{Edit, EditBatch, live::LiveUi, server};
use serde_json::json;

fn main() -> anyhow::Result<()> {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?
        .block_on(run())
}

async fn run() -> anyhow::Result<()> {
    let mut app = LiveUi::from_source(include_str!("depth-monitor.fluxr"))?;
    let sequence = Arc::new(AtomicU64::new(0));
    let feed = sequence.clone();
    app.set_row_provider(0, move |id, level| {
        if id != "depth" {
            return None;
        }
        let seq = feed.load(Ordering::Relaxed);
        let price = 120_000 + level % 400 + seq % 17;
        let size = 10 + (level.wrapping_mul(17).wrapping_add(seq)) % 800;
        Some(json!([
            level.to_string(),
            format!("SIM-{:04}", level / 1000),
            if level % 2 == 0 { "bid" } else { "ask" },
            format!("{}.{:02}", price / 100, price % 100),
            size
        ]))
    })?;
    let ui = Arc::new(Mutex::new(app));
    let listener = server::bind(0).await?;
    let addr = listener.local_addr()?;
    eprintln!("Depth monitor  http://{addr}/\nMCP            http://{addr}/mcp");
    let producer = tokio::spawn(tick(ui.clone(), sequence));
    let serving = server::serve_shared(listener, ui).await;
    producer.abort();
    serving
}

async fn tick(ui: server::SharedUi, sequence: Arc<AtomicU64>) {
    let mut clock = tokio::time::interval(Duration::from_millis(200));
    clock.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        clock.tick().await;
        if let Ok(mut app) = ui.try_lock() {
            let revision = app.document().revision();
            if let Err(error) = app.apply(EditBatch {
                expected_revision: revision,
                edits: vec![Edit::Touch],
            }) {
                eprintln!("Stopped feed: {error}");
                return;
            }
            sequence.fetch_add(1, Ordering::Relaxed);
        }
    }
}
