//! Offline shadow comparison on generated call graphs. Every applicable
//! test runs on both snapshots as well as a fresh selected candidate pass.
use fluxr::collaboration::{
    Change, DeclarationKey, Edit, ImpactCatalog, ImpactCheck, ImpactCheckKind, ImpactIndex,
    ImpactUnknown, Mode, Snapshot, Target,
};
use fluxr::structured::{Invocation, Limits, Source, Value, Workspace};
use serde_json::{Value as Json, json};
use std::collections::BTreeSet;
use std::time::Instant;

const N: usize = 32;
const CASES: [&str; 11] = [
    "islands", "chain", "binary", "cycle", "sparse", "trap", "delete", "omitted", "stale", "alias",
    "indirect",
];
fn name(i: usize) -> String {
    format!("f{i:03}")
}
fn parent(case: &str, i: usize, seed: usize) -> Option<usize> {
    if case == "cycle" {
        return Some((i + N - 1) % N);
    }
    if i == 0 || case == "islands" {
        return None;
    }
    Some(match case {
        "chain" => i - 1,
        "binary" => (i - 1) / 2,
        _ => ((i * 0x45d9f3b) ^ ((seed + 1) * 0x9e37)) % i,
    })
}
fn build(case: &str, seed: usize, mutated: bool, base: Option<&Snapshot>) -> Snapshot {
    let edited = (seed * 7 + 3) % N;
    let mut text = String::from("v2 ");
    if case == "delete" && !mutated {
        text.push_str("(fn removed () i64 = 0) ");
    }
    let mut targets = Vec::new();
    for i in 0..N {
        let symbol = name(i);
        let next = parent(case, i, seed)
            .map_or_else(|| "0".to_owned(), |p| format!("(call {} (- n 1))", name(p)));
        let term = if i != edited {
            "0"
        } else if mutated {
            if case == "trap" { "(/ 1 (- n n))" } else { "1" }
        } else if case == "delete" {
            "(call removed)"
        } else {
            "0"
        };
        text.push_str(&format!(
            "(pub {symbol} (n:i64) i64 () (if (== n 0) ((ret 0)) ((ret (+ {term} {next}))))) "
        ));
        targets.push(Target {
            id: symbol.clone(),
            function: symbol,
            receiver: None,
            mode: Mode::Exclusive,
        });
    }
    let mut source = Source::parse_compact(&text).unwrap();
    if case != "delete"
        && let Some(before) = base
    {
        let change = Change {
            author: "checker".into(),
            requires: Default::default(),
            edits: vec![Edit::ReplaceBody {
                target: name(edited),
                expected: before.edit_revision(&name(edited)).unwrap(),
                body: source.functions.remove(edited).body,
            }],
        };
        let candidate = before.prepare(&[change]).unwrap();
        assert_eq!(candidate.accepted.len(), 1);
        return candidate.snapshot().clone();
    }
    Snapshot::new(source, targets).unwrap()
}

// Catalog construction sees symbols and graph uncertainty only. The test
// arguments and result oracle are withheld until after the selection.
fn test_id(i: usize) -> String {
    format!("test:{}", name(i))
}
fn observe(s: &Snapshot, i: usize) -> [Result<i64, String>; 2] {
    let mut ws = Workspace::default();
    let export = name(i);
    [0, 33].map(|n| {
        s.module()
            .run_portable_with(
                Invocation {
                    export: &export,
                    inputs: &[],
                    arguments: &[Value::I64(n)],
                    limits: Limits {
                        instructions: 2048,
                        frames: 40,
                        cells: 1024,
                    },
                },
                &mut ws,
            )
            .map(|v| match v {
                Value::I64(k) => k,
                _ => unreachable!(),
            })
            .map_err(|e| e.to_string())
    })
}
fn affected(case: &str, seed: usize, i: usize) -> bool {
    let mut cursor = i;
    for _ in 0..33 {
        if cursor == (seed * 7 + 3) % N {
            return true;
        }
        let Some(next) = parent(case, cursor, seed) else {
            return false;
        };
        cursor = next;
    }
    false
}
fn catalog(before: &Snapshot, after: &Snapshot, case: &str) -> ImpactCatalog {
    let mut checks = Vec::new();
    for i in 0..N {
        let key = DeclarationKey {
            receiver: None,
            name: name(i),
        };
        for kind in [
            ImpactCheckKind::Test,
            ImpactCheckKind::Obligation,
            ImpactCheckKind::Preparation,
        ] {
            let id = match kind {
                ImpactCheckKind::Test => test_id(i),
                ImpactCheckKind::Obligation => format!("guard:{}", name(i)),
                ImpactCheckKind::Preparation => format!("plan:{}", name(i)),
            };
            checks.push(ImpactCheck {
                id,
                kind,
                mandatory: i == 0 && kind == ImpactCheckKind::Test,
                roots: BTreeSet::from([key.clone()]),
                resources: BTreeSet::new(),
                unknown: BTreeSet::new(),
            });
        }
    }
    let unknown = match case {
        "alias" => BTreeSet::from([ImpactUnknown::Alias]),
        "indirect" => BTreeSet::from([ImpactUnknown::IndirectCall]),
        _ => BTreeSet::new(),
    };
    ImpactCatalog::trusted_complete(before, after, checks, BTreeSet::new(), unknown).unwrap()
}
fn trial(case: &str, seed: usize) -> Json {
    let timer = Instant::now();
    let before = build(case, seed, false, None);
    let after = build(case, seed, true, Some(&before));
    let compile_ns = timer.elapsed().as_nanos();
    let timer = Instant::now();
    let mut left = before.dependency_manifest().unwrap();
    let right = after.dependency_manifest().unwrap();
    if case == "omitted" {
        let edge = left
            .declarations
            .iter_mut()
            .find(|r| !r.callees.is_empty())
            .unwrap();
        edge.callees.pop();
    }
    if case == "stale" {
        left.snapshot = right.snapshot;
    }
    let index =
        ImpactIndex::with_cached_manifests(&before, &after, Some(&left), Some(&right)).unwrap();
    let index_ns = timer.elapsed().as_nanos();
    let timer = Instant::now();
    let catalog = catalog(&before, &after, case);
    let catalog_ns = timer.elapsed().as_nanos();
    let timer = Instant::now();
    let receipt = index.query(Some(&catalog)).unwrap();
    let query_ns = timer.elapsed().as_nanos();
    assert!(receipt.shadow_only);

    assert!(!receipt.omission_authorized);
    assert_eq!(receipt.required_checks().len(), N * 3);
    let expected_fallback = matches!(case, "omitted" | "stale" | "alias" | "indirect");
    assert_eq!(!receipt.fallback.is_empty(), expected_fallback);
    let selected: BTreeSet<_> = receipt
        .selected_checks
        .iter()
        .filter(|s| s.check.kind == ImpactCheckKind::Test)
        .map(|s| {
            s.check
                .id
                .trim_start_matches("test:f")
                .parse::<usize>()
                .unwrap()
        })
        .collect();
    if expected_fallback {
        assert_eq!(selected.len(), N);
    }
    assert!(selected.contains(&0));
    let timer = Instant::now();
    let base: Vec<_> = (0..N).map(|i| observe(&before, i)).collect();
    let baseline_ns = timer.elapsed().as_nanos();
    assert!(base.iter().all(|v| *v == [Ok(0), Ok(0)]));
    let full = || {
        let timer = Instant::now();
        let cases: Vec<_> = (0..N).map(|i| observe(&after, i)).collect();
        (cases, timer.elapsed().as_nanos())
    };
    let subset = || {
        let timer = Instant::now();
        let cases: Vec<_> = selected.iter().map(|&i| (i, observe(&after, i))).collect();
        (cases, timer.elapsed().as_nanos())
    };
    let ((all, full_ns), (partial, selected_ns)) = if seed % 2 == 0 {
        (full(), subset())
    } else {
        let sub = subset();
        (full(), sub)
    };
    let mut failures = Vec::new();
    for i in 0..N {
        assert_eq!(all[i][0], Ok(0));
        let failed = base[i] != all[i];
        assert_eq!(failed, affected(case, seed, i));
        if failed {
            failures.push(i);
            assert!(selected.contains(&i), "missed {case} {seed} {i}");
            if case == "trap" {
                assert!(all[i][1].is_err());
            } else {
                assert!(all[i][1].as_ref().is_ok_and(|v| *v > 0));
            }
        }
    }
    for (i, row) in partial {
        assert_eq!(row, all[i]);
    }
    json!({"family":case,"seed":seed,"compile_ns":compile_ns,"index_ns":index_ns,"catalog_ns":catalog_ns,"query_ns":query_ns,
        "baseline_ns":baseline_ns,"full_ns":full_ns,"selected_ns":selected_ns,"selected":selected,"failures":failures,"receipt":receipt})
}
fn main() {
    fluxr::telemetry::configure("off").unwrap();
    let repeats = std::env::args()
        .nth(1)
        .map(|s| s.parse::<usize>().unwrap())
        .unwrap_or(12);
    assert!((1..=32).contains(&repeats));
    let mut trials = Vec::new();
    for seed in 0..repeats {
        for i in 0..CASES.len() {
            trials.push(trial(CASES[(i + seed) % CASES.len()], seed));
        }
    }
    println!("{}", json!({"trials":trials,"tests":N}));
}
