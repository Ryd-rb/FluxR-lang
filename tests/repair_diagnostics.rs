use fluxr::structured::{
    SourceDocument,
    diagnostics::{DiagnosticRequest, MAX_JSON_BYTES, diagnose_source},
};
use sha2::{Digest, Sha256};

fn report(source: &str) -> fluxr::structured::diagnostics::DiagnosticReport {
    diagnose_source(DiagnosticRequest {
        document: "test.fluxr",
        source,
        expected_revision: None,
        max_json_bytes: MAX_JSON_BYTES,
    })
    .unwrap()
}

#[test]
fn missing_operand_has_exact_owner_revision_and_recheckable_repair() {
    let source = "fluxr 1\npub main 0 int ret add 1";
    let old = SourceDocument::parse_named("test.fluxr", source).unwrap_err();
    assert!(!format!("{old:?}").contains("parser_context"));
    let report = report(source);
    assert_eq!(report.status, "rejected");
    let diagnostic = report.diagnostic.as_ref().unwrap();
    assert_eq!(
        diagnostic.to_json_limited(MAX_JSON_BYTES).unwrap(),
        old.diagnostic()
            .unwrap()
            .to_json_limited(MAX_JSON_BYTES)
            .unwrap()
    );
    let context = report.context.as_ref().unwrap();
    assert_eq!(context.declaration.as_deref(), Some("main"));
    assert_eq!(context.expected, "expression");
    assert_eq!(context.received, "end_of_input");
    assert_eq!(context.missing_operand_index, Some(2));
    assert_eq!(context.operand_count, Some(2));
    assert!(context.repair_hint.is_some());
    let primary = diagnostic.primary().unwrap();
    assert_eq!(
        (primary.span.start, primary.span.end),
        (source.len(), source.len())
    );
    assert_eq!(
        primary.source.revision,
        format!("{:x}", Sha256::digest(source.as_bytes()))
    );
    assert_eq!(self::report(&format!("{source} 2")).status, "checked");
    assert!(
        !serde_json::to_value(old.diagnostic().unwrap())
            .unwrap()
            .as_object()
            .unwrap()
            .contains_key("context")
    );
}

#[test]
fn nested_counts_unicode_and_incomplete_subtrees_do_not_guess_repairs() {
    let source = "fluxr 1\nfn text 0 list uint ret utf8 \"\u{96ea}\"\r\npub main 0 int do 0 1 if true 1 ret 1 1 bogus";
    let result = report(source);
    assert_eq!(result.status, "rejected");
    let primary = result.diagnostic.as_ref().unwrap().primary().unwrap();
    assert_eq!(&source[primary.span.start..primary.span.end], "bogus");
    assert_eq!(
        result.context.as_ref().unwrap().declaration.as_deref(),
        Some("main")
    );
    assert_eq!(result.context.as_ref().unwrap().missing_operand_index, None);
    let nested = report("fluxr 1\npub main 0 int do 0 1 if true 2 ret 1");
    assert_eq!(nested.context.as_ref().unwrap().containing_count, Some(2));
    assert_eq!(nested.context.as_ref().unwrap().expected, "statement");
    assert_eq!(nested.context.as_ref().unwrap().repair_hint, None);
    let subtree = report("fluxr 1\npub main 0 int ret add 1 call helper");
    assert_eq!(subtree.context.unwrap().missing_operand_index, None);
}

#[test]
fn stale_input_and_output_budgets_fail_closed() {
    let source = "fluxr 1\npub main 0 int ret add 1";
    let stale = diagnose_source(DiagnosticRequest {
        document: "x",
        source,
        expected_revision: Some(&"0".repeat(64)),
        max_json_bytes: MAX_JSON_BYTES,
    })
    .unwrap();
    assert_eq!(stale.status, "stale_source");
    assert!(stale.diagnostic.is_none());
    for budget in [0, 79, 80, 128, MAX_JSON_BYTES + 1] {
        assert!(
            diagnose_source(DiagnosticRequest {
                document: "x",
                source,
                expected_revision: None,
                max_json_bytes: budget
            })
            .is_err()
        );
    }
    let oversized = " ".repeat(8 * 1024 * 1024 + 1);
    assert!(
        diagnose_source(DiagnosticRequest {
            document: "x",
            source: &oversized,
            expected_revision: None,
            max_json_bytes: MAX_JSON_BYTES
        })
        .is_err()
    );
    let complete = report(source);
    let json = complete.to_json_limited(MAX_JSON_BYTES).unwrap();
    assert_eq!(complete.to_json_limited(json.len()).unwrap(), json);
    assert!(complete.to_json_limited(json.len() - 1).is_err());
}

#[test]
fn matched_nested_count_repair_and_checker_context_keep_admission() {
    let bad = "fluxr 1\npub main 0 int do 0 1 if true 2 ret 1";
    let fixed = "fluxr 1\npub main 0 int do 0 1 if true 1 ret 1 1 ret 2";
    assert_eq!(report(bad).status, "rejected");
    assert_eq!(report(fixed).status, "checked");
    let unary = report("fluxr 1\npub main 0 bool ret not");
    assert_eq!(unary.context.unwrap().missing_operand_index, Some(1));
    let count = report("fluxr 1\nrec Item 00");
    let context = count.context.unwrap();
    assert_eq!(context.declaration.as_deref(), Some("Item"));
    assert_eq!(context.expected, "canonical nonnegative count");
    let typed = report("fluxr 1\npub main 0 int ret true");
    assert_eq!(typed.status, "rejected");
    assert_eq!(typed.context.unwrap().declaration.as_deref(), Some("main"));
    assert_eq!(report("fluxr 1\npub main 0 int ret 1").status, "checked");
}
