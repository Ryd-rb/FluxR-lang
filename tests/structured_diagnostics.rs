use fluxr::{
    Error,
    structured::{
        HostServices, Invocation, Limits, Module, SourceDocument, Value, Workspace,
        diagnostics::{ByteSpan, DiagnosticCode, MAX_JSON_BYTES},
    },
};
use sha2::{Digest, Sha256};

fn run(module: &Module, limits: Limits) -> Result<Value, Error> {
    module.run(Invocation {
        export: "main",
        inputs: &[],
        arguments: &[],
        limits,
    })
}
fn failure(text: &str) -> Error {
    run(
        &SourceDocument::parse_named("scene.fluxr", text)
            .unwrap()
            .compile()
            .unwrap(),
        Limits::default(),
    )
    .unwrap_err()
}
fn assert_span(error: &Error, source: &str, expected: &str) {
    let diagnostic = error.diagnostic().expect("typed diagnostic");
    let location = diagnostic.primary().expect("original source location");
    assert_eq!(&source[location.span.start..location.span.end], expected);
    assert_eq!(
        location.source.revision,
        format!("{:x}", Sha256::digest(source.as_bytes()))
    );
}

#[test]
fn syntax_counts_multibyte_and_eof_have_original_byte_spans() {
    let text = "fluxr 1\npub main 0 int ret add 1";
    let error = SourceDocument::parse(text).unwrap_err();
    assert_eq!(error.diagnostic().unwrap().code(), DiagnosticCode::Syntax);
    assert_eq!(
        error.diagnostic().unwrap().primary().unwrap().span,
        ByteSpan {
            start: text.len(),
            end: text.len()
        }
    );
    let text = "fluxr 1\npub main 00 int ret 1";
    assert_span(&SourceDocument::parse(text).unwrap_err(), text, "00");
    let text = "fluxr 1\npub main 0 int ret 雪";
    assert_span(&SourceDocument::parse(text).unwrap_err(), text, "雪");
    let span = ByteSpan::new(text, text.find('雪').unwrap(), text.len()).unwrap();
    assert_eq!(span.line_column(text), Some((2, 20)));
    assert!(ByteSpan::new(text, text.len() - 1, text.len()).is_none());
}

#[test]
fn checker_unknown_names_and_type_mismatch_are_typed() {
    let text = "fluxr 1\npub main 0 int ret add missing 1";
    let error = SourceDocument::parse(text).unwrap().compile().unwrap_err();
    assert_eq!(
        error.diagnostic().unwrap().code(),
        DiagnosticCode::UnknownSymbol
    );
    assert_span(&error, text, "missing");
    let text = "fluxr 1\npub main 0 int ret add 1 true";
    let error = SourceDocument::parse(text).unwrap().compile().unwrap_err();
    assert_eq!(
        error.diagnostic().unwrap().code(),
        DiagnosticCode::TypeMismatch
    );
    assert_span(&error, text, "add 1 true");
}

#[test]
fn declaration_checks_keep_the_original_declaration_scope() {
    for (text, span, code) in [
        (
            "fluxr 1\npub main 0 record Missing ret unit",
            "pub main 0 record Missing ret unit",
            DiagnosticCode::UnknownSymbol,
        ),
        (
            "fluxr 1\nrec Item 1 value record Missing\npub main 0 unit ret unit",
            "rec Item 1 value record Missing",
            DiagnosticCode::UnknownSymbol,
        ),
        (
            "fluxr 1\ninputs 1 value record Missing\npub main 0 unit ret unit",
            "inputs 1 value record Missing",
            DiagnosticCode::UnknownSymbol,
        ),
        (
            "fluxr 1\nenum Kind 1 A record Missing\npub main 0 unit ret unit",
            "enum Kind 1 A record Missing",
            DiagnosticCode::UnknownSymbol,
        ),
        (
            "fluxr 1\nrec Item 0\nrec Item 0\npub main 0 unit ret unit",
            "rec Item 0",
            DiagnosticCode::Check,
        ),
    ] {
        let error = SourceDocument::parse(text).unwrap().compile().unwrap_err();
        assert_eq!(error.diagnostic().unwrap().code(), code);
        assert_span(&error, text, span);
    }
    let text = "fluxr 1\npub main 0 unit ret unit";
    assert!(SourceDocument::parse_named(&"x".repeat(257), text).is_err());
}

#[test]
fn source_map_sugar_entries_are_finalized_valid_original_spans() {
    let empty = SourceDocument::parse_named("empty.fluxr", "fluxr 1\n").unwrap();
    assert_eq!(empty.source_map().identities()[0].document, "empty.fluxr");
    let text = "fluxr 1\nfn sum 2 a int b int int ret add a b\npub main 0 list uint do 1 x int 4 set x @build sum 1 2 0 1 2 next x bump x 1 ret @text r#\"雪\"#";
    let document = SourceDocument::parse(text).unwrap();
    let functions = document.source_map().functions();
    assert_eq!(functions.len(), document.source.functions.len());
    for function in functions {
        assert!(ByteSpan::new(text, function.span().start, function.span().end).is_some());
        for node in function.nodes() {
            assert!(ByteSpan::new(text, node.start, node.end).is_some());
            assert!(node.start < node.end);
        }
    }
    assert!(document.compile().is_ok());
}

struct ReplacingHost {
    installed: std::sync::Mutex<std::sync::Arc<Module>>,
}
impl HostServices for ReplacingHost {
    fn call(&self, _: &str, _: &[Value]) -> Result<Value, Error> {
        *self.installed.lock().unwrap() = std::sync::Arc::new(
            SourceDocument::parse_named("scene.fluxr", "fluxr 1\npub main 0 int ret 42")?
                .compile()?,
        );
        Ok(Value::I64(1))
    }
}
#[test]
fn replacement_during_a_host_call_keeps_the_executing_code_map() {
    let old_text = "fluxr 1\npub main 0 int ret div host replace int 0 0";
    let old = std::sync::Arc::new(
        SourceDocument::parse_named("scene.fluxr", old_text)
            .unwrap()
            .compile()
            .unwrap(),
    );
    let host = ReplacingHost {
        installed: std::sync::Mutex::new(old.clone()),
    };
    let executing = host.installed.lock().unwrap().clone();
    let error = executing
        .run_with_host(
            Invocation {
                export: "main",
                inputs: &[],
                arguments: &[],
                limits: Limits::default(),
            },
            &mut Workspace::default(),
            &host,
        )
        .unwrap_err();
    assert_span(&error, old_text, "div host replace int 0 0");
    assert_eq!(
        run(&host.installed.lock().unwrap(), Limits::default()).unwrap(),
        Value::I64(42)
    );
}

#[test]
fn fused_arithmetic_operand_traps_and_fuel_use_distinct_spans() {
    let text = "fluxr 1\npub main 0 int do 1 x int 1 ret add x 1";
    let module = SourceDocument::parse(text).unwrap().compile().unwrap();
    let error = run(&module, Limits::default()).unwrap_err();
    assert_eq!(
        error.diagnostic().unwrap().code(),
        DiagnosticCode::Initialization
    );
    assert_span(&error, text, "x");
    let error = run(
        &module,
        Limits {
            instructions: 2,
            ..Limits::default()
        },
    )
    .unwrap_err();
    assert_eq!(
        error.diagnostic().unwrap().code(),
        DiagnosticCode::ResourceExhaustion
    );
    assert_span(&error, text, "add x 1");
    let text = "fluxr 1\npub main 0 int ret add 9223372036854775807 1";
    let module = SourceDocument::parse(text).unwrap().compile().unwrap();
    let error = run(
        &module,
        Limits {
            instructions: 3,
            ..Limits::default()
        },
    )
    .unwrap_err();
    assert_eq!(
        error.diagnostic().unwrap().code(),
        DiagnosticCode::Arithmetic
    );
    assert_span(&error, text, "add 9223372036854775807 1");
    assert_eq!(
        run(
            &module,
            Limits {
                instructions: 2,
                ..Limits::default()
            }
        )
        .unwrap_err()
        .diagnostic()
        .unwrap()
        .code(),
        DiagnosticCode::ResourceExhaustion
    );
}

#[test]
fn original_mixed_document_offsets_survive_utf8_raw_text_and_native_bytes() {
    let native = "// 雪\n";
    let text = format!(
        "fluxr 1\nrust {}\n{}\nfn text 0 list uint ret utf8 \"\\u96ea\"\nfn raw 0 list uint ret @text r#\"雪\"#\npub main 0 uint ret at call text 0 99u",
        native.len(),
        native
    );
    let error = failure(&text);
    assert_eq!(error.diagnostic().unwrap().code(), DiagnosticCode::Bounds);
    assert_span(&error, &text, "at call text 0 99u");
    let text = "fluxr 1\npub main 0 list uint ret utf8 \"\\uZZZZ\"";
    assert_span(
        &SourceDocument::parse(text).unwrap_err(),
        text,
        "\"\\uZZZZ\"",
    );
}

#[test]
fn sugar_and_expanded_literals_keep_authored_locations() {
    let text = "fluxr 1\npub main 0 int do 1 x int 2 next x ret x";
    let error = failure(text);
    assert_span(&error, text, "next x");
    let text = "fluxr 1\npub main 0 list uint ret utf8 \"雪\"";
    let module = SourceDocument::parse(text).unwrap().compile().unwrap();
    let error = run(
        &module,
        Limits {
            instructions: 0,
            ..Limits::default()
        },
    )
    .unwrap_err();
    assert_span(&error, text, "utf8 \"雪\"");
    let text = "fluxr 1\nfn sum 2 a int b int int ret add a b\npub main 0 int ret @build sum 1 2 9223372036854775807 1 0";
    let error = failure(text);
    assert_span(&error, text, "add a b");
    assert_eq!(
        error.diagnostic().unwrap().frames()[1]
            .location
            .as_ref()
            .map(|l| &text[l.span.start..l.span.end]),
        Some("@build sum 1 2 9223372036854775807 1 0")
    );
}

#[test]
fn expanded_literal_traps_keep_exact_locations_through_the_return() {
    let bytes = "0123456789雪abcdefghijklmnop";
    for literal in [format!("utf8 \"{bytes}\""), format!("@text r#\"{bytes}\"#")] {
        let statement = format!("ret {literal}");
        let text = format!("fluxr 1\npub main 0 list uint {statement}");
        let module = SourceDocument::parse(&text).unwrap().compile().unwrap();
        let decoded = Module::decode(&module.encode()).unwrap();
        for pc in 0..=bytes.len() + 2 {
            let limits = Limits {
                instructions: pc as u64,
                ..Limits::default()
            };
            let actual = run(&module, limits);
            assert_eq!(actual, run(&decoded, limits), "{literal}, fuel={pc}");
            if pc <= bytes.len() + 1 {
                let expected = if pc <= bytes.len() {
                    &literal
                } else {
                    &statement
                };
                let error = actual.unwrap_err();
                assert_span(&error, &text, expected);
                let diagnostic = error.diagnostic().unwrap();
                assert_eq!(
                    diagnostic.frames()[0].location.as_ref(),
                    diagnostic.primary()
                );
            } else {
                assert!(actual.is_ok());
            }
        }
    }
}

#[test]
fn packed_bytes_preserve_list_values_fuel_cells_and_explicit_locations() {
    for size in [0, 1, 3, 4, 5, 15, 16, 17, 127] {
        let bytes = "a".repeat(size);
        let literal = format!("fluxr 1\npub main 0 list uint ret utf8 \"{bytes}\"");
        let explicit = format!(
            "fluxr 1\npub main 0 list uint ret list uint {size}{}",
            " 97u".repeat(size)
        );
        let mapped = SourceDocument::parse(&literal).unwrap().compile().unwrap();
        let separate = SourceDocument::parse(&explicit).unwrap().compile().unwrap();
        let decoded = Module::decode(&separate.encode()).unwrap();
        assert_eq!(separate.encode(), mapped.encode());
        let ceiling = separate.native_ceiling("main", 0).unwrap();
        assert_eq!(ceiling.instructions, size as u64 + 2);
        assert_eq!(ceiling.cells, 2 * size + 3);
        assert_eq!(ceiling.frames, 1);
        for module in [&mapped, &decoded] {
            let other = module.native_ceiling("main", 0).unwrap();
            assert_eq!(other.instructions, ceiling.instructions);
            assert_eq!(other.cells, ceiling.cells);
            assert_eq!(other.frames, ceiling.frames);
        }
        let expected = Value::List(std::sync::Arc::new(vec![Value::U64(97); size]));
        assert_eq!(run(&mapped, ceiling).unwrap(), expected);
        for instructions in 0..=ceiling.instructions {
            for cells in [0, 1, size + 1, size + 2, ceiling.cells - 1, ceiling.cells] {
                let limits = Limits {
                    instructions,
                    cells,
                    frames: 1,
                };
                let reference = run(&separate, limits);
                if instructions < size as u64 && cells == ceiling.cells {
                    let location = reference
                        .as_ref()
                        .unwrap_err()
                        .diagnostic()
                        .unwrap()
                        .primary()
                        .unwrap();
                    let first = explicit.find("97u").unwrap();
                    assert_eq!(location.span.start, first + 4 * instructions as usize);
                    assert_eq!(location.span.end, location.span.start + 3);
                }
                assert_eq!(run(&mapped, limits), reference, "mapped {size}, {limits:?}");
                assert_eq!(
                    run(&decoded, limits),
                    reference,
                    "decoded {size}, {limits:?}"
                );
            }
        }
    }
}

#[test]
fn mutating_literal_lists_keeps_copy_charges_and_does_not_change_subsequent_runs() {
    for (locals, alias) in [
        ("1 xs list uint", ""),
        ("2 xs list uint ys list uint", "set ys xs"),
    ] {
        let program = |list: &str| {
            let count = if alias.is_empty() { 3 } else { 4 };
            let text = format!(
                "fluxr 1\npub main 0 list uint do {locals} {count} set xs {list} {alias} push xs 256u ret xs"
            );
            SourceDocument::parse(&text).unwrap().compile().unwrap()
        };
        let packed = program("utf8 \"0123456789abcdef\"");
        let reference = program(
            "list uint 16 48u 49u 50u 51u 52u 53u 54u 55u 56u 57u 97u 98u 99u 100u 101u 102u",
        );
        assert_eq!(packed.encode(), reference.encode());
        for cells in (0..=60).rev() {
            let limits = Limits {
                cells,
                ..Limits::default()
            };
            assert_eq!(
                run(&packed, limits),
                run(&reference, limits),
                "{alias} cells={cells}"
            );
        }
        let value = run(&packed, Limits::default()).unwrap();
        assert_eq!(value, run(&reference, Limits::default()).unwrap());
        assert_eq!(value, run(&packed, Limits::default()).unwrap());
    }
}

#[test]
#[ignore = "matched release byte-list measurement without a latency threshold"]
fn measure_literal_lists() {
    use std::{hint::black_box, time::Instant};

    let size = 4096;
    let literal = format!(
        "fluxr 1\npub main 0 list uint ret utf8 \"{}\"",
        "x".repeat(size)
    );
    let explicit = format!(
        "fluxr 1\npub main 0 list uint ret list uint {size}{}",
        " 120u".repeat(size)
    );
    let packed = SourceDocument::parse(&literal).unwrap();
    let separate = SourceDocument::parse(&explicit).unwrap();
    assert_eq!(
        packed.compile().unwrap().encode(),
        separate.compile().unwrap().encode()
    );
    for round in 0..=7 {
        let mut cases = [("separate", &separate), ("literal", &packed)];
        if round % 2 == 1 {
            cases.reverse();
        }
        for (case, document) in cases {
            let start = Instant::now();
            let module = black_box(document).compile().unwrap();
            let compile = start.elapsed();
            let start = Instant::now();
            for _ in 0..256 {
                black_box(run(black_box(&module), Limits::default()).unwrap());
            }
            println!(
                "case={case} round={round} compile_us={} run256_us={}",
                compile.as_micros(),
                start.elapsed().as_micros()
            );
        }
    }
}

#[test]
fn linked_helpers_and_nested_frames_retain_origin_documents() {
    let first = "fluxr 1\npub main 0 int ret call middle 0\nfn middle 0 int ret call helper 0";
    let second = "fluxr 1\nfn helper 0 int ret div 1 0";
    let modules = SourceDocument::compile_entry_modules([first, second]).unwrap();
    let error = run(&modules["main"], Limits::default()).unwrap_err();
    assert_span(&error, second, "div 1 0");
    let frames = error.diagnostic().unwrap().frames();
    assert_eq!(
        frames
            .iter()
            .map(|f| f.function.as_str())
            .collect::<Vec<_>>(),
        ["helper", "middle", "main"]
    );
    assert_eq!(
        frames[0].location.as_ref().unwrap().source.revision,
        format!("{:x}", Sha256::digest(second.as_bytes()))
    );
    assert_eq!(
        frames[1].location.as_ref().unwrap().source.revision,
        format!("{:x}", Sha256::digest(first.as_bytes()))
    );
    let unknown = "fluxr 1\npub main 0 int ret call missing 0";
    let error = SourceDocument::compile_entry_modules([unknown]).unwrap_err();
    assert_eq!(
        error.diagnostic().unwrap().code(),
        DiagnosticCode::UnknownSymbol
    );
    assert_span(&error, unknown, "call missing 0");
}

#[test]
fn mapped_unmapped_artifacts_results_and_resource_thresholds_match() {
    for text in [
        "fluxr 1\npub main 0 int ret add 9223372036854775807 1",
        "fluxr 1\npub main 0 int do 1 x int 2 bump x 1 ret x",
        "fluxr 1\npub main 0 int ret last list int 0",
        "fluxr 1\npub main 0 int ret at list int 1 8 0u",
        "fluxr 1\npub main 0 uint ret minidx list float 2 1f 2f",
    ] {
        let document = SourceDocument::parse(text).unwrap();
        let mapped = document.compile().unwrap();
        let unmapped = Module::compile(document.source).unwrap();
        assert_eq!(mapped.encode(), unmapped.encode());
        for instructions in 0..=16 {
            for cells in 0..=12 {
                for frames in 0..=2 {
                    let limits = Limits {
                        instructions,
                        cells,
                        frames,
                    };
                    assert_eq!(
                        run(&mapped, limits),
                        run(&unmapped, limits),
                        "{text}, fuel={instructions}, cells={cells}, frames={frames}"
                    );
                }
            }
        }
        let decoded = Module::decode(&mapped.encode()).unwrap();
        if let Err(error) = run(&decoded, Limits::default()) {
            assert!(error.diagnostic().unwrap().primary().is_none());
        }
    }
}

struct FailingHost;
impl HostServices for FailingHost {
    fn call(&self, _: &str, _: &[Value]) -> Result<Value, Error> {
        Err(Error::host("secret credential 123"))
    }
}
#[test]
fn host_details_are_redacted_but_legacy_display_is_preserved() {
    let text = "fluxr 1\npub main 0 unit ret host service unit 0";
    let module = SourceDocument::parse(text).unwrap().compile().unwrap();
    let error = module
        .run_with_host(
            Invocation {
                export: "main",
                inputs: &[],
                arguments: &[],
                limits: Limits::default(),
            },
            &mut Workspace::default(),
            &FailingHost,
        )
        .unwrap_err();
    assert_eq!(error.to_string(), "secret credential 123");
    assert_eq!(
        error.diagnostic().unwrap().code(),
        DiagnosticCode::HostFailure
    );
    assert_span(&error, text, "host service unit 0");
    let json = error
        .diagnostic()
        .unwrap()
        .to_json_limited(MAX_JSON_BYTES)
        .unwrap();
    assert!(!json.contains("credential"));
    assert!(
        !error
            .diagnostic()
            .unwrap()
            .render_human()
            .contains("credential")
    );
}

#[test]
fn revision_is_retained_and_mutated_source_loses_stale_provenance() {
    let old_text = "fluxr 1\npub main 0 int ret div 1 0";
    let mut document = SourceDocument::parse_named("scene.fluxr", old_text).unwrap();
    let old_module = document.compile().unwrap();
    let old_call = old_module.prepare_call("main").unwrap();
    document.source.functions[0].body =
        SourceDocument::parse("fluxr 1\npub main 0 int ret div 2 0")
            .unwrap()
            .source
            .functions
            .remove(0)
            .body;
    let replacement = document.compile().unwrap();
    assert!(
        run(&replacement, Limits::default())
            .unwrap_err()
            .diagnostic()
            .unwrap()
            .primary()
            .is_none()
    );
    let error = old_call.run(&[], &[], Limits::default()).unwrap_err();
    assert_span(&error, old_text, "div 1 0");
    assert_eq!(
        error
            .diagnostic()
            .unwrap()
            .primary()
            .unwrap()
            .source
            .document,
        "scene.fluxr"
    );
}

#[test]
fn unchecked_ast_mutation_is_bounded_before_source_map_hashing() {
    use fluxr::structured::{Expr, Stmt, Unary};
    let mut document = SourceDocument::parse("fluxr 1\npub main 0 bool ret true").unwrap();
    let mut expr = Expr::Bool { value: true };
    for _ in 0..256 {
        expr = Expr::Unary {
            kind: Unary::Not,
            value: Box::new(expr),
        };
    }
    document.source.functions[0].body = vec![Stmt::Return { value: expr }];
    let mapped_error = document.compile().unwrap_err();
    let plain_error = Module::compile(document.source).unwrap_err();
    assert_eq!(mapped_error, plain_error);
    assert_eq!(
        mapped_error.to_string(),
        "expression nesting limit exceeded"
    );
    assert!(mapped_error.diagnostic().unwrap().primary().is_none());
}

#[test]
fn frame_and_output_budgets_are_explicit_and_never_change_results() {
    let text = "fluxr 1\npub main 0 int ret call main 0";
    let error = failure(text);
    let diagnostic = error.diagnostic().unwrap();
    assert_eq!(diagnostic.frames().len(), 32);
    assert!(diagnostic.is_truncated());
    for budget in [80, 128, 512, 2048, MAX_JSON_BYTES] {
        let json = diagnostic.to_json_limited(budget).unwrap();
        assert!(json.len() <= budget);
        let value: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(value["truncated"], true);
        assert_eq!(value["code"], "FLX-RESOURCE");
    }
    assert!(diagnostic.to_json_limited(79).is_err());
    assert_eq!(failure(text), error);
}

#[test]
fn check_json_cli_errors_are_valid_json_on_stdout() {
    let path = std::env::temp_dir().join(format!("fluxr-diagnostics-{}.fluxr", std::process::id()));
    std::fs::write(&path, "fluxr 1\npub main 0 int ret missing").unwrap();
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_fluxr-cli"))
        .args(["check-json", path.to_str().unwrap()])
        .output()
        .unwrap();
    std::fs::remove_file(path).unwrap();
    assert!(!output.status.success());
    let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(json["ok"], false);
    assert_eq!(json["diagnostic"]["code"], "FLX-UNKNOWN-SYMBOL");
}

#[cfg(feature = "typed-jit")]
#[test]
fn prepared_native_decline_reports_portable_source() {
    let text = "fluxr 1\npub main 0 int ret add 9223372036854775807 1";
    let module = SourceDocument::parse(text).unwrap().compile().unwrap();
    let supported = cfg!(all(
        target_arch = "x86_64",
        any(
            target_os = "windows",
            all(target_os = "linux", target_env = "gnu")
        )
    ));
    assert_eq!(module.prepare_native("main"), supported);
    let prepared = module.prepare_call("main").unwrap();
    let (result, attribution) =
        prepared.run_with_attribution(&[], &[], Limits::default(), &mut Workspace::default());
    assert_eq!(
        attribution.route,
        Some(fluxr::structured::ExecutionRoute::Portable)
    );
    if supported {
        assert!(attribution.native_attempts > 0);
        assert_eq!(
            attribution.fallback,
            Some(fluxr::structured::FallbackReason::InvocationDeclinedUnclassified)
        );
    } else {
        assert_eq!(attribution.native_attempts, 0);
        assert_eq!(
            attribution.fallback,
            Some(fluxr::structured::FallbackReason::PlatformUnsupported)
        );
    }
    assert_span(&result.unwrap_err(), text, "add 9223372036854775807 1");
}

#[cfg(all(feature = "native-jit", target_os = "windows", target_arch = "x86_64"))]
#[test]
fn native_scalar_executed_trap_is_retained_and_decline_uses_portable_map() {
    let text = "fluxr 1\npub main 0 int ret add 9223372036854775807 1";
    let module = SourceDocument::parse(text).unwrap().compile().unwrap();
    assert!(module.prepare_native("main"));
    let native_error = run(&module, Limits::default()).unwrap_err();
    assert_eq!(
        native_error.to_string(),
        "invalid or overflowing integer arithmetic"
    );
    assert_eq!(
        native_error.diagnostic().unwrap().code(),
        DiagnosticCode::Arithmetic
    );
    assert!(native_error.diagnostic().unwrap().primary().is_none());
    // Admission declines before native execution when whole-body fuel is absent.
    let portable_error = run(
        &module,
        Limits {
            instructions: 2,
            ..Limits::default()
        },
    )
    .unwrap_err();
    assert_span(&portable_error, text, "add 9223372036854775807 1");
    assert_eq!(
        portable_error.diagnostic().unwrap().code(),
        DiagnosticCode::ResourceExhaustion
    );
}
