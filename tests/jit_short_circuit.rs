//! Independent Boolean expectations and portable first-error/budget oracle.
use fluxr::structured::{ExecutionRoute, Invocation, Limits, Module, Value, Workspace};

fn typed_platform() -> bool {
    cfg!(all(
        feature = "typed-jit",
        target_arch = "x86_64",
        any(
            target_os = "windows",
            all(target_os = "linux", target_env = "gnu")
        )
    ))
}

fn portable(
    module: &Module,
    export: &str,
    args: &[Value],
    limits: Limits,
) -> Result<Value, fluxr::Error> {
    module.run_portable_with(
        Invocation {
            export,
            inputs: &[],
            arguments: args,
            limits,
        },
        &mut Workspace::default(),
    )
}

fn compare(
    module: &Module,
    export: &str,
    args: &[Value],
    limits: Limits,
) -> (Result<Value, fluxr::Error>, ExecutionRoute) {
    let expected = portable(module, export, args, limits);
    let actual = module.prepare_call(export).unwrap().run_with_route(
        &[],
        args,
        limits,
        &mut Workspace::default(),
    );
    assert_eq!(actual.0, expected, "{export} {args:?} {limits:?}");
    if let (Err(actual), Err(expected)) = (&actual.0, &expected) {
        // Error equality retains only legacy text; check diagnostic location too.
        assert_eq!(actual.diagnostic(), expected.diagnostic());
    }
    actual
}

fn exact_success(module: &Module, export: &str, args: &[Value], expected: Value) {
    // Discover the VM's independent exact boundary; never inspect lowered IR.
    let instructions = (0..256)
        .find(|&instructions| {
            portable(
                module,
                export,
                args,
                Limits {
                    instructions,
                    ..Limits::default()
                },
            )
            .is_ok()
        })
        .unwrap();
    let cells = (0..128)
        .find(|&cells| {
            portable(
                module,
                export,
                args,
                Limits {
                    instructions,
                    cells,
                    ..Limits::default()
                },
            )
            .is_ok()
        })
        .unwrap();
    let exact = Limits {
        instructions,
        cells,
        ..Limits::default()
    };
    let (actual, route) = compare(module, export, args, exact);
    assert_eq!(actual.unwrap(), expected);
    assert_eq!(
        route,
        if typed_platform() {
            ExecutionRoute::TypedJit
        } else {
            ExecutionRoute::Portable
        }
    );
    for limits in [
        Limits {
            instructions: instructions - 1,
            ..exact
        },
        Limits {
            cells: cells - 1,
            ..exact
        },
        Limits { frames: 0, ..exact },
    ] {
        let (actual, route) = compare(module, export, args, limits);
        assert!(actual.is_err());
        assert_eq!(route, ExecutionRoute::Portable);
    }
}

#[test]
fn nested_boolean_joins_and_constants_charge_only_the_selected_path() {
    let module = Module::compile_compact(
        "v2
         (pub conjunction (a:bool b:bool c:bool) bool = (&& a b))
         (pub disjunction (a:bool b:bool c:bool) bool = (|| a b))
         (pub nested (a:bool b:bool c:bool) bool = (&& (|| a b) (|| c (&& b a))))
         (pub comparison (a:bool b:bool c:bool) bool = (== (&& a b) (|| b c)))
         (pub constants (a:bool b:bool c:bool) bool = (|| (&& false a) (&& true b)))",
    )
    .unwrap();
    for a in [false, true] {
        for b in [false, true] {
            for c in [false, true] {
                let args = [Value::Bool(a), Value::Bool(b), Value::Bool(c)];
                for (export, expected) in [
                    ("conjunction", a && b),
                    ("disjunction", a || b),
                    ("nested", (a || b) && (c || (b && a))),
                    ("comparison", (a && b) == (b || c)),
                    ("constants", b),
                ] {
                    exact_success(&module, export, &args, Value::Bool(expected));
                }
            }
        }
    }
}

#[test]
fn guarded_signed_and_unsigned_division_preserve_live_traps_and_locations() {
    let module = Module::compile_compact(
        "v2
         (pub signed (x:i64 y:i64) bool = (&& (! (== y 0)) (< 0 (/ x y))))
         (pub unsigned (x:u64 y:u64) bool = (|| (== y 0u) (< 0u (/ x y))))",
    )
    .unwrap();
    for x in [i64::MIN, -9, 0, 9, i64::MAX] {
        for y in [-1, 0, 1, 3] {
            let args = [Value::I64(x), Value::I64(y)];
            if y == 0 {
                exact_success(&module, "signed", &args, Value::Bool(false));
            } else if let Some(quotient) = x.checked_div(y) {
                exact_success(&module, "signed", &args, Value::Bool(0 < quotient));
            } else {
                let (actual, route) = compare(&module, "signed", &args, Limits::default());
                assert!(actual.is_err());
                assert_eq!(route, ExecutionRoute::Portable);
                let (_, attribution) = module.prepare_call("signed").unwrap().run_with_attribution(
                    &[],
                    &args,
                    Limits::default(),
                    &mut Workspace::default(),
                );
                if typed_platform() {
                    assert_eq!(attribution.native_attempts, 1);
                    assert_eq!(
                        attribution.fallback,
                        Some(fluxr::structured::FallbackReason::InvocationDeclinedUnclassified)
                    );
                }
            }
            for instructions in 0..=18 {
                for cells in 0..=10 {
                    let _ = compare(
                        &module,
                        "signed",
                        &args,
                        Limits {
                            instructions,
                            cells,
                            frames: 1,
                        },
                    );
                }
            }
        }
    }
    for x in [0, 9, u64::MAX] {
        for y in [0, 1, 3, u64::MAX] {
            exact_success(
                &module,
                "unsigned",
                &[Value::U64(x), Value::U64(y)],
                Value::Bool(y == 0 || 0 < x / y),
            );
        }
    }
}

#[test]
fn dead_trapping_or_expensive_callees_are_not_executed_or_charged() {
    let module = Module::compile_compact(
        "v2
         (fn trap () bool = (== (/ 1 0) 0))
         (fn costly () bool (i:i64) (= i 0) (while (< i 1000) ((= i (+ i 1)))) (ret true))
         (pub and_trap (a:bool) bool = (&& a (call trap)))
         (pub or_trap (a:bool) bool = (|| a (call trap)))
         (pub and_cost (a:bool) bool = (&& a (call costly)))
         (pub or_cost (a:bool) bool = (|| a (call costly)))",
    )
    .unwrap();
    for (export, a) in [
        ("and_trap", false),
        ("or_trap", true),
        ("and_cost", false),
        ("or_cost", true),
    ] {
        exact_success(&module, export, &[Value::Bool(a)], Value::Bool(a));
        // Conservative call-frame admission may replay an affordable dead arm.
        let (actual, _) = compare(
            &module,
            export,
            &[Value::Bool(a)],
            Limits {
                instructions: 8,
                frames: 1,
                ..Limits::default()
            },
        );
        assert_eq!(actual.unwrap(), Value::Bool(a));
    }
    for (export, a) in [
        ("and_trap", true),
        ("or_trap", false),
        ("and_cost", true),
        ("or_cost", false),
    ] {
        let (actual, route) = compare(
            &module,
            export,
            &[Value::Bool(a)],
            Limits {
                instructions: 24,
                ..Limits::default()
            },
        );
        assert!(actual.is_err());
        assert_eq!(route, ExecutionRoute::Portable);
    }
}

#[test]
fn joins_preserve_uninitialized_first_error_and_reject_mismatched_source_types() {
    assert!(Module::compile_compact("v2 (pub bad (a:bool) bool = (&& a 1))").is_err());
    let module =
        Module::compile_compact("v2 (pub first (a:bool) bool (x:i64) (ret (&& a (== x (/ 1 0)))))")
            .unwrap();
    exact_success(&module, "first", &[Value::Bool(false)], Value::Bool(false));
    for instructions in 0..=18 {
        for cells in 0..=8 {
            let (actual, route) = compare(
                &module,
                "first",
                &[Value::Bool(true)],
                Limits {
                    instructions,
                    cells,
                    frames: 1,
                },
            );
            assert!(actual.is_err());
            assert_eq!(route, ExecutionRoute::Portable);
        }
    }
    assert_eq!(
        portable(&module, "first", &[Value::Bool(true)], Limits::default())
            .unwrap_err()
            .to_string(),
        "read of uninitialized local"
    );
}

#[test]
fn generated_byte_count_is_typed_only_and_preparation_preserves_aot_rejection() {
    let module = Module::compile_compact(
        "v2 (pub boolean (a:bool b:bool) bool = (&& a b)) (pub floating (x:f32) f32 = x)",
    )
    .unwrap();
    let artifact = module.encode();
    assert!(module.emit_native_rust("boolean").is_err());
    let prepared = module.prepare_call("boolean").unwrap();
    assert_eq!(prepared.code_bytes() > 0, typed_platform());
    assert_eq!(module.prepare_call("floating").unwrap().code_bytes(), 0);
    assert_eq!(module.encode(), artifact);
    assert!(module.emit_native_rust("boolean").is_err());
}

#[test]
fn joined_loop_guards_keep_exact_budgets_and_skip_the_final_zero_divisor() {
    let module = Module::compile_compact(
        "v2 (pub guarded_loop (n:i64) i64 (i:i64)
           (= i 0) (while (&& (< i n) (< 0 (/ 9 (- n i)))) ((= i (+ i 1)))) (ret i))",
    )
    .unwrap();
    for n in 0..=4 {
        exact_success(&module, "guarded_loop", &[Value::I64(n)], Value::I64(n));
    }
}

#[test]
fn signed_and_unsigned_operands_carried_across_boolean_joins_keep_their_tags() {
    let module = Module::compile_compact(
        "v2
         (fn signed_value (a:bool) i64 () (if a ((ret 1)) ((ret 2))))
         (fn unsigned_value (a:bool) u64 () (if a ((ret 1u)) ((ret 2u))))
         (pub signed (x:i64 a:bool b:bool) i64 = (+ x (call signed_value (&& a b))))
         (pub unsigned (x:u64 a:bool b:bool) u64 = (+ x (call unsigned_value (|| a b))))",
    )
    .unwrap();
    for a in [false, true] {
        for b in [false, true] {
            exact_success(
                &module,
                "signed",
                &[Value::I64(-7), Value::Bool(a), Value::Bool(b)],
                Value::I64(-7 + if a && b { 1 } else { 2 }),
            );
            exact_success(
                &module,
                "unsigned",
                &[Value::U64(u64::MAX - 2), Value::Bool(a), Value::Bool(b)],
                Value::U64(u64::MAX - 2 + if a || b { 1 } else { 2 }),
            );
        }
    }
}

#[test]
fn record_locals_preserve_identity_but_record_arguments_cannot_cross_joins() {
    use std::sync::Arc;
    let module = Module::compile_compact(
        "v2 (rec R x:i64 y:i64)
         (fn take (s:R a:bool) R = s)
         (pub carry (s:R a:bool b:bool) R = (call take s (&& a b)))
         (pub edit (s:R a:bool b:bool) R ()
           (if (&& a b) ((= s.x (+ s.x 1))) ()) (ret s))",
    )
    .unwrap();
    let original: Arc<[Value]> = [Value::I64(17), Value::I64(29)].into();
    for a in [false, true] {
        for b in [false, true] {
            let args = [
                Value::Record(original.clone()),
                Value::Bool(a),
                Value::Bool(b),
            ];
            for export in ["carry", "edit"] {
                let (actual, route) = compare(&module, export, &args, Limits::default());
                let Value::Record(fields) = actual.unwrap() else {
                    panic!("record required")
                };
                let changes = export == "edit" && a && b;
                assert_eq!(Arc::ptr_eq(&fields, &original), !changes);
                assert_eq!(fields[0], Value::I64(if changes { 18 } else { 17 }));
                assert_eq!(
                    route,
                    if export == "edit" && typed_platform() {
                        ExecutionRoute::TypedJit
                    } else {
                        ExecutionRoute::Portable
                    }
                );
            }
        }
    }
    assert_eq!(&*original, &[Value::I64(17), Value::I64(29)]);
}

#[test]
fn selected_and_unselected_host_effects_keep_portable_order_and_counts() {
    use fluxr::structured::{FallbackReason, HostServices, SourceDocument};
    use std::sync::atomic::{AtomicUsize, Ordering};
    struct Host(AtomicUsize);
    impl HostServices for Host {
        fn call(&self, name: &str, args: &[Value]) -> Result<Value, fluxr::Error> {
            assert_eq!(name, "ping");
            assert!(args.is_empty());
            self.0.fetch_add(1, Ordering::Relaxed);
            Ok(Value::Bool(true))
        }
    }
    let module = SourceDocument::parse(
        "fluxr 1\npub conjunction 1 a bool bool ret and a host ping bool 0\npub disjunction 1 a bool bool ret or a host ping bool 0",
    ).unwrap().compile().unwrap();
    for export in ["conjunction", "disjunction"] {
        let prepared = module.prepare_call(export).unwrap();
        assert_eq!(prepared.code_bytes(), 0);
        for a in [false, true] {
            for instructions in 0..=16 {
                let limits = Limits {
                    instructions,
                    ..Limits::default()
                };
                let args = [Value::Bool(a)];
                let expected_host = Host(AtomicUsize::new(0));
                let actual_host = Host(AtomicUsize::new(0));
                let expected = module.run_with_host(
                    Invocation {
                        export,
                        inputs: &[],
                        arguments: &args,
                        limits,
                    },
                    &mut Workspace::default(),
                    &expected_host,
                );
                let (actual, attribution) = prepared.run_with_host_attribution(
                    &[],
                    &args,
                    limits,
                    &mut Workspace::default(),
                    &actual_host,
                );
                assert_eq!(actual, expected);
                if let (Err(actual), Err(expected)) = (&actual, &expected) {
                    assert_eq!(actual.diagnostic(), expected.diagnostic());
                }
                assert_eq!(attribution.route, Some(ExecutionRoute::Portable));
                assert_eq!(attribution.native_attempts, 0);
                assert_eq!(
                    attribution.fallback,
                    Some(FallbackReason::HostEffectsForcedPortable)
                );
                assert_eq!(
                    actual_host.0.load(Ordering::Relaxed),
                    expected_host.0.load(Ordering::Relaxed)
                );
                if actual.is_ok() {
                    assert_eq!(
                        actual_host.0.load(Ordering::Relaxed),
                        usize::from(if export == "conjunction" { a } else { !a })
                    );
                }
            }
        }
    }
}

#[test]
fn live_trap_replay_retains_the_original_named_source_span() {
    use fluxr::structured::SourceDocument;
    let text = "fluxr 1\npub run 2 choose bool divisor int bool ret and choose eq div 1 divisor 0";
    let module = SourceDocument::parse_named("short-circuit.fluxr", text)
        .unwrap()
        .compile()
        .unwrap();
    exact_success(
        &module,
        "run",
        &[Value::Bool(false), Value::I64(0)],
        Value::Bool(false),
    );
    let args = [Value::Bool(true), Value::I64(0)];
    let (actual, route) = compare(&module, "run", &args, Limits::default());
    assert_eq!(route, ExecutionRoute::Portable);
    let error = actual.unwrap_err();
    let location = error.diagnostic().unwrap().primary().unwrap();
    assert_eq!(location.source.document, "short-circuit.fluxr");
    assert_eq!(
        &text[location.span.start..location.span.end],
        "div 1 divisor"
    );
    for instructions in 0..=16 {
        let _ = compare(
            &module,
            "run",
            &args,
            Limits {
                instructions,
                ..Limits::default()
            },
        );
    }
}
