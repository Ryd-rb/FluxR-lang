use fluxr::{
    structured::{Limits, Value},
    testing::reducer::*,
};
use sha2::{Digest, Sha256};
use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

fn case(source: &str, arguments: Vec<Value>, failure: FailureCategory) -> ReplayCase {
    ReplayCase {
        format: FORMAT.into(),
        source: ReplaySource::new("case.fluxr", source),
        target: ReplayTarget::current(),
        comparator: "local-defect-v1".into(),
        export: "run".into(),
        arguments,
        inputs: vec![],
        events: vec![],
        limits: Limits {
            instructions: 256,
            cells: 1024,
            frames: 16,
        },
        failure,
    }
}
fn options() -> ReductionOptions {
    ReductionOptions {
        max_replays: 2048,
        max_duration: Duration::from_secs(10),
    }
}
fn hash(text: &str) -> String {
    format!("{:x}", Sha256::digest(text.as_bytes()))
}
fn list(values: impl IntoIterator<Item = i64>) -> Value {
    Value::List(Arc::new(values.into_iter().map(Value::I64).collect()))
}
fn value_defect(_: &ReplayCase, reference: &Observation) -> Result<Observation, SandboxStop> {
    let mut candidate = reference.clone();
    for outcome in &mut candidate.outcomes {
        if let Outcome::Value {
            value: Value::I64(value),
        } = outcome
        {
            *value = value.wrapping_add(1);
        }
    }
    Ok(candidate)
}
fn callback_defect(case: &ReplayCase, reference: &Observation) -> Result<Observation, SandboxStop> {
    let mut candidate = reference.clone();
    // A duplicated callback for a particular ordered pair of event payloads.
    if case
        .events
        .windows(2)
        .any(|e| e[0].arguments == [Value::I64(7)] && e[1].arguments == [Value::I64(11)])
    {
        candidate.callbacks += 1;
    }
    Ok(candidate)
}
fn overflow_order_defect(
    _: &ReplayCase,
    reference: &Observation,
) -> Result<Observation, SandboxStop> {
    let mut candidate = reference.clone();
    for outcome in &mut candidate.outcomes {
        if let Outcome::Error { code, message } = outcome {
            // Deliberately model evaluating the missing operand before overflow.
            if message.contains("overflowing") {
                *code = "FLX-INITIALIZATION".into();
                *message = "read of uninitialized local".into();
            }
        }
    }
    Ok(candidate)
}

#[test]
fn value_mismatch_reduces_lists_events_scalars_and_budgets_and_replays_exactly() {
    let mut original = case(
        "fluxr 1\npub run 1 xs list int int ret last xs\n",
        vec![list(30..62)],
        FailureCategory::Value,
    );
    original.events = (0..8)
        .map(|i| ReplayEvent {
            arguments: vec![list(i..i + 16)],
            inputs: vec![],
        })
        .collect();
    let mut sandbox = CheckedSandbox::authorize(
        &original,
        &ReplayTarget::current(),
        "local-defect-v1",
        value_defect,
    )
    .unwrap();
    let report = reduce(&mut sandbox, &original, &options()).unwrap();
    assert_eq!(report.stop, StopReason::LocalMinimum);
    assert!(report.locally_minimal);
    assert_eq!(report.minimized.arguments, vec![list([0])]);
    assert!(report.minimized.events.is_empty());
    assert!(report.minimized.limits.instructions < original.limits.instructions);
    assert!(report.minimized.limits.cells < original.limits.cells);
    assert!(report.minimized.limits.frames < original.limits.frames);
    assert!(report.reduced_bytes < report.original_bytes);
    assert!(report.replays > 2 && report.replays <= options().max_replays);
    assert_eq!(
        report.mismatch.as_ref().unwrap().category,
        FailureCategory::Value
    );
    assert_eq!(report.replay.json.len(), report.reduced_bytes);
    let decoded = ReplayCase::from_json(&report.replay.json, &report.replay.sha256).unwrap();
    assert_eq!(decoded.to_json().unwrap(), report.replay.json);
    assert_eq!(decoded.source, original.source);
    assert_eq!(decoded.target, original.target);
    let first = sandbox.replay(&decoded).unwrap().unwrap();
    assert_ne!(first.reference, first.candidate);
    assert_eq!(first, sandbox.replay(&decoded).unwrap().unwrap());
    // Independent rerun has identical chosen case, attempts and termination.
    let second = reduce(&mut sandbox, &original, &options()).unwrap();
    assert_eq!(report.replay.json, second.replay.json);
    assert_eq!(report.replays, second.replays);
}

#[test]
fn overflow_before_uninitialized_read_keeps_same_direction_and_traps() {
    let original = case(
        "fluxr 1\npub run 2 x int junk list int int do 1 missing int 1 ret add add x 1 missing\n",
        vec![Value::I64(i64::MAX), list(0..32)],
        FailureCategory::FailureOrder,
    );
    let mut sandbox = CheckedSandbox::authorize(
        &original,
        &ReplayTarget::current(),
        "local-defect-v1",
        overflow_order_defect,
    )
    .unwrap();
    let initial = sandbox.replay(&original).unwrap().unwrap();
    assert!(
        matches!(&initial.reference.outcomes[0], Outcome::Error { message, .. } if message.contains("overflowing"))
    );
    let report = reduce(&mut sandbox, &original, &options()).unwrap();
    assert_eq!(report.stop, StopReason::LocalMinimum);
    assert_eq!(report.minimized.arguments, [Value::I64(i64::MAX), list([])]);
    let reproduced = sandbox.replay(&report.minimized).unwrap().unwrap();
    assert_eq!(reproduced.reference.outcomes, initial.reference.outcomes);
    assert_eq!(reproduced.candidate.outcomes, initial.candidate.outcomes);
    assert!(report.reduced_bytes < report.original_bytes);
}

#[test]
fn callback_count_reduction_keeps_ordered_event_witness() {
    let mut original = case(
        "fluxr 1\npub run 1 x int int ret x\n",
        vec![Value::I64(99)],
        FailureCategory::CallbackCount,
    );
    original.events = [3, 5, 7, 11, 13, 17]
        .map(|x| ReplayEvent {
            arguments: vec![Value::I64(x)],
            inputs: vec![],
        })
        .to_vec();
    let mut sandbox = CheckedSandbox::authorize(
        &original,
        &ReplayTarget::current(),
        "local-defect-v1",
        callback_defect,
    )
    .unwrap();
    let report = reduce(&mut sandbox, &original, &options()).unwrap();
    assert_eq!(report.stop, StopReason::LocalMinimum);
    assert_eq!(report.minimized.arguments, [Value::I64(0)]);
    assert_eq!(
        report
            .minimized
            .events
            .iter()
            .map(|e| e.arguments[0].clone())
            .collect::<Vec<_>>(),
        [Value::I64(7), Value::I64(11)]
    );
    let reproduced = sandbox.replay(&report.minimized).unwrap().unwrap();
    assert_eq!(reproduced.reference.callbacks, 3);
    assert_eq!(reproduced.candidate.callbacks, 4);
    assert_eq!(reproduced.reference.outcomes, reproduced.candidate.outcomes);
}

#[test]
fn negative_zero_and_nan_payloads_survive_exact_replay_and_reduction() {
    let mut original = case(
        "fluxr 1\ninputs 1 snapshot float\npub run 2 x float unused float float ret x\n",
        vec![Value::F32(0x8000_0000), Value::F32(0x7f81_2345)],
        FailureCategory::Value,
    );
    original.inputs = vec![Value::F32(0xffc1_2345)];
    let defect = |_: &ReplayCase, reference: &Observation| {
        let mut candidate = reference.clone();
        if let Outcome::Value {
            value: Value::F32(bits),
        } = &mut candidate.outcomes[0]
        {
            *bits ^= 1;
        }
        Ok(candidate)
    };
    let mut sandbox = CheckedSandbox::authorize(
        &original,
        &ReplayTarget::current(),
        "local-defect-v1",
        defect,
    )
    .unwrap();
    let report = reduce(&mut sandbox, &original, &options()).unwrap();
    assert_eq!(report.stop, StopReason::LocalMinimum);
    let decoded = ReplayCase::from_json(&report.replay.json, &report.replay.sha256).unwrap();
    assert_eq!(decoded.arguments, original.arguments);
    assert_eq!(decoded.inputs, original.inputs);
    assert_eq!(decoded.source.sha256, original.source.sha256);
}

#[test]
fn byte_digest_source_identity_and_duplicate_keys_are_checked() {
    let original = case(
        "fluxr 1\npub run 1 x int int ret x\n",
        vec![Value::I64(9)],
        FailureCategory::Value,
    );
    let json = original.to_json().unwrap();
    assert!(ReplayCase::from_json(&json, &"0".repeat(64)).is_err());
    let duplicate = json.replacen(
        "\"format\":",
        "\"format\":\"fluxr-counterexample-v1\",\"format\":",
        1,
    );
    assert!(
        ReplayCase::from_json(&duplicate, &hash(&duplicate))
            .unwrap_err()
            .to_string()
            .contains("duplicate JSON key")
    );
    let nested = json.replacen("\"i64\":9", "\"i64\":9,\"i64\":10", 1);
    assert!(ReplayCase::from_json(&nested, &hash(&nested)).is_err());
    let mut source = original.clone();
    source.source.source.push(' ');
    assert!(source.to_json().is_err());
    let unknown = json.replacen("\"export\":", "\"unknown\":0,\"export\":", 1);
    assert!(ReplayCase::from_json(&unknown, &hash(&unknown)).is_err());
    assert!(ReplayCase::from_json(&" ".repeat(MAX_REPLAY_BYTES + 1), "unused").is_err());
}

#[test]
fn target_comparator_source_export_category_and_limit_grants_cannot_be_changed() {
    let original = case(
        "fluxr 1\npub run 1 x int int ret x\n",
        vec![Value::I64(9)],
        FailureCategory::Value,
    );
    assert!(
        CheckedSandbox::authorize(
            &original,
            &ReplayTarget::current(),
            "another-defect",
            value_defect
        )
        .is_err()
    );
    let mut other_target = ReplayTarget::current();
    other_target.host.push_str("-other");
    assert!(
        CheckedSandbox::authorize(&original, &other_target, "local-defect-v1", value_defect)
            .is_err()
    );
    let mut sandbox = CheckedSandbox::authorize(
        &original,
        &ReplayTarget::current(),
        "local-defect-v1",
        value_defect,
    )
    .unwrap();
    for index in 0..7 {
        let mut changed = original.clone();
        match index {
            0 => changed.source = ReplaySource::new("other.fluxr", &original.source.source),
            1 => changed.target.host.push('x'),
            2 => changed.comparator.push('x'),
            3 => changed.export.push('x'),
            4 => changed.failure = FailureCategory::CallbackCount,
            5 => changed.limits.instructions += 1,
            _ => changed.limits.cells += 1,
        }
        assert!(sandbox.replay(&changed).is_err(), "grant index {index}");
    }
}

#[test]
fn rejected_native_and_host_service_sources_never_reach_comparator() {
    let calls = AtomicUsize::new(0);
    for source in [
        "fluxr 1\npub run 0 int ret unknown\n",
        "fluxr 1\nnative-fn foreign 0 usize 1 tail int 1usize\npub run 0 int ret 1\n",
    ] {
        let original = case(source, vec![], FailureCategory::Value);
        let comparator = |_: &ReplayCase, reference: &Observation| {
            calls.fetch_add(1, Ordering::SeqCst);
            Ok(reference.clone())
        };
        assert!(
            CheckedSandbox::authorize(
                &original,
                &ReplayTarget::current(),
                "local-defect-v1",
                comparator
            )
            .is_err()
        );
    }
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[test]
fn flakiness_detects_different_values_with_same_failure_category() {
    let original = case(
        "fluxr 1\npub run 1 x int int ret x\n",
        vec![Value::I64(9)],
        FailureCategory::Value,
    );
    let mut n = 0;
    let comparator = |_: &ReplayCase, reference: &Observation| {
        n += 1;
        let mut candidate = reference.clone();
        candidate.outcomes[0] = Outcome::Value {
            value: Value::I64(n),
        };
        Ok(candidate)
    };
    let mut sandbox = CheckedSandbox::authorize(
        &original,
        &ReplayTarget::current(),
        "local-defect-v1",
        comparator,
    )
    .unwrap();
    let report = reduce(&mut sandbox, &original, &options()).unwrap();
    assert_eq!(report.stop, StopReason::Flaky);
    assert_eq!(report.replays, 2);
    assert!(!report.locally_minimal);
    assert_eq!(
        report.minimized.to_json().unwrap(),
        original.to_json().unwrap()
    );
}

#[test]
fn flaky_proposal_returns_last_confirmed_case() {
    let original = case(
        "fluxr 1\npub run 1 x int int ret x\n",
        vec![Value::I64(9)],
        FailureCategory::Value,
    );
    let mut n = 0;
    let comparator = |case: &ReplayCase, reference: &Observation| {
        let mut candidate = value_defect(case, reference)?;
        if case.arguments != [Value::I64(9)] {
            n += 1;
            candidate.outcomes[0] = Outcome::Value {
                value: Value::I64(100 + n),
            };
        }
        Ok(candidate)
    };
    let mut sandbox = CheckedSandbox::authorize(
        &original,
        &ReplayTarget::current(),
        "local-defect-v1",
        comparator,
    )
    .unwrap();
    let report = reduce(&mut sandbox, &original, &options()).unwrap();
    assert_eq!(report.stop, StopReason::Flaky);
    assert_eq!(report.minimized.arguments, original.arguments);
    assert!(report.mismatch.is_some());
}

#[test]
fn exhausted_attempts_deadline_and_cooperative_stops_are_explicit() {
    let original = case(
        "fluxr 1\npub run 1 x int int ret x\n",
        vec![Value::I64(9)],
        FailureCategory::Value,
    );
    for attempts in 0..=3 {
        let mut sandbox = CheckedSandbox::authorize(
            &original,
            &ReplayTarget::current(),
            "local-defect-v1",
            value_defect,
        )
        .unwrap();
        let report = reduce(
            &mut sandbox,
            &original,
            &ReductionOptions {
                max_replays: attempts,
                ..options()
            },
        )
        .unwrap();
        assert_eq!(report.stop, StopReason::ReplayBudget);
        assert!(report.replays <= attempts);
        assert_eq!(report.minimized.arguments, original.arguments);
    }
    let mut sandbox = CheckedSandbox::authorize(
        &original,
        &ReplayTarget::current(),
        "local-defect-v1",
        value_defect,
    )
    .unwrap();
    let report = reduce(
        &mut sandbox,
        &original,
        &ReductionOptions {
            max_duration: Duration::ZERO,
            ..options()
        },
    )
    .unwrap();
    assert_eq!((report.stop, report.replays), (StopReason::Deadline, 0));
    for (stop, expected) in [
        (SandboxStop::Timeout, StopReason::ComparatorTimeout),
        (SandboxStop::Budget, StopReason::ComparatorBudget),
    ] {
        let mut sandbox = CheckedSandbox::authorize(
            &original,
            &ReplayTarget::current(),
            "local-defect-v1",
            move |_: &ReplayCase, _: &Observation| Err(stop),
        )
        .unwrap();
        let report = reduce(&mut sandbox, &original, &options()).unwrap();
        assert_eq!((report.stop, report.replays), (expected, 1));
        assert!(!report.locally_minimal);
    }
}

#[test]
fn deadline_after_cooperative_call_discards_unconfirmed_observation() {
    let original = case(
        "fluxr 1\npub run 1 x int int ret x\n",
        vec![Value::I64(9)],
        FailureCategory::Value,
    );
    let comparator = |case: &ReplayCase, reference: &Observation| {
        std::thread::sleep(Duration::from_millis(5));
        value_defect(case, reference)
    };
    let mut sandbox = CheckedSandbox::authorize(
        &original,
        &ReplayTarget::current(),
        "local-defect-v1",
        comparator,
    )
    .unwrap();
    let report = reduce(
        &mut sandbox,
        &original,
        &ReductionOptions {
            max_duration: Duration::from_millis(1),
            ..options()
        },
    )
    .unwrap();
    assert_eq!(report.stop, StopReason::Deadline);
    assert!(report.replays <= 1);
    assert_eq!(report.minimized.arguments, original.arguments);
    assert!(report.mismatch.is_none());
}

#[test]
fn absence_or_wrong_category_of_divergence_does_not_shrink() {
    let original = case(
        "fluxr 1\npub run 1 x int int ret x\n",
        vec![Value::I64(9)],
        FailureCategory::CallbackCount,
    );
    let mut sandbox = CheckedSandbox::authorize(
        &original,
        &ReplayTarget::current(),
        "local-defect-v1",
        value_defect,
    )
    .unwrap();
    let report = reduce(&mut sandbox, &original, &options()).unwrap();
    assert_eq!(report.stop, StopReason::NoMismatch);
    assert_eq!(report.replays, 2);
    let mut sandbox = CheckedSandbox::authorize(
        &original,
        &ReplayTarget::current(),
        "local-defect-v1",
        |_: &ReplayCase, reference: &Observation| Ok(reference.clone()),
    )
    .unwrap();
    assert_eq!(
        reduce(&mut sandbox, &original, &options()).unwrap().stop,
        StopReason::NoMismatch
    );
}

#[test]
fn aggregate_work_and_decoded_shape_caps_precede_comparison() {
    let mut original = case(
        "fluxr 1\npub run 1 x int int ret x\n",
        vec![Value::I64(9)],
        FailureCategory::Value,
    );
    let calls = AtomicUsize::new(0);
    let comparator = |case: &ReplayCase, reference: &Observation| {
        calls.fetch_add(1, Ordering::SeqCst);
        value_defect(case, reference)
    };
    let mut sandbox = CheckedSandbox::authorize(
        &original,
        &ReplayTarget::current(),
        "local-defect-v1",
        comparator,
    )
    .unwrap();
    assert!(
        reduce(
            &mut sandbox,
            &original,
            &ReductionOptions {
                max_replays: 4097,
                ..options()
            }
        )
        .is_err()
    );
    assert!(
        reduce(
            &mut sandbox,
            &original,
            &ReductionOptions {
                max_duration: Duration::from_secs(61),
                ..options()
            }
        )
        .is_err()
    );
    original.events = vec![
        ReplayEvent {
            arguments: vec![Value::I64(1)],
            inputs: vec![]
        };
        256
    ];
    assert!(reduce(&mut sandbox, &original, &options()).is_err());
    original.events.push(original.events[0].clone());
    assert!(original.to_json().is_err());
    original.events.clear();
    original.arguments = vec![list(0..65_536)];
    assert!(original.to_json().is_err());
    original.arguments = vec![Value::I64(9)];
    for _ in 0..18 {
        original.arguments[0] = Value::List(Arc::new(vec![original.arguments[0].clone()]));
    }
    assert!(original.to_json().is_err());
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[test]
fn comparator_output_limits_and_compact_mismatch_are_bounded() {
    let mut original = case(
        "fluxr 1\npub run 1 xs list int list int ret xs\n",
        vec![list(0..2048)],
        FailureCategory::Value,
    );
    original.limits.cells = 8192;
    let comparator = |_: &ReplayCase, reference: &Observation| {
        let mut candidate = reference.clone();
        candidate.outcomes[0] = Outcome::Value {
            value: list(1..2049),
        };
        Ok(candidate)
    };
    let mut sandbox = CheckedSandbox::authorize(
        &original,
        &ReplayTarget::current(),
        "local-defect-v1",
        comparator,
    )
    .unwrap();
    let report = reduce(
        &mut sandbox,
        &original,
        &ReductionOptions {
            max_replays: 2,
            ..options()
        },
    )
    .unwrap();
    let mismatch = report.mismatch.unwrap();
    assert!(mismatch.reference.unwrap().excerpt.len() <= 192);
    assert!(mismatch.candidate.unwrap().excerpt.len() <= 192);
    let huge = |_: &ReplayCase, _: &Observation| {
        Ok(Observation {
            callbacks: 0,
            outcomes: vec![Outcome::Value {
                value: list(0..65_536),
            }],
        })
    };
    let mut sandbox =
        CheckedSandbox::authorize(&original, &ReplayTarget::current(), "local-defect-v1", huge)
            .unwrap();
    assert!(sandbox.replay(&original).is_err());
    let huge_error = |_: &ReplayCase, _: &Observation| {
        Ok(Observation {
            callbacks: 0,
            outcomes: vec![Outcome::Error {
                code: "checked".into(),
                message: "x".repeat(4097),
            }],
        })
    };
    let mut sandbox = CheckedSandbox::authorize(
        &original,
        &ReplayTarget::current(),
        "local-defect-v1",
        huge_error,
    )
    .unwrap();
    assert!(sandbox.replay(&original).is_err());
}

#[test]
fn trap_direction_cannot_flip_while_keeping_same_error_pair() {
    let original = case(
        "fluxr 1\npub run 1 x int int do 1 missing int 1 ret add add x 1 missing\n",
        vec![Value::I64(i64::MAX)],
        FailureCategory::FailureOrder,
    );
    let comparator = |_: &ReplayCase, reference: &Observation| {
        let mut candidate = reference.clone();
        if let Outcome::Error { code, message } = &mut candidate.outcomes[0] {
            if message.contains("overflowing") {
                *code = "FLX-INITIALIZATION".into();
                *message = "read of uninitialized local".into();
            } else if message == "read of uninitialized local" {
                *code = "FLX-ARITHMETIC".into();
                *message = "invalid or overflowing integer arithmetic".into();
            }
        }
        Ok(candidate)
    };
    let mut sandbox = CheckedSandbox::authorize(
        &original,
        &ReplayTarget::current(),
        "local-defect-v1",
        comparator,
    )
    .unwrap();
    let report = reduce(&mut sandbox, &original, &options()).unwrap();
    assert_eq!(report.minimized.arguments, [Value::I64(i64::MAX)]);
    assert_eq!(report.stop, StopReason::LocalMinimum);
}

#[test]
fn aggregate_reference_output_is_bounded_before_comparator() {
    let source = format!(
        "fluxr 1\npub run 0 list int ret list int 1024 {}\n",
        vec!["0"; 1024].join(" ")
    );
    let mut original = case(&source, vec![], FailureCategory::Value);
    original.limits.instructions = 10_000;
    original.limits.cells = 4096;
    original.events = vec![
        ReplayEvent {
            arguments: vec![],
            inputs: vec![]
        };
        65
    ];
    let calls = AtomicUsize::new(0);
    let comparator = |_: &ReplayCase, reference: &Observation| {
        calls.fetch_add(1, Ordering::SeqCst);
        Ok(reference.clone())
    };
    let mut sandbox = CheckedSandbox::authorize(
        &original,
        &ReplayTarget::current(),
        "local-defect-v1",
        comparator,
    )
    .unwrap();
    assert!(
        sandbox
            .replay(&original)
            .unwrap_err()
            .to_string()
            .contains("cell cap")
    );
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}
