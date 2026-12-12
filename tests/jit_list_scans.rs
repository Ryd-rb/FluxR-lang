//! Exact read-only cookbook loops: independent results, full boundary validation,
//! selected-path resource thresholds and diagnostic equality with portable replay.
use fluxr::structured::{
    AttemptTiming, ExecutionRoute, FallbackReason, Invocation, Limits, Module, SourceDocument,
    Value, Workspace,
};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

const SUM: &str = include_str!("../examples/cookbook/list_sum.compact");
const CONTAINS: &str = include_str!("../examples/cookbook/list_contains.compact");
const ACCELERATED: bool = cfg!(all(
    feature = "typed-jit",
    target_arch = "x86_64",
    any(
        target_os = "windows",
        all(target_os = "linux", target_env = "gnu")
    )
));

fn list(values: &[i64]) -> Value {
    Value::List(Arc::new(values.iter().copied().map(Value::I64).collect()))
}

fn arguments(values: &Value, needle: Option<i64>) -> Vec<Value> {
    let mut args = vec![values.clone()];
    if let Some(needle) = needle {
        args.push(Value::I64(needle));
    }
    args
}

fn compare(
    module: &Module,
    args: &[Value],
    limits: Limits,
    workspace: &mut Workspace,
) -> (Result<Value, fluxr::Error>, ExecutionRoute) {
    let expected = module.run_portable_with(
        Invocation {
            export: "run",
            inputs: &[],
            arguments: args,
            limits,
        },
        &mut Workspace::default(),
    );
    let prepared = module.prepare_call("run").unwrap();
    assert_eq!(
        prepared.code_bytes(),
        0,
        "precompiled scans emit no JIT body"
    );
    let actual = prepared.run_with_route(&[], args, limits, workspace);
    assert_eq!(actual.0, expected, "args={args:?}, limits={limits:?}");
    // Error equality retains legacy message-only comparison. Check the full
    // diagnostic separately, including the first source span and call frames.
    if let (Err(actual), Err(expected)) = (&actual.0, &expected) {
        assert_eq!(actual.diagnostic(), expected.diagnostic());
    }
    if actual.0.is_err() {
        assert_eq!(actual.1, ExecutionRoute::Portable);
    }
    actual
}

fn assert_success_route(route: ExecutionRoute) {
    assert_eq!(
        route,
        if ACCELERATED {
            ExecutionRoute::PrecompiledScan
        } else {
            ExecutionRoute::Portable
        }
    );
}

#[test]
fn exact_cookbook_readers_sum_reverse_order_and_membership_hit_positions() {
    for (compact, native, contains) in [
        (
            SUM,
            include_str!("../examples/cookbook/list_sum.fluxr"),
            false,
        ),
        (
            CONTAINS,
            include_str!("../examples/cookbook/list_contains.fluxr"),
            true,
        ),
    ] {
        let compact = Module::compile_compact(compact).unwrap();
        let current = SourceDocument::parse(native).unwrap().compile().unwrap();
        assert_eq!(compact.encode(), current.encode());
        let decoded = Module::decode(&current.encode()).unwrap();
        let cases = [
            vec![],
            vec![0],
            vec![7],
            vec![3, -9, 6],
            vec![7, 7, 7],
            vec![i64::MAX, -1, 1],
            vec![i64::MIN, 1, -1],
            vec![i64::MAX, 1, -1],
            vec![i64::MIN, -1, 1],
            vec![1; 16],
            vec![1; 128],
            (0..4096).collect(),
        ];
        for module in [&compact, &current, &decoded] {
            let mut workspace = Workspace::default();
            for values in &cases {
                for reverse in [false, true] {
                    let mut values = values.clone();
                    if reverse {
                        values.reverse();
                    }
                    let value = list(&values);
                    let Value::List(owner) = &value else {
                        unreachable!()
                    };
                    let before = owner.as_ptr();
                    for needle in if contains {
                        vec![
                            Some(0),
                            Some(7),
                            Some(-999),
                            Some(i64::MAX),
                            Some(i64::MIN),
                            Some(*values.first().unwrap_or(&0)),
                            Some(*values.last().unwrap_or(&0)),
                        ]
                    } else {
                        vec![None]
                    } {
                        let args = arguments(&value, needle);
                        let independent = if let Some(needle) = needle {
                            Some(Value::Bool(values.contains(&needle)))
                        } else {
                            values
                                .iter()
                                .rev()
                                .try_fold(0i64, |sum, next| sum.checked_add(*next))
                                .map(Value::I64)
                        };
                        let (result, route) =
                            compare(module, &args, Limits::default(), &mut workspace);
                        if let Some(expected) = independent {
                            assert_eq!(result, Ok(expected));
                            assert_success_route(route);
                        } else {
                            assert_eq!(
                                result.unwrap_err().to_string(),
                                "invalid or overflowing integer arithmetic"
                            );
                        }
                        assert_eq!(Arc::strong_count(owner), 2);
                        assert_eq!(owner.as_ptr(), before);
                        assert_eq!(
                            value,
                            list(&values),
                            "host and aliases must remain unchanged"
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn exact_selected_path_fuel_and_copy_cells_match_all_small_resource_limits() {
    let mut comparisons = 0;
    for (source, contains) in [(SUM, false), (CONTAINS, true)] {
        let module = Module::compile_compact(source).unwrap();
        let mut workspace = Workspace::default();
        for values in [vec![], vec![1], vec![1, 2], vec![1, 2, 1]] {
            let n = values.len();
            for needle in if contains {
                vec![Some(1), Some(2), Some(9)]
            } else {
                vec![None]
            } {
                let args = arguments(&list(&values), needle);
                let (instructions, cells) = if let Some(needle) = needle {
                    if let Some(k) = values.iter().rev().position(|v| *v == needle) {
                        (11 * k as u64 + 11, n + 6 + if k > 0 { n } else { 0 })
                    } else {
                        (11 * n as u64 + 6, 2 * n + 6)
                    }
                } else {
                    (11 * n as u64 + 8, 2 * n + 5)
                };
                for fuel in 0..=instructions + 1 {
                    for cells_limit in 0..=cells + 1 {
                        for frames in 0..=1 {
                            let limits = Limits {
                                instructions: fuel,
                                cells: cells_limit,
                                frames,
                            };
                            let (value, route) = compare(&module, &args, limits, &mut workspace);
                            let succeeds =
                                fuel >= instructions && cells_limit >= cells && frames > 0;
                            assert_eq!(
                                value.is_ok(),
                                succeeds,
                                "{limits:?}, {values:?}, {needle:?}"
                            );
                            if succeeds {
                                assert_success_route(route);
                            }
                            comparisons += 1;
                        }
                    }
                }
            }
        }
    }
    eprintln!("list_scan_resource_comparisons={comparisons}");
}

#[test]
fn malformed_elements_and_overflow_replay_first_diagnostic_before_any_early_hit() {
    for (source, contains) in [(SUM, false), (CONTAINS, true)] {
        let module = Module::compile_compact(source).unwrap();
        let mut workspace = Workspace::default();
        for bad_index in 0..4 {
            for bad in [
                Value::Unit,
                Value::Bool(true),
                Value::U64(7),
                Value::List(Arc::new(vec![])),
            ] {
                let mut values = vec![Value::I64(7); 4];
                values[bad_index] = bad;
                let args = arguments(&Value::List(Arc::new(values)), contains.then_some(7));
                for fuel in [0, 1, 10, 11, 12, 51, 100] {
                    for cells in 0..=16 {
                        for frames in 0..=1 {
                            let (value, route) = compare(
                                &module,
                                &args,
                                Limits {
                                    instructions: fuel,
                                    cells,
                                    frames,
                                },
                                &mut workspace,
                            );
                            assert!(value.is_err());
                            assert_eq!(route, ExecutionRoute::Portable);
                        }
                    }
                }
            }
        }
        for args in [
            vec![],
            vec![Value::Unit],
            vec![list(&[]), Value::Bool(true)],
            vec![list(&[]), Value::I64(0), Value::Unit],
        ] {
            let expected = module.run_portable_with(
                Invocation {
                    export: "run",
                    inputs: &[],
                    arguments: &args,
                    limits: Limits::default(),
                },
                &mut workspace,
            );
            let actual = module.prepare_call("run").unwrap().run_with_route(
                &[],
                &args,
                Limits::default(),
                &mut workspace,
            );
            assert_eq!(actual.0, expected);
            assert!(actual.0.is_err());
            assert_eq!(actual.1, ExecutionRoute::Portable);
        }
    }
    let module = Module::compile_compact(SUM).unwrap();
    let mut workspace = Workspace::default();
    for values in [
        [-1, i64::MAX, 1],
        [1, i64::MIN, -1],
        [i64::MAX, i64::MAX, -1],
    ] {
        let args = [list(&values)];
        for instructions in 0..=44 {
            for cells in 0..=13 {
                let (value, route) = compare(
                    &module,
                    &args,
                    Limits {
                        instructions,
                        cells,
                        frames: 1,
                    },
                    &mut workspace,
                );
                assert!(value.is_err());
                assert_eq!(route, ExecutionRoute::Portable);
            }
        }
    }
}

#[test]
fn entry_cancellation_rejects_before_validation_and_can_resume_on_same_workspace() {
    let cancel = AtomicBool::new(true);
    let module = Module::compile_compact(CONTAINS).unwrap();
    let prepared = module.prepare_call("run").unwrap();
    let mut workspace = Workspace::default();
    let args = arguments(&list(&[1, 2, 3]), Some(3));
    for arguments in [&[][..], &args] {
        let (result, attribution) = prepared.run_with_cancel_at_entry(
            &[],
            arguments,
            Limits {
                instructions: 0,
                cells: 0,
                frames: 0,
            },
            &cancel,
            &mut workspace,
        );
        let error = result.unwrap_err();
        assert_eq!(error.to_string(), "prepared call cancelled");
        assert_eq!(error.diagnostic().unwrap().code().as_str(), "FLX-CHECK");
        assert_eq!(attribution.route, None);
        assert_eq!(
            attribution.fallback,
            Some(FallbackReason::InvocationRejected)
        );
        assert_eq!(attribution.native_attempts, 0);
        assert_eq!(attribution.native_attempt_ns, None);
        assert_eq!(attribution.native_attempt_timing, AttemptTiming::Absent);
    }
    cancel.store(false, Ordering::Release);
    let actual =
        prepared.run_with_cancel_at_entry(&[], &args, Limits::default(), &cancel, &mut workspace);
    assert_eq!(actual.0, Ok(Value::Bool(true)));
    assert_success_route(actual.1.route.unwrap());
    let ordinary = prepared.run_with_attribution(&[], &args, Limits::default(), &mut workspace);
    assert_eq!(actual, ordinary);
    // The existing entry point keeps its original contract even when a host's
    // unrelated cancellation flag is true.
    cancel.store(true, Ordering::Release);
    assert_eq!(
        prepared.run_with(&[], &args, Limits::default(), &mut workspace),
        Ok(Value::Bool(true))
    );
}

#[test]
fn changed_loops_and_extra_effects_remain_portable() {
    for source in [
        SUM.replace("(+ total (last values))", "(- total (last values))"),
        SUM.replace("(= total 0)", "(= total 1)"),
        SUM.replace("(pop values)", "(pop values) (= total (+ total 1))"),
        CONTAINS.replace("(ret true)", "(ret false)"),
        CONTAINS.replace("(== (last values) needle)", "(< (last values) needle)"),
        CONTAINS.replace("(== (last values) needle)", "(== needle (last values))"),
        CONTAINS.replace("(! (empty values))", "(empty values)"),
        CONTAINS.replace("(ret false))", "(ret true))"),
    ] {
        let module = Module::compile_compact(&source).unwrap();
        let args = arguments(&list(&[1, 2, 3]), source.contains("needle").then_some(3));
        let (_, route) = compare(&module, &args, Limits::default(), &mut Workspace::default());
        assert_eq!(route, ExecutionRoute::Portable);
    }
}
