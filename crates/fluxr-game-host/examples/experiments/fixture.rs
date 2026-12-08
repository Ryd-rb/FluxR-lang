//! Reusable executable coordinator fixture for FLX-024/027. No device, image
//! assertion, subprocess or Rust toolchain is used during checked edits.
#![allow(dead_code)]
use fluxr::{
    structured::Value,
    tasks::step::{State, StateSchema},
};
use fluxr_game_host::{
    experiments::{Budget, Client, Manager, World},
    publication::{BodyEdit, PrepareRequest},
    state_schema::{Field, Schema, Shape},
};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{
        Arc, Barrier,
        atomic::{AtomicU64, Ordering},
    },
};
pub const SOURCE: &str = include_str!("game.fluxr");
static NEXT: AtomicU64 = AtomicU64::new(0);
pub fn credentials() -> BTreeMap<String, Vec<u8>> {
    (0..4)
        .map(|i| {
            (
                format!("agent_{i}"),
                format!("fixture-only-secret-{i}").into_bytes(),
            )
        })
        .collect()
}
pub fn manager(budget: Budget) -> Manager {
    Manager::new(credentials(), budget).unwrap()
}
pub fn client(m: &Manager, i: usize) -> Client {
    m.authenticate(
        &format!("agent_{i}"),
        format!("fixture-only-secret-{i}").as_bytes(),
    )
    .unwrap()
}
pub fn fixture(root: &Path, source: &str) -> PathBuf {
    assert!(root.is_absolute() && !root.starts_with(env!("CARGO_MANIFEST_DIR")));
    let dir = root.join(format!(
        "experiment-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(dir.join("assets")).unwrap();
    let tasks = include_str!("../../../../examples/tasks/bounded_counter.fluxr")
        .strip_prefix("fluxr 1")
        .unwrap();
    std::fs::write(dir.join("game.fluxr"), format!("{source}\n{tasks}")).unwrap();
    std::fs::write(
        dir.join("assets/catalog.json"),
        include_bytes!("../minimal/assets/catalog.json"),
    )
    .unwrap();
    let mut manifest: serde_json::Value =
        serde_json::from_str(include_str!("../minimal/game.json")).unwrap();
    manifest["state_schema_id"] = "counter@v1".into();
    manifest["required_capabilities"] =
        serde_json::json!(["render.primitives", "game_random_next"]);
    manifest["frame_cells"] = 8192.into();
    std::fs::write(
        dir.join("game.json"),
        serde_json::to_vec(&manifest).unwrap(),
    )
    .unwrap();
    dir.join("game.json")
}
pub fn schema() -> Schema {
    Schema {
        id: "counter@v1".into(),
        shape: Shape::Record(vec![
            Field {
                name: "progress".into(),
                shape: Shape::I64,
            },
            Field {
                name: "roll".into(),
                shape: Shape::U64,
            },
        ]),
    }
}
pub fn task_schema() -> Schema {
    Schema {
        id: "counter@v1".into(),
        shape: Shape::Record(vec![Field {
            name: "counter".into(),
            shape: Shape::I64,
        }]),
    }
}
pub fn task(m: &Manager, c: &Client, w: &World, export: &str) -> String {
    m.admit_task(
        c,
        w,
        export.into(),
        StateSchema {
            id: "counter@v1".into(),
            tag: 17,
            cells: 1,
        },
        State {
            schema_id: "counter@v1".into(),
            cells: vec![0],
        },
    )
    .unwrap()
}
pub fn edit(gain: i64) -> PrepareRequest {
    PrepareRequest {
        edits: vec![BodyEdit {
            receiver: None,
            name: "gain".into(),
            tail: format!("ret {gain}"),
        }],
        state_revision: None,
    }
}
pub fn native(
    m: &Manager,
    c: &Client,
    w: &World,
    source: &str,
    args: &[Value],
) -> fluxr_game_host::Result<Value> {
    m.conformance_step(c, w, |rt| {
        rt.install("provider-test", None, source)?;
        rt.call("provider-test", "op", &[], args, Default::default())
            .map(|r| r.value)
    })
}
pub const CREATE: &str =
    "fluxr 1\npub op 0 uint ret host game_entity_create uint 4 int 41 float 1f float 0f float 0f";
pub const COUNTER: &str = "fluxr 1\npub op 2 entity uint amount int int ret host game_counter_add int 2 uint entity int amount";
pub const QUERY: &str = "fluxr 1\npub op 0 list uint ret host game_physics_query list uint 4 float 0f float 0f float 0f float 100f";
pub const DESTROY: &str =
    "fluxr 1\npub op 1 entity uint unit ret host game_entity_destroy unit 1 uint entity";

/// Four independently authenticated clients, OS worker threads, one Manager
/// and PID. Barriers and held task work prove overlapping admitted execution;
/// world progress, RNG, task identities and checked patches are asserted.
pub fn four_clients(root: &Path) -> serde_json::Value {
    let path = fixture(root, SOURCE);
    let manager = manager(Budget::default());
    let (broker, server) = fluxr_game_host::experiments::broker::Broker::bounded(32).unwrap();
    let barrier = Arc::new(Barrier::new(4));
    let threads: Vec<_> = (0..4).map(|i| {
        let m = broker.clone(); let barrier = barrier.clone(); let path = path.clone();
        std::thread::spawn(move || {
            let c = m.authenticate(format!("agent_{i}"),format!("fixture-only-secret-{i}").into_bytes()).unwrap();
            assert!(m.authenticate(format!("agent_{i}"),b"incorrect-secret-value".to_vec()).is_err());
            let w = m.create(&c,path,(i+1) as u64).unwrap();
            let proposal = m.draft(&c,&w).unwrap().prepare(edit((i+1) as i64),[7;32]).unwrap();
            assert!(m.promote(&c,proposal).unwrap().accepted);
            let id = m.admit_task(&c,&w,"step".into(),StateSchema {id:"counter@v1".into(),tag:17,cells:1},State{schema_id:"counter@v1".into(),cells:vec![0]}).unwrap();
            let work = m.begin_task(&c,&w,id,fluxr::tasks::Input::Ready(vec![(i+1) as i64])).unwrap();
            barrier.wait(); // all four outstanding work items coexist
            assert_eq!(m.pressure().unwrap().outstanding_quanta,4);
            barrier.wait();
            let result = work.execute();
            assert!(m.finish_task(&c,&w,result).unwrap());
            m.pause(&c,&w,false).unwrap();
            for _ in 0..24 { assert_eq!(m.step(&c,&w,vec![Default::default()]).unwrap().completed_ticks,1); }
            let observed = m.inspect(&c,&w).unwrap();
            let Value::Record(state) = &observed.state else { panic!() };
            assert_eq!(state[0],Value::I64(24*(i+1) as i64));
            assert_ne!(observed.rng,(i+1) as u64);
            let row = serde_json::json!({"pid":std::process::id(),"principal":c.principal(),"observed":observed});
            m.destroy(&c,&w).unwrap(); row
        })
    }).collect();
    drop(broker);
    server.serve(&manager);
    let rows: Vec<_> = threads.into_iter().map(|t| t.join().unwrap()).collect();
    let sessions: std::collections::BTreeSet<_> = rows
        .iter()
        .map(|r| r["observed"]["world"]["session_id"].as_str().unwrap())
        .collect();
    let rngs: std::collections::BTreeSet<_> = rows
        .iter()
        .map(|r| r["observed"]["rng"].as_u64().unwrap())
        .collect();
    assert_eq!(sessions.len(), 4);
    assert_eq!(rngs.len(), 4);
    assert_eq!(manager.pressure().unwrap().worlds, 0);
    serde_json::json!({"scenario":"FLX-020-four-authenticated-clients-v1","pid":std::process::id(),
        "same_process":true,"overlapping_admitted_tasks":4,"rust_compilation_during_edits":false,
        "clients":rows,"final_pressure":manager.pressure().unwrap(),"claim":"logical checked-world isolation; no native process fault sandbox"})
}
