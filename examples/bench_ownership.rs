//! Same-file ownership and publication controls. Every declaration in each
//! generated program is in the same source. Each group forms an independent
//! chain, and all chains also read one immutable helper.
use fluxr::collaboration::{Mode, Snapshot, Target, VersionedProgram};
use fluxr::structured::Source;
use serde_json::{Value as Json, json};
use std::fmt::Write as _;
use std::hint::black_box;
use std::time::Instant;

const DEPTH: usize = 4;
const FILE: &str = "chains.fluxr";

fn snapshot(n: usize, edit: Option<(usize, i64)>) -> Snapshot {
    let mut source = String::from("v2 (fn shared () i64 = 7)");
    let mut targets = Vec::new();
    for index in 0..n {
        let name = format!("item{index}");
        let callee = if index % DEPTH == 0 {
            "shared".into()
        } else {
            format!("item{}", index - 1)
        };
        let constant = edit.filter(|&(i, _)| i == index).map_or(0, |(_, k)| k);
        write!(
            source,
            " (pub {name} () i64 = (+ (call {callee}) {constant}))"
        )
        .unwrap();
        targets.push(Target {
            id: name.clone(),
            function: name,
            receiver: None,
            mode: Mode::Exclusive,
        });
    }
    Snapshot::new(Source::parse_compact(&source).unwrap(), targets).unwrap()
}

fn run(n: usize, rounds: usize) -> Json {
    let start = Instant::now();
    let base = snapshot(n, None);
    // Opposite edits even on the same target. Candidate construction is
    // separate from the admission and validation measurements below.
    let left: Vec<_> = (0..n).map(|i| snapshot(n, Some((i, 1)))).collect();
    let right: Vec<_> = (0..n).map(|i| snapshot(n, Some((i, 2)))).collect();
    let fixture_ns = start.elapsed().as_nanos();
    let mut metadata = Vec::new();
    for candidate in &left {
        let keys = base.ownership_footprint(candidate).unwrap();
        let data = serde_json::to_value(keys).unwrap();
        let bytes = serde_json::to_vec(&data).unwrap().len();
        metadata.push(json!({"bytes":bytes,"footprint":data}));
    }
    let mut samples = Vec::new();
    for round in 0..rounds {
        let mut checks = Vec::new();
        // A whole-file exclusion comparison is a scheduling proxy. The
        // released VersionedProgram epoch check is measured independently.
        let mut file_conflicts = 0usize;
        let start = Instant::now();
        for _ in 0..(n * n * 256) {
            file_conflicts += usize::from(black_box(FILE) == black_box(FILE));
        }
        let file_ns = start.elapsed().as_nanos();
        assert_eq!(file_conflicts, n * n * 256);
        for offset in 0..n * n {
            let index = (offset + round * 37) % (n * n);
            let (i, j) = (index / n, index % n);
            let independent = i / DEPTH != j / DEPTH;
            let mut original = VersionedProgram::new(base.clone());
            let pin = original.capture();
            let a = pin.prepare_replacement(left[i].clone());
            let b = pin.prepare_replacement(right[j].clone());
            let start = Instant::now();
            let first = original.activate(a, 3);
            let second = original.activate(b, 4);
            let epoch_ns = start.elapsed().as_nanos();
            assert!(first.is_ok() && second.is_err());
            assert_eq!(original.snapshot().id(), left[i].id());

            let mut host = VersionedProgram::new(base.clone());
            let pin = host.capture();
            let a = pin.prepare_replacement(left[i].clone());
            let b = pin.prepare_replacement(right[j].clone());
            let start = Instant::now();
            let first = host.grant_ownership(&a, 1, 100).unwrap();
            let second = host.grant_ownership(&b, 1, 100);
            let grant_ns = start.elapsed().as_nanos();
            assert!(independent || second.is_err(), "missed conflict {i},{j}");
            let start = Instant::now();
            host.validate_ownership(&first, &a, 2).unwrap();
            let validate_ns = start.elapsed().as_nanos();
            if let Ok(ref grant) = second {
                host.validate_ownership(grant, &b, 2).unwrap();
            }
            let start = Instant::now();
            host.activate_owned(&first, a, 3, 3).unwrap();
            let commit_ns = start.elapsed().as_nanos();
            let conflict = match second {
                Ok(grant) => {
                    // A disjoint grant does not remove the epoch check. A
                    // stale sibling must be revalidated against a new capture.
                    assert!(host.activate_owned(&grant, b, 4, 4).is_err());
                    None
                }
                Err(reason) => Some(reason),
            };
            assert_eq!(host.version().epoch, 1);
            assert_eq!(host.snapshot().id(), left[i].id());
            checks.push(
                json!({"i":i,"j":j,"independent":independent,"rejection":conflict,
                "grant_pair_ns":grant_ns,"validate_one_ns":validate_ns,"commit_one_ns":commit_ns,
                "original_publish_pair_ns":epoch_ns}),
            );
        }
        samples.push(
            json!({"whole_file_comparisons":file_conflicts,"whole_file_ns":file_ns,"pairs":checks}),
        );
    }
    json!({"declarations":n+1,"chain_depth":DEPTH,"fixture_ns":fixture_ns,
        "file_identity_bytes":serde_json::to_vec(FILE).unwrap().len(),"metadata":metadata,"samples":samples})
}
fn main() -> Result<(), Box<dyn std::error::Error>> {
    if cfg!(debug_assertions) {
        return Err("use --release".into());
    }
    fluxr::telemetry::configure("off")?;
    let mut args = std::env::args().skip(1);
    let rounds: usize = args.next().unwrap_or_else(|| "5".into()).parse()?;
    if !(1..=12).contains(&rounds) || args.next().is_some() {
        return Err("bench_ownership [rounds 1..12]".into());
    }
    println!(
        "{}",
        json!({"schema":"fluxr-ownership-pairs-v1","rounds":rounds,"cases":[run(8,rounds),run(32,rounds)]})
    );
    Ok(())
}
