#![cfg(all(feature = "native-runtime", not(target_arch = "wasm32")))]

use fluxr::structured::Module;
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    path::PathBuf,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

fn source(mode: &str) -> String {
    let (audio, draws, action) = match mode {
        "mesh" | "first_mesh" => (
            "false",
            "(list #Draw (tag Draw.Mesh (new Placement 0 (new Point 0 0 0) 0 1000000 false (new Point 0 1 0))))",
            "s",
        ),
        "trap" => ("false", "(list #Draw)", "(/ 1 (field input arg))"),
        "draw" => ("false", "(list #Draw (tag Draw.Bad))", "s"),
        "audio" => ("true", "(list #Draw)", "s"),
        _ => ("false", "(list #Draw)", "s"),
    };
    let condition = if mode == "first_mesh" {
        "true"
    } else {
        "(== (field input action) 1)"
    };
    let levels = if mode == "audio_mix" {
        "(list i64 1000)"
    } else {
        "(list i64)"
    };
    format!(
        r#"v2
      (rec Settings title:i64 w:i64 h:i64 samples:i64 audio:bool)
      (rec Input w:i64 h:i64 dpi:f32 dt:f32 x:i64 y:i64 dx:f32 dy:f32 wheel:f32 click:bool drag:bool esc:bool back:bool enter:bool text:[i64] action:i64 arg:i64)
      (rec Point x:i64 y:i64 z:i64)
      (rec Placement asset:i64 at:Point yaw:i64 scale:i64 ground:bool light:Point)
      (enum Draw Clear:i64 A B C D E F G Mesh:Placement Bad)
      (rec Mix levels:[i64] cues:[i64])
      (rec Frame state:i64 draws:[#Draw] audio:Mix marker:i64)
      (pub open_window () Settings = (new Settings 0 256 256 1 {audio}))
      (pub app_init (args:[i64]) i64 = 0)
      (pub app_frame (s:i64 input:Input) Frame ()
        (if {condition} ((ret (new Frame {action} {draws} (new Mix {levels} (list i64)) 0))))
        (ret (new Frame s (list #Draw) (new Mix (list i64) (list i64)) 0)))
    "#
    )
}

#[test]
fn native_failure_fixtures_are_checked_programs() {
    for mode in [
        "normal",
        "mesh",
        "first_mesh",
        "trap",
        "draw",
        "audio",
        "audio_mix",
    ] {
        Module::compile_compact(&source(mode)).unwrap_or_else(|error| panic!("{mode}: {error}"));
    }
    assert!(Module::compile_compact("v2 (malformed").is_err());
}

// Every generated file is test-owned, outside the source tree. No image is
// requested, inspected, compared, hashed or asserted by this regression.
fn fixture(mode: &str) -> PathBuf {
    let root: PathBuf = std::env::temp_dir().join(format!(
        "fluxr-native-failure-{}-{mode}",
        std::process::id()
    ));
    fs::create_dir(&root).expect("new test-owned fixture directory");
    let program = if mode == "malformed" {
        "v2 (malformed".to_owned()
    } else {
        source(mode).replace(
            "pub app_init",
            if mode == "initialization" {
                "pub initial_state"
            } else {
                "pub app_init"
            },
        )
    };
    for (name, text) in [
        ("program.fxn", program.as_str()),
        ("program.list", "program.fxn\n"),
        ("titles.txt", "Failure regression\n"),
        ("text.txt", ""),
        (
            "app.json",
            r#"{"program":"program.list","titles":"titles.txt","text":"text.txt","assets":"assets","audio":"absent.tsv"}"#,
        ),
    ] {
        fs::write(root.join(name), text).unwrap();
    }
    root
}

fn cleanup(root: &std::path::Path) {
    for name in [
        "program.fxn",
        "program.list",
        "titles.txt",
        "text.txt",
        "app.json",
    ] {
        fs::remove_file(root.join(name)).unwrap();
    }
    fs::remove_dir(root).unwrap();
}

#[test]
fn parse_and_initialization_fail_before_native_window_start() {
    for mode in ["malformed", "initialization"] {
        let root = fixture(mode);
        let loaded = fluxr::native_runtime::Application::load(&root.join("app.json"), |_| {
            Ok(Module::compile_compact(&fs::read_to_string(
                root.join("program.fxn"),
            )?)?)
        });
        if mode == "malformed" {
            assert!(loaded.is_err());
        } else {
            let error = loaded.unwrap().run(vec![], None).unwrap_err();
            assert!(error.to_string().contains("app_init"), "{error}");
        }
        cleanup(&root);
    }
}

fn execute(mode: &str, request: &str) -> std::process::Output {
    let root = fixture(mode);
    let mut child = Command::new(env!("CARGO_BIN_EXE_fluxr-cli"))
        .args(["structured", "app"])
        .arg(root.join("app.json"))
        .arg("--mcp")
        .arg(&root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    if mode == "transport" {
        // Force the pending frame's response to fail without changing gameplay.
        drop(child.stdout.take());
    }
    child
        .stdin
        .take()
        .unwrap()
        .write_all(request.as_bytes())
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if child.try_wait().unwrap().is_some() {
            break;
        }
        if Instant::now() >= deadline {
            child.kill().unwrap();
            let output = child.wait_with_output().unwrap();
            panic!(
                "native loop timed out: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let output = child.wait_with_output().unwrap();
    if let Some(directory) = std::env::var_os("FLUXR_NATIVE_FAILURE_EVIDENCE") {
        let directory = PathBuf::from(directory);
        assert!(
            directory.is_absolute(),
            "evidence directory must be absolute"
        );
        fs::create_dir_all(&directory).unwrap();
        fs::write(directory.join(format!("{mode}.stdout.log")), &output.stdout).unwrap();
        fs::write(directory.join(format!("{mode}.stderr.log")), &output.stderr).unwrap();
        fs::write(
            directory.join(format!("{mode}.status.txt")),
            output.status.to_string(),
        )
        .unwrap();
    }
    cleanup(&root);
    output
}

#[test]
#[ignore = "real native window: run explicitly on a supported graphics target"]
fn real_window_failures_exit_unsuccessfully_and_reply_once() {
    let frame = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"app_frame","arguments":{"action":1}}}).to_string() + "\n";
    for (mode, stage, cause) in [
        ("mesh", "render_prepare", "unknown mesh index"),
        ("first_mesh", "render_prepare", "unknown mesh index"),
        ("trap", "vm", "invalid or overflowing integer arithmetic"),
        ("draw", "render_prepare", "invalid draw effect"),
        ("audio", "audio_prepare", "audio catalog is missing"),
        (
            "audio_mix",
            "audio_prepare",
            "audio mix does not match the catalog",
        ),
    ] {
        let warmup =
            json!({"jsonrpc":"2.0","id":0,"method":"tools/call","params":{"name":"app_frame"}})
                .to_string()
                + "\n";
        let requests = if matches!(mode, "mesh" | "trap" | "draw") {
            warmup + &frame
        } else {
            frame.clone()
        };
        let output = execute(mode, &requests);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "{mode}: {stderr}");
        assert!(stderr.contains(cause), "{mode}: {stderr}");
        let all_replies: Vec<Value> = String::from_utf8(output.stdout)
            .unwrap()
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .collect();
        if matches!(mode, "mesh" | "trap" | "draw") {
            assert!(
                all_replies
                    .iter()
                    .any(|reply| reply["id"] == 0 && reply.get("result").is_some()),
                "{mode}: {all_replies:?}; {stderr}"
            );
        }
        let replies: Vec<_> = all_replies
            .iter()
            .filter(|reply| reply["id"] == 1)
            .collect();
        assert_eq!(replies.len(), 1, "{mode}: {replies:?}; {stderr}");
        assert_eq!(replies[0]["error"]["code"], -32603);
        assert_eq!(replies[0]["error"]["data"]["stage"], stage);
        assert_eq!(replies[0]["error"]["data"]["committed"], false);
        if matches!(mode, "mesh" | "trap" | "draw") {
            assert!(
                replies[0]["error"]["data"]["committed_tick"]
                    .as_u64()
                    .unwrap()
                    >= 1
            );
        }
        assert!(
            replies[0]["error"]["message"]
                .as_str()
                .unwrap()
                .contains(cause)
        );
        if mode == "trap" {
            assert_eq!(replies[0]["error"]["data"]["export"], "app_frame");
        }
    }
    let close = json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"app_close"}})
        .to_string()
        + "\n";
    let output = execute("normal", &close);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("closed"));
    assert!(!execute("malformed", "").status.success());
    let output = execute("transport", &frame);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("inspection_reply"));
    // Rust's main -> Result boundary prints Debug, while inspection uses Display.
    assert!(String::from_utf8_lossy(&output.stderr).contains("committed: true"));
    assert!(String::from_utf8_lossy(&output.stderr).contains("committed_tick: Some("));
}
