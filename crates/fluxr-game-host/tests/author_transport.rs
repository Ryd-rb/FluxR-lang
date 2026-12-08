#[path = "../examples/experiments/fixture.rs"]
mod fixture;
use fixture::*;
use fluxr_game_host::{
    author_transport::{self, Session},
    experiments::Budget,
    inspection::{Project, Tools},
};
use serde_json::{Value as Json, json};
use std::{collections::BTreeMap, path::PathBuf};
fn root() -> PathBuf {
    std::env::var_os("FLUXR_GAME_TEST_ROOT")
        .expect("external fixture root")
        .into()
}
fn projects() -> BTreeMap<String, Project> {
    BTreeMap::from([(
        "game".into(),
        Project {
            manifest: fixture(&root(), SOURCE),
            checkpoint_schema: Some(schema()),
            conformance_checkpoints: false,
        },
    )])
}
fn hex(i: usize) -> String {
    format!("fixture-only-secret-{i}")
        .bytes()
        .map(|b| format!("{b:02x}"))
        .collect()
}
fn request(s: &mut Session<'_>, i: usize, action: Json) -> author_transport::Response {
    let raw=serde_json::to_vec(&json!({"protocol":author_transport::PROTOCOL,"request_id":"fixture_request","author":format!("agent_{i}"),"credential_hex":hex(i),"action":action})).unwrap();
    let response = s.handle(&raw, 0);
    let encoded = serde_json::to_string(&response).unwrap();
    assert!(!encoded.contains(&hex(i)));
    response
}
fn call(s: &mut Session<'_>, i: usize, action: Json) -> Json {
    let response = request(s, i, action);
    response
        .result
        .unwrap_or_else(|| panic!("fixture failed: {:?}", response.error))
}
fn tool(op: Json) -> Json {
    json!({"kind":"tools","request":{"protocol":"fluxr-game-agent-tools-v1","request_id":"fixture_tool","operation":op}})
}
fn author(op: Json) -> Json {
    json!({"kind":"author","operation":op})
}
fn connect(s: &mut Session<'_>, i: usize) -> Json {
    call(s, i, json!({"kind":"connect"}))
}
fn spawn(s: &mut Session<'_>, i: usize) -> Json {
    call(
        s,
        i,
        tool(json!({"op":"spawn","project":"game","seed":i+1})),
    )["world"]
        .clone()
}
fn latest(s: &mut Session<'_>, i: usize, w: &Json) -> Json {
    call(s, i, tool(json!({"op":"observe","world":w})))["world"].clone()
}
fn patch(s: &mut Session<'_>, i: usize, w: &Json, n: i64) -> u64 {
    call(s,i,author(json!({"op":"prepare_patch","expected":w,"edits":[{"receiver":null,"name":"gain","tail":format!("ret {n}")}],"state_revision":null})))["artifact"].as_u64().unwrap()
}
fn step(s: &mut Session<'_>, i: usize, w: &Json) -> Json {
    let submitted = call(s, i, tool(json!({"op":"step","expected":w,"ticks":1})));
    let id = submitted["ticket"].as_u64().unwrap();
    assert!(s.tools.advance(1, None));
    let response = call(s, i, tool(json!({"op":"poll","ticket":id})));
    assert_eq!(response["status"], "completed");
    call(s, i, tool(json!({"op":"release","ticket":id})));
    response["world"].clone()
}
fn state(s: &mut Session<'_>, i: usize, w: &Json) -> Json {
    call(s,i,tool(json!({"op":"inspect","expected":w,"query":{"kind":"state","path":[],"offset":0,"limit":8}})))["items"].clone()
}
#[test]
fn four_named_protocol_clients_have_private_worlds_and_granted_author_forks() {
    let m = manager(Budget::default());
    let tools = Tools::new(&m, projects(), None, false).unwrap();
    let mut s = Session::new(&m, tools, &credentials());
    let clients: Vec<_> = (0..4).map(|i| connect(&mut s, i)).collect();
    let worlds: Vec<_> = (0..4).map(|i| spawn(&mut s, i)).collect();
    assert_eq!(
        worlds
            .iter()
            .map(|w| w["session_id"].as_str().unwrap())
            .collect::<std::collections::BTreeSet<_>>()
            .len(),
        4
    );
    assert_eq!(
        request(&mut s, 1, tool(json!({"op":"observe","world":worlds[0]})))
            .error
            .unwrap()
            .code,
        "unauthorized"
    );
    call(
        &mut s,
        0,
        tool(
            json!({"op":"grant","expected":worlds[0],"grantee":clients[1]["client"],"mutation":true}),
        ),
    );
    let fork = call(&mut s, 1, author(json!({"op":"fork","expected":worlds[0]})))["world"].clone();
    let next = step(&mut s, 1, &fork);
    assert_eq!(state(&mut s, 1, &next)[0], json!({"i64":1}));
    assert_eq!(state(&mut s, 0, &worlds[0])[0], json!({"i64":0}));
    s.disconnect_all(2);
    assert_eq!(m.pressure().unwrap().worlds, 0);
}
#[test]
fn shared_base_proposals_conflict_rebase_and_do_not_lose_state() {
    let m = manager(Budget::default());
    let tools = Tools::new(&m, projects(), None, false).unwrap();
    let mut s = Session::new(&m, tools, &credentials());
    connect(&mut s, 0);
    let b = connect(&mut s, 1);
    let c = connect(&mut s, 2);
    let w = spawn(&mut s, 0);
    for grantee in [&b["client"], &c["client"]] {
        call(
            &mut s,
            0,
            tool(json!({"op":"grant","expected":w,"grantee":grantee,"mutation":true})),
        );
    }
    let p1 = patch(&mut s, 1, &w, 7);
    let p2 = patch(&mut s, 2, &w, 9);
    assert!(
        request(
            &mut s,
            0,
            author(json!({"op":"publish","expected":w,"artifact":p1}))
        )
        .error
        .is_some()
    );
    let winner = call(
        &mut s,
        1,
        author(json!({"op":"publish","expected":w,"artifact":p1})),
    );
    assert_eq!(winner["accepted"], true);
    let committed = latest(&mut s, 0, &w);
    let before = state(&mut s, 0, &committed);
    let loser = call(
        &mut s,
        2,
        author(json!({"op":"publish","expected":w,"artifact":p2})),
    );
    assert_eq!(loser["accepted"], false);
    assert!(!loser["conflict"].is_null());
    assert_eq!(latest(&mut s, 0, &w), committed);
    assert_eq!(state(&mut s, 0, &committed), before);
    let next = step(&mut s, 0, &committed);
    assert_eq!(state(&mut s, 0, &next)[0], json!({"i64":7}));
    let p = patch(&mut s, 2, &next, 9);
    assert_eq!(
        call(
            &mut s,
            2,
            author(json!({"op":"publish","expected":next,"artifact":p}))
        )["accepted"],
        true
    );
    let fresh = latest(&mut s, 0, &w);
    let next = step(&mut s, 0, &fresh);
    assert_eq!(state(&mut s, 0, &next)[0], json!({"i64":16}));
}
fn migration_request(w: &Json, body: &str, exact_state: bool) -> Json {
    let to = json!({"id":"counter@v2","shape":{"record":[{"name":"score","shape":"i64"},{"name":"roll","shape":"u64"},{"name":"bonus","shape":"i64"}]}});
    author(
        json!({"op":"prepare_migration","expected":w,"source":include_str!("../examples/state-migration/new.fluxr"),"game":{"source":body,"export":"migrate","from":schema(),"to":to,"limits":{"instructions":1000,"cells":1024,"frames":64}},"tasks":{},"exact_state":exact_state}),
    )
}
#[test]
fn checked_migration_failure_boundary_progress_and_rollback_use_retained_caps() {
    let m = manager(Budget::default());
    let tools = Tools::new(&m, projects(), None, false).unwrap();
    let mut s = Session::new(&m, tools, &credentials());
    connect(&mut s, 0);
    let w = spawn(&mut s, 0);
    let checkpoint = call(&mut s, 0, author(json!({"op":"checkpoint","expected":w})))["artifact"]
        .as_u64()
        .unwrap();
    let body = include_str!("../examples/state-migration/game-migration.fluxr");
    let bad = body.replace("field state progress", "div 1 0");
    let p = call(&mut s, 0, migration_request(&w, &bad, false))["artifact"]
        .as_u64()
        .unwrap();
    assert!(
        request(
            &mut s,
            0,
            author(json!({"op":"publish","expected":w,"artifact":p}))
        )
        .error
        .is_some()
    );
    assert_eq!(latest(&mut s, 0, &w), w);
    assert_eq!(state(&mut s, 0, &w)[0], json!({"i64":0}));
    let p = call(&mut s, 0, migration_request(&w, body, false))["artifact"]
        .as_u64()
        .unwrap();
    let advanced = step(&mut s, 0, &w);
    let migrated = call(
        &mut s,
        0,
        author(json!({"op":"publish","expected":w,"artifact":p})),
    )["world"]
        .clone();
    assert_eq!(migrated["tick"], advanced["tick"]);
    assert_eq!(state(&mut s, 0, &migrated)[0], json!({"i64":1}));
    let restored = call(
        &mut s,
        0,
        author(json!({"op":"rollback","expected":migrated,"artifact":checkpoint})),
    )["world"]
        .clone();
    assert_eq!(restored["state_schema_id"], "counter@v1");
    assert_eq!(state(&mut s, 0, &restored)[0], json!({"i64":0}));
    assert_ne!(restored["publication_epoch"], w["publication_epoch"]);
    assert!(
        request(
            &mut s,
            0,
            author(json!({"op":"rollback","expected":w,"artifact":checkpoint}))
        )
        .error
        .is_some()
    );
    call(
        &mut s,
        0,
        author(json!({"op":"release","artifact":checkpoint})),
    );
}
#[test]
fn strict_auth_source_and_limits_reject_without_credential_echo_or_state_loss() {
    let m = manager(Budget::default());
    let tools = Tools::new(&m, projects(), None, false).unwrap();
    let mut s = Session::new(&m, tools, &credentials());
    connect(&mut s, 0);
    let w = spawn(&mut s, 0);
    let page = call(
        &mut s,
        0,
        author(json!({"op":"source","expected":w,"offset":0,"limit":32768})),
    );
    assert!(page["source"].as_str().unwrap().contains("pub game_frame"));
    let mut raw = json!({"protocol":author_transport::PROTOCOL,"request_id":"correlation","author":"agent_0","credential_hex":hex(1),"action":{"kind":"connect"}});
    let response = s.handle(&serde_json::to_vec(&raw).unwrap(), 0);
    assert_eq!(response.error.unwrap().code, "unauthorized");
    raw["credential_hex"] = hex(0).into();
    raw["unknown"] = json!(hex(0));
    let response = s.handle(&serde_json::to_vec(&raw).unwrap(), 0);
    assert_eq!(response.request_id, "correlation");
    assert!(!serde_json::to_string(&response).unwrap().contains(&hex(0)));
    let request = author(
        json!({"op":"prepare_patch","expected":w,"edits":[{"receiver":null,"name":"gain","tail":"ret unknown_symbol"}],"state_revision":null}),
    );
    assert!(self::request(&mut s, 0, request).error.is_some());
    assert_eq!(latest(&mut s, 0, &w), w);
    assert!(
        self::request(
            &mut s,
            0,
            author(json!({"op":"source","expected":w,"offset":0,"limit":32769}))
        )
        .error
        .is_some()
    );
    let mut excessive = migration_request(
        &w,
        include_str!("../examples/state-migration/game-migration.fluxr"),
        false,
    );
    excessive["operation"]["game"]["limits"]["instructions"] = 1_000_001.into();
    assert!(self::request(&mut s, 0, excessive).error.is_some());
    assert_eq!(latest(&mut s, 0, &w), w);
}
#[test]
fn disconnect_cancels_pending_playtest_and_retained_work_then_reconnect_is_fresh() {
    let m = manager(Budget::default());
    let tools = Tools::new(&m, projects(), None, false).unwrap();
    let mut s = Session::new(&m, tools, &credentials());
    let first = connect(&mut s, 0);
    let w = spawn(&mut s, 0);
    let _p = patch(&mut s, 0, &w, 5);
    call(
        &mut s,
        0,
        tool(json!({"op":"step","expected":w,"ticks":128})),
    );
    call(&mut s, 0, json!({"kind":"disconnect"}));
    assert_eq!(m.pressure().unwrap().worlds, 0);
    assert!(!s.tools.advance(10, None));
    let fresh = connect(&mut s, 0);
    assert_ne!(fresh["client"], first["client"]);
    assert!(
        request(&mut s, 0, tool(json!({"op":"observe","world":w})))
            .error
            .is_some()
    );
}
fn triangle(scale: f32) -> Vec<u8> {
    // Geometry-only GLB: no textures, pixels, images or visual metadata tests.
    let data: Vec<_> = [-scale, 0., 0., scale, 0., 0., 0., scale, 0.]
        .iter()
        .flat_map(|f| f.to_le_bytes())
        .collect();
    let mut json=serde_json::to_vec(&json!({"asset":{"version":"2.0"},"scene":0,"scenes":[{"nodes":[0]}],"nodes":[{"mesh":0}],"buffers":[{"byteLength":data.len()}],"bufferViews":[{"buffer":0,"byteOffset":0,"byteLength":data.len()}],"accessors":[{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3","min":[-scale,0.,0.],"max":[scale,scale,0.]}],"meshes":[{"primitives":[{"attributes":{"POSITION":0}}]}]})).unwrap();
    while json.len() % 4 != 0 {
        json.push(b' ');
    }
    let mut bytes = Vec::new();
    bytes.extend(b"glTF");
    bytes.extend(2u32.to_le_bytes());
    bytes.extend(((28 + json.len() + data.len()) as u32).to_le_bytes());
    bytes.extend((json.len() as u32).to_le_bytes());
    bytes.extend(b"JSON");
    bytes.extend(json);
    bytes.extend((data.len() as u32).to_le_bytes());
    bytes.extend(b"BIN\0");
    bytes.extend(data);
    bytes
}
#[test]
fn semantic_geometry_candidate_is_private_until_publication_and_foreign_tickets_reject() {
    let m = manager(Budget::default());
    let mut p = projects();
    let manifest = p.get("game").unwrap().manifest.clone();
    std::fs::write(
        manifest.parent().unwrap().join("assets/triangle.glb"),
        triangle(1.),
    )
    .unwrap();
    let tools = Tools::new(&m, std::mem::take(&mut p), None, false).unwrap();
    let mut s = Session::new(&m, tools, &credentials());
    connect(&mut s, 0);
    connect(&mut s, 1);
    let w = spawn(&mut s, 0);
    let foreign = spawn(&mut s, 1);
    let candidate = call(
        &mut s,
        0,
        author(
            json!({"op":"asset","expected":w,"operation":{"op":"request","asset_id":7,"source":{"path":"triangle.glb","format":"Glb","clips":[],"anchors":[],"semantic":true}}}),
        ),
    );
    let ticket = candidate["ticket"].as_str().unwrap();
    assert_eq!(latest(&mut s, 0, &w), w);
    assert!(request(&mut s,1,author(json!({"op":"asset","expected":foreign,"operation":{"op":"observe","ticket":ticket}}))).error.is_some());
    let started = std::time::Instant::now();
    loop {
        let response = call(
            &mut s,
            0,
            author(json!({"op":"asset","expected":w,"operation":{"op":"observe","ticket":ticket}})),
        );
        if response["receipt"]["status"] != "Loading" {
            break;
        }
        assert!(started.elapsed() < std::time::Duration::from_secs(10));
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    let published = call(
        &mut s,
        0,
        author(json!({"op":"asset","expected":w,"operation":{"op":"publish","ticket":ticket}})),
    )["world"]
        .clone();
    assert_ne!(published["asset_revision"], w["asset_revision"]);
    assert_ne!(published["resource_generation"], w["resource_generation"]);
    assert_eq!(state(&mut s, 0, &published), state(&mut s, 1, &foreign));
    assert!(request(&mut s,0,author(json!({"op":"asset","expected":published,"operation":{"op":"publish","ticket":ticket}}))).error.is_some());
    std::fs::write(
        manifest.parent().unwrap().join("assets/triangle.glb"),
        triangle(2.),
    )
    .unwrap();
    let prepared = call(
        &mut s,
        0,
        author(
            json!({"op":"asset","expected":published,"operation":{"op":"request","asset_id":7,"source":{"path":"triangle.glb","format":"Glb","clips":[],"anchors":[],"semantic":true}}}),
        ),
    );
    let stale_ticket = prepared["ticket"].as_str().unwrap();
    let current = call(
        &mut s,
        0,
        tool(json!({"op":"pause","expected":published,"paused":true})),
    )["world"]
        .clone();
    assert!(request(&mut s,0,author(json!({"op":"asset","expected":published,"operation":{"op":"publish","ticket":stale_ticket}}))).error.is_some());
    assert_eq!(latest(&mut s, 0, &current), current);
    assert_eq!(current["asset_revision"], published["asset_revision"]);
    call(
        &mut s,
        0,
        author(
            json!({"op":"asset","expected":published,"operation":{"op":"cancel","ticket":stale_ticket}}),
        ),
    );
}

#[test]
fn prebuilt_stdio_front_door_patches_without_rust_toolchain_and_preserves_binary() {
    use sha2::{Digest, Sha256};
    use std::{
        io::{BufRead, BufReader, Write},
        process::{Command, Stdio},
    };
    let exe = std::path::Path::new(env!("CARGO_BIN_EXE_fluxr-game-host"));
    let before = Sha256::digest(std::fs::read(exe).unwrap());
    let project = projects().remove("game").unwrap();
    let path = project
        .manifest
        .parent()
        .unwrap()
        .join("author-config.json");
    let authors: BTreeMap<_, _> = (0..4).map(|i| (format!("agent_{i}"), hex(i))).collect();
    std::fs::write(&path,serde_json::to_vec(&json!({"authors":authors,"projects":{"game":{"manifest":project.manifest,"checkpoint_schema":schema(),"conformance_checkpoints":false}},"capture_root":null})).unwrap()).unwrap();
    let mut child = Command::new(exe)
        .args(["--authoring", path.to_str().unwrap()])
        .env("PATH", "")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let pid = child.id();
    let mut input = child.stdin.take().unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap());
    let mut rpc = |i: usize, action: Json| {
        let payload = json!({"protocol":author_transport::PROTOCOL,"request_id":"prebuilt","author":format!("agent_{i}"),"credential_hex":hex(i),"action":action});
        serde_json::to_writer(&mut input, &payload).unwrap();
        input.write_all(b"\n").unwrap();
        input.flush().unwrap();
        let mut line = String::new();
        output.read_line(&mut line).unwrap();
        let response: Json = serde_json::from_str(&line).unwrap();
        assert_eq!(
            response["outcome"], "ok",
            "front door rejected fixture: {:?}",
            response["error"]
        );
        response["result"].clone()
    };
    for i in 0..4 {
        assert_eq!(rpc(i, json!({"kind":"connect"}))["pid"], pid);
    }
    let w = rpc(0, tool(json!({"op":"spawn","project":"game","seed":1})))["world"].clone();
    let p=rpc(0,author(json!({"op":"prepare_patch","expected":w,"edits":[{"receiver":null,"name":"gain","tail":"ret 12"}],"state_revision":null})))["artifact"].clone();
    assert_eq!(
        rpc(0, author(json!({"op":"publish","expected":w,"artifact":p})))["accepted"],
        true
    );
    drop(rpc);
    drop(input);
    assert!(child.wait().unwrap().success());
    assert_eq!(Sha256::digest(std::fs::read(exe).unwrap()), before);
    println!(
        "prebuilt authoring PID {pid}; 4 protocol identities available; empty PATH; unchanged executable; harness only, no real authors started"
    );
}

#[test]
fn asset_cancel_and_disconnect_remain_available_after_ordinary_output_exhaustion() {
    let mut budget = Budget::default();
    budget.output_bytes = 1 << 20;
    let m = manager(budget);
    let p = projects();
    let manifest = p["game"].manifest.clone();
    std::fs::write(
        manifest.parent().unwrap().join("assets/triangle.glb"),
        triangle(1.),
    )
    .unwrap();
    let tools = Tools::new(&m, p, None, false).unwrap();
    let mut s = Session::new(&m, tools, &credentials());
    connect(&mut s, 0);
    let w = spawn(&mut s, 0);
    let candidate = call(
        &mut s,
        0,
        author(
            json!({"op":"asset","expected":w,"operation":{"op":"request","asset_id":7,"source":{"path":"triangle.glb","format":"Glb","semantic":true}}}),
        ),
    );
    for attempt in 0..2000 {
        let response = request(
            &mut s,
            0,
            author(json!({"op":"source","expected":w,"offset":0,"limit":32768})),
        );
        if response.error.is_some() {
            break;
        }
        assert!(attempt < 1999, "output quota was not enforced");
    }
    call(
        &mut s,
        0,
        author(
            json!({"op":"asset","expected":w,"operation":{"op":"cancel","ticket":candidate["ticket"]}}),
        ),
    );
    assert_eq!(latest(&mut s, 0, &w), w);
    call(&mut s, 0, json!({"kind":"disconnect"}));
    assert_eq!(m.pressure().unwrap().worlds, 0);
}

#[test]
fn frozen_local_profile_reserves_four_independent_import_workspaces() {
    let budget = author_transport::local_budget();
    assert_eq!(budget.asset_bytes, 4 * 1024 * 1024);
    assert_eq!(budget.asset_import_bytes, 80 * 1024 * 1024);
    assert_eq!(budget.native_jobs, 1);
    assert_eq!(budget.gpu_bytes, 0);
    assert!(4 * budget.world_reservation() <= budget.global_reserved_bytes);
    assert!(budget.world_reservation() <= budget.bytes_per_agent);
    assert!(budget.worlds >= 4);
    assert!(budget.sessions >= 4);
    let caps = author_transport::capabilities();
    assert_eq!(caps["profile"]["name"], author_transport::LOCAL_PROFILE);
    assert_eq!(
        caps["profile"]["asset_import_bytes_per_job"],
        budget.asset_import_bytes
    );
}
