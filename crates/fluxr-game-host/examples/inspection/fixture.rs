//! Scripted agent session using the real JSON adapter and deterministic clocks.
//! Capture here is explicitly unavailable; real capture is a separate manual
//! product demonstration, with no automated image or image-metadata assertions.
#![allow(dead_code)]
#[path = "../experiments/fixture.rs"]
pub mod experiments;
use experiments::*;
use fluxr_game_host::{
    WorldPin,
    input::InputSnapshot,
    inspection::{self, Check, Operation, Project, Query, QueryKind, Request, Tools},
    replay,
};
use serde_json::{Value as Json, json};
use std::{collections::BTreeMap, path::Path};

pub fn projects(root: &Path) -> BTreeMap<String, Project> {
    let source = SOURCE.replace("pub gain 0 int ret 1", "pub gain 0 int do 1 axes list float 2 set axes host game_input_snapshot list float 0 if eq at axes 0u 1f 1 ret 2 1 ret 1");
    let manifest = fixture(root, &source);
    let mut m: Json = serde_json::from_slice(&std::fs::read(&manifest).unwrap()).unwrap();
    m["required_capabilities"] = json!([
        "render.primitives",
        "game_random_next",
        "game_input_snapshot"
    ]);
    std::fs::write(&manifest, serde_json::to_vec(&m).unwrap()).unwrap();
    BTreeMap::from([(
        "game".into(),
        Project {
            manifest,
            checkpoint_schema: Some(schema()),
            conformance_checkpoints: true,
        },
    )])
}
pub fn query(kind: QueryKind, offset: usize, limit: usize) -> Query {
    Query {
        kind,
        path: vec![],
        offset,
        limit,
    }
}
pub fn pin(value: &Json) -> WorldPin {
    serde_json::from_value(value["world"].clone()).unwrap()
}
pub fn call(
    tools: &mut Tools<'_>,
    client: &fluxr_game_host::experiments::Client,
    operation: Operation,
    clock: &mut u64,
    transcript: &mut Vec<Json>,
) -> Json {
    *clock += 1;
    let request = Request {
        protocol: inspection::PROTOCOL.into(),
        request_id: format!("request_{clock}"),
        operation,
    };
    let bytes = serde_json::to_vec(&request).unwrap();
    let response = tools.handle(client, &bytes, *clock);
    let result = response.result.clone();
    let failure = response.error.clone();
    assert!(inspection::bounded_json(&response, inspection::MAX_BYTES).is_ok());
    transcript.push(json!({"request":request,"response":response}));
    result.unwrap_or_else(|| panic!("tool failed: {failure:?}"))
}
pub fn advance(tools: &mut Tools<'_>, ticks: usize, clock: &mut u64) {
    for _ in 0..ticks {
        *clock += 1;
        assert!(tools.advance(*clock, None));
    }
}
pub fn scenario(root: &Path) -> Json {
    let m = manager(Default::default());
    let a = client(&m, 0);
    let b = client(&m, 1);
    let mut tools = Tools::new(&m, projects(root), None, false).unwrap();
    tools.connect(&a).unwrap();
    let grantee = tools.connect(&b).unwrap();
    let mut clock = 0;
    let mut transcript = vec![];
    let capabilities = call(
        &mut tools,
        &a,
        Operation::Capabilities {},
        &mut clock,
        &mut transcript,
    );
    let initial = pin(&call(
        &mut tools,
        &a,
        Operation::Spawn {
            project: "game".into(),
            seed: 7,
        },
        &mut clock,
        &mut transcript,
    ));
    let fork = pin(&call(
        &mut tools,
        &a,
        Operation::Fork {
            expected: initial.clone(),
        },
        &mut clock,
        &mut transcript,
    ));
    let paused = pin(&call(
        &mut tools,
        &a,
        Operation::Pause {
            expected: initial.clone(),
            paused: true,
        },
        &mut clock,
        &mut transcript,
    ));
    let input = InputSnapshot {
        axes: [1f32.to_bits(), 0, 0, 0],
        ..Default::default()
    };
    let ready = pin(&call(
        &mut tools,
        &a,
        Operation::Input {
            expected: paused,
            tick: "1".into(),
            input: input.clone(),
        },
        &mut clock,
        &mut transcript,
    ));
    let submission = call(
        &mut tools,
        &a,
        Operation::Step {
            expected: ready,
            ticks: 4,
        },
        &mut clock,
        &mut transcript,
    );
    let ticket = submission["ticket"].as_u64().unwrap();
    advance(&mut tools, 4, &mut clock);
    let stepped = call(
        &mut tools,
        &a,
        Operation::Poll { ticket },
        &mut clock,
        &mut transcript,
    );
    assert_eq!(stepped["completed_ticks"], 4);
    let final_pin = pin(&stepped);
    call(
        &mut tools,
        &a,
        Operation::Release { ticket },
        &mut clock,
        &mut transcript,
    );
    let provenance = call(
        &mut tools,
        &a,
        Operation::Inspect {
            expected: fork.clone(),
            query: query(QueryKind::Provenance, 0, 1),
        },
        &mut clock,
        &mut transcript,
    );
    let trace = replay::Trace {
        schema: replay::TRACE_SCHEMA.into(),
        provenance: serde_json::from_value(provenance["items"][0].clone()).unwrap(),
        inputs: vec![input; 4],
    };
    let submission = call(
        &mut tools,
        &a,
        Operation::Replay {
            expected: fork,
            trace,
        },
        &mut clock,
        &mut transcript,
    );
    let ticket = submission["ticket"].as_u64().unwrap();
    advance(&mut tools, 4, &mut clock);
    let replayed = call(
        &mut tools,
        &a,
        Operation::Poll { ticket },
        &mut clock,
        &mut transcript,
    );
    let replay_pin = pin(&replayed);
    let hashes = |j: &Json| {
        j["ticks"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["semantic_hash"].clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(hashes(&stepped), hashes(&replayed));
    call(
        &mut tools,
        &a,
        Operation::Release { ticket },
        &mut clock,
        &mut transcript,
    );
    let state = call(
        &mut tools,
        &a,
        Operation::Inspect {
            expected: final_pin.clone(),
            query: query(QueryKind::State, 0, 1),
        },
        &mut clock,
        &mut transcript,
    );
    assert_eq!(state["items"], json!([{"i64":8}]));
    assert_eq!(state["truncated"], true);
    let checked = call(
        &mut tools,
        &a,
        Operation::Assert {
            expected: final_pin.clone(),
            checks: vec![Check {
                path: vec![0],
                equals: fluxr::structured::Value::I64(8),
            }],
        },
        &mut clock,
        &mut transcript,
    );
    assert_eq!(checked["passed"], true);
    for kind in [
        QueryKind::Scene,
        QueryKind::Entities,
        QueryKind::Metrics,
        QueryKind::Logs,
    ] {
        call(
            &mut tools,
            &a,
            Operation::Inspect {
                expected: final_pin.clone(),
                query: query(kind, 0, 8),
            },
            &mut clock,
            &mut transcript,
        );
    }
    let capture = tools
        .execute(
            &a,
            Operation::Capture {
                expected: final_pin.clone(),
                name: "scene".into(),
                width: 640,
                height: 480,
            },
            clock,
        )
        .unwrap_err();
    assert_eq!(capture.code, "unsupported");
    transcript.push(json!({"headless_capture":capture}));
    assert_eq!(
        tools
            .execute(
                &b,
                Operation::Observe {
                    world: final_pin.clone()
                },
                clock
            )
            .unwrap_err()
            .code,
        "unauthorized"
    );
    call(
        &mut tools,
        &a,
        Operation::Grant {
            expected: final_pin.clone(),
            grantee,
            mutation: false,
        },
        &mut clock,
        &mut transcript,
    );
    call(
        &mut tools,
        &b,
        Operation::Inspect {
            expected: final_pin.clone(),
            query: query(QueryKind::State, 1, 1),
        },
        &mut clock,
        &mut transcript,
    );
    assert_eq!(
        tools
            .execute(
                &b,
                Operation::Pause {
                    expected: final_pin.clone(),
                    paused: false
                },
                clock
            )
            .unwrap_err()
            .code,
        "unauthorized"
    );
    call(
        &mut tools,
        &a,
        Operation::Destroy {
            expected: final_pin,
        },
        &mut clock,
        &mut transcript,
    );
    call(
        &mut tools,
        &a,
        Operation::Destroy {
            expected: replay_pin,
        },
        &mut clock,
        &mut transcript,
    );
    assert_eq!(m.pressure().unwrap().worlds, 0);
    json!({"scenario":"FLX-024","pid":std::process::id(),"clock":"injected deterministic nanoseconds; no sleeps", "capabilities":capabilities,"hashes":hashes(&stepped),"transcript":transcript,"cleaned_worlds":true})
}
