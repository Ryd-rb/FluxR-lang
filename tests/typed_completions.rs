use fluxr::{
    collaboration::{DeclarationKey, Mode, Snapshot, Target, VersionedProgram},
    structured::{
        SourceDocument,
        authoring::{
            Cancellation, QueryLimits,
            current::{
                CompletionRequest, CurrentContext, CurrentDraft, CurrentSource, FailureKind,
                SourcePins,
            },
        },
    },
};
use serde_json::Value;

fn key(name: &str) -> DeclarationKey {
    DeclarationKey {
        receiver: None,
        name: name.into(),
    }
}

fn setup(text: &str) -> (CurrentDraft, CurrentContext) {
    let doc = SourceDocument::parse_named("completion.fluxr", text).unwrap();
    doc.compile().unwrap();
    let pins = SourcePins::from_document(&doc, 3, [17; 32]).unwrap();
    let targets = doc
        .source
        .functions
        .iter()
        .map(|f| Target {
            id: format!(
                "{}{}",
                f.receiver
                    .as_deref()
                    .map(|r| format!("{r}."))
                    .unwrap_or_default(),
                f.name
            ),
            receiver: f.receiver.clone(),
            function: f.name.clone(),
            mode: Mode::Exclusive,
        })
        .collect();
    let program = VersionedProgram::new(Snapshot::new(doc.source, targets).unwrap());
    let cancel = Cancellation::default();
    let base = CurrentSource::open(program.capture(), text, &pins, &cancel).unwrap();
    let draft = base.begin(&[key("main")], &cancel).unwrap();
    let context = draft
        .context(
            draft.binding(),
            &key("main"),
            &[],
            QueryLimits::default(),
            &cancel,
        )
        .unwrap();
    (draft, context)
}

fn request(before: &str) -> CompletionRequest {
    CompletionRequest {
        before: before.into(),
        prefix: String::new(),
        candidates: vec![],
    }
}

fn query(
    draft: &CurrentDraft,
    context: &CurrentContext,
    request: &CompletionRequest,
) -> (CurrentContext, Value) {
    let (context, json) = draft
        .complete_context_json(
            context,
            request,
            QueryLimits::default(),
            &Cancellation::default(),
        )
        .unwrap();
    (context, serde_json::from_str(&json).unwrap())
}

fn texts(report: &Value) -> Vec<&str> {
    report["suggestions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["text"].as_str().unwrap())
        .collect()
}

#[test]
fn direct_and_nested_expression_holes_have_host_derived_types_and_parser_budgets() {
    let (draft, context) = setup("fluxr 1\npub main 0 int ret add 1 2\n");
    let (_, nested) = query(&draft, &context, &request("1"));
    assert_eq!(nested["expected_type"], "i64");
    assert_eq!(nested["bounds"]["replacement_parser_depth"], 95);
    assert_eq!(nested["bounds"]["replacement_parser_nodes"], 65532);
    let (_, whole) = query(&draft, &context, &request("add 1 2"));
    assert_eq!(whole["bounds"]["replacement_parser_depth"], 96);
    assert_eq!(whole["bounds"]["replacement_parser_nodes"], 65534);
    assert_eq!(whole["source"]["document"], "completion.fluxr");
    assert!(whole["analysis_only"].as_bool().unwrap());
    assert!(whole["incomplete"].as_bool().unwrap());
    assert!(!texts(&whole).iter().any(|s| s.starts_with("call main")));
    assert!(
        whole["shapes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["syntax"] == "call main 0")
    );
    for candidate in texts(&whole) {
        draft
            .replace_node(&context, "add 1 2", candidate, &Cancellation::default())
            .unwrap();
        assert_ne!(candidate, "div 0 0");
        assert_ne!(candidate, "rem 0 0");
    }
}

#[test]
fn nested_lists_and_distinct_binding_namespaces_preserve_checked_types() {
    let (draft, context) = setup(
        "fluxr 1\ninputs 1 x list list int\npub main 2 x int true list list int list list int ret list list int 1 list int 1 7\n",
    );
    let (_, report) = query(&draft, &context, &request("list list int 1 list int 1 7"));
    assert_eq!(
        report["expected_type"],
        serde_json::json!({"list":{"list":"i64"}})
    );
    assert!(texts(&report).contains(&"local true"));
    assert!(texts(&report).contains(&"input x"));
    assert!(!texts(&report).contains(&"x"));
    let (_, inner) = query(&draft, &context, &request("7"));
    assert_eq!(inner["expected_type"], "i64");
    assert!(texts(&inner).contains(&"x"));
    assert!(!texts(&inner).contains(&"input x"));
}

#[test]
fn overload_shapes_and_receiver_overloads_are_separate_from_complete_examples() {
    let (draft, context) = setup(
        "fluxr 1\nrec R 1 n int\nmethod R calc 2 self record R n int bool ret eq field self n n\nfn calc 1 flag bool bool ret flag\npub main 0 bool ret false\n",
    );
    let (_, report) = query(&draft, &context, &request("false"));
    let shapes = report["shapes"].as_array().unwrap();
    assert_eq!(
        shapes
            .iter()
            .filter(|s| s["syntax"] == "eq {1} {2}")
            .count(),
        4
    );
    assert!(shapes.iter().any(|s| s["syntax"] == "m {1} calc 1 {2}"));
    assert!(shapes.iter().any(|s| s["syntax"] == "call calc 1 {1}"));
    for text in texts(&report) {
        assert!(!text.contains('{'));
        draft
            .replace_node(&context, "false", text, &Cancellation::default())
            .unwrap();
    }
}

#[test]
fn prefix_adapter_is_deterministic_and_unknown_outside_its_example_domain() {
    let (draft, context) = setup("fluxr 1\npub main 1 item int int ret item\n");
    let mut req = request("item");
    req.prefix = "it".into();
    let (_, first) = query(&draft, &context, &req);
    let (_, second) = query(&draft, &context, &req);
    assert_eq!(first, second);
    assert_eq!(first["prefix"]["next_characters"], serde_json::json!(["e"]));
    assert_eq!(first["prefix"]["eos"], false);
    req.prefix = "item".into();
    let (_, complete) = query(&draft, &context, &req);
    assert_eq!(complete["prefix"]["eos"], true);
    req.prefix = "999".into();
    let (_, unknown) = query(&draft, &context, &req);
    assert!(texts(&unknown).is_empty());
    assert_eq!(unknown["prefix"]["hard_mask"], false);
    assert_eq!(unknown["prefix"]["exhaustive"], false);
    assert_eq!(unknown["prefix"]["no_match_is_unknown"], true);
    assert!(
        draft
            .replace_node(&context, "item", "999", &Cancellation::default())
            .is_ok()
    );
}

#[test]
fn bounded_corpus_suggestions_differentially_match_full_admission() {
    let (draft, context) = setup("fluxr 1\npub main 1 x int int ret x\nfn leaf 0 int ret 2\n");
    let mut req = request("x");
    req.candidates = [
        "1",
        "-3",
        "add x 1",
        "call leaf 0",
        "true",
        "unit",
        "0u",
        "0f",
        "not true",
        "list int 0",
        "input missing",
        "local missing",
        "call missing 0",
        "add true 1",
        "call leaf 1 0",
        "ret 1",
        "1 2",
        "host secret int 0",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    let (expanded, report) = query(&draft, &context, &req);
    let suggestions = texts(&report);
    let mut admitted = 0;
    for candidate in &req.candidates {
        let valid = draft
            .replace_node(&context, "x", candidate, &Cancellation::default())
            .is_ok();
        assert_eq!(
            suggestions.contains(&candidate.as_str()),
            valid,
            "{candidate}"
        );
        admitted += usize::from(valid);
    }
    assert_eq!(admitted, 4);
    assert_eq!(report["rejected_client_candidates"], 14);
    let proposal = draft
        .replace_node(&expanded, "x", "1", &Cancellation::default())
        .unwrap()
        .finish("test", &Cancellation::default())
        .unwrap();
    assert!(
        proposal
            .checked_change()
            .behavior_requires
            .contains_key("leaf")
    );
    assert!(!suggestions.iter().any(|s| s.starts_with("host secret")));
}

#[test]
fn zero_items_tight_bytes_and_relevant_reads_remain_bounded() {
    let (draft, context) = setup("fluxr 1\npub main 0 int ret 7\nfn leaf 0 int ret 2\n");
    let (expanded, json) = draft
        .complete_context_json(
            &context,
            &request("7"),
            QueryLimits {
                max_items: 0,
                max_bytes: 4096,
            },
            &Cancellation::default(),
        )
        .unwrap();
    let report: Value = serde_json::from_str(&json).unwrap();
    assert!(texts(&report).is_empty());
    assert!(report["shapes"].as_array().unwrap().is_empty());
    assert_eq!(report["truncated"], true);
    let proposal = draft
        .replace_node(&expanded, "7", "1", &Cancellation::default())
        .unwrap()
        .finish("test", &Cancellation::default())
        .unwrap();
    assert!(
        proposal
            .checked_change()
            .behavior_requires
            .contains_key("leaf")
    );
    let error = draft
        .complete_context_json(
            &context,
            &request("7"),
            QueryLimits {
                max_items: 128,
                max_bytes: 1,
            },
            &Cancellation::default(),
        )
        .unwrap_err();
    assert_eq!(error.kind, FailureKind::OutputLimit);
    let (_, json) = draft
        .complete_context_json(
            &context,
            &request("7"),
            QueryLimits {
                max_items: 128,
                max_bytes: 1600,
            },
            &Cancellation::default(),
        )
        .unwrap();
    assert!(json.len() <= 1600);
    assert_eq!(
        serde_json::from_str::<Value>(&json).unwrap()["truncated"],
        true
    );
}

#[test]
fn aggregate_source_probe_budget_explicitly_truncates_large_documents() {
    let text = format!(
        "fluxr 1\n{}\npub main 0 int ret 7\n",
        " ".repeat(160 * 1024)
    );
    let (draft, context) = setup(&text);
    let mut req = request("7");
    req.candidates = (20..100).map(|i| i.to_string()).collect();
    let (_, report) = query(&draft, &context, &req);
    assert_eq!(report["probe_truncated"], true);
    let probes = report["examined_examples"].as_u64().unwrap() as usize;
    assert!(probes * text.len() <= 4 * 1024 * 1024);
    assert_eq!(
        probes,
        report["bounds"]["probe_limit"].as_u64().unwrap() as usize
    );
}

#[test]
fn stale_cancelled_ambiguous_statement_and_oversized_requests_fail_explicitly() {
    let (draft, context) = setup("fluxr 1\npub main 0 int ret add 1 1\n");
    assert_eq!(
        draft
            .complete_context_json(
                &context,
                &request("1"),
                QueryLimits::default(),
                &Cancellation::default()
            )
            .unwrap_err()
            .kind,
        FailureKind::SourceConflict
    );
    assert!(
        draft
            .complete_context_json(
                &context,
                &request("ret add 1 1"),
                QueryLimits::default(),
                &Cancellation::default()
            )
            .is_err()
    );
    let cancel = Cancellation::default();
    cancel.cancel();
    assert_eq!(
        draft
            .complete_context_json(
                &context,
                &request("add 1 1"),
                QueryLimits::default(),
                &cancel
            )
            .unwrap_err()
            .kind,
        FailureKind::Cancelled
    );
    let filled = draft
        .replace_node(&context, "add 1 1", "2", &Cancellation::default())
        .unwrap();
    assert_eq!(
        filled
            .complete_context_json(
                &context,
                &request("add 1 1"),
                QueryLimits::default(),
                &Cancellation::default()
            )
            .unwrap_err()
            .kind,
        FailureKind::StaleIdentity
    );
    let mut req = request("add 1 1");
    req.candidates = vec!["2".into(); 129];
    assert_eq!(
        draft
            .complete_context_json(
                &context,
                &req,
                QueryLimits::default(),
                &Cancellation::default()
            )
            .unwrap_err()
            .kind,
        FailureKind::ResourceLimit
    );
    assert!(serde_json::from_str::<CompletionRequest>(r#"{"before":"1","extra":true}"#).is_err());
    let defaulted: CompletionRequest = serde_json::from_str(r#"{"before":"1"}"#).unwrap();
    assert!(defaulted.prefix.is_empty() && defaulted.candidates.is_empty());
}
