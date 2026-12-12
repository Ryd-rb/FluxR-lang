//! Measure successful cookbook calls separately from expected errors.
//! The existing bench_cookbook supplies kernel controls and cold lifecycle data.
#![allow(unexpected_cfgs)]

mod bound_support;
#[path = "cookbook/support.rs"]
mod support;

use bound_support::measure;
use fluxr::structured::{Limits, Workspace};
use serde_json::{Value as Json, json};
use std::hint::black_box;

fn probe(
    case: &support::Case,
    rounds: usize,
    cycles: usize,
) -> Result<Json, Box<dyn std::error::Error>> {
    let (module, compile) = measure(|| case.compile());
    let module = module?;
    let (prepared, bind) = measure(|| module.prepare_call("run"));
    let prepared = prepared?;
    let mut portable = Workspace::default();
    let mut active = Workspace::default();
    let mut rows = Vec::new();
    let mut attribution = Vec::new();
    let mut success = Vec::new();
    for (index, row) in case.rows.iter().enumerate() {
        let expected = (case.oracle)(row);
        let control = module.run_portable_with(row.invocation(Limits::default()), &mut portable);
        let (actual, trace) = prepared.run_with_attribution(
            &row.inputs,
            &row.arguments,
            Limits::default(),
            &mut active,
        );
        assert_eq!(actual, control, "{} row {index}", case.name);
        assert_eq!(
            actual.map_err(|e| e.to_string()),
            expected,
            "{} row {index}",
            case.name
        );
        if expected.is_ok() {
            success.push(index);
        }
        attribution.push(trace);
        rows.push(json!({"index":index,"success":expected.is_ok(),"trace":trace}));
    }
    let mut samples = Vec::new();
    // Complete sweeps over successful inputs, rotated to avoid a fixed first row.
    // Time the per-call route witness, result check and drop on every invocation.
    // Revalidate complete outcomes after the timed observations of each pair.
    if !success.is_empty() {
        for round in 0..rounds {
            let mut observations = Vec::new();
            for offset in 0..2 {
                let native = (offset + round) % 2 == 0;
                let (_, totals) = measure(|| {
                    for _ in 0..cycles {
                        for &i in success
                            .iter()
                            .cycle()
                            .skip(round % success.len())
                            .take(success.len())
                        {
                            let row = black_box(&case.rows[i]);
                            let result = if native {
                                let (v, route) = prepared.run_with_route(
                                    &row.inputs,
                                    &row.arguments,
                                    black_box(Limits::default()),
                                    &mut active,
                                );
                                assert_eq!(Some(route), attribution[i].route);
                                v
                            } else {
                                module.run_portable_with(
                                    row.invocation(black_box(Limits::default())),
                                    &mut portable,
                                )
                            };
                            black_box(result.expect("previously verified success"));
                        }
                    }
                });
                observations
                    .push(json!({"arm":if native{"prepared"}else{"portable"},"totals":totals}));
            }
            for &i in &success {
                let row = &case.rows[i];
                let expected = (case.oracle)(row);
                let control =
                    module.run_portable_with(row.invocation(Limits::default()), &mut portable);
                let (actual, trace) = prepared.run_with_attribution(
                    &row.inputs,
                    &row.arguments,
                    Limits::default(),
                    &mut active,
                );
                assert_eq!(actual, control);
                assert_eq!(actual.map_err(|e| e.to_string()), expected);
                assert_eq!(trace, attribution[i]);
            }
            samples.push(observations);
        }
    }
    let bytes = prepared.code_bytes();
    Ok(json!({
        "name":case.name,"row_digest":support::digest(&serde_json::to_vec(&case.identity())?),
        "rows":rows,"calls_per_sample":success.len()*cycles,"compile":compile,"bind":bind,
        "typed_body_bytes":bytes,"samples":samples
    }))
}
fn main() -> Result<(), Box<dyn std::error::Error>> {
    if cfg!(debug_assertions) {
        return Err("use --release".into());
    }
    fluxr::telemetry::configure("off")?;
    let mut args = std::env::args().skip(1);
    let rounds: usize = args.next().unwrap_or_else(|| "16".into()).parse()?;
    let cycles: usize = args.next().unwrap_or_else(|| "64".into()).parse()?;
    if !(2..=32).contains(&rounds) || !(1..=256).contains(&cycles) || args.next().is_some() {
        return Err("bench_cookbook_routes [rounds 2..32] [sweeps 1..256]".into());
    }
    let cases = support::cases()
        .iter()
        .map(|case| probe(case, rounds, cycles))
        .collect::<Result<Vec<_>, _>>()?;
    println!(
        "{}",
        json!({"schema":"fluxr-cookbook-routes-v1","rounds":rounds,"sweeps":cycles,
       "measurements":["elapsed_ns","rust_allocator_requests","rust_requested_bytes"],"cases":cases})
    );
    Ok(())
}
