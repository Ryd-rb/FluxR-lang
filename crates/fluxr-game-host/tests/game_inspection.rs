#[path = "../examples/inspection/fixture.rs"]
mod fixture;
use fixture::{experiments::*, *};
use fluxr::tasks::{
    self,
    admission::Quotas,
    tickets::{Cancellation, Effect, State, Tickets},
};
use fluxr_game_host::{
    WorldPin,
    experiments::Budget,
    input::{self, InputSnapshot},
    inspection::{self, Operation, QueryKind, Tools},
    replay,
};
use serde_json::{Value as Json, json};
use std::path::PathBuf;
fn root() -> PathBuf {
    std::env::var_os("FLUXR_GAME_TEST_ROOT")
        .expect("external fixtures")
        .into()
}
fn spawn(t: &mut Tools<'_>, c: &fluxr_game_host::experiments::Client, seed: u64) -> WorldPin {
    pin(&t
        .execute(
            c,
            Operation::Spawn {
                project: "game".into(),
                seed,
            },
            0,
        )
        .unwrap())
}
fn latest(
    t: &mut Tools<'_>,
    c: &fluxr_game_host::experiments::Client,
    world: &WorldPin,
) -> WorldPin {
    pin(&t
        .execute(
            c,
            Operation::Observe {
                world: world.clone(),
            },
            0,
        )
        .unwrap())
}
fn ticket(j: Json) -> u64 {
    j["ticket"].as_u64().unwrap()
}
fn poll(t: &mut Tools<'_>, c: &fluxr_game_host::experiments::Client, id: u64) -> Json {
    t.execute(c, Operation::Poll { ticket: id }, 1000).unwrap()
}

#[test]
fn scripted_spawn_fork_pause_input_step_inspect_assert_replay_and_cleanup() {
    let result = scenario(&root());
    assert_eq!(result["hashes"], scenario(&root())["hashes"]);
    println!(
        "{}",
        json!({"scenario":"headless","hashes":result["hashes"],"requests":result["transcript"].as_array().unwrap().len()})
    );
}

#[test]
fn two_worlds_rotate_independent_inputs_rng_and_truthful_cancel() {
    let m = manager(Budget::default());
    let a = client(&m, 0);
    let b = client(&m, 1);
    let mut t = Tools::new(&m, projects(&root()), None, false).unwrap();
    let wa = spawn(&mut t, &a, 11);
    let wb = spawn(&mut t, &b, 99);
    let wa = pin(&t
        .execute(
            &a,
            Operation::Input {
                expected: wa,
                tick: "1".into(),
                input: InputSnapshot {
                    axes: [1f32.to_bits(), 0, 0, 0],
                    ..Default::default()
                },
            },
            0,
        )
        .unwrap());
    let ia = ticket(
        t.execute(
            &a,
            Operation::Step {
                expected: wa.clone(),
                ticks: 128,
            },
            0,
        )
        .unwrap(),
    );
    let ib = ticket(
        t.execute(
            &b,
            Operation::Step {
                expected: wb.clone(),
                ticks: 4,
            },
            0,
        )
        .unwrap(),
    );
    assert_eq!(poll(&mut t, &a, ia)["completed_ticks"], 0);
    assert!(t.advance(1, None));
    assert!(t.advance(2, None));
    assert!(t.advance(3, None));
    let cancelled = t.execute(&a, Operation::Cancel { ticket: ia }, 4).unwrap();
    assert_eq!(cancelled["status"], "cancelled");
    assert_eq!(cancelled["completed_ticks"], 2);
    assert_eq!(cancelled["start_tick_exclusive"], "0");
    assert_eq!(cancelled["last_committed_tick"], "2");
    for now in 5..8 {
        t.advance(now, None);
    }
    assert_eq!(poll(&mut t, &a, ia)["completed_ticks"], 2);
    assert_eq!(poll(&mut t, &b, ib)["completed_ticks"], 4);
    let wa = latest(&mut t, &a, &wa);
    let wb = latest(&mut t, &b, &wb);
    let sa = t
        .execute(
            &a,
            Operation::Inspect {
                expected: wa,
                query: query(QueryKind::State, 0, 2),
            },
            10,
        )
        .unwrap();
    let sb = t
        .execute(
            &b,
            Operation::Inspect {
                expected: wb,
                query: query(QueryKind::State, 0, 2),
            },
            10,
        )
        .unwrap();
    assert_eq!(sa["items"][0], json!({"i64":4}));
    assert_eq!(sb["items"][0], json!({"i64":4}));
    assert_ne!(sa["items"][1], sb["items"][1]);
    assert_ne!(sa["world"]["session_id"], sb["world"]["session_id"]);
}

#[test]
fn replay_cancellation_commits_exactly_a_prefix_with_no_sleep() {
    let m = manager(Budget::default());
    let a = client(&m, 0);
    let mut t = Tools::new(&m, projects(&root()), None, false).unwrap();
    let w = spawn(&mut t, &a, 7);
    let p = t
        .execute(
            &a,
            Operation::Inspect {
                expected: w.clone(),
                query: query(QueryKind::Provenance, 0, 1),
            },
            0,
        )
        .unwrap();
    let trace = replay::Trace {
        schema: replay::TRACE_SCHEMA.into(),
        provenance: serde_json::from_value(p["items"][0].clone()).unwrap(),
        inputs: vec![InputSnapshot::default(); 128],
    };
    let id = ticket(
        t.execute(
            &a,
            Operation::Replay {
                expected: w.clone(),
                trace,
            },
            0,
        )
        .unwrap(),
    );
    for now in 1..=7 {
        t.advance(now, None);
    }
    let r = t.execute(&a, Operation::Cancel { ticket: id }, 8).unwrap();
    assert_eq!(r["completed_ticks"], 7);
    assert_eq!(r["last_committed_tick"], "7");
    assert_eq!(r["ticks"].as_array().unwrap().len(), 7);
    assert!(!t.advance(9, None));
    assert_eq!(latest(&mut t, &a, &w).tick, "7");
}

#[test]
fn stale_revisions_generations_queries_and_strict_wire_reject_before_effects() {
    let m = manager(Budget::default());
    let a = client(&m, 0);
    let mut t = Tools::new(&m, projects(&root()), None, false).unwrap();
    let w = spawn(&mut t, &a, 7);
    let paused = pin(&t
        .execute(
            &a,
            Operation::Pause {
                expected: w.clone(),
                paused: true,
            },
            0,
        )
        .unwrap());
    let mut stale_pins = vec![w.clone()];
    let mut generation = paused.clone();
    generation.resource_generation = "99".into();
    stale_pins.push(generation);
    let mut code = paused.clone();
    code.code_revision.modules[0].revision = "99".into();
    stale_pins.push(code);
    let mut assets = paused.clone();
    assets.asset_revision = "0".repeat(64);
    stale_pins.push(assets);
    let mut schema = paused.clone();
    schema.state_schema_id = "other@v1".into();
    stale_pins.push(schema);
    for stale in stale_pins {
        let error = t
            .execute(
                &a,
                Operation::Step {
                    expected: stale,
                    ticks: 1,
                },
                1,
            )
            .unwrap_err();
        assert_eq!(error.code, "stale");
        assert!(!error.committed);
    }
    let mut q = query(QueryKind::State, 0, 65);
    assert_eq!(
        t.execute(
            &a,
            Operation::Inspect {
                expected: paused.clone(),
                query: q.clone()
            },
            1
        )
        .unwrap_err()
        .code,
        "invalid_argument"
    );
    q.limit = 1;
    q.path = vec![0; 25];
    assert_eq!(
        t.execute(
            &a,
            Operation::Inspect {
                expected: paused.clone(),
                query: q
            },
            1
        )
        .unwrap_err()
        .code,
        "invalid_argument"
    );
    for raw in [br#"{"protocol":"fluxr-game-agent-tools-v1","request_id":"x","operation":{"op":"step","ticks":1,"ticks":2}}"#.as_slice(),
        br#"{"protocol":"fluxr-game-agent-tools-v1","request_id":"x","operation":{"op":"capabilities","unknown":true}}"#,
        br#"{"protocol":"fluxr-game-agent-tools-v1","request_id":"x","request_id":"y","operation":{"op":"capabilities"}}"#] {
        assert_eq!(t.handle(&a,raw,1).outcome,"error");
    }
    assert_eq!(
        t.handle(&a, &vec![b' '; inspection::MAX_BYTES + 1], 1)
            .error
            .unwrap()
            .code,
        "capacity"
    );
    assert_eq!(latest(&mut t, &a, &w), paused);
    assert!(!t.advance(2, None));
}

#[test]
fn accepted_code_promotion_invalidates_old_scene_until_a_new_tick() {
    let m = manager(Budget::default());
    let a = client(&m, 0);
    let p = projects(&root());
    let native = m.create(&a, &p["game"].manifest, 7).unwrap();
    let mut t = Tools::new(&m, p, None, false).unwrap();
    let mut w = pin(&t.adopt(&a, native.clone()).unwrap());
    let step = |t: &mut Tools<'_>, w: &WorldPin| {
        let id = ticket(
            t.execute(
                &a,
                Operation::Step {
                    expected: w.clone(),
                    ticks: 1,
                },
                0,
            )
            .unwrap(),
        );
        t.advance(1, None);
        let committed = poll(t, &a, id);
        t.execute(&a, Operation::Release { ticket: id }, 2).unwrap();
        pin(&committed)
    };
    let scene = |t: &mut Tools<'_>, w: &WorldPin| {
        t.execute(
            &a,
            Operation::Inspect {
                expected: w.clone(),
                query: query(QueryKind::Scene, 0, 8),
            },
            3,
        )
        .unwrap()
    };
    w = step(&mut t, &w);
    assert_eq!(scene(&mut t, &w)["items"].as_array().unwrap().len(), 1);
    let target = m.grant_proposals(&a, &native, &a).unwrap();
    let replacement = || {
        fluxr_game_host::publication::PrepareRequest {
        edits: vec![fluxr_game_host::publication::BodyEdit {
            receiver: None,
            name: "game_frame".into(),
            tail: "ret new Frame 3 new Game 2 add field state progress call gain 0 host game_random_next uint 0 list enum Draw 2 wrap Draw Clear 0 tag Draw Overlay false"
                .into(),
        }],
        state_revision: None,
    }
    };
    let winning = m
        .capture(&a, &target)
        .unwrap()
        .prepare(replacement(), [1; 32])
        .unwrap();
    let stale = m
        .capture(&a, &target)
        .unwrap()
        .prepare(replacement(), [1; 32])
        .unwrap();
    assert!(m.promote(&a, winning).unwrap().accepted);
    let after_publication = latest(&mut t, &a, &w);
    assert_ne!(after_publication.code_revision, w.code_revision);
    assert_eq!(after_publication.tick, w.tick);
    // A logical scene query must not attribute old-code intents to a new pin.
    // This observes scene state only; no render, image or capture is performed.
    assert!(
        scene(&mut t, &after_publication)["items"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    w = step(&mut t, &after_publication);
    assert_eq!(scene(&mut t, &w)["items"].as_array().unwrap().len(), 2);
    assert!(!m.promote(&a, stale).unwrap().accepted);
    // A rejected publication preserves the newly committed scene.
    assert_eq!(scene(&mut t, &w)["items"].as_array().unwrap().len(), 2);
}

#[test]
fn queued_stale_race_and_conflicting_control_have_no_unreported_ticks() {
    let m = manager(Budget::default());
    let a = client(&m, 0);
    let p = projects(&root());
    let native = m.create(&a, &p["game"].manifest, 7).unwrap();
    let mut t = Tools::new(&m, p, None, false).unwrap();
    let w = pin(&t.adopt(&a, native.clone()).unwrap());
    let id = ticket(
        t.execute(
            &a,
            Operation::Step {
                expected: w.clone(),
                ticks: 6,
            },
            0,
        )
        .unwrap(),
    );
    assert_eq!(
        t.execute(
            &a,
            Operation::Pause {
                expected: w.clone(),
                paused: true
            },
            1
        )
        .unwrap_err()
        .code,
        "capacity"
    );
    // The accepted native coordinator can publish a freshness boundary while a
    // tool is queued. This exercises the check at execution, not just admission.
    // A forged asset generation cannot pass ticket submission either.
    let mut stale = w.clone();
    stale.asset_revision = "0".repeat(64);
    assert_eq!(
        t.execute(
            &a,
            Operation::Step {
                expected: stale,
                ticks: 1
            },
            1
        )
        .unwrap_err()
        .code,
        "stale"
    );
    m.reset(&a, &native).unwrap();
    t.advance(2, None);
    let current = latest(&mut t, &a, &w);
    assert_ne!(current, w);
    assert_eq!(poll(&mut t, &a, id)["completed_ticks"], 0);
    assert_eq!(poll(&mut t, &a, id)["fault"]["code"], "stale");
    assert_eq!(m.inspect(&a, &native).unwrap().world, current);
}

#[test]
fn foreign_sessions_read_grants_mutation_grants_and_revocation() {
    let m = manager(Budget::default());
    let a = client(&m, 0);
    let b = client(&m, 1);
    let same = client(&m, 0);
    let foreign = manager(Budget::default());
    let other = client(&foreign, 0);
    let mut t = Tools::new(&m, projects(&root()), None, false).unwrap();
    let w = spawn(&mut t, &a, 7);
    let b_id = t.connect(&b).unwrap();
    for c in [&b, &same, &other] {
        assert_eq!(
            t.execute(c, Operation::Observe { world: w.clone() }, 0)
                .unwrap_err()
                .code,
            "unauthorized"
        );
    }
    t.execute(
        &a,
        Operation::Grant {
            expected: w.clone(),
            grantee: b_id.clone(),
            mutation: false,
        },
        0,
    )
    .unwrap();
    assert_eq!(latest(&mut t, &b, &w), w);
    assert_eq!(
        t.execute(
            &b,
            Operation::Pause {
                expected: w.clone(),
                paused: false
            },
            0
        )
        .unwrap_err()
        .code,
        "unauthorized"
    );
    t.execute(
        &a,
        Operation::Grant {
            expected: w.clone(),
            grantee: b_id,
            mutation: true,
        },
        0,
    )
    .unwrap();
    let id = ticket(
        t.execute(
            &b,
            Operation::Step {
                expected: w.clone(),
                ticks: 3,
            },
            0,
        )
        .unwrap(),
    );
    assert_eq!(
        t.execute(&a, Operation::Poll { ticket: id }, 0)
            .unwrap_err()
            .code,
        "unauthorized"
    );
    t.advance(1, None);
    m.revoke(&b).unwrap();
    t.advance(2, None);
    // Direct authenticated poll refuses the revoked token. Owner still observes
    // the committed prefix and remains able to inspect its private world.
    assert_eq!(
        t.execute(&b, Operation::Poll { ticket: id }, 3)
            .unwrap_err()
            .code,
        "unauthorized"
    );
    assert_eq!(latest(&mut t, &a, &w).tick, "1");
}

#[test]
fn complete_input_trace_is_validated_before_the_first_tick_and_devices_are_lazy() {
    let m = manager(Budget::default());
    let a = client(&m, 0);
    let mut t = Tools::new(&m, projects(&root()), None, false).unwrap();
    let w = spawn(&mut t, &a, 7);
    let bad = InputSnapshot {
        held: 1,
        pressed: 0,
        ..Default::default()
    };
    let w = pin(&t
        .execute(
            &a,
            Operation::Input {
                expected: w,
                tick: "2".into(),
                input: bad,
            },
            0,
        )
        .unwrap());
    assert_eq!(
        t.execute(
            &a,
            Operation::Step {
                expected: w.clone(),
                ticks: 4
            },
            1
        )
        .unwrap_err()
        .code,
        "invalid_argument"
    );
    assert_eq!(latest(&mut t, &a, &w), w);
    assert!(!t.advance(2, None));
    let recorded = InputSnapshot {
        axes: [1f32.to_bits(), 0, 0, 0],
        ..Default::default()
    };
    assert_eq!(
        input::authoritative(&recorded, || panic!("physical input collected")),
        recorded
    );
}

#[test]
fn capture_request_admission_and_headless_scene_are_non_image_contracts() {
    let m = manager(Budget::default());
    let a = client(&m, 0);
    let mut t = Tools::new(&m, projects(&root()), None, false).unwrap();
    let w = spawn(&mut t, &a, 7);
    for (name, width, height, code) in [
        ("../escape", 640, 480, "invalid_argument"),
        ("scene", 1921, 480, "invalid_argument"),
        ("scene", 640, 0, "invalid_argument"),
        ("scene", 640, 480, "unsupported"),
    ] {
        assert_eq!(
            t.execute(
                &a,
                Operation::Capture {
                    expected: w.clone(),
                    name: name.into(),
                    width,
                    height
                },
                0
            )
            .unwrap_err()
            .code,
            code
        );
    }
    let state = t
        .execute(
            &a,
            Operation::Inspect {
                expected: w.clone(),
                query: query(QueryKind::State, 0, 1),
            },
            0,
        )
        .unwrap();
    assert_eq!(state["items"], json!([{"i64":0}]));
    assert_eq!(latest(&mut t, &a, &w), w);
}

#[test]
fn terminal_tickets_quota_and_deadlines_use_injected_clock() {
    let mut budget = Budget::default();
    budget.task_admission.tickets = 1;
    let m = manager(budget);
    let a = client(&m, 0);
    let b = client(&m, 1);
    let mut t = Tools::new(&m, projects(&root()), None, false).unwrap();
    let wa = spawn(&mut t, &a, 7);
    let wb = spawn(&mut t, &b, 7);
    let id = ticket(
        t.execute(
            &a,
            Operation::Step {
                expected: wa.clone(),
                ticks: 1,
            },
            0,
        )
        .unwrap(),
    );
    assert_eq!(
        t.execute(
            &b,
            Operation::Step {
                expected: wb.clone(),
                ticks: 1
            },
            1
        )
        .unwrap_err()
        .code,
        "capacity"
    );
    t.advance(60_000_000_000, None);
    let expired = poll(&mut t, &a, id);
    assert_eq!(expired["status"], "cancelled");
    assert_eq!(expired["completed_ticks"], 0);
    assert_eq!(latest(&mut t, &a, &wa), wa);
    t.execute(&a, Operation::Release { ticket: id }, 60_000_000_001)
        .unwrap();
    assert!(
        t.execute(
            &b,
            Operation::Step {
                expected: wb,
                ticks: 1
            },
            60_000_000_002
        )
        .is_ok()
    );
}

#[test]
fn admission_uses_complete_world_identity_including_session() {
    let m = manager(Budget::default());
    let a = client(&m, 0);
    let mut t = Tools::new(&m, projects(&root()), None, false).unwrap();
    let wa = spawn(&mut t, &a, 7);
    let wb = spawn(&mut t, &a, 7);
    let ctx = |pin: &WorldPin| tasks::Context {
        world: serde_json::from_value(json!(pin)).unwrap(),
        task: tasks::TaskPin {
            task_id: "native".into(),
            task_generation: 0,
            step_sequence: 0,
        },
    };
    assert_eq!(wa.world_id, wb.world_id);
    assert_ne!(wa.session_id, wb.session_id);
    let mut q = Quotas::default();
    q.tickets_per_world = 1;
    let mut tickets = Tickets::new(q);
    tickets
        .start(
            "agent_0",
            ctx(&wa),
            0,
            100,
            1024,
            Cancellation::Cooperative,
            Effect::Idempotent,
        )
        .unwrap();
    assert_eq!(
        tickets
            .start(
                "agent_0",
                ctx(&wb),
                0,
                100,
                1024,
                Cancellation::Cooperative,
                Effect::Idempotent
            )
            .unwrap()
            .state,
        State::Pending
    );
}

#[test]
fn disconnect_stops_at_boundary_and_reconnect_reads_committed_progress() {
    let m = manager(Budget::default());
    let a = client(&m, 0);
    let mut t = Tools::new(&m, projects(&root()), None, false).unwrap();
    let w = spawn(&mut t, &a, 7);
    let id = ticket(
        t.execute(
            &a,
            Operation::Step {
                expected: w.clone(),
                ticks: 128,
            },
            0,
        )
        .unwrap(),
    );
    for now in 1..=3 {
        t.advance(now, None);
    }
    t.disconnect(&a, 4);
    assert!(!t.advance(5, None));
    let settled = poll(&mut t, &a, id);
    assert_eq!(settled["status"], "cancelled");
    assert_eq!(settled["completed_ticks"], 3);
    assert_eq!(settled["last_committed_tick"], "3");
    assert_eq!(latest(&mut t, &a, &w).tick, "3");
}

#[test]
fn render_lane_unavailable_and_capture_storage_reject_at_admission_only() {
    // Filesystem reservation sentinels are deliberately not images. This tests
    // request admission and task lifecycle only, never screenshot metadata.
    let m = manager(Budget::default());
    let a = client(&m, 0);
    let p = projects(&root());
    let store_root = p["game"]
        .manifest
        .parent()
        .unwrap()
        .join("capture-reservations");
    std::fs::create_dir(&store_root).unwrap();
    std::fs::File::create(store_root.join("collision.png")).unwrap();
    let store = inspection::CaptureStore::open(&store_root).unwrap();
    let mut t = Tools::new(&m, p, Some(store), true).unwrap();
    let w = spawn(&mut t, &a, 7);
    assert_eq!(
        t.execute(
            &a,
            Operation::Capture {
                expected: w.clone(),
                name: "unready".into(),
                width: 640,
                height: 480
            },
            0
        )
        .unwrap_err()
        .code,
        "unsupported"
    );
    // Trusted provider readiness is a pure admission fixture. No GPU operation
    // is executed or claimed here; the real product example supplies the device.
    t.acknowledge_render_boundary().unwrap();
    assert_eq!(
        t.execute(
            &a,
            Operation::Capture {
                expected: w.clone(),
                name: "collision".into(),
                width: 640,
                height: 480
            },
            0
        )
        .unwrap_err()
        .code,
        "invalid_argument"
    );
    let id = ticket(
        t.execute(
            &a,
            Operation::Capture {
                expected: w.clone(),
                name: "request".into(),
                width: 640,
                height: 480,
            },
            0,
        )
        .unwrap(),
    );
    t.advance(1, None);
    let failed = poll(&mut t, &a, id);
    assert_eq!(failed["status"], "failed");
    assert_eq!(failed["fault"]["code"], "unsupported");
    assert_eq!(latest(&mut t, &a, &w), w);
    drop(t);
    for name in ["one", "two", "three"] {
        std::fs::File::create(store_root.join(format!("{name}.png"))).unwrap();
    }
    let store = inspection::CaptureStore::open(&store_root).unwrap();
    let mut t = Tools::new(&m, projects(&root()), Some(store), true).unwrap();
    let w = spawn(&mut t, &a, 7);
    assert_eq!(
        t.execute(
            &a,
            Operation::Capture {
                expected: w,
                name: "another".into(),
                width: 640,
                height: 480
            },
            0
        )
        .unwrap_err()
        .code,
        "capacity"
    );
}

#[test]
fn bounded_log_ring_reports_loss_and_snapshot_assertion_limits_reject() {
    let m = manager(Budget::default());
    let a = client(&m, 0);
    let mut t = Tools::new(&m, projects(&root()), None, false).unwrap();
    let w = spawn(&mut t, &a, 7);
    let checks = vec![
        inspection::Check {
            path: vec![0],
            equals: fluxr::structured::Value::I64(0)
        };
        17
    ];
    assert_eq!(
        t.execute(
            &a,
            Operation::Assert {
                expected: w.clone(),
                checks
            },
            0
        )
        .unwrap_err()
        .code,
        "invalid_argument"
    );
    let id = ticket(
        t.execute(
            &a,
            Operation::Step {
                expected: w.clone(),
                ticks: 70,
            },
            0,
        )
        .unwrap(),
    );
    for now in 1..=70 {
        t.advance(now, None);
    }
    let settled = poll(&mut t, &a, id);
    assert_eq!(settled["completed_ticks"], 70);
    let current = latest(&mut t, &a, &w);
    let logs = t
        .execute(
            &a,
            Operation::Inspect {
                expected: current.clone(),
                query: query(QueryKind::Logs, 0, 64),
            },
            1001,
        )
        .unwrap();
    assert_eq!(logs["telemetry"]["cursor_gap"], true);
    let mut entries = logs["telemetry"]["events"].as_array().unwrap().clone();
    let mut cursor = logs["telemetry"]["next_cursor"]
        .as_str()
        .unwrap()
        .parse::<usize>()
        .unwrap();
    while cursor < 70 {
        let next = t
            .execute(
                &a,
                Operation::Inspect {
                    expected: current.clone(),
                    query: query(QueryKind::Logs, cursor, 64),
                },
                1001,
            )
            .unwrap();
        let advanced = next["telemetry"]["next_cursor"]
            .as_str()
            .unwrap()
            .parse::<usize>()
            .unwrap();
        assert!(advanced > cursor);
        entries.extend(next["telemetry"]["events"].as_array().unwrap().clone());
        cursor = advanced;
    }
    assert_eq!(entries.len(), 64);
    assert_eq!(entries[63]["identity"]["context"]["world"], json!(current));
    let metrics = t
        .execute(
            &a,
            Operation::Inspect {
                expected: current.clone(),
                query: query(QueryKind::Metrics, 0, 1),
            },
            1002,
        )
        .unwrap();
    assert_eq!(metrics["items"][0]["world"], json!(current));
    assert!(inspection::bounded_json(&logs, inspection::MAX_BYTES).is_ok());
}

#[test]
fn committed_entity_components_are_paginated_without_service_effects() {
    let m = manager(Budget::default());
    let a = client(&m, 0);
    let p = projects(&root());
    let manifest = &p["game"].manifest;
    let source=std::fs::read_to_string(manifest.parent().unwrap().join("game.fluxr")).unwrap().replace(
        "pub game_init 0 record Game ret new Game 2 0 1u",
        "pub game_init 0 record Game do 2 a uint b uint 3 set a host game_entity_create uint 4 int 3 float 1f float 2f float 3f set b host game_entity_create uint 4 int 5 float 4f float 5f float 6f ret new Game 2 0 1u");
    std::fs::write(manifest.parent().unwrap().join("game.fluxr"), source).unwrap();
    let mut doc: Json = serde_json::from_slice(&std::fs::read(manifest).unwrap()).unwrap();
    doc["required_capabilities"]
        .as_array_mut()
        .unwrap()
        .push("game_entity_create".into());
    std::fs::write(manifest, serde_json::to_vec(&doc).unwrap()).unwrap();
    let mut t = Tools::new(&m, p, None, false).unwrap();
    let w = spawn(&mut t, &a, 7);
    let first = t
        .execute(
            &a,
            Operation::Inspect {
                expected: w.clone(),
                query: query(QueryKind::Entities, 0, 1),
            },
            0,
        )
        .unwrap();
    let second = t
        .execute(
            &a,
            Operation::Inspect {
                expected: w.clone(),
                query: query(QueryKind::Entities, 1, 1),
            },
            0,
        )
        .unwrap();
    assert_eq!(first["items"][0]["counter"], 3);
    assert_eq!(first["items"][0]["position"], json!([1., 2., 3.]));
    assert_eq!(second["items"][0]["counter"], 5);
    assert_eq!(first["total"], 2);
    assert_eq!(first["truncated"], true);
    assert_eq!(second["truncated"], false);
    assert_eq!(latest(&mut t, &a, &w), w);
}

#[test]
fn observation_output_exhaustion_precedes_mutation_and_allows_cleanup() {
    let mut budget = Budget::default();
    budget.output_bytes = 300_000;
    let m = manager(budget);
    let a = client(&m, 0);
    let mut t = Tools::new(&m, projects(&root()), None, false).unwrap();
    let w = spawn(&mut t, &a, 7);
    let mut accepted = 0;
    for _ in 0..256 {
        match t.execute(
            &a,
            Operation::Inspect {
                expected: w.clone(),
                query: query(QueryKind::State, 0, 2),
            },
            0,
        ) {
            Ok(_) => accepted += 1,
            Err(e) => {
                assert_eq!(e.code, "capacity");
                break;
            }
        }
    }
    assert!(accepted > 0 && accepted < 256);
    assert_eq!(
        t.execute(
            &a,
            Operation::Pause {
                expected: w.clone(),
                paused: false
            },
            1
        )
        .unwrap_err()
        .code,
        "capacity"
    );
    assert_eq!(latest(&mut t, &a, &w), w);
    t.execute(&a, Operation::Destroy { expected: w }, 2)
        .unwrap();
    assert_eq!(m.pressure().unwrap().worlds, 0);
}

#[test]
fn checked_fault_preserves_first_trap_and_committed_prefix_in_diagnostics() {
    let m = manager(Budget::default());
    let a = client(&m, 0);
    let p = projects(&root());
    let manifest = &p["game"].manifest;
    let source_path = manifest.parent().unwrap().join("game.fluxr");
    let source = std::fs::read_to_string(&source_path).unwrap().replace(
        "add field state progress call gain 0",
        "add field state progress div 1 sub 1 field state progress",
    );
    std::fs::write(&source_path, source).unwrap();
    let mut baseline_host = fluxr_game_host::Host::new();
    let mut baseline_game = baseline_host.load_seeded(manifest, 7).unwrap();
    let mut sim =
        fluxr_game_host::simulation::Simulation::new(&mut baseline_game, Default::default())
            .unwrap();
    let baseline = sim
        .step(
            &vec![InputSnapshot::default(); 2],
            &mut fluxr_game_host::simulation::Effects::headless(),
        )
        .fault
        .unwrap();
    let mut t = Tools::new(&m, p, None, false).unwrap();
    let w = spawn(&mut t, &a, 7);
    let id = ticket(
        t.execute(
            &a,
            Operation::Step {
                expected: w.clone(),
                ticks: 4,
            },
            0,
        )
        .unwrap(),
    );
    t.advance(1, None);
    t.advance(2, None);
    assert!(!t.advance(3, None));
    let result = poll(&mut t, &a, id);
    assert_eq!(result["status"], "failed");
    assert_eq!(result["completed_ticks"], 1);
    assert_eq!(result["last_committed_tick"], "1");
    assert_eq!(result["fault"]["code"], baseline.code);
    assert_eq!(result["fault"]["message"], baseline.message);
    let current = latest(&mut t, &a, &w);
    let diagnostics = t
        .execute(
            &a,
            Operation::Inspect {
                expected: current.clone(),
                query: query(QueryKind::Diagnostics, 0, 8),
            },
            1001,
        )
        .unwrap();
    assert_eq!(diagnostics["items"][0]["world"], json!(current));
    assert_eq!(diagnostics["items"][0]["completed_ticks"], 1);
    assert_eq!(
        diagnostics["items"][0]["fault"]["code"],
        result["fault"]["code"]
    );
}
