use fluxr::{
    runtime::{ModulePin, Runtime},
    tasks::{
        admission::Quotas,
        control::{Blob, Control, Operation, PROTOCOL, Request, RequestContext},
        replay::{
            Action::{self, *},
            LocalAdapter, Recorder, Trace, WorldFixture, replay,
        },
        step::{State, StateSchema},
        *,
    },
};
use serde_json::json;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Instant;
const SOURCE: &str = include_str!("tasks/bounded_counter.fluxr");
const OWNER: &str = "redacted_reviewer_17";
const REQUEST: &str = "redacted_request_42";
const SEED: u64 = 941_026;

fn module() -> (Arc<Runtime>, WorldPin, StateSchema) {
    let runtime = Arc::new(Runtime::new());
    let module = ModulePin::from(&runtime.install("task", None, SOURCE).unwrap());
    let schema = StateSchema {
        id: "counter@v1".into(),
        tag: 17,
        cells: 1,
    };
    let world = WorldPin {
        session_id: "redacted_session_17".into(),
        world_id: "redacted_world_17".into(),
        code_revision: CodeRevision {
            program_snapshot: "a".repeat(64),
            modules: vec![module],
        },
        publication_epoch: 0,
        state_revision: 0,
        tick: 0,
        state_schema_id: schema.id.clone(),
        asset_revision: "b".repeat(64),
        resource_generation: 0,
        abi_version: "fluxr-game-abi-v1".into(),
    };
    (runtime, world, schema)
}
fn request(world: &WorldPin) -> Request {
    Request {
        protocol: PROTOCOL.into(),
        request_id: REQUEST.into(),
        input: RequestContext {
            world: world.clone(),
            task: None,
        },
        operation: Operation::Submit {
            module: "task".into(),
            export: "done".into(),
            state: Blob::from_state(&State {
                schema_id: world.state_schema_id.clone(),
                cells: vec![0],
            }),
            input: vec![1],
        },
    }
}
fn measure<T>(op: impl FnOnce() -> T) -> (T, u64) {
    let t = Instant::now();
    let result = std::hint::black_box(op());
    (result, t.elapsed().as_nanos() as u64)
}
const SCHEDULE: [Action; 8] = [
    Submit {
        request: 0,
        task: 0,
    },
    Submit {
        request: 0,
        task: 0,
    },
    Acknowledge { task: 0 },
    Dispatch { lease: 0 },
    Execute { lease: 0 },
    Complete { lease: 0 },
    Release { task: 0 },
    Release { task: 0 },
];

fn main() {
    fluxr::telemetry::configure("off").unwrap();
    let rounds: usize = std::env::args()
        .nth(1)
        .map(|s| s.parse().unwrap())
        .unwrap_or(100);
    assert!((1..=10000).contains(&rounds));
    let (runtime, world, schema) = module();
    let memory = BTreeMap::from([("counter".to_owned(), 0)]);
    let req = request(&world);
    let mut raw = serde_json::to_vec(&req).unwrap();
    raw.push(b'\n');
    let fresh = || {
        LocalAdapter::new(
            runtime.clone(),
            OWNER.into(),
            Quotas::default(),
            TaskLimits::default(),
            vec![WorldFixture {
                pin: world.clone(),
                schema: schema.clone(),
                memory: memory.clone(),
            }],
            vec![req.clone()],
            vec![],
            None,
        )
        .unwrap()
    };
    let direct = || {
        let c = Control::new(runtime.clone(), Quotas::default()).unwrap();
        c.register_world(OWNER.into(), world.clone(), schema.clone(), memory.clone())
            .unwrap();
        let admission = c.submit(OWNER, &req, &raw).unwrap();
        let id = &admission.context.task.task_id;
        assert_eq!(
            c.submit(OWNER, &req, &raw).unwrap().context,
            admission.context
        );
        c.acknowledge(OWNER, id).unwrap();
        let mut d = c.dispatch().unwrap();
        let proposal = d.execute();
        d.finish(proposal, 5);
        assert_eq!(c.status(OWNER, id).unwrap().lifecycle, "done");
        c.release(OWNER, id).unwrap();
        c.release(OWNER, id).unwrap();
    };
    let run = |record: bool| {
        let mut adapter = fresh();
        let mut recorder = record.then(|| Recorder::new(SEED, 0, &adapter).unwrap());
        let mut last = [0; 32];
        for (i, action) in SCHEDULE.into_iter().enumerate() {
            last = match &mut recorder {
                Some(r) => r.apply(i as u64, action, &mut adapter).unwrap(),
                None => adapter.apply(i as u64, action).unwrap(),
            };
            if i == 5 {
                assert_eq!(adapter.status(0).unwrap().lifecycle, "done");
            }
        }
        (last, recorder.map(Recorder::finish))
    };
    let (expected, trace) = run(true);
    let trace = trace.unwrap();
    let bytes = trace.encode().unwrap();
    assert!(!bytes.windows(9).any(|w| w == b"redacted_"));
    let mut samples = Vec::with_capacity(rounds);
    for round in 0..rounds {
        let mut ns = [0; 6];
        for offset in 0..4 {
            match (round + offset) % 4 {
                0 => ns[0] = measure(direct).1,
                1 => {
                    let (result, t) = measure(|| run(false));
                    assert_eq!(result.0, expected);
                    ns[1] = t;
                }
                2 => {
                    let ((last, captured), t) = measure(|| run(true));
                    ns[2] = t;
                    assert_eq!(last, expected);
                    let captured = captured.unwrap();
                    let (encoded, t) = measure(|| captured.encode().unwrap());
                    ns[3] = t;
                    assert_eq!(encoded, bytes);
                }
                _ => {
                    let (decoded, t) = measure(|| Trace::decode(&bytes).unwrap());
                    ns[4] = t;
                    assert_eq!(decoded, trace);
                    ns[5] = measure(|| replay(&decoded, &mut fresh()).unwrap()).1;
                }
            }
        }
        samples.push(ns);
    }
    println!(
        "{}",
        json!({"events":SCHEDULE.len(),"bytes":bytes.len(),"seed":SEED,"last":expected,
   "columns":["control","observed","record","encode","decode","replay"],"ns":samples})
    );
}
