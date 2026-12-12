//! Labeled local admission controls. No host service is supplied or invoked.
use fluxr::collaboration::{
    Change, CheckedChange, CompositionObligation, CompositionOutcome, CompositionPolicy,
    CompositionTask, Edit, Mode, Snapshot, Target, VersionedProgram,
};
use fluxr::structured::{Expr, Invocation, Limits, Source, Stmt, Type, Value};
use serde_json::{Value as Json, json};
use std::time::Instant;

const FAMILIES: [&str; 6] = [
    "independent",
    "invariant",
    "product",
    "overflow",
    "read_pin",
    "service",
];

fn base(expr: &str) -> Snapshot {
    let text = format!(
        "v2 (pub left () i64 = 0) (pub right () i64 = 0) (pub guard () i64 = {expr}) (pub boundary () i64 = 0)"
    );
    let targets = ["left", "right", "guard", "boundary"].map(|name| Target {
        id: name.into(),
        function: name.into(),
        receiver: None,
        mode: Mode::Exclusive,
    });
    Snapshot::new(Source::parse_compact(&text).unwrap(), targets.to_vec()).unwrap()
}
fn change(base: &Snapshot, name: &str, value: i64) -> CheckedChange {
    let edit = Edit::ReplaceBody {
        target: name.into(),
        expected: base.edit_revision(name).unwrap(),
        body: vec![Stmt::Return {
            value: Expr::I64 { value },
        }],
    };
    CheckedChange {
        change: Change {
            author: name.into(),
            requires: Default::default(),
            edits: vec![edit],
        },
        behavior_requires: Default::default(),
    }
}
fn guard(snapshot: &Snapshot) -> Option<Value> {
    snapshot
        .module()
        .run(Invocation {
            export: "guard",
            inputs: &[],
            arguments: &[],
            limits: Limits::default(),
        })
        .ok()
}

fn obligation(export: &str, expected: i64) -> CompositionObligation {
    CompositionObligation {
        export: export.into(),
        inputs: vec![],
        arguments: vec![],
        limits: Limits {
            instructions: 1000,
            cells: 256,
            frames: 16,
        },
        expected: CompositionOutcome::Value(Value::I64(expected)),
    }
}

fn inputs(family: &str, seed: i64) -> (Snapshot, [CheckedChange; 2], Vec<CompositionTask>) {
    const PRODUCT: &str = "(* (call left) (call right))";
    const INVARIANT: &str = "(- (* (call left) (call right)) (* (call left) (call right)))";
    let expr = match family {
        "product" | "overflow" => PRODUCT,
        "read_pin" | "invariant" => INVARIANT,
        _ => "0",
    };
    let snapshot = base(expr);
    let lhs = if family == "overflow" { i64::MAX } else { seed };
    let rhs = seed + 1;
    let mut left = change(&snapshot, "left", lhs);
    let right = change(&snapshot, "right", rhs);
    if family == "read_pin" {
        left.behavior_requires = snapshot.behavior_read_set(["right"]).unwrap();
    }
    if family == "service" {
        // The guard never reaches this edit. Checking outputs alone would miss it.
        left.change.edits.push(Edit::ReplaceBody {
            target: "boundary".into(),
            expected: snapshot.edit_revision("boundary").unwrap(),
            body: vec![Stmt::Return {
                value: Expr::HostCall {
                    name: "audit".into(),
                    params: vec![],
                    result: Type::I64,
                    args: vec![],
                },
            }],
        });
    }
    let changes = [left, right];
    let mut tasks = Vec::new();
    for (edit, expected) in changes.iter().zip([lhs, rhs]) {
        let author = edit.change.author.clone();
        let alone = snapshot
            .prepare_checked(std::slice::from_ref(edit))
            .unwrap();
        assert_eq!(alone.accepted.len(), 1);
        assert!(alone.rejected.is_empty());
        assert_eq!(guard(alone.snapshot()), Some(Value::I64(0)));
        let mut obligations = vec![obligation(&author, expected)];
        if family != "independent" {
            obligations.push(obligation("guard", 0));
        }
        tasks.push(CompositionTask {
            change: edit.id().unwrap(),
            author,
            obligations,
        });
    }
    (snapshot, changes, tasks)
}
fn sample(family: &str, seed: i64, reversed: bool, first: bool) -> Json {
    let (snapshot, mut changes, tasks) = inputs(family, seed);
    if reversed {
        changes.reverse();
    }
    let expected = matches!(family, "independent" | "invariant");
    let mut publisher = VersionedProgram::new(snapshot.clone());
    let original = publisher.version();
    let control = VersionedProgram::new(snapshot);
    let legacy = || {
        let at = Instant::now();
        let merged = control.capture().prepare_checked(&changes).unwrap();
        let elapsed = at.elapsed().as_nanos();
        let accepted =
            merged.candidate().accepted.len() == 2 && merged.candidate().rejected.is_empty();
        assert_eq!(accepted, family != "read_pin");
        if accepted {
            let actual = guard(merged.snapshot());
            assert_eq!(
                actual,
                match family {
                    "product" => Some(Value::I64(seed * (seed + 1))),
                    "overflow" => None,
                    _ => Some(Value::I64(0)),
                }
            );
        }
        (elapsed, accepted)
    };
    let baseline = first.then(legacy);
    let start = Instant::now();
    let policy = CompositionPolicy::new(&publisher.capture(), tasks).unwrap();
    publisher.require_composition(policy).unwrap();
    let setup = start.elapsed().as_nanos();
    let start = Instant::now();
    let result = publisher.capture().prepare_composition(&changes);
    let validation = start.elapsed().as_nanos();
    let (legacy_ns, old) = baseline.unwrap_or_else(legacy);
    let accepted = result.is_ok();
    assert_eq!(
        accepted,
        expected,
        "{family} {seed} {:?}",
        result.as_ref().err()
    );
    assert_eq!(publisher.version(), original);
    let evidence = match result {
        Ok(candidate) => {
            let report = candidate.composition_report().unwrap();
            let checked = json!({"isolated":report.isolated_edits,"orders":report.permitted_orders,
                              "checks":report.obligation_checks});
            assert_eq!(guard(candidate.snapshot()), Some(Value::I64(0)));
            publisher.activate(candidate, 1).unwrap();
            assert_eq!(publisher.version().epoch, 1);
            checked
        }
        Err(witness) => {
            assert_eq!(publisher.version(), original);
            assert_eq!(guard(publisher.snapshot()), Some(Value::I64(0)));
            json!({"witness":witness})
        }
    };
    json!({"family":family,"seed":seed,"reversed":reversed,"expected":expected,
           "legacy":old,"legacy_ns":legacy_ns,"policy_ns":setup,"validation_ns":validation,
           "accepted":accepted,"evidence":evidence})
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    if cfg!(debug_assertions) {
        return Err("use --release".into());
    }
    fluxr::telemetry::configure("off")?;
    let mut args = std::env::args().skip(1);
    let rounds: usize = args.next().unwrap_or_else(|| "8".into()).parse()?;
    if !(1..=16).contains(&rounds) || args.next().is_some() {
        return Err("bench_composition [rounds 1..16]".into());
    }
    let mut samples = Vec::new();
    for round in 0..rounds {
        for i in 0..FAMILIES.len() {
            let family = FAMILIES[(i + round) % FAMILIES.len()];
            for seed in 1..=12 {
                for rev in [false, true] {
                    samples.push(sample(family, seed, rev, (round % 2 == 0) ^ rev));
                }
            }
        }
    }
    println!(
        "{}",
        json!({"schema":"fluxr-composition-controls-v1","rounds":rounds,"samples":samples})
    );
    Ok(())
}
