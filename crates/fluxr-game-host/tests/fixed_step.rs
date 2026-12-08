use fluxr::structured::Value;
use fluxr_game_host::{
    Host,
    input::{self, BoundaryEvent, Channel, InputSnapshot},
    replay::{self, Trace},
    simulation::{Configuration, Effects, MAX_STEP_TICKS, Simulation},
};
use serde_json::json;
use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};

const SOURCE: &str = r#"fluxr 1
rec State 6 steps int held int pressed int released int seconds float random uint
rec Point 3 x int y int z int
rec Camera 6 eye record Point target record Point up record Point fov float near float far float
rec Box 3 at record Point size record Point color int
enum Draw 8 Clear int Reserved1 none Reserved2 none Reserved3 none Camera record Camera Box record Box Reserved6 none Overlay none
rec Frame 3 state record State draws list enum Draw close bool
fn bit 1 value float int do 0 1 if eq value 1f 1 ret 1 1 ret 0
pub game_init 0 record State ret new State 6 0 0 0 0 0f 0u
pub game_frame 1 state record State record Frame do 2 axes list float random uint 3
set axes host game_input_snapshot list float 0
set random host game_random_next uint 0
ret new Frame 3
  new State 6 add field state steps 1
    add field state held call bit 1 at axes 0u
    add field state pressed call bit 1 at axes 1u
    add field state released call bit 1 at axes 2u
    at axes 3u random
  list enum Draw 4
    wrap Draw Clear 270544895
    wrap Draw Camera new Camera 6 new Point 3 0 0 5 new Point 3 0 0 0 new Point 3 0 1 0 1f 0.1f 100f
    wrap Draw Box new Box 3 new Point 3 rem field state steps 2 0 0 new Point 3 1 1 1 1084293119
    tag Draw Overlay
  false
"#;
static NEXT: AtomicU64 = AtomicU64::new(1);
fn fixture(source: &str, budget: u64) -> PathBuf {
    let root = PathBuf::from(
        std::env::var_os("FLUXR_GAME_TEST_ROOT").expect("external FLUXR_GAME_TEST_ROOT"),
    );
    assert!(root.is_absolute());
    assert!(!root.starts_with(env!("CARGO_MANIFEST_DIR")));
    fs::create_dir_all(&root).unwrap();
    let root = root.join(format!(
        "fixed-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir(&root).unwrap();
    fs::create_dir(root.join("assets")).unwrap();
    fs::write(root.join("game.fluxr"), source).unwrap();
    fs::write(
        root.join("assets/catalog.json"),
        include_bytes!("../examples/minimal/assets/catalog.json"),
    )
    .unwrap();
    let mut m: serde_json::Value =
        serde_json::from_str(include_str!("../examples/minimal/game.json")).unwrap();
    m["required_capabilities"] = json!([
        "render.primitives",
        "game_input_snapshot",
        "game_random_next"
    ]);
    m["state_schema_id"] = json!("fixed-step-fixture@v1");
    m["frame_instructions"] = json!(budget);
    fs::write(
        root.join("game.json"),
        serde_json::to_vec_pretty(&m).unwrap(),
    )
    .unwrap();
    root.join("game.json")
}
fn configuration() -> Configuration {
    Configuration {
        bindings: [
            Channel::Held(0),
            Channel::Pressed(0),
            Channel::Released(0),
            Channel::Seconds,
        ],
        ..Default::default()
    }
}
fn inputs() -> Vec<InputSnapshot> {
    (0..20)
        .map(|i| InputSnapshot {
            held: if (2..7).contains(&i) { 1 } else { 0 },
            pressed: if i == 2 { 1 } else { 0 },
            released: if i == 7 { 1 } else { 0 },
            pointer: [(i as f32).to_bits(), 0],
            motion: [1f32.to_bits(), 0],
            events: if i == 5 {
                vec![BoundaryEvent {
                    sequence: 1,
                    kind: "cpu-ready".into(),
                    value: 7,
                }]
            } else {
                vec![]
            },
            ..Default::default()
        })
        .collect()
}

#[test]
fn repeat_trace_delays_pause_edges_rng_and_reset() {
    let path = fixture(SOURCE, 100000);
    let mut expected = vec![];
    let mut initial_hash = String::new();
    for pass in 0..3 {
        let mut host = Host::new();
        let mut game = host.load_seeded(&path, 7).unwrap();
        let resources = replay::logical_resources(&game);
        let mut sim = Simulation::new(&mut game, configuration()).unwrap();
        let mut effects = Effects::headless();
        if pass == 0 {
            initial_hash = sim.semantic_hash();
        } else {
            assert_eq!(initial_hash, sim.semantic_hash());
        }
        sim.pause(true);
        let before = sim.semantic_hash();
        let paused = sim.advance_realtime(
            Duration::from_secs(30),
            InputSnapshot::default(),
            &mut effects,
        );
        assert_eq!(paused.step.completed_ticks, 0);
        assert_eq!(sim.clock(), (0, 60));
        assert_eq!(before, sim.semantic_hash());
        let trace = Trace {
            schema: replay::TRACE_SCHEMA.into(),
            provenance: sim.provenance().clone(),
            inputs: inputs(),
        };
        trace.validate(sim.provenance()).unwrap();
        fs::write(
            path.with_file_name(format!("trace-{pass}.json")),
            serde_json::to_vec_pretty(&trace).unwrap(),
        )
        .unwrap();
        let mut hashes = vec![];
        for (i, input) in trace.inputs.iter().enumerate() {
            if pass != 0 {
                std::thread::sleep(Duration::from_millis(((i + pass) % 4) as u64));
            }
            let physical = InputSnapshot {
                held: u64::MAX,
                axes: [99f32.to_bits(); 4],
                ..Default::default()
            };
            let recorded = input::authoritative(input, || physical);
            let result = sim.step(&[recorded], &mut effects);
            assert!(result.fault.is_none(), "{:?}", result.fault);
            assert_eq!(result.completed_ticks, 1);
            assert_eq!(sim.input().held, input.held);
            for _ in 0..pass * 2 {
                sim.present(&mut effects).unwrap();
            }
            hashes.push(sim.semantic_hash());
        }
        if pass == 0 {
            expected = hashes;
        } else {
            assert_eq!(expected, hashes);
        }
        assert_eq!(sim.clock(), (20, 60));
        let Value::Record(fields) = sim.world().state() else {
            panic!()
        };
        assert_eq!(
            fields[..4],
            [Value::I64(20), Value::I64(5), Value::I64(1), Value::I64(1)]
        );
        assert_eq!(fields[4], Value::F32((20.0f32 / 60.0).to_bits()));
        // Independent, literal xorshift64 witness (seed 7, twenty draws).
        assert_eq!(fields[5], Value::U64(12666799330207932027));
        let revision = sim.world().pin().state_revision.clone();
        sim.reset().unwrap();
        assert_eq!(sim.semantic_hash(), initial_hash);
        assert_ne!(sim.world().pin().state_revision, revision);
        let result = sim.replay(&trace, &mut effects);
        assert!(result.fault.is_none());
        assert_eq!(
            result
                .ticks
                .iter()
                .map(|t| t.semantic_hash.clone())
                .collect::<Vec<_>>(),
            expected
        );
        let before = sim.semantic_hash();
        assert_eq!(
            sim.replay(&trace, &mut effects).fault.unwrap().code,
            "replay_start"
        );
        assert_eq!(before, sim.semantic_hash());
        println!(
            "REPEAT pass={pass} hashes={} resources={resources:?} final={}",
            expected.len(),
            sim.semantic_hash()
        );
    }
}

#[test]
fn failed_tick_preserves_rng_input_and_exact_partial_progress() {
    let source = SOURCE.replace("add field state steps 1", "div 1 sub 1 field state steps");
    let path = fixture(&source, 100000);
    let mut host = Host::new();
    let mut game = host.load_seeded(&path, 7).unwrap();
    let mut sim = Simulation::new(&mut game, configuration()).unwrap();
    let mut effects = Effects::headless();
    let result = sim.step(&inputs()[..4], &mut effects);
    assert_eq!(result.requested_ticks, 4);
    assert_eq!(result.completed_ticks, 1);
    assert_eq!(result.last_committed_tick, 1);
    let fault = result.fault.unwrap();
    assert_eq!(fault.code, "execution");
    assert!(!fault.committed);
    assert_eq!(fault.committed_tick, 1);
    let before = sim.semantic_hash();
    let rng = sim.rng();
    let failed = sim.step(&inputs()[1..2], &mut effects);
    assert_eq!(failed.completed_ticks, 0);
    assert_eq!(sim.semantic_hash(), before);
    assert_eq!(sim.rng(), rng);
    println!("PARTIAL {}", serde_json::to_string(&failed).unwrap());
    // Rejected draw after RNG evaluation must likewise consume no RNG or input.
    let path = fixture(
        &SOURCE.replace(
            "1084293119",
            "sub 1084293119 mul field state steps 1084293120",
        ),
        100000,
    );
    let mut host = Host::new();
    let mut game = host.load_seeded(&path, 7).unwrap();
    let mut sim = Simulation::new(&mut game, configuration()).unwrap();
    assert!(sim.step(&inputs()[..1], &mut effects).fault.is_none());
    let before = sim.semantic_hash();
    let rejected = sim.step(&inputs()[1..2], &mut effects);
    assert_eq!(rejected.fault.unwrap().code, "render_prepare");
    assert_eq!(sim.semantic_hash(), before);
}

#[test]
fn admission_budgets_catchup_and_no_replay_truncation() {
    let path = fixture(SOURCE, 100000);
    let mut host = Host::new();
    let mut game = host.load(&path).unwrap();
    let mut sim = Simulation::new(&mut game, configuration()).unwrap();
    let mut effects = Effects::headless();
    for n in [MAX_STEP_TICKS + 1, 161] {
        let before = sim.semantic_hash();
        let result = sim.step(&vec![InputSnapshot::default(); n], &mut effects);
        assert_eq!(result.fault.unwrap().code, "busy");
        assert_eq!(result.completed_ticks, 0);
        assert_eq!(before, sim.semantic_hash());
    }
    let mut bad = inputs();
    bad[9].pressed = 1;
    assert_eq!(sim.step(&bad, &mut effects).completed_ticks, 0);
    assert_eq!(sim.world().tick(), 0);
    let physical = InputSnapshot {
        held: 1,
        ..Default::default()
    };
    let live = sim.advance_realtime(Duration::from_secs(1), physical, &mut effects);
    assert_eq!(live.step.completed_ticks, 8);
    assert!(live.discarded_tick_units > 0);
    let Value::Record(fields) = sim.world().state() else {
        panic!()
    };
    assert_eq!(fields[1..3], [Value::I64(8), Value::I64(1)]);
    sim.reset().unwrap();
    let exact = sim.step(&inputs(), &mut effects);
    assert_eq!(exact.completed_ticks, 20);
    assert!(exact.fault.is_none());
    // Deliberate close does not silently truncate an exact replay request.
    drop(sim);
    game.stop();
    let path = fixture(&SOURCE.replace("  false\n", "  true\n"), 100000);
    let mut game = host.load(&path).unwrap();
    let mut sim = Simulation::new(&mut game, configuration()).unwrap();
    let closed = sim.step(&inputs()[..4], &mut effects);
    assert_eq!(closed.completed_ticks, 1);
    assert_eq!(closed.fault.unwrap().code, "closed");
    drop(sim);
    game.stop();
    let path = fixture(SOURCE, 16);
    let mut game = host.load(&path).unwrap();
    let mut sim = Simulation::new(&mut game, configuration()).unwrap();
    let before = sim.semantic_hash();
    let fuel = sim.step(&inputs()[..1], &mut effects);
    assert_eq!(fuel.completed_ticks, 0);
    assert!(fuel.fault.is_some());
    assert_eq!(before, sim.semantic_hash());
}

#[test]
fn strict_provenance_and_input_rejections() {
    assert!(
        input::project(
            &InputSnapshot::default(),
            &[
                Channel::Axis(255),
                Channel::Tick,
                Channel::Seconds,
                Channel::Delta
            ],
            1
        )
        .is_err()
    );
    let path = fixture(SOURCE, 100000);
    let mut host = Host::new();
    let mut game = host.load(&path).unwrap();
    let sim = Simulation::new(&mut game, configuration()).unwrap();
    let trace = Trace {
        schema: replay::TRACE_SCHEMA.into(),
        provenance: sim.provenance().clone(),
        inputs: inputs(),
    };
    for field in [
        "runtime_identity",
        "target",
        "numeric",
        "physics",
        "asset_revision",
        "state_schema_id",
        "rng",
        "native_identity",
        "semantic_state_schema",
    ] {
        let mut json = serde_json::to_value(&trace).unwrap();
        json["provenance"][field] = json!("unsupported");
        let changed: Trace = serde_json::from_value(json).unwrap();
        assert_eq!(
            changed.validate(sim.provenance()).unwrap_err().code,
            "replay_provenance"
        );
    }
    let mut changed = trace.clone();
    changed.provenance.code_revision.modules[0].source_sha256 = "changed".into();
    assert!(changed.validate(sim.provenance()).is_err());
    changed = trace.clone();
    changed.provenance.seed += 1;
    assert!(changed.validate(sim.provenance()).is_err());
    changed = trace.clone();
    changed.provenance.configuration.bindings[0] = Channel::Axis(0);
    assert!(changed.validate(sim.provenance()).is_err());
    let bytes = serde_json::to_string(&trace).unwrap();
    assert!(
        serde_json::from_str::<Trace>(&bytes.replacen('{', "{\"schema\":\"duplicate\",", 1))
            .is_err()
    );
    assert!(serde_json::from_str::<Trace>(&bytes.replacen('{', "{\"unknown\":0,", 1)).is_err());
    assert!(
        serde_json::from_str::<Trace>(
            &bytes.replace("\"actions\":{}", "\"actions\":{\"a\":1,\"a\":2}")
        )
        .is_err()
    );
    changed = trace.clone();
    changed.inputs[0].axes[0] = f32::NAN.to_bits();
    assert!(changed.validate(sim.provenance()).is_err());
    changed = trace;
    changed.inputs[1].events = vec![BoundaryEvent {
        sequence: 0,
        ..Default::default()
    }];
    assert!(changed.validate(sim.provenance()).is_err());
    assert_eq!(
        input::authoritative(&InputSnapshot::default(), || panic!(
            "physical input collected in replay"
        ))
        .held,
        0
    );
    println!(
        "PROVENANCE {}",
        serde_json::to_string(sim.provenance()).unwrap()
    );
}

#[test]
fn actual_source_assets_and_budgets_reject_old_trace() {
    let path = fixture(SOURCE, 100000);
    let mut host = Host::new();
    let game = host.load_seeded(&path, 7).unwrap();
    let trace = Trace {
        schema: replay::TRACE_SCHEMA.into(),
        provenance: replay::Provenance::for_game(&game, configuration()),
        inputs: inputs(),
    };
    drop(game);
    for (source, budget, asset_change) in [
        (SOURCE.replace("steps 1", "steps 2"), 100000, false),
        (SOURCE.to_string(), 99999, false),
        (SOURCE.to_string(), 100000, true),
    ] {
        let path = fixture(&source, budget);
        if asset_change {
            let catalog = path.parent().unwrap().join("assets/catalog.json");
            let mut bytes = fs::read(&catalog).unwrap();
            bytes.push(b' ');
            fs::write(catalog, bytes).unwrap();
        }
        let game = host.load_seeded(&path, 7).unwrap();
        let error = trace
            .validate(&replay::Provenance::for_game(&game, configuration()))
            .unwrap_err();
        assert_eq!(error.code, "replay_provenance");
        assert_eq!(game.world.tick(), 0);
        println!(
            "ACTUAL_IDENTITY source={} assets={} budget={budget} error={}",
            game.world.pin().code_revision.modules[0].source_sha256,
            game.world.pin().asset_revision,
            error.code
        );
    }
}

#[test]
fn boundary_resume_freezes_configuration_and_reset_invalidates_old_candidates() {
    let path = fixture(SOURCE, 100000);
    let mut host = Host::new();
    let mut game = host.load(&path).unwrap();
    game.begin_step([0.; 4]).unwrap();
    let candidate = game
        .code
        .prepare(game.limits())
        .unwrap()
        .evaluate(&game.world)
        .unwrap();
    let mut sim = Simulation::new(&mut game, configuration()).unwrap();
    let mut effects = Effects::headless();
    assert!(sim.step(&inputs()[..5], &mut effects).fault.is_none());
    let boundary_hash = sim.semantic_hash();
    drop(sim);
    assert!(matches!(game.world.commit(candidate), Err(e) if e.code == "stale_result"));
    assert!(Simulation::new(&mut game, Configuration::default()).is_err());
    let mut sim = Simulation::new(&mut game, configuration()).unwrap();
    assert_eq!(sim.semantic_hash(), boundary_hash);
    assert_eq!(sim.step(&inputs()[5..], &mut effects).completed_ticks, 15);
    assert_eq!(sim.event_cursor(), 1);
    sim.reset().unwrap();
    assert_eq!(sim.event_cursor(), 0);
    // Float encodings remain explicit in semantic input even when unused by a binding.
    let zero = InputSnapshot::default();
    assert_eq!(sim.step(&[zero.clone()], &mut effects).completed_ticks, 1);
    let plus = sim.semantic_hash();
    let state = sim.world().state().clone();
    sim.reset().unwrap();
    let mut minus = zero;
    minus.axes[0] = (-0.0f32).to_bits();
    assert_eq!(sim.step(&[minus], &mut effects).completed_ticks, 1);
    assert_eq!(state, *sim.world().state());
    assert_ne!(plus, sim.semantic_hash());
}

#[test]
#[ignore = "bounded release measurement; explicitly run with --release"]
fn matched_release_host_step_baseline() {
    assert!(
        !cfg!(debug_assertions),
        "run this measurement with --release"
    );
    use fluxr::native_runtime::game_renderer::Renderer;
    let path = fixture(SOURCE, 100000);
    let mut host = Host::new();
    let mut direct = host.load_seeded(&path, 7).unwrap();
    let mut prepared = direct.code.prepare(direct.limits()).unwrap();
    let mut renderer = Renderer::default();
    let start = std::time::Instant::now();
    for tick in 1..=1000 {
        direct
            .begin_step(
                input::project(&InputSnapshot::default(), &configuration().bindings, tick).unwrap(),
            )
            .unwrap();
        let candidate = prepared.evaluate(&direct.world).unwrap();
        renderer.validate(&candidate.draws).unwrap();
        direct.world.commit(candidate).unwrap();
    }
    let direct_ns = start.elapsed().as_nanos();
    let expected = direct.world.state().clone();
    drop(prepared);
    direct.stop();
    let mut fixed = host.load_seeded(&path, 7).unwrap();
    let mut sim = Simulation::new(&mut fixed, configuration()).unwrap();
    let mut effects = Effects::headless();
    let start = std::time::Instant::now();
    for _ in 0..1000 {
        let r = sim.step(&[InputSnapshot::default()], &mut effects);
        assert!(r.fault.is_none());
    }
    let fixed_ns = start.elapsed().as_nanos();
    assert_eq!(expected, *sim.world().state());
    println!(
        "MATCHED_RELEASE ticks=1000 direct_execution_ns={direct_ns} fixed_execution_and_receipts_ns={fixed_ns} state_equal=true includes_compile=false includes_load=false rust_control=none target={}",
        sim.provenance().target
    );
}

fn process(args: &[String], log: &std::path::Path) -> Vec<serde_json::Value> {
    use std::process::{Command, Stdio};
    let output = fs::File::create(log).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_fluxr-game-host"))
        .args(args)
        .env("PATH", "")
        .stdout(Stdio::from(output.try_clone().unwrap()))
        .stderr(Stdio::from(output))
        .spawn()
        .unwrap();
    let start = std::time::Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if start.elapsed() > Duration::from_secs(45) {
            child.kill().unwrap();
            child.wait().unwrap();
            panic!("process timeout");
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let text = fs::read_to_string(log).unwrap();
    assert!(status.success(), "{text}");
    text.lines()
        .filter_map(|s| serde_json::from_str(s).ok())
        .collect()
}
fn process_fixture(rendered: bool) {
    let path = fixture(SOURCE, 100000);
    let root = path.parent().unwrap();
    let mut host = Host::new();
    let mut game = host.load_seeded(&path, 7).unwrap();
    let mut sim = Simulation::new(&mut game, configuration()).unwrap();
    let trace = Trace {
        schema: replay::TRACE_SCHEMA.into(),
        provenance: sim.provenance().clone(),
        inputs: inputs(),
    };
    let result = sim.step(&trace.inputs, &mut Effects::headless());
    assert!(result.fault.is_none());
    let trace_path = root.join("trace.json");
    fs::write(&trace_path, serde_json::to_vec_pretty(&trace).unwrap()).unwrap();
    for cadence in [1, 3, 8] {
        let args = vec![
            if rendered { "--replay" } else { "--headless" }.into(),
            path.to_str().unwrap().into(),
            trace_path.to_str().unwrap().into(),
            "--render-every".into(),
            cadence.to_string(),
        ];
        let log = root.join(format!("process-{rendered}-{cadence}.log"));
        let events = process(&args, &log);
        let actual = events
            .iter()
            .filter(|e| e["event"] == "tick_completed")
            .flat_map(|e| {
                e["data"]["ticks"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|t| t["semantic_hash"].as_str().unwrap().to_string())
            })
            .collect::<Vec<_>>();
        for event in events.iter().filter(|e| e["event"] == "tick_completed") {
            for tick in event["data"]["ticks"].as_array().unwrap() {
                assert_eq!(tick["draw_intents"], json!(4));
                let draws: Vec<Value> = serde_json::from_value(tick["draws"].clone()).unwrap();
                assert_eq!(draws.len(), 4);
                assert!(matches!(draws[0], Value::Variant(0, Some(_))));
                assert!(matches!(draws[1], Value::Variant(4, Some(_))));
                assert!(matches!(draws[3], Value::Variant(7, None)));
                assert_eq!(
                    tick["camera"],
                    if rendered {
                        json!(true)
                    } else {
                        serde_json::Value::Null
                    }
                );
            }
        }
        assert_eq!(
            actual,
            result
                .ticks
                .iter()
                .map(|t| t.semantic_hash.clone())
                .collect::<Vec<_>>()
        );
        let final_state = events
            .iter()
            .find(|e| e["event"] == "replay_completed")
            .unwrap();
        assert_eq!(
            final_state["data"]["state"],
            serde_json::to_value(sim.world().state()).unwrap()
        );
        assert_eq!(
            events
                .iter()
                .filter(|e| e["event"] == "presentation_completed")
                .count(),
            if rendered { 20 / cadence } else { 0 }
        );
        println!(
            "PROCESS rendered={rendered} cadence={cadence} ticks={} hash={} log={}",
            actual.len(),
            sim.semantic_hash(),
            log.display()
        );
    }
}
#[test]
fn prebuilt_headless_trace_matches_inprocess() {
    process_fixture(false);
}
#[test]
#[ignore = "executes real renderer; run explicitly on a graphics target"]
fn prebuilt_rendered_trace_matches_headless_at_multiple_rates() {
    process_fixture(true);
}
