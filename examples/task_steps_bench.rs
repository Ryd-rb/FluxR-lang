//! Reproducible host-step baseline. Run with --release; compilation excluded.
//! The recurrence control has the same arithmetic and effect counts but omits
//! general admission/VM metering/validation. No Rust speed-parity claim.
use fluxr::runtime::{ModulePin, Runtime};
use fluxr::tasks::{step::*, *};
use std::{hint::black_box, time::Instant};

fn main() -> std::result::Result<(), Box<dyn std::error::Error>> {
    let preparation = Instant::now();
    let runtime = Runtime::new();
    let pin = ModulePin::from(&runtime.install(
        "counter",
        None,
        include_str!("tasks/bounded_counter.fluxr"),
    )?);
    let schema = StateSchema {
        id: "counter@v1".into(),
        tag: 17,
        cells: 1,
    };
    let mut context = Context {
        world: WorldPin {
            session_id: "bench".into(),
            world_id: "world".into(),
            code_revision: CodeRevision {
                program_snapshot: "a".repeat(64),
                modules: vec![pin.clone()],
            },
            publication_epoch: 0,
            state_revision: 0,
            tick: 0,
            state_schema_id: schema.id.clone(),
            asset_revision: "b".repeat(64),
            resource_generation: 0,
            abi_version: "fluxr-game-abi-v1".into(),
        },
        task: TaskPin {
            task_id: "counter".into(),
            task_generation: 0,
            step_sequence: 0,
        },
    };
    let mut task = Task::new(
        runtime.capture_pinned(&pin).map_err(|e| e.error)?,
        "step".into(),
        context.clone(),
        schema.clone(),
        State {
            schema_id: schema.id,
            cells: vec![0],
        },
        TaskLimits::default(),
    )?;
    // Include preparation eligibility/cold setup outside the execution phase.
    runtime.snapshot("counter")?.prepare_export("step")?;
    let preparation_ns = preparation.elapsed().as_nanos();
    let count = 2000i64;
    let mut reference = 0i64;
    let mut reference_effects = 0i32;
    let start = Instant::now();
    for i in 0..count {
        reference = reference.checked_add(black_box(i % 7 - 3)).unwrap();
        reference_effects = reference_effects.checked_add(1).unwrap();
        black_box((reference, reference_effects));
    }
    let reference_ns = start.elapsed().as_nanos();
    let mut effect_counter = 0i32;
    let mut route = None;
    let start = Instant::now();
    for i in 0..count {
        let proposal = task
            .begin(
                context.clone(),
                Input::Ready(vec![black_box(i % 7 - 3)]),
                task.limits().step,
            )?
            .execute();
        let staged = task.prepare_commit(proposal, &context, |commands| {
            let mut next = effect_counter;
            for command in commands {
                if command.op != CommandOp::MemoryAdd || command.logical_id != "counter" {
                    return Err(Failure::Invalid("benchmark effect"));
                }
                next = next
                    .checked_add(command.value)
                    .ok_or(Failure::Limit("counter"))?;
            }
            Ok(next)
        })?;
        let receipt = task.publish(staged, &context)?;
        if let Some(error) = receipt.failure {
            return Err(error.into());
        }
        effect_counter = receipt.effects.unwrap();
        route = receipt.route;
        context.task = task.pin().clone();
        context.world.state_revision += 1;
        black_box(task.state());
    }
    let task_ns = start.elapsed().as_nanos();
    assert_eq!(task.state().cells, vec![reference]);
    assert_eq!(effect_counter, reference_effects);
    println!(
        "{}",
        serde_json::json!({
            "scope": "single-owner host steps; no transport, renderer, native services or compilation",
            "platform": format!("{}-{}", std::env::consts::ARCH, std::env::consts::OS),
            "optimized": !cfg!(debug_assertions), "steps": count,
            "preparation_ns": preparation_ns, "task_execution_ns": task_ns,
            "reference_recurrence_ns": reference_ns, "route": format!("{route:?}"),
            "state": reference, "effects": effect_counter,
            "comparison_limit": "Rust recurrence omits VM metering and general validation; no parity claim"
        })
    );
    Ok(())
}
