use fluxr::{
    native_runtime::game_renderer::Renderer,
    structured::{SourceDocument, Value},
};
use fluxr_game_host::{Host, manifest::Manifest};
use serde_json::{Value as Json, json};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, Instant},
};

const SOURCE: &str = include_str!("../examples/minimal/game.fluxr");
const MANIFEST: &str = include_str!("../examples/minimal/game.json");
const CATALOG: &str = include_str!("../examples/minimal/assets/catalog.json");
static NEXT: AtomicU64 = AtomicU64::new(1);

// Test inputs and process logs are retained outside verified source. Tests do
// not recursively delete anything; the task owner inventories final outputs.
fn fixture(source: &str, change: impl FnOnce(&mut Json)) -> PathBuf {
    let root = PathBuf::from(
        std::env::var_os("FLUXR_GAME_TEST_ROOT").expect("set external FLUXR_GAME_TEST_ROOT"),
    );
    assert!(root.is_absolute());
    fs::create_dir_all(&root).unwrap();
    assert!(
        !root.canonicalize().unwrap().starts_with(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .canonicalize()
                .unwrap()
        )
    );
    let root = root.join(format!(
        "fixture-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir(&root).unwrap();
    fs::create_dir(root.join("assets")).unwrap();
    fs::write(root.join("game.fluxr"), source).unwrap();
    fs::write(root.join("assets/catalog.json"), CATALOG).unwrap();
    let mut manifest: Json = serde_json::from_str(MANIFEST).unwrap();
    change(&mut manifest);
    fs::write(
        root.join("game.json"),
        serde_json::to_vec_pretty(&manifest).unwrap(),
    )
    .unwrap();
    root.join("game.json")
}

#[test]
fn consecutive_sessions_release_resources_and_pin_prepared_code() {
    let path = fixture(SOURCE, |_| {});
    let mut host = Host::new();
    let mut first = host.load(&path).unwrap();
    assert!(matches!(host.load(&path), Err(e) if e.code == "active_session"));
    let old = first.resource_handle();
    let world = first.world.pin().world_id.clone();
    let session = first.world.pin().session_id.clone();
    let mut prepared = first.code.prepare(first.limits()).unwrap();
    // Editing the disk source after admission cannot change this generation.
    fs::write(
        path.with_file_name("game.fluxr"),
        SOURCE.replace("ret 0", "ret 40"),
    )
    .unwrap();
    let mut renderer = Renderer::default();
    for tick in 1..=3 {
        first.begin_step([0.; 4]).unwrap();
        let candidate = prepared.evaluate(&first.world).unwrap();
        renderer.validate(&candidate.draws).unwrap();
        let close = first.world.commit(candidate).unwrap();
        assert_eq!(close, tick == 3);
        assert_eq!(first.world.tick(), tick);
        assert_eq!(first.world.state(), &Value::I64(tick as i64));
    }
    drop(prepared);
    first.stop();
    first.stop();
    assert_eq!(first.retained_resource_bytes(), 0);
    assert_eq!(
        first.validate_resource(old).unwrap_err().code,
        "game_expired_session"
    );
    let mut retired = first.code.prepare(first.limits()).unwrap();
    assert!(matches!(retired.evaluate(&first.world), Err(e) if e.code == "stopped"));
    let mut second = host.load(&path).unwrap();
    assert_ne!(world, second.world.pin().world_id);
    assert_eq!(session, second.world.pin().session_id);
    assert_eq!(second.world.state(), &Value::I64(40));
    assert_eq!(
        second.validate_resource(old).unwrap_err().code,
        "game_foreign_world"
    );
    let handle = second.resource_handle();
    host.shutdown();
    host.shutdown();
    assert_eq!(
        second.validate_resource(handle).unwrap_err().code,
        "game_expired_session"
    );
    assert!(second.begin_step([0.; 4]).is_err());
    assert!(matches!(host.load(&path), Err(e) if e.code == "shutdown"));
    second.stop();
}

#[test]
fn structured_admission_failures_leave_host_available() {
    let mut host = Host::new();
    let cases: Vec<(&str, String, Json)> = vec![
        ("checked", "fluxr 1\npub broken".into(), json!({})),
        (
            "entry_signature",
            SOURCE.replace(
                "pub game_init 0 int ret 0",
                "pub game_init 1 arg int int ret arg",
            ),
            json!({}),
        ),
        (
            "capability",
            SOURCE.into(),
            json!({"required_capabilities":["render.primitives", "game_physics_impulse"]}),
        ),
        (
            "capability",
            SOURCE.into(),
            json!({"required_capabilities":["render.primitives"]}),
        ),
        (
            "asset_root",
            SOURCE.into(),
            json!({"asset_root":"../escape"}),
        ),
        ("asset_root", SOURCE.into(), json!({"asset_root":"absent"})),
        (
            "native_identity",
            SOURCE.into(),
            json!({"native_identity":"changed-native-extension"}),
        ),
        (
            "incompatible",
            SOURCE.into(),
            json!({"abi_version":"future-abi"}),
        ),
        ("limit", SOURCE.into(), json!({"frame_instructions":0})),
        (
            "limit",
            SOURCE.into(),
            json!({"state_schema_id":"not-versioned"}),
        ),
        ("manifest", SOURCE.into(), json!({"unknown":true})),
    ];
    for (code, source, changes) in cases {
        let path = fixture(&source, |m| {
            m.as_object_mut()
                .unwrap()
                .extend(changes.as_object().unwrap().clone())
        });
        match host.load(&path) {
            Ok(_) => panic!("expected {code}"),
            Err(error) => {
                assert_eq!(error.code, code, "{error}");
                assert!(!error.committed);
                println!("ADMISSION {}", serde_json::to_string(&error).unwrap());
            }
        }
    }
    let native = "pub fn stale() {}";
    let source = format!("{SOURCE}\nrust {}\n{native}\n", native.len());
    let path = fixture(&source, |_| {});
    assert!(matches!(host.load(&path), Err(e) if e.code == "native_identity"));
    let valid = fixture(SOURCE, |_| {});
    host.load(&valid).unwrap().stop();
    let duplicate =
        fs::read_to_string(&valid)
            .unwrap()
            .replacen('{', "{\"manifest_version\":1,", 1);
    fs::write(&valid, duplicate).unwrap();
    assert!(matches!(Manifest::load(&valid), Err(e) if e.code == "manifest"));
}

#[test]
fn frame_trap_and_rejected_render_retain_committed_state() {
    let mut host = Host::new();
    let path = fixture(&SOURCE.replace("add state 1", "div 1 sub 1 state"), |_| {});
    let mut game = host.load(&path).unwrap();
    let mut prepared = game.code.prepare(game.limits()).unwrap();
    game.begin_step([0.; 4]).unwrap();
    let frame = prepared.evaluate(&game.world).unwrap();
    Renderer::default().validate(&frame.draws).unwrap();
    game.world.commit(frame).unwrap();
    game.begin_step([0.; 4]).unwrap();
    let fault = match prepared.evaluate(&game.world) {
        Err(e) => e,
        Ok(_) => panic!("expected trap"),
    };
    assert_eq!(fault.code, "execution");
    assert_eq!(fault.committed_tick, 1);
    assert!(!fault.committed);
    assert_eq!(game.world.state(), &Value::I64(1));
    assert_eq!(game.world.tick(), 1);
    drop(prepared);
    game.stop();

    let path = fixture(
        &SOURCE.replace("1084293119", "sub 1084293119 mul state 1084293120"),
        |_| {},
    );
    let mut game = host.load(&path).unwrap();
    let mut prepared = game.code.prepare(game.limits()).unwrap();
    let mut renderer = Renderer::default();
    game.begin_step([0.; 4]).unwrap();
    let first = prepared.evaluate(&game.world).unwrap();
    renderer.validate(&first.draws).unwrap();
    game.world.commit(first).unwrap();
    game.begin_step([0.; 4]).unwrap();
    let rejected = prepared.evaluate(&game.world).unwrap();
    assert!(renderer.validate(&rejected.draws).is_err());
    drop(rejected);
    assert_eq!(game.world.state(), &Value::I64(1));
    assert_eq!(game.world.tick(), 1);
}

#[test]
fn candidates_cannot_cross_sessions_or_replay_and_shutdown_invalidates_them() {
    let path = fixture(SOURCE, |_| {});
    let mut host = Host::new();
    let mut game = host.load(&path).unwrap();
    let mut prepared = game.code.prepare(game.limits()).unwrap();
    game.begin_step([0.; 4]).unwrap();
    let old = prepared.evaluate(&game.world).unwrap();
    let replay = prepared.evaluate(&game.world).unwrap();
    game.world.commit(old).unwrap();
    assert!(matches!(game.world.commit(replay), Err(e) if e.code == "stale_result"));
    let cross = prepared.evaluate(&game.world).unwrap();
    drop(prepared);
    game.stop();
    let mut next = host.load(&path).unwrap();
    assert!(matches!(next.world.commit(cross), Err(e) if e.code == "stale_result"));
    let mut prepared = next.code.prepare(next.limits()).unwrap();
    let mut other_host = Host::new();
    let other = other_host.load(&path).unwrap();
    assert!(matches!(prepared.evaluate(&other.world), Err(e) if e.code == "code_identity"));
    let pending = prepared.evaluate(&next.world).unwrap();
    host.shutdown();
    assert!(matches!(next.world.commit(pending), Err(e) if e.code == "stopped"));
}

#[test]
fn schema_identity_cannot_silently_change_its_descriptor() {
    let path = fixture(SOURCE, |_| {});
    let mut host = Host::new();
    host.load(&path).unwrap().stop();
    let boolean = "fluxr 1\nenum Draw 1 Clear int\nrec Frame 3 state bool draws list enum Draw close bool\npub game_init 0 bool ret false\npub game_frame 1 state bool record Frame ret new Frame 3 true list enum Draw 0 true";
    let path = fixture(boolean, |_| {});
    assert!(matches!(host.load(&path), Err(e) if e.code == "state_schema"));
    let path = fixture(&boolean.replace("ret false", "ret eq div 1 0 0"), |_| {});
    // Schema rejection wins over an initializer trap: no checked initializer
    // may run until the complete descriptor has been admitted.
    assert!(matches!(host.load(&path), Err(e) if e.code == "state_schema"));
    let path = fixture(boolean, |m| {
        m["state_schema_id"] = json!("boolean-state@v1")
    });
    host.load(&path).unwrap().stop();
}

#[test]
fn source_and_native_call_budgets_reject_before_state_commit() {
    let path = fixture(&format!("{SOURCE}{}", " ".repeat(8 * 1024 * 1024)), |_| {});
    let mut host = Host::new();
    assert!(matches!(host.load(&path), Err(e) if e.code == "limit"));
    let source = SOURCE.replace(
        "do 1 axes list float 2\n  set axes host game_input_snapshot list float 0",
        &format!(
            "do 1 axes list float 258\n{}",
            "set axes host game_input_snapshot list float 0\n".repeat(257)
        ),
    );
    let path = fixture(&source, |_| {});
    let game = host.load(&path).unwrap();
    assert!(game.begin_step([f32::NAN, 0., 0., 0.]).is_err());
    game.begin_step([0.; 4]).unwrap();
    let mut prepared = game.code.prepare(game.limits()).unwrap();
    let fault = match prepared.evaluate(&game.world) {
        Err(e) => e,
        Ok(_) => panic!("expected native call quota"),
    };
    assert!(fault.message.contains("game_busy"), "{fault}");
    assert_eq!(game.world.tick(), 0);
    assert_eq!(game.world.state(), &Value::I64(0));
}

#[test]
fn corrected_entry_bundle_semantics_and_legacy_reader_remain_available() {
    let current = "fluxr 1\npub minimum 0 uint ret minidx list float 3 8f 2f 5f";
    let bundle = SourceDocument::compile_entry_modules([current]).unwrap();
    let call = bundle["minimum"].prepare_call("minimum").unwrap();
    assert_eq!(
        call.run(&[], &[], Default::default()).unwrap(),
        Value::U64(1)
    );
    let compact = fluxr::structured::Module::compile_compact("v2 (pub legacy () i64 = 7)").unwrap();
    assert_eq!(
        compact
            .prepare_call("legacy")
            .unwrap()
            .run(&[], &[], Default::default())
            .unwrap(),
        Value::I64(7)
    );
}

fn run_process(paths: &[PathBuf], output: &Path, expected_success: bool) -> Vec<Json> {
    let log = fs::File::create(output).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_fluxr-game-host"))
        .args(paths)
        .current_dir(output.parent().unwrap())
        .env("PATH", "")
        .stdout(Stdio::from(log.try_clone().unwrap()))
        .stderr(Stdio::from(log))
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(45);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if Instant::now() >= deadline {
            child.kill().unwrap();
            child.wait().unwrap();
            panic!("native host timed out; retained {}", output.display());
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let text = fs::read_to_string(output).unwrap();
    println!("PROCESS {} status={status}\n{text}", output.display());
    assert_eq!(status.success(), expected_success, "{text}");
    let events = text
        .lines()
        .filter_map(|line| serde_json::from_str::<Json>(line).ok())
        .collect::<Vec<_>>();
    assert!(!events.is_empty(), "host emitted no events");
    events
}

#[test]
fn prebuilt_admission_rejects_before_activation() {
    let malformed = fixture("fluxr 1\npub broken", |_| {});
    let events = run_process(
        &[malformed.clone()],
        &malformed.with_file_name("admission.log"),
        false,
    );
    assert!(events.iter().any(|e| e["event"] == "fault"));
    assert!(
        events
            .iter()
            .all(|e| e["event"] != "session_started" && e["event"] != "frame_completed")
    );
    assert_eq!(events.last().unwrap()["event"], "host_shutdown");
}

#[test]
#[ignore = "executes real renderer/window; explicitly run on a graphics target"]
fn prebuilt_host_runs_consecutive_games_and_distinguishes_failure_from_close() {
    let one = fixture(SOURCE, |_| {});
    let two = fixture(
        &SOURCE
            .replace("ret 0", "ret 40")
            .replace("le 2 state", "le 42 state"),
        |_| {},
    );
    let trap = fixture(&SOURCE.replace("add state 1", "div 1 sub 1 state"), |_| {});
    let render_bad = fixture(
        &SOURCE.replace("1084293119", "sub 1084293119 mul state 1084293120"),
        |_| {},
    );
    let root = one.parent().unwrap();
    let events = run_process(&[one.clone(), two], &root.join("consecutive.log"), true);
    assert_eq!(
        events
            .iter()
            .filter(|e| e["event"] == "session_started")
            .count(),
        2
    );
    assert_eq!(
        events
            .iter()
            .filter(|e| e["event"] == "frame_completed")
            .count(),
        6
    );
    assert_eq!(
        events
            .iter()
            .filter(|e| e["event"] == "session_closed")
            .count(),
        2
    );
    assert_eq!(
        events
            .iter()
            .filter(|e| e["event"] == "host_shutdown" && e["data"]["failed"] == false)
            .count(),
        1
    );
    let pid = &events[0]["pid"];
    assert!(events.iter().all(|e| &e["pid"] == pid));
    let starts = events
        .iter()
        .filter(|e| e["event"] == "session_started")
        .collect::<Vec<_>>();
    assert_eq!(starts[0]["data"]["state"], json!({"i64":0}));
    assert_eq!(starts[1]["data"]["state"], json!({"i64":40}));
    assert_ne!(
        starts[0]["data"]["world"]["world_id"],
        starts[1]["data"]["world"]["world_id"]
    );
    assert!(
        events
            .iter()
            .filter(|e| e["event"] == "frame_completed")
            .all(|e| e["data"]["camera"] == true)
    );
    assert!(
        events
            .iter()
            .filter(|e| e["event"] == "session_stopped")
            .all(|e| e["data"]["resources_released"] == true)
    );
    for (path, code) in [(trap, "execution"), (render_bad, "render_prepare")] {
        let events = run_process(
            &[path, one.clone()],
            &root.join(format!("{code}.log")),
            false,
        );
        let failure = events
            .iter()
            .find(|e| e["event"] == "runtime_failure")
            .unwrap();
        assert_eq!(failure["data"]["fault"]["code"], code);
        assert_eq!(failure["data"]["world"]["tick"], "1");
        assert_eq!(failure["data"]["state"], json!({"i64":1}));
        assert_eq!(failure["data"]["fault"]["committed"], false);
        assert_eq!(
            events
                .iter()
                .filter(|e| e["event"] == "session_closed")
                .count(),
            1
        );
        assert_eq!(events.last().unwrap()["event"], "host_shutdown");
        assert_eq!(events.last().unwrap()["data"]["failed"], true);
    }
    assert!(!root.join("Cargo.toml").exists());
    assert!(!root.join("src").exists());
}
