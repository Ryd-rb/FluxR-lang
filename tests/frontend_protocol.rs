use fluxr::{
    runtime::{EmbeddedSource, Runtime},
    structured::{SourceDocument, frontend::*},
};
use serde_json::{Value, json};

fn request(operation: &str, documents: Value) -> Value {
    let bytes =
        serde_json::to_vec(&json!({"protocol":1,"operation":operation,"documents":documents}))
            .unwrap();
    serde_json::from_slice(&handle_json(&bytes)).unwrap()
}

fn expand(case: &Value) -> String {
    let mut source = case["source"].as_str().unwrap().to_string();
    for i in 0..case["count"].as_u64().unwrap_or(0) {
        source.push_str(
            &case["repeat"]
                .as_str()
                .unwrap()
                .replace("{index}", &i.to_string()),
        );
    }
    source.push_str(case["suffix"].as_str().unwrap_or(""));
    for _ in 0..case["suffix_count"].as_u64().unwrap_or(0) {
        source.push_str(case["suffix_repeat"].as_str().unwrap());
    }
    source
}

#[test]
fn frozen_corpus_matches_direct_reader_checker_and_runtime_installation() {
    // Deep rejected syntax needs the same ample stack as the existing parser tests.
    std::thread::Builder::new()
        .stack_size(16 * 1024 * 1024)
        .spawn(|| {
            let cases: Vec<Value> =
                serde_json::from_str(include_str!("../tools/unified_tests/frontend_corpus.json"))
                    .unwrap();
            for case in cases {
                let source = expand(&case);
                let name = case["name"].as_str().unwrap();
                let checked = SourceDocument::parse_named(name, &source).and_then(|d| d.compile());
                assert_eq!(
                    checked.is_ok(),
                    case["accepted"].as_bool().unwrap(),
                    "{name}: {checked:?}"
                );
                let result = request("check", json!([{"document":name,"source":source}]));
                assert_eq!(result["ok"], checked.is_ok(), "{name}: {result}");
                let runtime = Runtime::new();
                let installed = if name == "native-boundaries" {
                    let document = SourceDocument::parse(&source).unwrap();
                    runtime.install_embedded(EmbeddedSource {
                        name: "corpus",
                        source: Box::leak(source.clone().into_boxed_str()),
                        native_digest: Box::leak(document.native_digest.into_boxed_str()),
                    })
                } else {
                    runtime.install("corpus", None, &source)
                };
                assert_eq!(
                    installed.is_ok(),
                    checked.is_ok(),
                    "runtime {name}: {installed:?}"
                );
                if let Ok(module) = checked {
                    let doc = SourceDocument::parse_named(name, &source).unwrap();
                    assert_eq!(
                        result["documents"][0]["exports"],
                        serde_json::to_value(module.export_signatures()).unwrap(),
                        "{name}"
                    );
                    assert_eq!(result["documents"][0]["native_digest"], doc.native_digest);
                    let spans: Vec<_> = doc
                        .native_spans
                        .iter()
                        .map(|s| json!({"start":s.start,"end":s.end}))
                        .collect();
                    assert_eq!(result["documents"][0]["native_spans"], json!(spans));
                    assert_eq!(doc.compile().unwrap().encode(), module.encode());
                    assert_eq!(
                        request("check", json!([{"document":name,"source":source}])),
                        result,
                        "deterministic {name}"
                    );
                } else {
                    assert_eq!(result["documents"], json!([]));
                    if source.len() <= MAX_SOURCE_BYTES {
                        assert_eq!(
                            result["diagnostic"],
                            serde_json::to_value(checked.unwrap_err().diagnostic()).unwrap(),
                            "{name}"
                        );
                    }
                }
            }
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn strict_framing_versions_and_atomic_batch_failures() {
    for input in [
        r#"{"protocol":1,"protocol":1,"operation":"contract","documents":[]}"#,
        r#"{"protocol":1,"operation":"contract","documents":[],"unknown":0}"#,
        r#"{"protocol":1,"operation":"check","documents":[{"document":"a","document":"b","source":"fluxr 1\n"}]}"#,
        r#"{"protocol":1,"operation":"check","documents":[{"document":"a","source":"fluxr 1\n","unknown":0}]}"#,
        r#"{"protocol":2,"operation":"contract","documents":[]}"#,
        r#"{"protocol":1,"operation":"execute","documents":[]}"#,
        r#"{"protocol":1,"operation":"contract","documents":[]} {}"#,
        "{",
        "[]",
    ] {
        let result: Value = serde_json::from_slice(&handle_json(input.as_bytes())).unwrap();
        assert_eq!(result["status"], "error", "{input}");
        assert_eq!(result["ok"], false);
        assert_eq!(result["documents"], json!([]));
    }
    let result = request(
        "check",
        json!([
            {"document":"good","source":"fluxr 1\npub main 0 int ret 1"},
            {"document":"bad","source":"fluxr 1\npub main 0 int ret true"}
        ]),
    );
    assert_eq!(result["status"], "rejected");
    assert_eq!(result["documents"], json!([]));
    assert_eq!(result["diagnostic"]["code"], "FLX-TYPE-MISMATCH");
}

#[test]
fn parse_is_unchecked_and_exposes_no_checked_exports() {
    let source = "fluxr 1\npub main 0 int ret true";
    let parsed = request("parse", json!([{"document":"draft","source":source}]));
    assert_eq!(parsed["status"], "unchecked");
    assert_eq!(parsed["documents"][0]["exports"], json!({}));
    assert_eq!(
        request("check", json!([{"document":"draft","source":source}]))["ok"],
        false
    );
}

#[test]
fn aggregate_document_input_and_output_budgets_are_fail_closed() {
    for documents in [
        json!([]),
        json!(vec![json!({"document":"same","source":"fluxr 1\n"}); 257]),
        json!([{"document":"x".repeat(257),"source":"fluxr 1\n"}]),
        json!([{"document":"a","source":"fluxr 1\n"},{"document":"a","source":"fluxr 1\n"}]),
        json!([{"document":"a","source":" ".repeat(MAX_SOURCE_BYTES/2+1)},
               {"document":"b","source":" ".repeat(MAX_SOURCE_BYTES/2+1)}]),
    ] {
        assert_eq!(request("check", documents)["status"], "error");
    }
    assert!(handle_json(&vec![b' '; MAX_REQUEST_BYTES + 1]).len() < 1024);
    // Valid bounded sources can still exceed the aggregate metadata budget.
    let mut source = String::from("fluxr 1\n");
    for i in 0..512 {
        source.push_str(&format!("pub f{i:060} 0 unit ret unit\n"));
    }
    let documents: Vec<_> = (0..100)
        .map(|i| json!({"document":i.to_string(),"source":source}))
        .collect();
    let result = request("check", json!(documents));
    assert_eq!(result["status"], "error", "{result}");
    assert_eq!(result["documents"], json!([]));
    assert!(serde_json::to_vec(&result).unwrap().len() <= MAX_RESPONSE_BYTES);
}

#[test]
#[ignore = "explicit measurement, not a latency gate"]
fn frontend_warm_check_latency() {
    let source = "fluxr 1\npub main 0 int ret add 1 2";
    let make = || Request {
        protocol: 1,
        operation: Operation::Check,
        documents: vec![DocumentInput {
            document: "latency.fluxr".into(),
            source: source.into(),
        }],
    };
    for _ in 0..20 {
        assert!(evaluate(make()).ok);
    }
    let start = std::time::Instant::now();
    for _ in 0..2000 {
        assert!(std::hint::black_box(evaluate(make())).ok);
    }
    println!(
        "FRONTEND_LATENCY_JSON={}",
        json!({
        "profile":"debug", "iterations":2000, "source":source,
        "in_process_mean_microseconds":start.elapsed().as_secs_f64()*1e6/2000.0,
        "scope":"request allocation, exact-byte parse/check and metadata; excludes process startup and JSON"})
    );
}
