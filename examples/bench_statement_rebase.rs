//! Offline, labeled statement recovery with host-chosen portable obligations.
//! Each trial starts a fresh publisher. Only a verified activation counts.
use fluxr::collaboration::{
    Change, CheckedChange, CompositionObligation, CompositionOutcome, CompositionPolicy,
    CompositionTask, Edit, Mode, RebasePolicy, Snapshot, Target, VersionedProgram,
};
use fluxr::structured::{Expr, Invocation, Limits, Source, Stmt, Value};
use serde_json::{Value as Json, json};
use std::time::Instant;

const FAMILIES: [&str; 9] = [
    "sibling",
    "same",
    "move",
    "duplicate",
    "callee",
    "joint",
    "pinned",
    "expired",
    "competing",
];
fn source(v: [i64; 2], dup: bool, helper: i64) -> Source {
    let [a, b] = v;
    let extra = if dup { "(= left 0) (= right 1)" } else { "" };
    Source::parse_compact(&format!(
        "v2 (fn delta () i64 = {helper})
    (pub pick (k:i64) i64 (left:i64 right:i64) {extra} (= left {a}) (= right {b})
        (if (== k 0) ((ret (+ left (call delta)))) ((ret (+ right (call delta))))))
    (pub guard () i64 = (* (call pick 0) (- (call pick 1) 1)))"
    ))
    .unwrap()
}
fn snapshot(source: Source) -> Snapshot {
    Snapshot::new(
        source,
        ["pick", "delta"]
            .map(|name| Target {
                id: name.into(),
                function: name.into(),
                receiver: None,
                mode: Mode::Exclusive,
            })
            .to_vec(),
    )
    .unwrap()
}
fn proposal(base: &Snapshot, body: Vec<Stmt>, pin: bool) -> CheckedChange {
    CheckedChange {
        change: Change {
            author: "editor".into(),
            requires: if pin {
                [("pick".into(), base.revision("pick").unwrap())].into()
            } else {
                Default::default()
            },
            edits: vec![Edit::ReplaceBody {
                target: "pick".into(),
                expected: base.edit_revision("pick").unwrap(),
                body,
            }],
        },
        behavior_requires: Default::default(),
    }
}
fn check(index: usize, value: i64) -> CompositionObligation {
    CompositionObligation {
        export: "pick".into(),
        arguments: vec![Value::I64(index as i64)],
        inputs: vec![],
        limits: Limits {
            instructions: 128,
            cells: 64,
            frames: 8,
        },
        expected: CompositionOutcome::Value(Value::I64(value)),
    }
}
fn observe(s: &Snapshot) -> [i64; 2] {
    [0i64, 1].map(|i| {
        match s
            .module()
            .run(Invocation {
                export: "pick",
                arguments: &[Value::I64(i)],
                inputs: &[],
                limits: Limits::default(),
            })
            .unwrap()
        {
            Value::I64(v) => v,
            _ => unreachable!(),
        }
    })
}
fn trial(family: &str, i: usize, trial: usize) -> Json {
    let j = 1 - i;
    let new = 17 + trial as i64;
    let other = 41 + trial as i64;
    let dup = family == "duplicate";
    let mut old = source([0, 1], dup, 0);
    let mut program = VersionedProgram::new(snapshot(old.clone()));
    let original = program.capture();
    let mut active = [0, 1];
    active[if family == "same" { i } else { j }] = other;
    let mut next = source(active, dup, i64::from(family == "callee"));
    if family == "move" {
        next.functions[1].body.swap(0, 1);
    }
    let index = i + if dup { 2 } else { 0 };
    let Stmt::Set { value, .. } = &mut old.functions[1].body[index] else {
        unreachable!()
    };
    *value = Expr::I64 { value: new };
    let change = proposal(
        original.snapshot(),
        old.functions[1].body.clone(),
        family == "pinned",
    );
    let authored = original
        .prepare_checked(std::slice::from_ref(&change))
        .unwrap();
    assert_eq!(authored.candidate().accepted.len(), 1);
    let mut concurrent = proposal(original.snapshot(), next.functions[1].body.clone(), false);
    concurrent.change.author = "sibling".into();
    if family == "callee" {
        concurrent.change.edits.push(Edit::ReplaceBody {
            target: "delta".into(),
            expected: original.snapshot().edit_revision("delta").unwrap(),
            body: next.functions[0].body.clone(),
        });
    }
    let sibling = original.prepare_checked(&[concurrent]).unwrap();
    assert_eq!(sibling.candidate().accepted.len(), 1);
    program.activate(sibling, 1).unwrap();
    let current = program.capture();
    let before = program.version();
    let control = Instant::now();
    let ordinary = current
        .prepare_checked(std::slice::from_ref(&change))
        .unwrap();
    let ordinary_ns = control.elapsed().as_nanos();
    assert!(ordinary.candidate().accepted.is_empty());
    assert_eq!(ordinary.candidate().rejected.len(), 1);
    let start = Instant::now();
    let result = (|| -> Result<Json, Json> {
        let request = current
            .rebase_statement(&original, &change)
            .map_err(|e| json!(e))?;
        let mut retained = vec![check(j, other)];
        if family == "joint" {
            let mut invariant = check(0, 0);
            invariant.export = "guard".into();
            invariant.arguments.clear();
            retained.push(invariant);
        }
        let policy = RebasePolicy::new(&current, &request, retained, vec![check(i, new)])
            .map_err(|e| json!(e))?;
        let candidate = current
            .prepare_rebase(&request, &policy)
            .map_err(|e| json!(e))?;
        let grant = program
            .grant_ownership(&candidate, 2, 5)
            .map_err(|e| json!(e))?;
        if family == "competing" {
            let other = current.prepare_rebase(&request, &policy).unwrap();
            assert!(program.grant_ownership(&other, 3, 7).is_err());
        }
        let time = if family == "expired" { 5 } else { 4 };
        let activation = program
            .activate_owned(&grant, candidate, time, 2)
            .map_err(|e| json!(e))?;
        Ok(json!(activation))
    })();
    let integrate_ns = start.elapsed().as_nanos();
    let accepted = result.is_ok();
    let wanted = matches!(family, "sibling" | "competing");
    assert_eq!(accepted, wanted, "{family} {i} {trial} {result:?}");
    let mut resubmit = None;
    if accepted {
        let mut expected = active;
        expected[i] = new;
        assert_eq!(observe(program.snapshot()), expected);
        assert_eq!(program.version().epoch, before.epoch + 1);
        // Optimistic manual recovery control: assume the host already has
        // a correct full body. Price its checked validation and activation.
        let mut fresh = VersionedProgram::new(current.snapshot().clone());
        let full = proposal(
            fresh.snapshot(),
            source(expected, false, 0).functions.remove(1).body,
            false,
        );
        let start = Instant::now();
        let task = CompositionTask {
            change: full.id().unwrap(),
            author: full.change.author.clone(),
            obligations: vec![check(i, new), check(j, other)],
        };
        fresh
            .require_composition(CompositionPolicy::new(&fresh.capture(), vec![task]).unwrap())
            .unwrap();
        let candidate = fresh
            .capture()
            .prepare_composition(std::slice::from_ref(&full))
            .unwrap();
        let grant = fresh.grant_ownership(&candidate, 2, 5).unwrap();
        let receipt = fresh.activate_owned(&grant, candidate, 4, 2).unwrap();
        let time = start.elapsed().as_nanos();
        assert_eq!(program.snapshot().id(), fresh.snapshot().id());
        resubmit = Some(json!({"checked":full,"receipt":receipt,"ns":time}));
    } else {
        assert_eq!(program.version(), before);
    }
    let reply = match result {
        Ok(v) | Err(v) => v,
    };
    json!({"family":family,"editor":i,"trial":trial,"accepted":accepted,"ordinary_ns":ordinary_ns,
       "integrate_ns":integrate_ns,"reply":reply,"resubmit":resubmit,"old_rejection":ordinary.candidate().rejected.values().next().unwrap()})
}
fn main() {
    fluxr::telemetry::configure("off").unwrap();
    let repeats = std::env::args()
        .nth(1)
        .map(|s| s.parse::<usize>().unwrap())
        .unwrap_or(8);
    assert!((1..=64).contains(&repeats));
    let mut results = Vec::new();
    for repeat in 0..repeats {
        for i in 0..2 {
            for offset in 0..FAMILIES.len() {
                results.push(trial(
                    FAMILIES[(offset + repeat + i) % FAMILIES.len()],
                    i,
                    repeat,
                ));
            }
        }
    }
    println!("{}", json!({"trials":results}));
}
