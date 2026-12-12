use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::process::Command;

const FILE: &str = "tests/fixtures/edit_context_chain.fluxr";
const ORIGINAL: &str = include_str!("fixtures/edit_context_chain.fluxr");

#[test]
fn inspect_blocks_then_prepare_structural_edits_without_writing_the_source() {
    let cli = env!("CARGO_BIN_EXE_fluxr-cli");
    let pin = format!("{:x}", Sha256::digest(ORIGINAL));
    let key = r#"{"name":"score"}"#;
    let inspect = |pin: &str| {
        Command::new(cli)
            .args(["edit-context", FILE, key, "--blocks", pin])
            .output()
            .unwrap()
    };
    let out = inspect(&pin);
    assert!(out.status.success(), "{:?}", out.stderr);
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["source"]["revision"], pin);
    assert_eq!(report["blocks"][0][2], 2);
    assert_eq!(report["truncated"], false);
    assert!(inspect("stale").stdout.is_empty());
    let edit = |pin: &str, edit: Value| {
        Command::new(cli)
            .args(["edit-structure", FILE, key, pin, &edit.to_string()])
            .output()
            .unwrap()
    };
    let insert = json!({"insert":[0,1,"next n"]});
    let changed = edit(&pin, insert.clone());
    assert!(changed.status.success(), "{:?}", changed.stderr);
    let updated = String::from_utf8(changed.stdout).unwrap();
    assert_eq!(
        updated.split_whitespace().collect::<Vec<_>>(),
        ORIGINAL
            .replace("n 2 set", "n 3 set")
            .replace("x ret add n", "x next n ret add n")
            .split_whitespace()
            .collect::<Vec<_>>()
    );
    let old = "do @i n 2 set n call step 1 x ret add n 1";
    assert_eq!(
        edit(&pin, json!({"implementation":"ret x"})).stdout,
        ORIGINAL.replace(old, "ret x").as_bytes()
    );
    for (revision, bad) in [
        ("stale", insert),
        (&pin[..], json!({"insert":[0,1,"next n next n"]})),
        (&pin, json!({"delete":[0,1]})),
        (&pin, json!({"body":"ret x"})),
        (&pin, json!({"block":[0,["ret missing"]]})),
        (&pin, json!({"implementation":"do @i x 1 ret x"})),
    ] {
        let result = edit(revision, bad);
        assert!(!result.status.success() && result.stdout.is_empty());
    }
    assert_eq!(std::fs::read(FILE).unwrap(), ORIGINAL.as_bytes());
}
