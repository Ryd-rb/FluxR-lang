//! Matched successful pure-state transform only. No full-host/Rust parity claim.
use fluxr::structured::Value;
use fluxr_game_host::{
    migration::{Cancellation, Migration},
    state_schema::{Field, Schema, Shape},
};
use std::{hint::black_box, time::Instant};
fn schema(id: &str, fields: &[(&str, Shape)]) -> Schema {
    Schema {
        id: id.into(),
        shape: Shape::Record(
            fields
                .iter()
                .map(|(name, shape)| Field {
                    name: (*name).into(),
                    shape: shape.clone(),
                })
                .collect(),
        ),
    }
}
fn main() {
    assert!(
        !cfg!(debug_assertions),
        "measurement requires release profile"
    );
    let from = schema(
        "counter@v1",
        &[("progress", Shape::I64), ("roll", Shape::U64)],
    );
    let to = schema(
        "counter@v2",
        &[
            ("score", Shape::I64),
            ("roll", Shape::U64),
            ("bonus", Shape::I64),
        ],
    );
    let checked = Migration::prepare(
        include_str!("state-migration/game-migration.fluxr"),
        "migrate",
        from.clone(),
        to.clone(),
        Default::default(),
    )
    .unwrap();
    let cancel = Cancellation::default();
    let input = Value::Record(vec![Value::I64(123), Value::U64(987)].into());
    let rust = |value: &Value| {
        cancel.check().unwrap();
        from.validate(value).unwrap();
        let Value::Record(fields) = value else {
            unreachable!()
        };
        let result =
            Value::Record(vec![fields[0].clone(), fields[1].clone(), Value::I64(9)].into());
        cancel.check().unwrap();
        to.validate(&result).unwrap();
        result
    };
    assert_eq!(checked.run(&input, &cancel).unwrap(), rust(&input));
    for _ in 0..100 {
        black_box(checked.run(black_box(&input), &cancel).unwrap());
        black_box(rust(black_box(&input)));
    }
    let n = 2000u128;
    let mut checked_ns = vec![];
    let mut rust_ns = vec![];
    for _ in 0..9 {
        let start = Instant::now();
        for _ in 0..n {
            black_box(checked.run(black_box(&input), &cancel).unwrap());
        }
        checked_ns.push(start.elapsed().as_nanos() / n);
        let start = Instant::now();
        for _ in 0..n {
            black_box(rust(black_box(&input)));
        }
        rust_ns.push(start.elapsed().as_nanos() / n);
    }
    println!(
        "{}",
        serde_json::json!({"scope":"successful pure record migration API vs Rust Value transform; same schema validation/cancellation and owned output construction; excludes preparation, coordinator publication and devices","target":env!("FLUXR_BUILD_TARGET"),"profile":"release","iterations_per_sample":n,"checked_ns_per_call":checked_ns,"rust_ns_per_call":rust_ns,"claim":"supporting matched kernel evidence only"})
    );
}
