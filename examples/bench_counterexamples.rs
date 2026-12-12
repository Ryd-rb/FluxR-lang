//! Offline reduction example. The reference is checked FluxR. All three
//! candidate defects are deliberate local test doubles, with no I/O.
use fluxr::structured::{Limits, Value};
use fluxr::testing::reducer::*;
use serde_json::json;
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

const SOURCE: &str = "fluxr 1\npub run 3 x int y int xs list int int ret add add x y last xs\n";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Fault {
    Reassociate,
    WrongValue,
    ExtraCallback,
}
fn arguments(x: i64, y: i64, items: Vec<i64>) -> Vec<Value> {
    vec![
        Value::I64(x),
        Value::I64(y),
        Value::List(Arc::new(items.into_iter().map(Value::I64).collect())),
    ]
}

// (MAX + 1) + -1 traps before the subtraction. Reassociation hides it.
// Change a result only when the checked reference encountered that trap.
fn reordered(args: &[Value]) -> Option<i64> {
    let [Value::I64(x), Value::I64(y), Value::List(xs)] = args else {
        return None;
    };
    let Value::I64(last) = xs.last()? else {
        return None;
    };
    if x.checked_add(*y).is_some() {
        return None;
    }
    x.checked_add(y.checked_add(*last)?)
}
fn contains_pair(items: impl Iterator<Item = i64>, a: i64, b: i64) -> bool {
    let mut seen = false;
    for v in items {
        if seen && v == b {
            return true;
        }
        seen |= v == a;
    }
    false
}
fn has_pair(args: &[Value]) -> bool {
    let [_, _, Value::List(xs)] = args else {
        return false;
    };
    contains_pair(
        xs.iter().filter_map(|v| match v {
            Value::I64(n) => Some(*n),
            _ => None,
        }),
        -11,
        -9,
    )
}

impl Fault {
    fn id(self) -> &'static str {
        match self {
            Self::Reassociate => "reassociated-add-v1",
            Self::WrongValue => "wrong-value-v1",
            Self::ExtraCallback => "extra-callback-v1",
        }
    }
    fn case(self) -> ReplayCase {
        let mut list: Vec<i64> = (1..=128).collect();
        let (x, y, failure) = match self {
            Self::Reassociate => {
                list.push(-1);
                (i64::MAX, 1, FailureCategory::FailureOrder)
            }
            Self::WrongValue => {
                list.extend([-11, -9]);
                (31, 13, FailureCategory::Value)
            }
            Self::ExtraCallback => (31, 13, FailureCategory::CallbackCount),
        };
        let events = (0..24)
            .map(|i| {
                let a = match i {
                    9 => -11,
                    19 => -9,
                    _ => i,
                };
                ReplayEvent {
                    arguments: arguments(a, 1, vec![2; 16]),
                    inputs: vec![],
                }
            })
            .collect();
        ReplayCase {
            format: FORMAT.into(),
            source: ReplaySource::new("arithmetic.fluxr", SOURCE),
            target: ReplayTarget::current(),
            comparator: self.id().into(),
            export: "run".into(),
            arguments: arguments(x, y, list),
            inputs: vec![],
            events,
            limits: Limits {
                instructions: 2048,
                cells: 2048,
                frames: 64,
            },
            failure,
        }
    }
    fn compare(
        self,
        case: &ReplayCase,
        reference: &Observation,
    ) -> Result<Observation, SandboxStop> {
        let mut candidate = reference.clone();
        match self {
            Self::Reassociate => {
                if let Outcome::Error { message, .. } = &reference.outcomes[0]
                    && message.contains("overflowing integer arithmetic")
                    && let Some(n) = reordered(&case.arguments)
                {
                    candidate.outcomes[0] = Outcome::Value {
                        value: Value::I64(n),
                    };
                }
            }
            Self::WrongValue => {
                if has_pair(&case.arguments)
                    && let Outcome::Value {
                        value: Value::I64(n),
                    } = &mut candidate.outcomes[0]
                {
                    *n ^= 1;
                }
            }
            Self::ExtraCallback => {
                if reference
                    .outcomes
                    .iter()
                    .all(|o| matches!(o, Outcome::Value { .. }))
                    && contains_pair(
                        case.events
                            .iter()
                            .filter_map(|ev| match ev.arguments.first() {
                                Some(Value::I64(n)) => Some(*n),
                                _ => None,
                            }),
                        -11,
                        -9,
                    )
                {
                    candidate.callbacks += 1;
                }
            }
        }
        Ok(candidate)
    }
}

fn main() {
    fluxr::telemetry::configure("off").unwrap();
    for fault in [Fault::Reassociate, Fault::WrongValue, Fault::ExtraCallback] {
        let case = fault.case();
        let original = case.to_json().unwrap();
        let target = ReplayTarget::current();
        let compare = |c: &ReplayCase, r: &Observation| fault.compare(c, r);
        let mut sandbox = CheckedSandbox::authorize(&case, &target, fault.id(), compare).unwrap();
        let report = reduce(
            &mut sandbox,
            &case,
            &ReductionOptions {
                max_replays: 2048,
                max_duration: Duration::from_secs(10),
            },
        )
        .unwrap();
        assert_eq!(report.mismatch.as_ref().unwrap().category, case.failure);
        assert_eq!(report.original_bytes, original.len());
        assert!(report.reduced_bytes < report.original_bytes);
        let replay = ReplayCase::from_json(&report.replay.json, &report.replay.sha256).unwrap();
        assert_eq!(
            replay.to_json().unwrap(),
            report.minimized.to_json().unwrap()
        );
        let started = Instant::now();
        let mut fresh = CheckedSandbox::authorize(&replay, &target, fault.id(), compare).unwrap();
        let pair = fresh.replay(&replay).unwrap().unwrap();
        let replay_us = started.elapsed().as_micros() as u64;
        assert_ne!(pair.reference, pair.candidate);
        assert_eq!(pair, sandbox.replay(&replay).unwrap().unwrap());
        println!(
            "{}",
            json!({"fault":format!("{fault:?}"),"original":original,"replay":report.replay,
      "original_bytes":report.original_bytes,"reduced_bytes":report.reduced_bytes,"stop":report.stop,
      "mismatch":report.mismatch,"replays":report.replays,"reduction_us":report.duration_micros,
      "fresh_replay_us":replay_us})
        );
    }
}
