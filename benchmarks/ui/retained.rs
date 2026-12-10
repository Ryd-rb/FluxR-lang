//! `cargo bench --locked --bench ui_retained`
use fluxr::ui::*;
use serde_json::json;
use std::{collections::BTreeMap, hint::black_box, time::Instant};

fn timed(mut run: impl FnMut(), iterations: usize) -> f64 {
    let start = Instant::now();
    for _ in 0..iterations {
        run();
    }
    start.elapsed().as_nanos() as f64 / iterations as f64
}
fn main() {
    let mut node = Node::new("rows", "virtual_list");
    node.virtual_rows = Some(VirtualRows {
        row_count: 1_000_000,
        row_height: 24.0,
        overscan: 2,
    });
    let mut doc = Document::new(node).unwrap();
    let viewport = Viewport::new(0.0, 0.0, 1280.0, 720.0);
    let retained = timed(
        || {
            black_box(layout(black_box(&doc), black_box(viewport)).unwrap());
        },
        100_000,
    );
    let direct = timed(
        || {
            let height = black_box(720.0f64);
            let row_height = black_box(24.0f64);
            let row_count = black_box(1_000_000u64);
            let end = ((height / row_height).ceil() as u64 + 2)
                .min(row_count)
                .min(4096);
            black_box((0u64, end, viewport, 0.0f32));
        },
        100_000,
    );
    let mut baseline = BTreeMap::new();
    // Both paths retain the same 1024 cached values; the transaction must not copy them.
    doc.apply(EditBatch {
        expected_revision: 0,
        edits: vec![Edit::SetRows {
            id: "rows".into(),
            rows: (0..1024)
                .map(|index| RowEdit {
                    index,
                    value: Some(json!(index)),
                })
                .collect(),
        }],
    })
    .unwrap();
    for index in 0..1024 {
        baseline.insert(index, json!(index));
    }
    let mut index = 0u64;
    let edits = timed(
        || {
            index = (index + 1) % 1024;
            let value = json!(index);
            black_box(
                doc.apply(EditBatch {
                    expected_revision: doc.revision(),
                    edits: vec![Edit::SetRows {
                        id: "rows".into(),
                        rows: vec![RowEdit {
                            index,
                            value: Some(value),
                        }],
                    }],
                })
                .unwrap(),
            );
        },
        100_000,
    );
    let direct_edits = timed(
        || {
            index = (index + 1) % 1024;
            black_box(baseline.insert(black_box(index), json!(index)));
        },
        100_000,
    );
    println!(
        "release retained layout: {retained:.1} ns/op; direct Rust visible-range baseline: {direct:.1} ns/op; ratio {:.2}x",
        retained / direct
    );
    println!(
        "release transactional sparse row update: {edits:.1} ns/op; direct Rust BTreeMap update: {direct_edits:.1} ns/op; ratio {:.2}x",
        edits / direct_edits
    );
    println!(
        "source_rows=1000000 cached_rows={} layout_items={} visible_rows={}",
        doc.cached_row_count("rows"),
        layout(&doc, viewport).unwrap().items.len(),
        layout(&doc, viewport).unwrap().virtual_ranges[0].end
    );
}
