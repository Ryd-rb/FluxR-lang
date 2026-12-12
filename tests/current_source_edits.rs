use fluxr::{
    collaboration::{DeclarationKey, Mode, Snapshot, Target, VersionedProgram},
    structured::{
        Invocation, Limits, Module, SourceDocument, Stmt, Value,
        authoring::{
            AuthoringDraft, BodyTarget, Cancellation, QueryLimits,
            current::{
                ContextSelection, CurrentDraft, CurrentProposal, CurrentSource, EditFailure,
                FailureKind, MAX_REPORT_BYTES, SourcePins,
            },
        },
        diagnostics::DiagnosticCode,
    },
};

const BASE: &str =
    "fluxr 1\npub main 0 int ret call leaf 0\nfn leaf 0 int ret 1\npub other 0 int ret 8\n";
fn key(name: &str) -> DeclarationKey {
    DeclarationKey {
        receiver: None,
        name: name.into(),
    }
}
fn setup(text: &str) -> (VersionedProgram, SourcePins) {
    let doc = SourceDocument::parse_named("game.fluxr", text).unwrap();
    doc.compile().unwrap();
    let pins = SourcePins::from_document(&doc, 7, [19; 32]).unwrap();
    let targets = doc
        .source
        .functions
        .iter()
        .map(|f| Target {
            id: f.name.clone(),
            receiver: f.receiver.clone(),
            function: f.name.clone(),
            mode: Mode::Exclusive,
        })
        .collect();
    (
        VersionedProgram::new(Snapshot::new(doc.source, targets).unwrap()),
        pins,
    )
}
fn source(program: &VersionedProgram, text: &str, pins: &SourcePins) -> CurrentSource {
    CurrentSource::open(program.capture(), text, pins, &Cancellation::default()).unwrap()
}
fn fill(draft: &CurrentDraft, name: &str, tail: &str) -> CurrentDraft {
    let cancel = Cancellation::default();
    let context = draft
        .context(
            draft.binding(),
            &key(name),
            &[],
            QueryLimits::default(),
            &cancel,
        )
        .unwrap();
    draft.replace_body(&context, tail, &cancel).unwrap()
}
fn proposal(base: &CurrentSource, name: &str, tail: &str, author: &str) -> CurrentProposal {
    let cancel = Cancellation::default();
    let draft = base.begin(&[key(name)], &cancel).unwrap();
    fill(&draft, name, tail).finish(author, &cancel).unwrap()
}
fn failure<T>(result: Result<T, EditFailure>) -> EditFailure {
    result.err().expect("must fail")
}
fn run(module: &Module, export: &str) -> Value {
    module
        .run(Invocation {
            export,
            inputs: &[],
            arguments: &[],
            limits: Limits::default(),
        })
        .unwrap()
}

#[test]
fn equivalent_legacy_current_edits_preserve_exact_released_artifacts_and_rules() {
    let (program, pins) = setup(BASE);
    let base = source(&program, BASE, &pins);
    let change = proposal(&base, "main", "ret add call leaf 0 2", "agent");
    let mut legacy = change.checked_change().clone();
    if let fluxr::collaboration::Edit::ReplaceBody { body, .. } = &mut legacy.change.edits[0] {
        *body = Stmt::parse_agent_body("fa1 body 1 ret add call leaf 0 2").unwrap();
    }
    assert_eq!(legacy.id().unwrap(), change.id());
    let legacy_candidate = program.capture().prepare_checked(&[legacy]).unwrap();
    let current = base.prepare(&[change], &Cancellation::default()).unwrap();
    assert_eq!(
        legacy_candidate.snapshot().module().encode(),
        current.candidate().snapshot().module().encode()
    );
    assert_eq!(
        run(current.candidate().snapshot().module(), "main"),
        Value::I64(3)
    );
    let fa1 = program.snapshot().module().agent_text().unwrap();
    let target = BodyTarget::function("main");
    let ah1 = AuthoringDraft::open_fa1(
        &fa1,
        7,
        [19; 32],
        &[target.clone()],
        &Cancellation::default(),
    )
    .unwrap();
    let context = ah1
        .query(
            ah1.binding(),
            &target,
            QueryLimits::default(),
            &Cancellation::default(),
        )
        .unwrap();
    let filled = ah1
        .fill_body(
            &context,
            "fa1 body 1 ret call leaf 0",
            &Cancellation::default(),
        )
        .unwrap();
    assert_eq!(
        filled
            .admit(filled.binding(), &Cancellation::default())
            .unwrap()
            .encode(),
        program.snapshot().module().encode()
    );
    assert_eq!(
        Module::compile_agent(&fa1).unwrap().encode(),
        program.snapshot().module().encode()
    );
    let unchanged = base
        .prepare(
            &[proposal(&base, "main", "ret call leaf 0", "unchanged")],
            &Cancellation::default(),
        )
        .unwrap();
    assert_eq!(unchanged.source(), BASE);
    assert_eq!(
        unchanged.candidate().snapshot().module().encode(),
        program.snapshot().module().encode()
    );
}

#[test]
fn concurrent_same_base_independent_and_overlapping_edits_are_order_independent() {
    let (program, pins) = setup(BASE);
    let base = source(&program, BASE, &pins);
    let (a, b) = std::thread::scope(|s| {
        let a = s.spawn(|| proposal(&base, "main", "ret add call leaf 0 2", "alice"));
        let b = s.spawn(|| proposal(&base, "other", "ret 9", "bob"));
        (a.join().unwrap(), b.join().unwrap())
    });
    let first = base
        .prepare(&[a.clone(), b.clone()], &Cancellation::default())
        .unwrap();
    let reversed = base
        .prepare(&[b, a.clone()], &Cancellation::default())
        .unwrap();
    assert_eq!(first.report().accepted.len(), 2);
    assert_eq!(first.report().accepted, reversed.report().accepted);
    assert_eq!(first.source(), reversed.source());
    assert_eq!(
        run(first.candidate().snapshot().module(), "other"),
        Value::I64(9)
    );
    let overlapping = proposal(&base, "main", "ret 99", "charlie");
    let conflict = base
        .prepare(&[a.clone(), overlapping.clone()], &Cancellation::default())
        .unwrap();
    let reversed = base
        .prepare(&[overlapping, a], &Cancellation::default())
        .unwrap();
    assert!(conflict.report().accepted.is_empty());
    assert_eq!(conflict.report().rejected.len(), 2);
    assert!(
        conflict
            .report()
            .rejected
            .iter()
            .all(|r| r.failure.kind == FailureKind::SourceConflict)
    );
    assert_eq!(
        conflict.report().to_json_limited(MAX_REPORT_BYTES).unwrap(),
        reversed.report().to_json_limited(MAX_REPORT_BYTES).unwrap()
    );
    assert_eq!(conflict.source(), BASE);
    assert_eq!(program.version().epoch, 0);
}

#[test]
fn caller_pins_callee_including_new_calls_and_truncated_context() {
    for text in [
        BASE,
        "fluxr 1\npub main 0 int ret 0\nfn leaf 0 int ret 1\npub other 0 int ret 8\n",
    ] {
        let (program, pins) = setup(text);
        let base = source(&program, text, &pins);
        let draft = base
            .begin(&[key("main")], &Cancellation::default())
            .unwrap();
        let ctx = draft
            .context(
                draft.binding(),
                &key("main"),
                &[],
                QueryLimits {
                    max_bytes: 4096,
                    max_items: 0,
                },
                &Cancellation::default(),
            )
            .unwrap();
        let json: serde_json::Value =
            serde_json::from_str(&ctx.to_json_limited(MAX_REPORT_BYTES).unwrap()).unwrap();
        assert_eq!(json["truncated"], true);
        assert_eq!(json["base_epoch"], "0");
        assert_eq!(json["binding"]["buffer_version"], "7");
        let caller = draft
            .replace_body(&ctx, "ret add call leaf 0 2", &Cancellation::default())
            .unwrap()
            .finish("reader", &Cancellation::default())
            .unwrap();
        assert!(
            caller
                .checked_change()
                .behavior_requires
                .contains_key("leaf")
        );
        let callee = proposal(&base, "leaf", "ret 4", "writer");
        let result = base
            .prepare(&[caller, callee], &Cancellation::default())
            .unwrap();
        assert_eq!(result.report().accepted.len(), 1);
        assert_eq!(
            result.report().rejected[0].failure.kind,
            FailureKind::DependencyConflict
        );
        assert_eq!(
            run(result.candidate().snapshot().module(), "main"),
            if text == BASE {
                Value::I64(4)
            } else {
                Value::I64(0)
            }
        );
    }
}

#[test]
fn new_calls_through_unregistered_helpers_protect_registered_dependencies() {
    let text =
        "fluxr 1\npub main 0 int ret 0\nfn helper 0 int ret call leaf 0\nfn leaf 0 int ret 1";
    let doc = SourceDocument::parse_named("game.fluxr", text).unwrap();
    let pins = SourcePins::from_document(&doc, 1, [1; 32]).unwrap();
    let targets = ["main", "leaf"]
        .iter()
        .map(|name| Target {
            id: (*name).into(),
            function: (*name).into(),
            receiver: None,
            mode: Mode::Exclusive,
        })
        .collect();
    let program = VersionedProgram::new(Snapshot::new(doc.source, targets).unwrap());
    let base = source(&program, text, &pins);
    let reader = proposal(&base, "main", "ret call helper 0", "reader");
    // Even an omitted signature is an observed read. The helper is immutable
    // here, but the writer can replace its registered dependency.
    let cancel = Cancellation::default();
    let draft = base.begin(&[key("main")], &cancel).unwrap();
    let ctx = draft
        .context(
            draft.binding(),
            &key("main"),
            &[],
            QueryLimits::default(),
            &cancel,
        )
        .unwrap();
    let (observed, reply) = draft
        .expand_context_json(
            &ctx,
            &ContextSelection {
                callables: vec![key("helper")],
                ..Default::default()
            },
            QueryLimits {
                max_items: 0,
                ..Default::default()
            },
            &cancel,
        )
        .unwrap();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&reply).unwrap()["truncated"],
        true
    );
    let (observed, _) = draft
        .expand_context_json(
            &observed,
            &ContextSelection::default(),
            QueryLimits::default(),
            &cancel,
        )
        .unwrap();
    let independent = draft
        .replace_body(&observed, "ret 7", &cancel)
        .unwrap()
        .finish("agent", &cancel)
        .unwrap();
    assert!(
        independent
            .checked_change()
            .behavior_requires
            .contains_key("leaf")
    );
    let conflict = base
        .prepare(
            &[independent, proposal(&base, "leaf", "ret 2", "writer")],
            &cancel,
        )
        .unwrap();
    assert_eq!(
        conflict.report().rejected[0].failure.kind,
        FailureKind::DependencyConflict
    );
    assert!(
        reader
            .checked_change()
            .behavior_requires
            .contains_key("leaf")
    );
    let result = base
        .prepare(
            &[reader, proposal(&base, "leaf", "ret 2", "writer")],
            &Cancellation::default(),
        )
        .unwrap();
    assert_eq!(
        result.report().rejected[0].failure.kind,
        FailureKind::DependencyConflict
    );
}

#[test]
fn atomic_multi_target_proposals_can_update_mutually_dependent_bodies() {
    let text = "fluxr 1\npub a 0 int ret call b 0\nfn b 0 int ret call a 0";
    let (program, pins) = setup(text);
    let base = source(&program, text, &pins);
    let draft = base
        .begin(&[key("a"), key("b")], &Cancellation::default())
        .unwrap();
    assert_eq!(
        failure(draft.finish("agent", &Cancellation::default())).kind,
        FailureKind::Unresolved
    );
    let draft = fill(&draft, "a", "ret add call b 0 1");
    assert_eq!(
        failure(draft.finish("agent", &Cancellation::default())).kind,
        FailureKind::Unresolved
    );
    let change = fill(&draft, "b", "ret add call a 0 2")
        .finish("agent", &Cancellation::default())
        .unwrap();
    let prepared = base
        .prepare(&[change.clone()], &Cancellation::default())
        .unwrap();
    assert_eq!(prepared.report().accepted, vec![change.id().to_string()]);
    assert_ne!(
        prepared.candidate().snapshot().id(),
        program.snapshot().id()
    );
    let conflict = base
        .prepare(
            &[change, proposal(&base, "b", "ret 3", "other")],
            &Cancellation::default(),
        )
        .unwrap();
    assert_eq!(conflict.report().rejected.len(), 2);
    assert_eq!(conflict.source(), text);
}

#[test]
fn explicit_additional_read_assumptions_are_protected() {
    let (program, pins) = setup(BASE);
    let base = source(&program, BASE, &pins);
    let draft = base
        .begin(&[key("other")], &Cancellation::default())
        .unwrap();
    let ctx = draft
        .context(
            draft.binding(),
            &key("other"),
            &[key("leaf")],
            QueryLimits::default(),
            &Cancellation::default(),
        )
        .unwrap();
    let change = draft
        .replace_body(&ctx, "ret 9", &Cancellation::default())
        .unwrap()
        .finish("reader", &Cancellation::default())
        .unwrap();
    let prepared = base
        .prepare(
            &[change, proposal(&base, "leaf", "ret 5", "writer")],
            &Cancellation::default(),
        )
        .unwrap();
    assert_eq!(
        prepared.report().rejected[0].failure.kind,
        FailureKind::DependencyConflict
    );
}

#[test]
fn stale_buffer_draft_compiler_and_source_pins_fail_without_mutation() {
    let (program, pins) = setup(BASE);
    let base = source(&program, BASE, &pins);
    let draft = base
        .begin(&[key("main"), key("other")], &Cancellation::default())
        .unwrap();
    let ctx = draft
        .context(
            draft.binding(),
            &key("other"),
            &[],
            QueryLimits::default(),
            &Cancellation::default(),
        )
        .unwrap();
    let next = fill(&draft, "main", "ret 4");
    assert_eq!(
        failure(next.replace_body(&ctx, "ret 10", &Cancellation::default())).kind,
        FailureKind::StaleIdentity
    );
    for field in ["buffer", "generation", "compiler", "source", "draft"] {
        let mut binding = draft.binding().clone();
        match field {
            "buffer" => binding.buffer_version += 1,
            "generation" => binding.generation += 1,
            "compiler" => binding.compiler_sha256[0] ^= 1,
            "source" => binding.source_sha256[0] ^= 1,
            _ => binding.draft_sha256[0] ^= 1,
        }
        assert_eq!(
            failure(draft.context(
                &binding,
                &key("main"),
                &[],
                QueryLimits::default(),
                &Cancellation::default()
            ))
            .kind,
            FailureKind::StaleIdentity
        );
    }
    let mut wrong = pins.clone();
    wrong.source.revision = "0".repeat(64);
    assert_eq!(
        failure(CurrentSource::open(
            program.capture(),
            BASE,
            &wrong,
            &Cancellation::default()
        ))
        .kind,
        FailureKind::StaleIdentity
    );
    wrong = pins.clone();
    wrong.native_digest = "0".repeat(64);
    assert_eq!(
        failure(CurrentSource::open(
            program.capture(),
            BASE,
            &wrong,
            &Cancellation::default()
        ))
        .kind,
        FailureKind::StaleIdentity
    );
    let mut wrong = pins.clone();
    wrong.compiler_sha256[0] ^= 1;
    let other_compiler = source(&program, BASE, &wrong);
    assert_eq!(
        failure(base.prepare(
            &[proposal(&other_compiler, "main", "ret 4", "agent")],
            &Cancellation::default()
        ))
        .kind,
        FailureKind::StaleIdentity
    );
    assert_eq!(draft.unresolved_count(), 2);
    assert_eq!(base.original_source(), BASE);
    assert_eq!(program.version().epoch, 0);
}

#[test]
fn syntax_type_unsupported_and_unknown_symbol_failures_use_flx009() {
    let (program, pins) = setup(BASE);
    let base = source(&program, BASE, &pins);
    let draft = base
        .begin(&[key("main")], &Cancellation::default())
        .unwrap();
    let ctx = draft
        .context(
            draft.binding(),
            &key("main"),
            &[],
            QueryLimits::default(),
            &Cancellation::default(),
        )
        .unwrap();
    for (tail, kind, code) in [
        ("", FailureKind::Syntax, DiagnosticCode::Syntax),
        ("garbage", FailureKind::Syntax, DiagnosticCode::Syntax),
        ("ret add 1", FailureKind::Syntax, DiagnosticCode::Syntax),
        ("ret true", FailureKind::Type, DiagnosticCode::TypeMismatch),
        (
            "ret unknown",
            FailureKind::Type,
            DiagnosticCode::UnknownSymbol,
        ),
    ] {
        let error = failure(draft.replace_body(&ctx, tail, &Cancellation::default()));
        assert_eq!(error.kind, kind, "{tail}");
        assert_eq!(error.diagnostic.code(), code, "{tail}");
        assert!(error.diagnostic.primary().is_some());
        assert!(
            error
                .to_json_limited(MAX_REPORT_BYTES)
                .unwrap()
                .contains("schema_version")
        );
    }
    for tail in [
        "pub main 0 int ret 9",
        "do 1 extra int 2 set extra 2 ret extra",
        "ret 2\nfn injected 0 int ret 3",
        "ret 2\nnative-use something",
    ] {
        let error = failure(draft.replace_body(&ctx, tail, &Cancellation::default()));
        assert_eq!(error.kind, FailureKind::UnsupportedEdit, "{tail}");
        assert!(error.required_operation.is_some());
    }
    assert_eq!(draft.unresolved_count(), 1);
    assert_eq!(run(program.snapshot().module(), "main"), Value::I64(1));
}

#[test]
fn cancelled_and_output_limited_operations_leave_active_source_and_module_untouched() {
    let (program, pins) = setup(BASE);
    let base = source(&program, BASE, &pins);
    let draft = base
        .begin(&[key("main")], &Cancellation::default())
        .unwrap();
    let ctx = draft
        .context(
            draft.binding(),
            &key("main"),
            &[],
            QueryLimits::default(),
            &Cancellation::default(),
        )
        .unwrap();
    let change = proposal(&base, "main", "ret 4", "agent");
    let cancelled = Cancellation::default();
    cancelled.cancel();
    assert_eq!(
        failure(CurrentSource::open(
            program.capture(),
            BASE,
            &pins,
            &cancelled
        ))
        .kind,
        FailureKind::Cancelled
    );
    assert_eq!(
        failure(base.begin(&[key("main")], &cancelled)).kind,
        FailureKind::Cancelled
    );
    assert_eq!(
        failure(draft.context(
            draft.binding(),
            &key("main"),
            &[],
            QueryLimits::default(),
            &cancelled
        ))
        .kind,
        FailureKind::Cancelled
    );
    assert_eq!(
        failure(draft.replace_body(&ctx, "ret 3", &cancelled)).kind,
        FailureKind::Cancelled
    );
    assert_eq!(
        failure(fill(&draft, "main", "ret 3").finish("agent", &cancelled)).kind,
        FailureKind::Cancelled
    );
    assert_eq!(
        failure(base.prepare(&[change], &cancelled)).kind,
        FailureKind::Cancelled
    );
    assert_eq!(
        failure(ctx.to_json_limited(1)).kind,
        FailureKind::OutputLimit
    );
    assert_eq!(
        failure(base.inspect(
            QueryLimits {
                max_bytes: 1,
                max_items: 0
            },
            &Cancellation::default()
        ))
        .kind,
        FailureKind::OutputLimit
    );
    let inventory: serde_json::Value = serde_json::from_str(
        &base
            .inspect(
                QueryLimits {
                    max_bytes: 4096,
                    max_items: 1,
                },
                &Cancellation::default(),
            )
            .unwrap(),
    )
    .unwrap();
    assert_eq!(inventory["truncated"], true);
    assert_eq!(inventory["declarations"].as_array().unwrap().len(), 1);
    assert_eq!(base.original_source(), BASE);
    assert_eq!(program.version().epoch, 0);
}

#[test]
fn candidates_and_contexts_cannot_cross_program_authority_or_stale_epoch() {
    let (mut program, pins) = setup(BASE);
    let base = source(&program, BASE, &pins);
    let draft = base
        .begin(&[key("main")], &Cancellation::default())
        .unwrap();
    let ctx = draft
        .context(
            draft.binding(),
            &key("main"),
            &[],
            QueryLimits::default(),
            &Cancellation::default(),
        )
        .unwrap();
    let change = proposal(&base, "main", "ret 3", "agent");
    let (mut other, _) = setup(BASE);
    let other_source = source(&other, BASE, &pins);
    let other_draft = other_source
        .begin(&[key("main")], &Cancellation::default())
        .unwrap();
    assert_eq!(
        failure(other_draft.replace_body(&ctx, "ret 3", &Cancellation::default())).kind,
        FailureKind::StaleIdentity
    );
    assert_eq!(
        failure(other_source.prepare(&[change.clone()], &Cancellation::default())).kind,
        FailureKind::StaleIdentity
    );
    let prepared = base
        .prepare(&[change.clone()], &Cancellation::default())
        .unwrap();
    let error = other.activate(prepared.into_parts().0, 0).unwrap_err();
    assert_eq!(
        EditFailure::publication(&error).kind,
        FailureKind::PublicationConflict
    );
    assert_eq!(other.version().epoch, 0);
    let stale = base
        .prepare(&[change.clone()], &Cancellation::default())
        .unwrap();
    program
        .activate(program.capture().prepare_checked(&[]).unwrap(), 0)
        .unwrap();
    let fresh = source(&program, BASE, &pins);
    assert_eq!(
        failure(fresh.prepare(&[change], &Cancellation::default())).kind,
        FailureKind::StaleIdentity
    );
    let error = program.activate(stale.into_parts().0, 1).unwrap_err();
    assert_eq!(
        EditFailure::publication(&error).kind,
        FailureKind::PublicationConflict
    );
    assert_eq!(program.version().epoch, 1);
    assert_eq!(run(program.snapshot().module(), "main"), Value::I64(1));
}

#[test]
fn current_sugar_utf8_native_spans_and_source_round_trip_are_preserved() {
    let native = "// café 雪\nfn trusted() {}";
    let text = format!(
        "fluxr 1\nrust {}\n{native}\npub main 0 float do 1 x float 2 set x 1.0f ret x\npub message 0 list uint ret utf8 \"old\"\n",
        native.len()
    );
    let (program, pins) = setup(&text);
    let base = source(&program, &text, &pins);
    let draft = base
        .begin(&[key("main"), key("message")], &Cancellation::default())
        .unwrap();
    let draft = fill(
        &draft,
        "main",
        "do 1 x float 3 set x 0.5f bump x 1.25f ret x",
    );
    let draft = fill(&draft, "message", "ret utf8 \"été 雪\"");
    let change = draft.finish("agent", &Cancellation::default()).unwrap();
    let prepared = base.prepare(&[change], &Cancellation::default()).unwrap();
    let parsed = SourceDocument::parse_named("game.fluxr", prepared.source()).unwrap();
    assert_eq!(parsed.native_digest, pins.native_digest);
    let before = SourceDocument::parse_named("game.fluxr", &text).unwrap();
    for (a, b) in before.native_spans.iter().zip(&parsed.native_spans) {
        assert_eq!(&text[a.start..a.end], &prepared.source()[b.start..b.end]);
    }
    assert_eq!(
        parsed.compile().unwrap().encode(),
        prepared.candidate().snapshot().module().encode()
    );
    assert_eq!(
        run(prepared.candidate().snapshot().module(), "main"),
        Value::F32(1.75f32.to_bits())
    );
    assert_eq!(
        run(prepared.candidate().snapshot().module(), "message"),
        Value::List(
            "été 雪"
                .bytes()
                .map(|v| Value::U64(u64::from(v)))
                .collect::<Vec<_>>()
                .into()
        )
    );
    assert!(prepared.source().contains(native));
    assert_eq!(base.original_source(), text);
}

#[test]
fn prebuilt_cli_obtains_bounded_current_context_without_cargo_or_offsets() {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_fluxr-cli"))
        .args([
            "edit-context",
            "examples/current_source_edit.fluxr",
            r#"{"receiver":null,"name":"score"}"#,
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stdout.len() <= MAX_REPORT_BYTES + 2);
    let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result["analysis_only"], true);
    assert_eq!(result["original_body"], "ret 0");
    assert_eq!(result["body_truncated"], false);
    assert_eq!(result["base_epoch"], "0");
    assert!(
        result["behavior_requires"]
            .as_object()
            .unwrap()
            .values()
            .all(|v| v.as_str().unwrap().len() == 64)
    );
}

#[test]
fn preparation_never_calls_native_services_or_widens_capabilities() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    struct Host(AtomicUsize);
    impl fluxr::structured::HostServices for Host {
        fn call(&self, _: &str, _: &[Value]) -> Result<Value, fluxr::Error> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(Value::Unit)
        }
    }
    let text = "fluxr 1\npub main 0 unit ret host effect unit 0";
    let (program, pins) = setup(text);
    let host = Host(AtomicUsize::new(0));
    let call = |m: &Module| {
        m.run_with_host(
            Invocation {
                export: "main",
                inputs: &[],
                arguments: &[],
                limits: Limits::default(),
            },
            &mut fluxr::structured::Workspace::default(),
            &host,
        )
        .unwrap()
    };
    call(program.snapshot().module());
    assert_eq!(host.0.load(Ordering::SeqCst), 1);
    let base = source(&program, text, &pins);
    let draft = base
        .begin(&[key("main")], &Cancellation::default())
        .unwrap();
    let ctx = draft
        .context(
            draft.binding(),
            &key("main"),
            &[],
            QueryLimits::default(),
            &Cancellation::default(),
        )
        .unwrap();
    for body in ["ret host new_effect unit 0", "ret host effect unit 1 int 1"] {
        assert_eq!(
            failure(draft.replace_body(&ctx, body, &Cancellation::default())).kind,
            FailureKind::UnsupportedEdit
        );
    }
    let p = proposal(&base, "main", "ret host effect unit 0", "agent");
    let prepared = base.prepare(&[p], &Cancellation::default()).unwrap();
    assert_eq!(host.0.load(Ordering::SeqCst), 1);
    assert_eq!(program.version().epoch, 0);
    assert_eq!(prepared.source(), text);
    call(prepared.candidate().snapshot().module());
    assert_eq!(host.0.load(Ordering::SeqCst), 2);
}

#[test]
fn parallel_node_edits_publish_once_and_preserve_running_snapshots() {
    const WORKERS: usize = 8;
    let mut text = String::from("fluxr 1\n");
    for i in 0..WORKERS {
        text.push_str(&format!("pub job{i} @i ret add 0 100\n"));
    }
    let (mut program, pins) = setup(&text);
    let old = program.capture();
    let base = source(&program, &text, &pins);
    let cancel = Cancellation::default();
    let mut changes = std::thread::scope(|scope| {
        let base = &base;
        let cancel = &cancel;
        let workers: Vec<_> = (0..WORKERS)
            .map(|i| {
                scope.spawn(move || {
                    let name = format!("job{i}");
                    let target = key(&name);
                    let draft = base.begin(std::slice::from_ref(&target), cancel).unwrap();
                    let context = draft
                        .context(
                            draft.binding(),
                            &target,
                            &[],
                            QueryLimits::default(),
                            cancel,
                        )
                        .unwrap();
                    draft
                        .replace_node(&context, "0", &(i + 1).to_string(), cancel)
                        .unwrap()
                        .finish(&name, cancel)
                        .unwrap()
                })
            })
            .collect();
        workers
            .into_iter()
            .map(|w| w.join().unwrap())
            .collect::<Vec<_>>()
    });
    let candidate = base.prepare(&changes, &cancel).unwrap();
    changes.reverse();
    let reversed = base.prepare(&changes, &cancel).unwrap();
    assert_eq!(candidate.source(), reversed.source());
    assert_eq!(candidate.report().accepted.len(), WORKERS);
    assert_eq!(candidate.report().accepted, reversed.report().accepted);
    program.activate(candidate.into_parts().0, 0).unwrap();
    assert!(program.activate(reversed.into_parts().0, 1).is_err());
    assert_eq!(program.version().epoch, 1);
    for i in 0..WORKERS {
        let name = format!("job{i}");
        assert_eq!(run(old.snapshot().module(), &name), Value::I64(100));
        assert_eq!(
            run(program.snapshot().module(), &name),
            Value::I64(101 + i as i64)
        );
    }
}

#[test]
fn matched_node_and_full_body_arguments_produce_the_same_change_and_source() {
    macro_rules! edit_pair {
        ($name:literal) => {{
            let text = include_str!(concat!(
                "../benchmarks/unified-codes-v1/",
                $name,
                ".after.fluxr"
            ));
            let [tail]: [String; 1] = serde_json::from_str(include_str!(concat!(
                "../benchmarks/unified-codes-v1/",
                $name,
                ".body.json"
            )))
            .unwrap();
            let [before, after]: [String; 2] = serde_json::from_str(include_str!(concat!(
                "../benchmarks/unified-codes-v1/",
                $name,
                ".node.json"
            )))
            .unwrap();
            let cancel = Cancellation::default();
            let (program, pins) = setup(text);
            let base = source(&program, text, &pins);
            let draft = base.begin(&[key($name)], &cancel).unwrap();
            let ctx = draft
                .context(
                    draft.binding(),
                    &key($name),
                    &[],
                    QueryLimits::default(),
                    &cancel,
                )
                .unwrap();
            let compact = draft
                .replace_node(&ctx, &before, &after, &cancel)
                .unwrap()
                .finish("agent", &cancel)
                .unwrap();
            let full = proposal(&base, $name, &tail, "agent");
            assert_eq!(compact.id(), full.id());
            let prepared = base.prepare(&[compact], &cancel).unwrap();
            assert_eq!(prepared.source(), text.replacen(&before, &after, 1));
            assert_eq!(
                prepared.source(),
                base.prepare(&[full], &cancel).unwrap().source()
            );
            assert_eq!(program.version().epoch, 0);
        }};
    }
    edit_pair!("mix");
    edit_pair!("route");
}

#[test]
fn node_changes_are_pinned_to_a_unique_whole_node_and_preserve_unedited_bytes() {
    let text = "fluxr 1\npub main @i do @i x 4\n set x 1  next x\n bump x 1 ret x\npub other @i ret 8\nrust 4\nitem";
    let (program, pins) = setup(text);
    let base = source(&program, text, &pins);
    let cancel = Cancellation::default();
    let draft = base.begin(&[key("main"), key("other")], &cancel).unwrap();
    let ctx = draft
        .context(
            draft.binding(),
            &key("main"),
            &[],
            QueryLimits::default(),
            &cancel,
        )
        .unwrap();
    let brief = draft
        .brief_context_json(&ctx, MAX_REPORT_BYTES, &cancel)
        .unwrap();
    let report: serde_json::Value = serde_json::from_str(&brief).unwrap();
    assert_eq!(
        report["declaration"],
        "pub main @i do @i x 4\n set x 1  next x\n bump x 1 ret x"
    );
    assert_eq!(
        failure(draft.brief_context_json(&ctx, brief.len() - 1, &cancel)).kind,
        FailureKind::OutputLimit
    );
    assert_eq!(
        draft
            .brief_context_json(&ctx, brief.len(), &cancel)
            .unwrap(),
        brief
    );
    for before in ["1", "8", "next", "@i", "x 4", "add x 1", "item"] {
        assert_eq!(
            failure(draft.replace_node(&ctx, before, "2", &cancel)).kind,
            FailureKind::SourceConflict,
            "{before}"
        );
    }
    for after in [
        "",
        "prev x ",
        "prev x next x",
        "set x true",
        "set x host ungranted @i",
    ] {
        assert!(
            draft.replace_node(&ctx, "next x", after, &cancel).is_err(),
            "{after}"
        );
    }
    let next = fill(&draft, "other", "ret 9");
    assert_eq!(
        failure(next.brief_context_json(&ctx, MAX_REPORT_BYTES, &cancel)).kind,
        FailureKind::StaleIdentity
    );
    assert_eq!(
        failure(next.replace_node(&ctx, "next x", "prev x", &cancel)).kind,
        FailureKind::StaleIdentity
    );
    let changed = draft
        .replace_node(&ctx, "next x", "prev x", &cancel)
        .unwrap();
    let p = fill(&changed, "other", "ret 8")
        .finish("agent", &cancel)
        .unwrap();
    let prepared = base.prepare(&[p], &cancel).unwrap();
    assert_eq!(prepared.source(), text.replace("next x", "prev x"));
    assert_eq!(
        run(prepared.candidate().snapshot().module(), "main"),
        Value::I64(1)
    );
}

#[test]
fn unicode_literals_are_whole_nodes_and_new_dependencies_still_conflict() {
    let text = "fluxr 1\npub main @lu ret utf8 \"café\"\nfn leaf @lu ret utf8 \"b\"";
    let (program, pins) = setup(text);
    let base = source(&program, text, &pins);
    let cancel = Cancellation::default();
    let draft = base.begin(&[key("main")], &cancel).unwrap();
    let ctx = draft
        .context(
            draft.binding(),
            &key("main"),
            &[],
            QueryLimits::default(),
            &cancel,
        )
        .unwrap();
    assert!(draft.replace_node(&ctx, "café", "hello", &cancel).is_err());
    let reader = draft
        .replace_node(&ctx, "utf8 \"café\"", "call leaf 0", &cancel)
        .unwrap()
        .finish("reader", &cancel)
        .unwrap();
    let writer = proposal(&base, "leaf", "ret utf8 \"changed\"", "writer");
    let conflict = base.prepare(&[reader, writer], &cancel).unwrap();
    assert_eq!(
        conflict.report().rejected[0].failure.kind,
        FailureKind::DependencyConflict
    );
    assert!(conflict.source().contains("café"));
}

#[test]
fn expandable_context_is_exact_ordered_and_keeps_omitted_transitive_reads() {
    let text = "fluxr 1\npub main @i ret 1\nfn helper @i ret call leaf 0\nfn leaf @i ret 2\nrust 6\nsecret";
    let (program, pins) = setup(text);
    let base = source(&program, text, &pins);
    let cancel = Cancellation::default();
    let draft = base.begin(&[key("main")], &cancel).unwrap();
    let ctx = draft
        .context(
            draft.binding(),
            &key("main"),
            &[],
            QueryLimits::default(),
            &cancel,
        )
        .unwrap();
    let selection = ContextSelection {
        callables: vec![key("leaf"), key("helper")],
        surrounding: Some(key("helper")),
        ..Default::default()
    };
    let (expanded, json) = draft
        .expand_context_json(
            &ctx,
            &selection,
            QueryLimits {
                max_items: 0,
                ..Default::default()
            },
            &cancel,
        )
        .unwrap();
    let report: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(report["declaration"], "fn helper @i ret call leaf 0");
    assert_eq!(report["truncated"], true);
    assert_eq!(report["selected_items"], 2);
    assert_eq!(report["visible_items"], 0);
    assert!(!json.contains("secret"));
    let (_, first) = draft
        .expand_context_json(&ctx, &selection, QueryLimits::default(), &cancel)
        .unwrap();
    let mut reversed = selection.clone();
    reversed.callables.reverse();
    assert_eq!(
        first,
        draft
            .expand_context_json(&ctx, &reversed, QueryLimits::default(), &cancel)
            .unwrap()
            .1
    );
    assert!(first.find("fn helper").unwrap() < first.find("fn leaf").unwrap());
    let writer = proposal(&base, "leaf", "ret 9", "writer");
    let make = |ticket| {
        draft
            .replace_body(ticket, "ret 3", &cancel)
            .unwrap()
            .finish("reader", &cancel)
            .unwrap()
    };
    assert_eq!(
        base.prepare(&[make(&ctx), writer.clone()], &cancel)
            .unwrap()
            .report()
            .accepted
            .len(),
        2
    );
    let rejected = base.prepare(&[make(&expanded), writer], &cancel).unwrap();
    assert!(
        rejected
            .report()
            .rejected
            .iter()
            .any(|r| r.failure.kind == FailureKind::DependencyConflict)
    );
}

#[test]
fn expansion_rejects_bad_selectors_stale_tickets_and_foreign_programs() {
    let (program, pins) = setup(BASE);
    let base = source(&program, BASE, &pins);
    let cancel = Cancellation::default();
    let draft = base.begin(&[key("main"), key("other")], &cancel).unwrap();
    let ctx = draft
        .context(
            draft.binding(),
            &key("main"),
            &[],
            QueryLimits::default(),
            &cancel,
        )
        .unwrap();
    for selection in [
        ContextSelection {
            callables: vec![key("missing")],
            ..Default::default()
        },
        ContextSelection {
            callables: vec![key("leaf"), key("leaf")],
            ..Default::default()
        },
        ContextSelection {
            receivers: vec!["missing".into()],
            ..Default::default()
        },
        ContextSelection {
            records: vec!["missing".into()],
            ..Default::default()
        },
        ContextSelection {
            surrounding: Some(key("missing")),
            ..Default::default()
        },
        ContextSelection {
            callables: vec![key(&"x".repeat(65))],
            ..Default::default()
        },
    ] {
        assert!(
            draft
                .expand_context_json(
                    &ctx,
                    &selection,
                    QueryLimits {
                        max_items: 0,
                        ..Default::default()
                    },
                    &cancel
                )
                .is_err()
        );
    }
    let selection = ContextSelection::default();
    assert_eq!(
        failure(fill(&draft, "other", "ret 9").expand_context_json(
            &ctx,
            &selection,
            QueryLimits::default(),
            &cancel
        ))
        .kind,
        FailureKind::StaleIdentity
    );
    let (foreign, foreign_pins) = setup(BASE);
    let other = source(&foreign, BASE, &foreign_pins)
        .begin(&[key("main"), key("other")], &cancel)
        .unwrap();
    assert_eq!(
        failure(other.expand_context_json(&ctx, &selection, QueryLimits::default(), &cancel)).kind,
        FailureKind::StaleIdentity
    );
    assert!(serde_json::from_str::<ContextSelection>(r#"{"unknown":true}"#).is_err());
    assert!(
        draft
            .expand_context_json(
                &ctx,
                &selection,
                QueryLimits {
                    max_bytes: 64,
                    max_items: 0
                },
                &cancel
            )
            .is_err()
    );
}

#[test]
fn expansion_fetches_receiver_and_nested_local_types_without_bodies() {
    let text = "fluxr 1\nrec Q 1 n int\nrec P 1 q record Q\nmethod P get 1 self record P int ret field field self q n\npub main 1 p record P int ret 1";
    let (program, pins) = setup(text);
    let base = source(&program, text, &pins);
    let cancel = Cancellation::default();
    let draft = base.begin(&[key("main")], &cancel).unwrap();
    let ctx = draft
        .context(
            draft.binding(),
            &key("main"),
            &[],
            QueryLimits::default(),
            &cancel,
        )
        .unwrap();
    let selection = ContextSelection {
        local_types: true,
        receivers: vec!["P".into()],
        ..Default::default()
    };
    let (ticket, json) = draft
        .expand_context_json(&ctx, &selection, QueryLimits::default(), &cancel)
        .unwrap();
    assert!(json.contains("rec Q 1 n int"));
    assert!(json.contains("rec P 1 q record Q"));
    assert!(json.contains("method P get 1 self record P int"));
    assert!(!json.contains("ret field"));
    draft
        .replace_body(&ticket, "ret 2", &cancel)
        .unwrap()
        .finish("agent", &cancel)
        .unwrap();
    let mut duplicate = selection;
    duplicate.receivers.push("P".into());
    assert!(
        draft
            .expand_context_json(&ctx, &duplicate, QueryLimits::default(), &cancel)
            .is_err()
    );
}

fn current_ticket(
    draft: &CurrentDraft,
    name: &str,
) -> fluxr::structured::authoring::current::CurrentContext {
    draft
        .context(
            draft.binding(),
            &key(name),
            &[],
            QueryLimits::default(),
            &Cancellation::default(),
        )
        .unwrap()
}

#[test]
fn implementation_changes_locals_to_accumulation_loop_and_back_with_manual_artifact_parity() {
    let direct = "fluxr 1\npub main @i ret 6\npub untouched @i ret 17\nrust 6\nsecret";
    let loop_tail =
        "do 2 sum int i int 4 set sum 0 set i 0 while lt i 4 2 bump sum i next i ret sum";
    for (text, tail) in [
        (direct.to_owned(), loop_tail),
        (direct.replace("ret 6", loop_tail), "ret 6"),
    ] {
        let (program, pins) = setup(&text);
        let base = source(&program, &text, &pins);
        let cancel = Cancellation::default();
        let draft = base.begin(&[key("main")], &cancel).unwrap();
        let ctx = current_ticket(&draft, "main");
        assert_eq!(
            failure(draft.replace_body(&ctx, tail, &cancel)).kind,
            FailureKind::UnsupportedEdit
        );
        let next = draft.replace_implementation(&ctx, tail, &cancel).unwrap();
        let p = next.finish("agent", &cancel).unwrap();
        assert!(matches!(
            &p.checked_change().change.edits[0],
            fluxr::collaboration::Edit::ReplaceImplementation { .. }
        ));
        let prepared = base.prepare(&[p], &cancel).unwrap();
        let original = SourceDocument::parse(&text).unwrap();
        let seam = original.source_map().functions()[0].body_span();
        let manual = format!("{}{}{}", &text[..seam.start], tail, &text[seam.end..]);
        assert_eq!(prepared.source(), manual);
        assert_eq!(
            prepared.candidate().snapshot().module().encode(),
            SourceDocument::parse(&manual)
                .unwrap()
                .compile()
                .unwrap()
                .encode()
        );
        assert_eq!(
            run(prepared.candidate().snapshot().module(), "main"),
            Value::I64(6)
        );
        assert_eq!(program.version().epoch, 0);
        assert_eq!(base.original_source(), text);
    }
}

#[test]
fn parsed_statement_boundaries_disambiguate_repeated_operands_and_preserve_every_other_byte() {
    let text = "fluxr 1\npub main @i do @i x 5\n set x 1\n next x  next x\n bump x 1 ret x\npub untouched @i ret 1\nrust 4\nitem";
    let (program, pins) = setup(text);
    let base = source(&program, text, &pins);
    let cancel = Cancellation::default();
    let draft = base.begin(&[key("main")], &cancel).unwrap();
    let ctx = current_ticket(&draft, "main");
    let changed = draft
        .delete_statement(&ctx, 0, 2, &cancel)
        .unwrap()
        .finish("agent", &cancel)
        .unwrap();
    let prepared = base.prepare(&[changed], &cancel).unwrap();
    assert_eq!(
        prepared.source(),
        text.replace("x 5", "x 4")
            .replace("next x  next x", "next x  ")
    );
    assert_eq!(
        run(prepared.candidate().snapshot().module(), "main"),
        Value::I64(3)
    );
    let inserted = draft
        .insert_statement(&ctx, 0, 2, "prev x", &cancel)
        .unwrap()
        .finish("agent", &cancel)
        .unwrap();
    let prepared = base.prepare(&[inserted], &cancel).unwrap();
    assert_eq!(
        prepared.source(),
        text.replace("x 5", "x 6")
            .replace("next x  next x", "next x  prev x next x")
    );
    assert_eq!(
        run(prepared.candidate().snapshot().module(), "main"),
        Value::I64(3)
    );
}

#[test]
fn nested_blocks_recompute_only_direct_counts_and_match_complete_manual_edits() {
    let text = "fluxr 1\npub main @i do @i x 3 set x 0 while lt x 3 2 next x if eq x 2 0 0 ret x\npub untouched @i ret 9";
    let parsed = SourceDocument::parse(text).unwrap();
    let blocks = parsed.source_map().functions()[0].blocks();
    assert_eq!(
        blocks
            .iter()
            .map(|b| b.statements().len())
            .collect::<Vec<_>>(),
        [3, 2, 0, 0]
    );
    let (program, pins) = setup(text);
    let base = source(&program, text, &pins);
    let cancel = Cancellation::default();
    let draft = base.begin(&[key("main")], &cancel).unwrap();
    let ctx = current_ticket(&draft, "main");
    for (block, statements, before, after) in [
        (
            1,
            vec!["next x".to_owned()],
            "2 next x if eq x 2 0 0",
            "1 next x",
        ),
        (
            2,
            vec!["next x".to_owned()],
            "if eq x 2 0 0",
            "if eq x 2 1 next x 0",
        ),
    ] {
        let p = draft
            .replace_block(&ctx, block, &statements, &cancel)
            .unwrap()
            .finish("agent", &cancel)
            .unwrap();
        let prepared = base.prepare(&[p], &cancel).unwrap();
        let manual = text.replace(before, after);
        assert_eq!(prepared.source(), manual);
        assert_eq!(
            prepared.candidate().snapshot().module().encode(),
            SourceDocument::parse(&manual)
                .unwrap()
                .compile()
                .unwrap()
                .encode()
        );
        assert_eq!(
            run(prepared.candidate().snapshot().module(), "main"),
            Value::I64(3)
        );
    }
}

#[test]
fn virtual_return_block_can_be_rewritten_without_changing_locals() {
    let text = "fluxr 1\npub main @i ret 1\npub untouched @i ret 8";
    let parsed = SourceDocument::parse(text).unwrap();
    assert_eq!(parsed.source_map().functions()[0].blocks().len(), 1);
    assert_eq!(
        parsed.source_map().functions()[0].blocks()[0].count_span(),
        None
    );
    let (program, pins) = setup(text);
    let base = source(&program, text, &pins);
    let cancel = Cancellation::default();
    let draft = base.begin(&[key("main")], &cancel).unwrap();
    let ctx = current_ticket(&draft, "main");
    let next = draft
        .replace_block(&ctx, 0, &["ret 2".into()], &cancel)
        .unwrap();
    let prepared = base
        .prepare(&[next.finish("agent", &cancel).unwrap()], &cancel)
        .unwrap();
    assert_eq!(prepared.source(), text.replace("ret 1", "do 0 1 ret 2"));
    assert_eq!(
        run(prepared.candidate().snapshot().module(), "main"),
        Value::I64(2)
    );
    assert!(draft.delete_statement(&ctx, 0, 0, &cancel).is_err());
}

#[test]
fn new_operations_reject_bad_locals_fragment_smuggling_authority_and_stale_tickets_atomically() {
    let text = "fluxr 1\npub main @i do @i x 2 set x 1 ret x\npub other @i ret 8";
    let (program, pins) = setup(text);
    let base = source(&program, text, &pins);
    let cancel = Cancellation::default();
    let draft = base.begin(&[key("main"), key("other")], &cancel).unwrap();
    let ctx = current_ticket(&draft, "main");
    let binding = draft.binding().clone();
    for tail in [
        "do 2 x int x int 1 ret 0",
        "do 1 x unknown 1 ret 0",
        "do 1 x bool 1 ret x",
        "ret host ungranted int 0",
        "ret 1 pub injected @i ret 2",
        "pub main @i ret 1",
    ] {
        assert!(
            draft.replace_implementation(&ctx, tail, &cancel).is_err(),
            "{tail}"
        );
        assert_eq!(draft.binding(), &binding);
        assert_eq!(draft.unresolved_count(), 2);
    }
    for statement in [
        "1",
        "next",
        "next x ret x",
        "next x ",
        "bump x true",
        "set x host ungranted int 0",
    ] {
        assert!(
            draft
                .insert_statement(&ctx, 0, 1, statement, &cancel)
                .is_err(),
            "{statement}"
        );
    }
    for (block, position) in [(10, 0), (0, 3), (0, usize::MAX)] {
        assert!(
            draft
                .delete_statement(&ctx, block, position, &cancel)
                .is_err()
        );
        assert!(
            draft
                .insert_statement(&ctx, block, position, "next x", &cancel)
                .is_err()
        );
    }
    let next = draft
        .replace_implementation(&ctx, "ret 3", &cancel)
        .unwrap();
    assert_eq!(next.unresolved_count(), 1);
    assert_eq!(
        failure(next.replace_block(&ctx, 0, &["ret 4".into()], &cancel)).kind,
        FailureKind::StaleIdentity
    );
    let other = current_ticket(&next, "other");
    assert!(
        next.replace_implementation(&other, "ret true", &cancel)
            .is_err()
    );
    assert_eq!(next.unresolved_count(), 1);
    assert_eq!(
        failure(next.finish("agent", &cancel)).kind,
        FailureKind::Unresolved
    );
    let stopped = Cancellation::default();
    stopped.cancel();
    assert_eq!(
        failure(draft.replace_implementation(&ctx, "ret 2", &stopped)).kind,
        FailureKind::Cancelled
    );
    assert_eq!(
        failure(draft.insert_statement(&ctx, 0, 1, "next x", &stopped)).kind,
        FailureKind::Cancelled
    );
    assert_eq!(
        failure(draft.delete_statement(&ctx, 0, 0, &stopped)).kind,
        FailureKind::Cancelled
    );
    assert_eq!(
        failure(draft.replace_block(&ctx, 0, &["ret 2".into()], &stopped)).kind,
        FailureKind::Cancelled
    );
    assert_eq!(program.version().epoch, 0);
    assert_eq!(base.original_source(), text);
}

#[test]
fn implementation_and_block_edits_pin_new_reads_and_keep_declaration_wide_conflicts() {
    let (program, pins) = setup(BASE);
    let base = source(&program, BASE, &pins);
    let cancel = Cancellation::default();
    let draft = base.begin(&[key("other")], &cancel).unwrap();
    let ctx = current_ticket(&draft, "other");
    let writer = proposal(&base, "leaf", "ret 9", "writer");
    for p in [
        draft
            .replace_implementation(&ctx, "do 1 x int 2 set x call leaf 0 ret x", &cancel)
            .unwrap()
            .finish("reader", &cancel)
            .unwrap(),
        draft
            .replace_block(&ctx, 0, &["ret call leaf 0".into()], &cancel)
            .unwrap()
            .finish("reader", &cancel)
            .unwrap(),
    ] {
        let prepared = base.prepare(&[p, writer.clone()], &cancel).unwrap();
        assert!(
            prepared
                .report()
                .rejected
                .iter()
                .any(|r| r.failure.kind == FailureKind::DependencyConflict)
        );
        assert!(prepared.source().contains("pub other 0 int ret 8"));
    }
    let implementation = draft
        .replace_implementation(&ctx, "do 1 x int 2 set x 2 ret x", &cancel)
        .unwrap()
        .finish("implementation", &cancel)
        .unwrap();
    let body = proposal(&base, "other", "ret 3", "body");
    let a = base
        .prepare(&[implementation.clone(), body.clone()], &cancel)
        .unwrap();
    let b = base.prepare(&[body, implementation], &cancel).unwrap();
    assert_eq!(a.source(), b.source());
    assert!(a.report().accepted.is_empty());
    assert_eq!(a.report().rejected.len(), 2);
}

#[test]
fn statement_count_width_changes_and_large_replacements_respect_post_edit_bounds() {
    let body = format!("do @i x 9 set x 0 {} ret x", vec!["next x"; 7].join(" "));
    let text = format!("fluxr 1\npub main @i {body}\npub untouched @i ret 8");
    let (program, pins) = setup(&text);
    let base = source(&program, &text, &pins);
    let cancel = Cancellation::default();
    let draft = base.begin(&[key("main")], &cancel).unwrap();
    let ctx = current_ticket(&draft, "main");
    let p = draft
        .insert_statement(&ctx, 0, 8, "prev x", &cancel)
        .unwrap()
        .finish("agent", &cancel)
        .unwrap();
    let prepared = base.prepare(&[p], &cancel).unwrap();
    assert_eq!(
        prepared.source(),
        text.replace("x 9", "x 10").replace("ret x", "prev x ret x")
    );
    assert_eq!(
        run(prepared.candidate().snapshot().module(), "main"),
        Value::I64(6)
    );

    // Both tails fit independently; summing their byte sizes would wrongly
    // reject a replacement that does not retain the old statement's bytes.
    let padding = " ".repeat(140_000);
    let text = format!("fluxr 1\npub main @i do @i x 2 set x {padding}1 ret x");
    let (program, pins) = setup(&text);
    let base = source(&program, &text, &pins);
    let draft = base.begin(&[key("main")], &cancel).unwrap();
    let ctx = current_ticket(&draft, "main");
    let statements = [format!("set x {padding}2"), "ret x".into()];
    let p = draft
        .replace_block(&ctx, 0, &statements, &cancel)
        .unwrap()
        .finish("agent", &cancel)
        .unwrap();
    let prepared = base.prepare(&[p], &cancel).unwrap();
    assert_eq!(prepared.source(), text.replace("1 ret x", "2 ret x"));
    assert_eq!(
        run(prepared.candidate().snapshot().module(), "main"),
        Value::I64(2)
    );
    assert_eq!(
        failure(draft.insert_statement(&ctx, 0, 1, &statements[0], &cancel)).kind,
        FailureKind::ResourceLimit
    );
    assert_eq!(
        failure(draft.replace_block(&ctx, 0, &vec!["next x".into(); 32_769], &cancel)).kind,
        FailureKind::ResourceLimit
    );
}
