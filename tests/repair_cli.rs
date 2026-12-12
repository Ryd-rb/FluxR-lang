use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{fs, io::Write, process::Command};

#[test]
fn mismatched_types_come_from_the_checker() {
    use fluxr::structured::diagnostics::{DiagnosticRequest, diagnose_source};
    for (expr, expected) in [("add 1 true", "I64"), ("last true", "List")] {
        let report = diagnose_source(DiagnosticRequest {
            document: "example",
            source: &format!("fluxr 1\npub main @i ret {expr}"),
            expected_revision: None,
            max_json_bytes: 4096,
        })
        .unwrap();
        let context = report.context.unwrap();
        assert_eq!(context.declaration.as_deref(), Some("main"));
        assert_eq!(context.expected, expected);
        assert_eq!(context.received, "Bool");
        assert!(context.missing_operand_index.is_none());
    }
}

#[test]
fn repair_output_is_opt_in_pinned_and_all_or_nothing() {
    let path = std::env::temp_dir().join(format!("fluxr-repair-{}.fluxr", std::process::id()));
    let source = "fluxr 1\nfn text 0 list uint ret utf8 \"雪\"\r\npub main @i ret mul 3";
    fs::File::create_new(&path)
        .unwrap()
        .write_all(source.as_bytes())
        .unwrap();
    let pin = format!("{:x}", Sha256::digest(source));
    let run = |extra: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_fluxr-cli"))
            .arg("check-json")
            .arg(&path)
            .args(extra)
            .output()
            .unwrap()
    };
    let legacy = run(&[]);
    let old: Value = serde_json::from_slice(&legacy.stdout).unwrap();
    assert!(!legacy.status.success());
    assert_eq!(old["ok"], false);
    assert!(old.get("context").is_none());
    let repair = run(&["--repair", &pin, "4096"]);
    assert!(!repair.status.success());
    let report: Value = serde_json::from_slice(&repair.stdout).unwrap();
    assert_eq!(report["diagnostic"], old["diagnostic"]);
    assert_eq!(report["source"]["revision"], pin);
    assert_eq!(
        report["diagnostic"]["primary"]["span"]["start"],
        source.len()
    );
    assert_eq!(report["status"], "rejected");
    assert_eq!(report["context"]["missing_operand_index"], 2);
    let n = repair.stdout.len();
    assert_eq!(
        run(&["--repair", &pin, &n.to_string()]).stdout,
        repair.stdout
    );
    for budget in ["79", &(n - 1).to_string(), "65537"] {
        let too_small = run(&["--repair", &pin, budget]);
        assert!(!too_small.status.success());
        assert!(too_small.stdout.is_empty());
    }
    let corrected = format!("{source} 4");
    fs::write(&path, &corrected).unwrap();
    let stale = run(&["--repair", &pin, "4096"]);
    assert!(!stale.status.success());
    let stale: Value = serde_json::from_slice(&stale.stdout).unwrap();
    assert_eq!(stale["status"], "stale_source");
    assert!(stale["context"].is_null() && stale["diagnostic"].is_null());
    let pin = format!("{:x}", Sha256::digest(&corrected));
    let checked = run(&["--repair", &pin, "4096"]);
    assert!(checked.status.success());
    assert_eq!(
        serde_json::from_slice::<Value>(&checked.stdout).unwrap()["status"],
        "checked"
    );
    assert_eq!(run(&[]).stdout, b"{\"ok\":true}\n");
    fs::remove_file(path).unwrap();
}
