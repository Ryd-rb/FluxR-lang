//! Matched JSON boundary work, without layout, transport, or compilation in the
//! steady event timings. Run: cargo bench --locked --bench ui_checked_event
use fluxr::ui::language::{CheckedUiProgram, UI_STDLIB};
use serde_json::{Value, json};
use std::{hint::black_box, time::Instant};

const SOURCE: &str = include_str!("../../examples/ui/reusable-widget.fluxr");
const WARMUP: usize = 1_000;
const EVENTS: usize = 20_000;

// authored-rust-start
fn rust_render(context: Value) -> Value {
    let id = context
        .get("id")
        .filter(|v| !v.is_null())
        .and_then(Value::as_str)
        .unwrap_or("counter");
    let title = context
        .get("title")
        .filter(|v| !v.is_null())
        .and_then(Value::as_str)
        .unwrap_or("Local counter");
    json!({
        "node":{"id":id,"kind":"card","text":"","props":{"label":title},"style":{"padding":12,"gap":8}},
        "children":[
            {"node":{"id":format!("{id}-title"),"kind":"heading","text":title,"props":{"level":2}},"children":[]},
            {"node":{"id":format!("{id}-value"),"kind":"text","text":"Count 0","props":{}},"children":[]},
            {"node":{"id":format!("{id}-button"),"kind":"button","text":"Increment","props":{},"events":{"click":format!("{id}-value")},"style":{"height":40}},"children":[]}
        ]
    })
}

fn rust_event(context: Value) -> Value {
    let count = context["state"]
        .as_i64()
        .unwrap_or(0)
        .checked_add(1)
        .unwrap();
    let id = context["hook"].as_str().unwrap();
    json!({"state":count,"edits":[{"op":"update","id":id,"patch":{"text":format!("Count {count}")}}]})
}
// authored-rust-end

fn context(state: &Value) -> Value {
    json!({"id":"bench-button","event":"click","hook":"bench-value","value":null,
        "node":{"id":"bench-button","kind":"button","text":"Increment","props":{},"events":{"click":"bench-value"}},
        "state":state})
}

fn timed(mut run: impl FnMut(), iterations: usize) -> f64 {
    let start = Instant::now();
    for _ in 0..iterations {
        run();
    }
    start.elapsed().as_nanos() as f64 / iterations as f64
}

fn main() {
    let mut program = CheckedUiProgram::compile(SOURCE).unwrap();
    for input in [Value::Null, json!({"id":"bench","title":"Benchmark"})] {
        assert_eq!(program.render(input.clone()).unwrap(), rust_render(input));
    }
    for state in [Value::Null, json!(0), json!(41)] {
        assert_eq!(
            program.event(context(&state)).unwrap(),
            rust_event(context(&state))
        );
    }
    let mut checked_state = Value::Null;
    let mut rust_state = Value::Null;
    for _ in 0..WARMUP {
        checked_state = program.event(context(&checked_state)).unwrap()["state"].take();
        rust_state = rust_event(context(&rust_state))["state"].take();
    }
    assert_eq!(checked_state, rust_state);
    let compile = timed(
        || {
            black_box(CheckedUiProgram::compile(black_box(SOURCE)).unwrap());
        },
        100,
    );
    let render = timed(
        || {
            black_box(
                program
                    .render(black_box(json!({"id":"bench","title":"Benchmark"})))
                    .unwrap(),
            );
        },
        1_000,
    );
    let rust_render_ns = timed(
        || {
            black_box(rust_render(black_box(
                json!({"id":"bench","title":"Benchmark"}),
            )));
        },
        1_000,
    );
    let checked = timed(
        || {
            let mut result = program.event(black_box(context(&checked_state))).unwrap();
            checked_state = result["state"].take();
            black_box(result);
        },
        EVENTS,
    );
    let direct = timed(
        || {
            let mut result = rust_event(black_box(context(&rust_state)));
            rust_state = result["state"].take();
            black_box(result);
        },
        EVENTS,
    );
    assert_eq!(checked_state, rust_state);
    assert_eq!(checked_state, json!(WARMUP + EVENTS));
    println!(
        "qualification: complete JSON render/event outputs matched; warmup={WARMUP} events={EVENTS}"
    );
    println!("compile+check+pure-import admission (separate setup): {compile:.1} ns/module");
    println!(
        "initial tree JSON construction: checked FluxR {render:.1} ns/op; matched Rust {rust_render_ns:.1} ns/op; ratio {:.2}x",
        render / rust_render_ns
    );
    println!(
        "steady JSON event boundary (context construction + handler + result allocation, excludes compile/render/layout/transport): checked FluxR {checked:.1} ns/op; matched Rust {direct:.1} ns/op; ratio {:.2}x",
        checked / direct
    );
    println!(
        "source bytes (not token counts): authored FluxR {}; shared FluxR UI library {}; matched Rust functions marked authored-rust-start/end in benchmark; benchmark harness excluded from authored comparison",
        SOURCE.len(),
        UI_STDLIB.len()
    );
}
