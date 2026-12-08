//! Reusable real-provider composition fixture for FLX-027/025. Geometry and
//! logical audio only: no image fixtures, device playback or raster assertions.
#![allow(dead_code)]
use fluxr::{
    game_api::{Handle, Kind, Owner, ServiceLifecycle},
    structured::Value,
    tasks::{
        self,
        step::{State, StateSchema},
    },
};
use fluxr_game_host::{
    assets::{Source, Status},
    checkpoint::Data,
    experiments::{Budget, Client, Manager, World},
    migration::{Cancellation, Migration, Progress},
    publication::TaskMigration,
    state_schema::{Field, Schema, Shape},
};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, Instant},
};
static NEXT: AtomicU64 = AtomicU64::new(0);
pub fn source() -> String {
    let s=include_str!("../../tests/physics_script.fluxr").replace("\r\n","\n")
        .replace("rec State 5 entity uint steps int health int pickup int position list float","enum AssetRef 2 Empty none Bound uint\nrec State 6 entity uint steps int health int pickup int position list float asset enum AssetRef")
        .replace("ret new State 5 entity 0 100 0 list float 3 0f 1.01f 0f","ret new State 6 entity 0 100 0 list float 3 0f 1.01f 0f tag AssetRef Empty")
        .replace("new State 5 field state entity add field state steps 1 sub field state health 1 call pickup 2 field state pickup at position 0u position","new State 6 field state entity add field state steps 1 sub field state health 1 call pickup 2 field state pickup at position 0u position field state asset")
        .replace("do 2 ignored unit position list float 3","do 3 ignored unit position list float rng uint 4\n  set rng host game_random_next uint 0");
    format!(
        "{s}\nrec TaskState 2 schema uint cells list int\nrec TaskCommand 3 op uint id list uint value int\nrec TaskYield 2 state record TaskState commands list record TaskCommand\nenum TaskOutcome 3 Continue record TaskYield Waiting record TaskYield Done record TaskYield\npub keep 2 state record TaskState eventdata list int enum TaskOutcome ret wrap TaskOutcome Continue new TaskYield 2 state list record TaskCommand 0\n"
    )
}
pub fn record(id: &str, fields: Vec<(&str, Shape)>) -> Schema {
    Schema {
        id: id.into(),
        shape: Shape::Record(
            fields
                .into_iter()
                .map(|(name, shape)| Field {
                    name: name.into(),
                    shape,
                })
                .collect(),
        ),
    }
}
pub fn schema(id: &str) -> Schema {
    record(
        id,
        vec![
            ("entity", Shape::Handle(Kind::Entity)),
            ("steps", Shape::I64),
            ("health", Shape::I64),
            ("pickup", Shape::I64),
            (
                "position",
                Shape::List {
                    item: Box::new(Shape::F32),
                    max: 3,
                },
            ),
            (
                "asset",
                Shape::Variant(vec![None, Some(Box::new(Shape::Handle(Kind::Asset)))]),
            ),
        ],
    )
}
pub fn task_schema(id: &str) -> Schema {
    record(
        id,
        vec![
            ("entity", Shape::Handle(Kind::Entity)),
            ("asset", Shape::Handle(Kind::Asset)),
            ("ordinary", Shape::I64),
        ],
    )
}
pub fn mesh(scale: f32) -> Vec<u8> {
    let data: Vec<u8> = [-scale, 0., 0., scale, 0., 0., 0., scale, 0.]
        .iter()
        .flat_map(|f| f32::to_le_bytes(*f))
        .collect();
    let mut json=serde_json::to_vec(&serde_json::json!({"asset":{"version":"2.0"},"scene":0,"scenes":[{"nodes":[0]}],"nodes":[{"mesh":0}],"buffers":[{"byteLength":data.len()}],"bufferViews":[{"buffer":0,"byteOffset":0,"byteLength":data.len()}],"accessors":[{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3","min":[-scale,0.,0.],"max":[scale,scale,0.]}],"meshes":[{"primitives":[{"attributes":{"POSITION":0}}]}]})).unwrap();
    while json.len() % 4 != 0 {
        json.push(b' ');
    }
    let mut out = b"glTF".to_vec();
    out.extend(2u32.to_le_bytes());
    out.extend(((28 + json.len() + data.len()) as u32).to_le_bytes());
    out.extend((json.len() as u32).to_le_bytes());
    out.extend(b"JSON");
    out.extend(json);
    out.extend((data.len() as u32).to_le_bytes());
    out.extend(b"BIN\0");
    out.extend(data);
    out
}
pub fn audio() -> Vec<u8> {
    let frames = 64u32;
    let size = frames * 4;
    let mut out = b"RIFF".to_vec();
    out.extend((36 + size).to_le_bytes());
    out.extend(b"WAVEfmt ");
    out.extend(16u32.to_le_bytes());
    out.extend(3u16.to_le_bytes());
    out.extend(1u16.to_le_bytes());
    out.extend(44100u32.to_le_bytes());
    out.extend((44100u32 * 4).to_le_bytes());
    out.extend(4u16.to_le_bytes());
    out.extend(32u16.to_le_bytes());
    out.extend(b"data");
    out.extend(size.to_le_bytes());
    for i in 0..frames {
        out.extend(((i as f32 * 0.1).sin() * 0.02).to_le_bytes());
    }
    out
}
pub fn manifest(root: &Path) -> PathBuf {
    assert!(root.is_absolute() && !root.starts_with(env!("CARGO_MANIFEST_DIR")));
    let root = root.join(format!(
        "production-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(root.join("assets")).unwrap();
    std::fs::write(root.join("game.fluxr"), source()).unwrap();
    std::fs::write(
        root.join("assets/catalog.json"),
        include_bytes!("../minimal/assets/catalog.json"),
    )
    .unwrap();
    std::fs::write(root.join("assets/arena.glb"), mesh(0.5)).unwrap();
    std::fs::write(root.join("assets/cue.wav"), audio()).unwrap();
    let mut m: serde_json::Value =
        serde_json::from_str(include_str!("../minimal/game.json")).unwrap();
    m["state_schema_id"] = "production@v1".into();
    m["state_entities"] = serde_json::json!([[0]]);
    m["frame_cells"] = 8192.into();
    m["required_capabilities"] = serde_json::json!([
        "render.primitives",
        "game_entity_create",
        "game_entity_snapshot",
        "game_physics_box",
        "game_physics_capsule",
        "game_character_move",
        "game_random_next"
    ]);
    std::fs::write(root.join("game.json"), serde_json::to_vec(&m).unwrap()).unwrap();
    root.join("game.json")
}
pub fn manager() -> (Manager, Client, Client) {
    let m = Manager::new(
        BTreeMap::from([
            ("owner".into(), b"production-owner-key".to_vec()),
            ("foreign".into(), b"production-foreign-key".to_vec()),
        ]),
        Budget::default(),
    )
    .unwrap();
    let a = m.authenticate("owner", b"production-owner-key").unwrap();
    let b = m
        .authenticate("foreign", b"production-foreign-key")
        .unwrap();
    (m, a, b)
}
pub fn pin(m: &Manager, c: &Client, w: &World) -> fluxr_game_host::WorldPin {
    m.inspect(c, w).unwrap().world
}
pub fn decoded(m: &Manager, c: &Client, w: &World) -> Data {
    Data::decode(m.checkpoint(c, w).unwrap().bytes()).unwrap()
}
pub fn wait(m: &Manager, c: &Client, w: &World, ticket: &str) -> fluxr_game_host::assets::Receipt {
    let until = Instant::now() + Duration::from_secs(10);
    loop {
        let r = m.semantic_asset_status(c, w, ticket).unwrap();
        if r.status != Status::Loading {
            return r;
        }
        assert!(Instant::now() < until, "bounded fixture asset wait");
        std::thread::sleep(Duration::from_millis(1));
    }
}
pub fn prepare(
    m: &Manager,
    c: &Client,
    w: &World,
    id: u64,
    path: &str,
    format: fluxr::native_runtime::asset_data::Format,
) -> (String, fluxr_game_host::WorldPin) {
    let base = pin(m, c, w);
    let ticket = m
        .semantic_asset_request(
            c,
            w,
            &base,
            id,
            Source {
                path: path.into(),
                format,
                clips: vec![],
                anchors: vec![],
                semantic: true,
            },
        )
        .unwrap();
    let receipt = wait(m, c, w, &ticket);
    assert_eq!(receipt.status, Status::Ready, "{receipt:?}");
    assert_eq!(pin(m, c, w), base);
    (ticket, base)
}
pub fn step(m: &Manager, c: &Client, w: &World) -> String {
    m.pause(c, w, false).unwrap();
    let r = m.step(c, w, &[Default::default()]).unwrap();
    assert!(r.fault.is_none(), "{:?}", r.fault);
    assert_eq!(r.completed_ticks, 1);
    r.ticks[0].semantic_hash.clone()
}
pub fn entity(state: &Value) -> u64 {
    let Value::Record(f) = state else { panic!() };
    let Value::U64(v) = f[0] else { panic!() };
    v
}
pub fn logical(state: &Value) -> Value {
    let Value::Record(f) = state else { panic!() };
    let mut f = f.to_vec();
    f[0] = Value::U64(2);
    if let Value::Variant(1, Some(_)) = &f[5] {
        f[5] = Value::Variant(1, Some(std::sync::Arc::new(Value::U64(7))));
    }
    Value::Record(f.into())
}
pub fn bodies(data: &Data) -> Vec<serde_json::Value> {
    let restored = fluxr_game_host::physics::Physics::stage_restore(
        &data.world.empty_native,
        Owner {
            session_id: "fixture-observation".into(),
            world_id: format!("copy_{}", NEXT.fetch_add(1, Ordering::Relaxed)),
            resource_generation: 1,
        },
        fluxr_game_host::physics::MAX_BYTES,
    )
    .unwrap();
    let mut result = restored.world.observation().unwrap().entities();
    for item in &mut result {
        item.as_object_mut().unwrap().remove("handle");
    }
    result.sort_by_key(|x| x["logical_id"].as_str().unwrap().to_string());
    result
}
pub fn bind_game_asset(m: &Manager, c: &Client, w: &World, task: &str, asset: Handle) {
    let gm = format!(
        "fluxr 1\nenum AssetRef 2 Empty none Bound uint\nrec S 6 entity uint steps int health int pickup int position list float asset enum AssetRef\npub migrate 1 state record S record S ret new S 6 field state entity field state steps field state health field state pickup field state position wrap AssetRef Bound {}u\n",
        asset.to_wire()
    );
    let tm = "fluxr 1\nrec Cells 3 entity int asset int ordinary int\npub migrate 1 state record Cells record Cells ret state\n";
    let proposal = m
        .transition_capture(c, w)
        .unwrap()
        .prepare(
            &source(),
            Migration::prepare(
                &gm,
                "migrate",
                schema("production@v1"),
                schema("production@v2"),
                Default::default(),
            )
            .unwrap(),
            BTreeMap::from([(
                task.into(),
                TaskMigration {
                    migration: Migration::prepare(
                        tm,
                        "migrate",
                        task_schema("production@v1"),
                        task_schema("production@v2"),
                        Default::default(),
                    )
                    .unwrap(),
                    schema: StateSchema {
                        id: "production@v2".into(),
                        tag: 17,
                        cells: 3,
                    },
                },
            )]),
        )
        .unwrap();
    m.migrate(
        c,
        w,
        proposal,
        &Cancellation::default(),
        &Progress::default(),
    )
    .unwrap();
}
pub fn run(root: &Path) -> serde_json::Value {
    use fluxr::native_runtime::asset_data::{CpuAsset, Format};
    let path = manifest(root);
    let (m, a, b) = manager();
    let parent = m.create(&a, &path, 17).unwrap();
    m.configure_checkpoints(&a, &parent, schema("production@v1"), BTreeMap::new(), false)
        .unwrap();
    step(&m, &a, &parent);
    let scene = pin(&m, &a, &parent);
    assert_eq!(m.committed_scene(&a, &parent, &scene).unwrap().len(), 4);
    let (ticket, base) = prepare(&m, &a, &parent, 7, "arena.glb", Format::Glb);
    let before = pin(&m, &a, &parent);
    assert!(
        m.semantic_asset_publish(&b, &parent, &base, &ticket)
            .is_err()
    );
    assert_eq!(pin(&m, &a, &parent), before);
    let adopted = m
        .semantic_asset_publish(&a, &parent, &base, &ticket)
        .unwrap();
    assert_ne!(adopted.asset_revision, base.asset_revision);
    assert!(m.committed_scene(&a, &parent, &adopted).unwrap().is_empty());
    let (ticket, base) = prepare(&m, &a, &parent, 8, "cue.wav", Format::Audio);
    m.semantic_asset_publish(&a, &parent, &base, &ticket)
        .unwrap();
    let (_, audio) = m.semantic_asset_binding(&a, &parent, 8).unwrap();
    assert!(matches!(audio.generation().cpu(),CpuAsset::Audio(bytes)if !bytes.is_empty()));
    assert!(audio.generation().device().is_none());
    drop(audio);
    let (old, old_pin) = m.semantic_asset_binding(&a, &parent, 7).unwrap();
    assert!(matches!(old_pin.generation().cpu(), CpuAsset::Mesh(_)));
    let old_identity = old_pin.generation().receipt.content_sha256.clone().unwrap();
    let h = entity(&m.inspect(&a, &parent).unwrap().state);
    let task = m
        .admit_task(
            &a,
            &parent,
            "keep".into(),
            StateSchema {
                id: "production@v1".into(),
                tag: 17,
                cells: 3,
            },
            State {
                schema_id: "production@v1".into(),
                cells: vec![h as i64, old.to_wire() as i64, old.to_wire() as i64],
            },
        )
        .unwrap();
    m.configure_checkpoints(
        &a,
        &parent,
        schema("production@v1"),
        BTreeMap::from([(task.clone(), task_schema("production@v1"))]),
        false,
    )
    .unwrap();
    bind_game_asset(&m, &a, &parent, &task, old);
    let saved = m.checkpoint(&a, &parent).unwrap();
    let saved_data = Data::decode(saved.bytes()).unwrap();
    assert_eq!(bodies(&saved_data).len(), 2);
    let child = m
        .fork_with_provider(
            &a,
            &saved,
            fluxr_game_host::experiments::ForkProvider::ProductionPhysics,
        )
        .unwrap();
    let (child_asset, child_pin) = m.semantic_asset_binding(&a, &child, 7).unwrap();
    assert_ne!(child_asset, old);
    assert_eq!(
        child_pin.generation().receipt.content_sha256.as_deref(),
        Some(old_identity.as_str())
    );
    assert!(m.validate_semantic_asset(&a, &child, old).is_err());
    assert!(m.validate_semantic_asset(&a, &parent, child_asset).is_err());
    assert!(
        m.validate_semantic_asset(&a, &parent, Handle::from_wire(1))
            .is_err()
    );
    let child_data = decoded(&m, &a, &child);
    assert_eq!(
        logical(&child_data.world.state),
        logical(&saved_data.world.state)
    );
    assert_ne!(
        entity(&child_data.world.state),
        entity(&saved_data.world.state)
    );
    assert_eq!(
        child_data.tasks.values().next().unwrap().cells[2],
        old.to_wire() as i64
    );
    assert_eq!(
        child_data.tasks.values().next().unwrap().cells[0],
        entity(&child_data.world.state) as i64
    );
    assert_eq!(
        child_data.tasks.values().next().unwrap().cells[1],
        child_asset.to_wire() as i64
    );
    for _ in 0..5 {
        step(&m, &a, &parent);
        step(&m, &a, &child);
        let p = decoded(&m, &a, &parent);
        let c = decoded(&m, &a, &child);
        assert_eq!(logical(&p.world.state), logical(&c.world.state));
        assert_eq!(p.world.rng, c.world.rng);
        assert_eq!(bodies(&p), bodies(&c));
    }
    let parent_before = decoded(&m, &a, &parent);
    step(&m, &a, &child);
    assert_eq!(pin(&m, &a, &parent), m.inspect(&a, &parent).unwrap().world);
    assert_eq!(bodies(&decoded(&m, &a, &parent)), bodies(&parent_before));
    let worker = m
        .begin_task(&a, &parent, &task, tasks::Input::Ready(vec![]))
        .unwrap()
        .execute();
    std::fs::write(path.parent().unwrap().join("assets/arena.glb"), mesh(0.9)).unwrap();
    let (ticket, base) = prepare(&m, &a, &parent, 7, "arena.glb", Format::Glb);
    let new_pin = m
        .semantic_asset_publish(&a, &parent, &base, &ticket)
        .unwrap();
    assert!(m.committed_scene(&a, &parent, &new_pin).unwrap().is_empty());
    assert!(m.finish_task(&a, &parent, worker).is_err());
    let (fresh, fresh_pin) = m.semantic_asset_binding(&a, &parent, 7).unwrap();
    assert_ne!(fresh, old);
    assert_ne!(
        fresh_pin.generation().receipt.content_sha256.as_deref(),
        Some(old_identity.as_str())
    );
    assert_eq!(
        old_pin.generation().receipt.content_sha256.as_deref(),
        Some(old_identity.as_str())
    );
    assert_eq!(
        child_pin.generation().receipt.content_sha256.as_deref(),
        Some(old_identity.as_str())
    );
    m.rollback(&a, &parent, &saved).unwrap();
    let restored = pin(&m, &a, &parent);
    assert!(
        restored.publication_epoch.parse::<u64>().unwrap()
            > new_pin.publication_epoch.parse().unwrap()
    );
    assert_eq!(restored.asset_revision, saved_data.world.pin.asset_revision);
    assert!(
        m.committed_scene(&a, &parent, &restored)
            .unwrap()
            .is_empty()
    );
    assert!(m.validate_semantic_asset(&a, &parent, fresh).is_err());
    let (after, after_pin) = m.semantic_asset_binding(&a, &parent, 7).unwrap();
    assert_ne!(after, fresh);
    assert_eq!(
        after_pin.generation().receipt.content_sha256.as_deref(),
        Some(old_identity.as_str())
    );
    let first = step(&m, &a, &parent);
    m.rollback(&a, &parent, &saved).unwrap();
    assert_eq!(step(&m, &a, &parent), first);
    m.destroy(&a, &child).unwrap();
    assert!(m.validate_semantic_asset(&a, &child, child_asset).is_err());
    drop(child);
    assert_eq!(m.pressure().unwrap().worlds, 2);
    drop(child_pin);
    assert_eq!(m.pressure().unwrap().worlds, 1);
    let mut effects = fluxr_game_host::simulation::Effects::headless();
    effects.bind_asset(&old_pin, 0).unwrap();
    effects.bind_asset(&after_pin, 1).unwrap();
    step(&m, &a, &parent);
    let final_data = decoded(&m, &a, &parent);
    assert!(
        bodies(&final_data)
            .iter()
            .any(|e| e["character"] == true && e["grounded"] == true)
    );
    serde_json::json!({"pid":std::process::id(),"physics_profile":fluxr_game_host::physics::PROFILE,"asset_importer":fluxr::native_runtime::asset_data::IMPORTER,"logical_assets":["geometry-only GLB","CPU PCM audio"],"bodies":bodies(&final_data),"restored_tick":restored.tick,"old_asset":old_identity,"new_asset":fresh_pin.generation().receipt.content_sha256,"parent_continued":true,"child_teardown_preserved_parent":true,"device_voices_restored":false,"image_tests":false})
}
