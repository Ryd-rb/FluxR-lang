use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::process::Command;

const FILE: &str = "tests/fixtures/typed_holes.fluxr";
const ORIGINAL: &str = include_str!("fixtures/typed_holes.fluxr");
const KEY: &str = r#"{"name":"scalar"}"#;

fn query(pin: &str, request: Value) -> std::process::Output {
    inspect("--complete", pin, request)
}

fn inspect(option: &str, pin: &str, request: Value) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_fluxr-cli"))
        .args(["edit-context", FILE, KEY, option, pin, &request.to_string()])
        .output()
        .unwrap()
}

#[test]
fn short_projection_retains_checked_terms_and_marks_incomplete_knowledge() {
    let pin = format!("{:x}", Sha256::digest(ORIGINAL));
    for prefix in ["", "co", "count", "no_example"] {
        let request = json!({"before":"0","prefix":prefix});
        let long = query(&pin, request.clone());
        let short = inspect("--suggest", &pin, request);
        assert!(short.status.success(), "{:?}", short.stderr);
        assert!(short.stdout.len() < long.stdout.len());
        let full: Value = serde_json::from_slice(&long.stdout).unwrap();
        let brief: Value = serde_json::from_slice(&short.stdout).unwrap();
        for field in [
            "analysis_only",
            "incomplete",
            "expected_type",
            "source",
            "truncated",
        ] {
            assert_eq!(brief[field], full[field]);
        }
        assert_eq!(brief["analysis_only"], true);
        assert_eq!(brief["incomplete"], true);
        assert_eq!(brief["hard_mask"], false);
        assert_eq!(brief["next"], full["prefix"]["next_characters"]);
        assert_eq!(brief["eos"], prefix == "count");
        let texts: Vec<_> = full["suggestions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|x| &x["text"])
            .collect();
        assert_eq!(brief["examples"], json!(texts));
        if prefix == "no_example" {
            assert!(texts.is_empty());
        }
    }
}

#[test]
fn completions_are_deterministic_pinned_and_checked_by_the_ordinary_editor() {
    let pin = format!("{:x}", Sha256::digest(ORIGINAL));
    let request = json!({
        "before": "0", "prefix": "c",
        "candidates": ["call offset 1 count", "call offset 1 flag", "count", "grid"]
    });
    let output = query(&pin, request.clone());
    assert!(output.status.success(), "{:?}", output.stderr);
    assert_eq!(output.stdout, query(&pin, request).stdout);
    let view: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(view["analysis_only"], true);
    assert_eq!(view["prefix"]["hard_mask"], false);
    assert_eq!(view["prefix"]["exhaustive"], false);
    let terms: Vec<_> = view["suggestions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["text"].as_str().unwrap())
        .collect();
    assert!(terms.contains(&"count"));
    assert!(terms.contains(&"call offset 1 count"));
    assert!(!terms.contains(&"call offset 1 flag"));
    for text in terms {
        assert!(text.starts_with('c'));
        let edited = Command::new(env!("CARGO_BIN_EXE_fluxr-cli"))
            .args([
                "edit-node",
                FILE,
                KEY,
                &pin,
                &json!(["0", text]).to_string(),
            ])
            .output()
            .unwrap();
        assert!(edited.status.success(), "{:?}", edited.stderr);
        assert_eq!(
            edited.stdout,
            ORIGINAL
                .replacen("ret 0", &format!("ret {text}"), 1)
                .as_bytes()
        );
    }
    assert_eq!(std::fs::read(FILE).unwrap(), ORIGINAL.as_bytes());
}

#[test]
fn stale_invented_and_oversized_queries_do_not_emit_partial_results() {
    let pin = format!("{:x}", Sha256::digest(ORIGINAL));
    let valid = json!({"before":"0"});
    let direct = query(&pin, valid.clone());
    assert!(direct.status.success(), "{:?}", direct.stderr);
    assert!(!query("stale", valid).status.success());
    for bad in [
        json!({}),
        json!({"before":"ret 0"}),
        json!({"before":"missing"}),
        json!({"before":"0","grant":true}),
        json!({"before":"0","prefix":"x".repeat(16*1024)}),
        json!({"before":"0","candidates":vec!["count";129]}),
    ] {
        let output = query(&pin, bad);
        assert!(
            !output.status.success() && output.stdout.is_empty(),
            "unexpected reply {:?}",
            output.stdout
        );
    }
}
