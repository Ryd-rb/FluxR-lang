use serde_json::{Value, json};
use std::process::Command;

const FILE: &str = "tests/fixtures/edit_context_chain.fluxr";
const KEY: &str = r#"{"name":"score"}"#;

fn inspect(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_fluxr-cli"))
        .args(["edit-context", FILE, KEY])
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn agent_defaults_to_brief_and_expands_only_at_the_inspected_revision() {
    let brief = inspect(&["--agent"]);
    assert!(brief.status.success(), "{:?}", brief.stderr);
    assert_eq!(inspect(&["--brief"]).stdout, brief.stdout);
    let base: Value = serde_json::from_slice(&brief.stdout).unwrap();
    let full: Value = serde_json::from_slice(&inspect(&[]).stdout).unwrap();
    assert_eq!(base["source"], full["source"]);
    // One behavioral revision covers the root and its transitive dependencies.
    assert_eq!(full["behavior_requires"].as_object().unwrap().len(), 1);
    assert!(base.get("behavior_requires").is_none());
    let pin = base["source"]["revision"].as_str().unwrap();
    let query = json!({"callables":[{"name":"step"}],"local_types":true}).to_string();
    let expanded = inspect(&["--agent", pin, &query]);
    assert!(expanded.status.success(), "{:?}", expanded.stderr);
    assert_eq!(expanded.stdout, inspect(&["--agent", pin, &query]).stdout);
    let view: Value = serde_json::from_slice(&expanded.stdout).unwrap();
    assert_eq!(view["analysis_only"], true);
    assert_eq!(view["source"], base["source"]);
    assert_eq!(view["truncated"], false);
    assert!(view.to_string().contains("step"));
    assert!(!view.to_string().contains("ret add call"));
    let surrounding = inspect(&["--agent", pin, r#"{"surrounding":{"name":"step"}}"#]);
    let view: Value = serde_json::from_slice(&surrounding.stdout).unwrap();
    assert_eq!(
        view["declaration"],
        include_str!("fixtures/edit_context_chain.fluxr")
            .lines()
            .nth(2)
            .unwrap()
    );
    for args in [
        vec!["--agent", "stale", &query],
        vec!["--brief", pin, &query],
        vec!["--agent", pin, r#"{"unexpected":true}"#],
        vec!["--agent", pin, r#"{"callables":[{"name":"missing"}]}"#],
        vec![
            "--agent",
            pin,
            r#"{"callables":[{"name":"step"},{"name":"step"}]}"#,
        ],
    ] {
        let failed = inspect(&args);
        assert!(
            !failed.status.success() && failed.stdout.is_empty(),
            "{args:?}"
        );
    }
}
