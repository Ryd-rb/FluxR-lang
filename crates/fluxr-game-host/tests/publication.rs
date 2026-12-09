use fluxr::{
    collaboration::DeclarationKey,
    structured::{
        Value,
        authoring::{
            Cancellation, QueryLimits,
            current::{CurrentProposal, CurrentSource},
        },
    },
    tasks::{
        self,
        step::{State, StateSchema},
    },
};
use fluxr_game_host::{
    Host,
    publication::{Bounds, Capture, Coordinator, StatePolicy},
    simulation::{Configuration, Effects},
};
use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
};

const SOURCE: &str = "fluxr 1\nenum Draw 8 Clear int R1 none R2 none R3 none Camera none Box none R6 none Overlay none\nrec Frame 3 state int draws list enum Draw close bool\npub gain 0 int ret 1\npub bonus 0 int ret 2\npub game_init 0 int ret 0\npub game_frame 1 state int record Frame ret new Frame 3 add state add call gain 0 call bonus 0 list enum Draw 0 false\n";
static NEXT: AtomicU64 = AtomicU64::new(1);
fn fixture() -> PathBuf {
    let root =
        PathBuf::from(std::env::var_os("FLUXR_GAME_TEST_ROOT").expect("external fixture root"))
            .join(format!(
                "publication-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
    assert!(root.is_absolute() && !root.starts_with(env!("CARGO_MANIFEST_DIR")));
    fs::create_dir_all(root.join("assets")).unwrap();
    let task = include_str!("../../../examples/tasks/bounded_counter.fluxr")
        .strip_prefix("fluxr 1")
        .unwrap();
    fs::write(root.join("game.fluxr"), format!("{SOURCE}{task}")).unwrap();
    fs::write(
        root.join("assets/catalog.json"),
        include_bytes!("../examples/minimal/assets/catalog.json"),
    )
    .unwrap();
    let mut m: serde_json::Value =
        serde_json::from_str(include_str!("../examples/minimal/game.json")).unwrap();
    m["state_schema_id"] = "counter@v1".into();
    m["required_capabilities"] = serde_json::json!(["render.primitives"]);
    fs::write(root.join("game.json"), serde_json::to_vec(&m).unwrap()).unwrap();
    root.join("game.json")
}
fn coordinator(bounds: Bounds) -> (Host, Coordinator) {
    let mut host = Host::new();
    let game = host.load(&fixture()).unwrap();
    (host, Coordinator::new(game, bounds).unwrap())
}
fn compiler() -> [u8; 32] {
    use sha2::{Digest, Sha256};
    Sha256::digest(fs::read(std::env::current_exe().unwrap()).unwrap()).into()
}
#[cfg(fluxr_dev_overlay)]
#[test]
fn interactive_preview_keeps_tick_and_state_until_the_next_checked_frame() {
    let (_host, mut c) = coordinator(Bounds::default());
    let request = |body: &str| {
        serde_json::from_value(serde_json::json!({"edits":[{"name":"gain","tail":body}]})).unwrap()
    };
    let mut effects = Effects::headless();
    let before = c.generation();
    assert!(
        c.interactive_preview(request("ret div 1 0"), [2; 32], &mut effects)
            .is_err()
    );
    assert_eq!(c.generation().world.pin(), before.world.pin());
    c.interactive_preview(request("ret 8"), [2; 32], &mut effects)
        .unwrap();
    let after = c.generation();
    let old = fluxr_game_host::publication::overlay_snapshot(before.world.pin()).unwrap();
    let live = fluxr_game_host::publication::overlay_snapshot(after.world.pin()).unwrap();
    assert_eq!(old.code.generation + 1, live.code.generation);
    assert_ne!(old.code.source_sha256, live.code.source_sha256);
    assert_eq!(old.code.native_digest, live.code.native_digest);
    assert_eq!(old.code.compiler_sha256, live.code.compiler_sha256);
    assert_eq!(
        live.code.source_sha256,
        after.world.pin().code_revision.modules[0].source_sha256
    );
    assert_eq!(before.world.state(), after.world.state());
    assert_eq!(before.world.tick(), after.world.tick());
    let result = c
        .simulate(Configuration::default(), |sim| {
            sim.step(&[Default::default()], &mut effects)
        })
        .unwrap();
    assert!(result.fault.is_none());
    assert_eq!(c.generation().world.state(), &Value::I64(10));
    let request=serde_json::from_value(serde_json::json!({"edits":[{"name":"game_frame","tail":
        "ret new Frame 3 add state call gain 0 list enum Draw 1 wrap Draw Clear 611219199 false"}]})).unwrap();
    let tick = c.generation().world.tick();
    let draws = c
        .interactive_preview(request, [2; 32], &mut effects)
        .unwrap();
    assert!(matches!(draws.as_slice(), [Value::Variant(0, Some(_))]));
    assert_eq!(tick, c.generation().world.tick());
}
fn proposal(source: &CurrentSource, name: &str, tail: &str) -> CurrentProposal {
    let cancel = Cancellation::default();
    let key = DeclarationKey {
        receiver: None,
        name: name.into(),
    };
    let draft = source.begin(&[key.clone()], &cancel).unwrap();
    let ticket = draft
        .context(draft.binding(), &key, &[], QueryLimits::default(), &cancel)
        .unwrap();
    draft
        .replace_body(&ticket, tail, &cancel)
        .unwrap()
        .finish(name, &cancel)
        .unwrap()
}
fn patch(
    capture: &Capture,
    n: i64,
    policy: StatePolicy,
) -> fluxr_game_host::publication::PreparedPatch {
    let source = capture.open_source(compiler()).unwrap();
    let p = proposal(&source, "gain", &format!("ret {n}"));
    capture
        .prepare(
            source.prepare(&[p], &Cancellation::default()).unwrap(),
            policy,
        )
        .unwrap()
}
#[cfg(fluxr_dev_overlay)]
#[test]
fn interactive_patch_rechecks_code_and_state_after_preparation() {
    let (_host, mut c) = coordinator(Bounds::default());
    let capture = c.capture();
    let exact = patch(
        &capture,
        4,
        StatePolicy::ExactRevision(capture.pin().state_revision.clone()),
    );
    let independent = patch(&capture, 5, StatePolicy::Independent);
    let stale = patch(&capture, 6, StatePolicy::Independent);
    tick(&mut c);
    let ticked = c.generation();
    let mut effects = Effects::headless();
    let cancel = Cancellation::default();
    assert_eq!(
        c.admit_interactive_patch(exact, &mut effects, &cancel)
            .unwrap_err()
            .code,
        "state_conflict"
    );
    assert_eq!(c.generation().world.pin(), ticked.world.pin());
    c.admit_interactive_patch(independent, &mut effects, &cancel)
        .unwrap();
    let published = c.generation();
    assert_eq!(published.world.tick(), ticked.world.tick());
    assert_eq!(published.world.state(), ticked.world.state());
    assert_eq!(
        c.admit_interactive_patch(stale, &mut effects, &cancel)
            .unwrap_err()
            .code,
        "code_conflict"
    );
    assert_eq!(c.generation().world.pin(), published.world.pin());
}

fn tick(c: &mut Coordinator) {
    let r = c
        .simulate(Configuration::default(), |sim| {
            sim.step(&[Default::default()], &mut Effects::headless())
        })
        .unwrap();
    assert!(r.fault.is_none(), "{:?}", r.fault);
    assert_eq!(r.completed_ticks, 1);
}
fn task(c: &mut Coordinator) -> String {
    c.admit_task(
        "step".into(),
        StateSchema {
            id: "counter@v1".into(),
            tag: 17,
            cells: 1,
        },
        State {
            schema_id: "counter@v1".into(),
            cells: vec![0],
        },
        tasks::TaskLimits::default(),
    )
    .unwrap()
}

#[test]
fn next_boundary_publishes_whole_closure_and_retains_old_operation() {
    let (_host, mut c) = coordinator(Bounds::default());
    let old = c.generation();
    let mut inflight = old.code.prepare(Default::default()).unwrap();
    let frame = inflight.evaluate(&old.world).unwrap();
    let capture = c.capture();
    let worker = std::thread::spawn(move || patch(&capture, 10, StatePolicy::Independent));
    tick(&mut c); // state moves while worker prepares; independent patch uses latest state
    c.queue(worker.join().unwrap()).unwrap();
    let decision = c.activate_next().unwrap();
    assert!(decision.accepted, "{decision:?}");
    assert_eq!(decision.activation_tick, "1");
    assert_eq!(decision.publication_epoch, "1");
    assert_eq!(c.generation().world.state(), &Value::I64(3));
    assert!(c.commit_frame(frame).is_err());
    // The old entry dispatch and transitive helper stay coherent after publication.
    let old_frame = inflight.evaluate(&old.world).unwrap();
    assert!(c.commit_frame(old_frame).is_err());
    tick(&mut c);
    assert_eq!(c.generation().world.state(), &Value::I64(15));
    assert_eq!(old.world.state(), &Value::I64(0));
    assert_eq!(old.world.pin().publication_epoch, "0");
}

#[test]
fn same_epoch_has_one_winner_and_disjoint_edits_require_structural_composition() {
    let (_host, mut c) = coordinator(Bounds::default());
    let capture = c.capture();
    let p1 = patch(&capture, 10, StatePolicy::Independent);
    let p2 = patch(&capture, 20, StatePolicy::Independent);
    c.queue(p1).unwrap();
    c.queue(p2).unwrap();
    assert!(c.activate_next().unwrap().accepted);
    let pin = c.generation().world.pin().clone();
    assert_eq!(
        c.activate_next().unwrap().conflict.as_deref(),
        Some("code_conflict")
    );
    assert_eq!(c.generation().world.pin(), &pin);
    let capture = c.capture();
    let source = capture.open_source(compiler()).unwrap();
    let proposals = [
        proposal(&source, "gain", "ret 11"),
        proposal(&source, "bonus", "ret 22"),
    ];
    let prepared = source
        .prepare(&proposals, &Cancellation::default())
        .unwrap();
    assert_eq!(prepared.report().accepted.len(), 2);
    c.queue(capture.prepare(prepared, StatePolicy::Independent).unwrap())
        .unwrap();
    assert!(c.activate_next().unwrap().accepted);
    tick(&mut c);
    assert_eq!(c.generation().world.state(), &Value::I64(33));
    // Overlap and protected transitive readers reject the whole candidate.
    let capture = c.capture();
    let source = capture.open_source(compiler()).unwrap();
    let p = source
        .prepare(
            &[
                proposal(&source, "gain", "ret 1"),
                proposal(&source, "gain", "ret 2"),
            ],
            &Cancellation::default(),
        )
        .unwrap();
    assert!(capture.prepare(p, StatePolicy::Independent).is_err());
}

#[test]
fn final_rejection_preserves_pending_task_then_duplicate_response_is_stale() {
    let (_host, mut c) = coordinator(Bounds::default());
    let id = task(&mut c);
    let capture = c.capture();
    let state = capture.pin().state_revision.clone();
    c.queue(patch(&capture, 9, StatePolicy::ExactRevision(state)))
        .unwrap();
    tick(&mut c); // stale state, but no code change; bounded old task still valid
    let work = c
        .begin_task(&id, tasks::Input::Ready(vec![7]), Default::default())
        .unwrap();
    let before = c.generation();
    let decision = c.activate_next().unwrap();
    assert_eq!(decision.conflict.as_deref(), Some("state_conflict"));
    assert_eq!(c.task(&id).unwrap().lifecycle(), tasks::Lifecycle::Running);
    assert_eq!(c.generation().world.pin(), before.world.pin());
    let proposal = work.execute();
    // Model a duplicated worker response with the same complete Context and
    // exact checked identity. The normal owned-work API cannot clone a response.
    let runtime = fluxr::runtime::Runtime::new();
    let info = runtime
        .install("game", None, &c.generation().code.source)
        .unwrap();
    let mut shadow = tasks::Task::new(
        runtime
            .capture_pinned(&fluxr::runtime::ModulePin::from(&info))
            .unwrap(),
        "step".into(),
        c.task_context(&id).unwrap(),
        StateSchema {
            id: "counter@v1".into(),
            tag: 17,
            cells: 1,
        },
        State {
            schema_id: "counter@v1".into(),
            cells: vec![0],
        },
        tasks::TaskLimits::default(),
    )
    .unwrap();
    let duplicate = shadow
        .begin(
            c.task_context(&id).unwrap(),
            tasks::Input::Ready(vec![7]),
            Default::default(),
        )
        .unwrap()
        .execute();
    let commit = c.prepare_task(&id, proposal).unwrap();
    let duplicate_commit = c.prepare_task(&id, duplicate).unwrap();
    c.publish_task(&id, commit).unwrap();
    assert_eq!(c.task(&id).unwrap().state().cells, vec![7]);
    assert_eq!(c.generation().memory["counter"], 1);
    let pin = c.generation().world.pin().clone();
    assert!(c.publish_task(&id, duplicate_commit).is_err());
    assert_eq!(c.generation().world.pin(), &pin);
    assert_eq!(c.generation().memory["counter"], 1);
}

#[test]
fn successful_patch_invalidates_delayed_task_but_failed_authority_cas_does_not() {
    let (_host, mut c) = coordinator(Bounds::default());
    let (_host2, foreign) = coordinator(Bounds::default());
    let id = task(&mut c);
    let work = c
        .begin_task(&id, tasks::Input::Ready(vec![4]), Default::default())
        .unwrap();
    // Same content/epoch, different opaque program authority. Rebinding the
    // structural candidate to a local capture still cannot bypass final CAS.
    let source = foreign.capture().open_source(compiler()).unwrap();
    let edit = source
        .prepare(
            &[proposal(&source, "gain", "ret 50")],
            &Cancellation::default(),
        )
        .unwrap();
    let p = c.capture().prepare(edit, StatePolicy::Independent).unwrap();
    c.queue(p).unwrap();
    let before = c.generation();
    assert_eq!(
        c.activate_next().unwrap().conflict.as_deref(),
        Some("publication_conflict")
    );
    assert_eq!(c.generation().world.pin(), before.world.pin());
    let commit = c.prepare_task(&id, work.execute()).unwrap();
    c.publish_task(&id, commit).unwrap();
    let delayed = c
        .begin_task(&id, tasks::Input::Ready(vec![8]), Default::default())
        .unwrap();
    c.queue(patch(&c.capture(), 5, StatePolicy::Independent))
        .unwrap();
    assert!(c.activate_next().unwrap().accepted);
    assert_eq!(c.task(&id).unwrap().pin().task_generation, 1);
    assert!(c.prepare_task(&id, delayed.execute()).is_err());
    assert_eq!(c.generation().memory["counter"], 1);
    assert_eq!(c.task(&id).unwrap().state().cells, vec![4]);
}

#[test]
fn foreign_world_duplicate_frames_cancel_and_resource_failure_preserve_roots() {
    let (_host, mut c) = coordinator(Bounds::default());
    let (_host2, foreign) = coordinator(Bounds::default());
    c.queue(patch(&foreign.capture(), 5, StatePolicy::Independent))
        .unwrap();
    let before = c.generation();
    assert_eq!(
        c.activate_next().unwrap().conflict.as_deref(),
        Some("foreign_world")
    );
    assert_eq!(c.generation().world.pin(), before.world.pin());
    c.queue(patch(&c.capture(), 5, StatePolicy::Independent))
        .unwrap();
    assert_eq!(
        c.reject_next("operator cancelled")
            .unwrap()
            .conflict
            .as_deref(),
        Some("cancelled")
    );
    let mut prepared = before.code.prepare(Default::default()).unwrap();
    let frame = prepared.evaluate(&before.world).unwrap();
    let duplicate = prepared.evaluate(&before.world).unwrap();
    c.commit_frame(frame).unwrap();
    assert!(c.commit_frame(duplicate).is_err());
    let pin = c.generation().world.pin().clone();
    let capture = c.capture();
    let source = capture.open_source(compiler()).unwrap();
    let key = DeclarationKey {
        receiver: None,
        name: "gain".into(),
    };
    let cancel = Cancellation::default();
    let draft = source.begin(&[key.clone()], &cancel).unwrap();
    let ticket = draft
        .context(draft.binding(), &key, &[], QueryLimits::default(), &cancel)
        .unwrap();
    assert!(draft.replace_body(&ticket, "ret false", &cancel).is_err()); // failed interface/type check
    assert!(draft.replace_body(&ticket, "ret add", &cancel).is_err()); // failed parse
    assert_eq!(c.generation().world.pin(), &pin);
    let bytes = c.inspect().retained_code_bytes;
    let (_host3, mut tiny) = coordinator(Bounds {
        retained_code_bytes: bytes + 1,
        ..Bounds::default()
    });
    let patch = patch(&tiny.capture(), 4, StatePolicy::Independent);
    assert!(tiny.queue(patch).is_err());
    assert_eq!(tiny.inspect().world.publication_epoch, "0");
}

#[test]
fn unchanged_source_publication_still_rejects_old_prepared_revision() {
    let (_host, mut c) = coordinator(Bounds::default());
    let old = c.generation();
    let mut prepared = old.code.prepare(Default::default()).unwrap();
    c.queue(patch(&c.capture(), 1, StatePolicy::Independent))
        .unwrap();
    assert!(c.activate_next().unwrap().accepted);
    let current = c.generation();
    assert_eq!(
        current.world.pin().code_revision.modules[0].source_sha256,
        old.world.pin().code_revision.modules[0].source_sha256
    );
    assert_ne!(
        current.world.pin().code_revision.modules[0].revision,
        old.world.pin().code_revision.modules[0].revision
    );
    assert!(prepared.evaluate(&current.world).is_err());
    assert!(prepared.evaluate(&old.world).is_ok());
}

#[test]
fn pure_task_export_can_share_gameplay_module_with_unrelated_host_services() {
    let path = fixture();
    let source = path.with_file_name("game.fluxr");
    let mut text = fs::read_to_string(&source).unwrap();
    text.push_str("\npub read_input 0 list float ret host game_input_snapshot list float 0\npub impure_step 2 state record TaskState eventdata list int enum TaskOutcome do 1 ignored list float 2 set ignored call read_input 0 ret call step 2 state eventdata\n");
    fs::write(source, text).unwrap();
    let mut manifest: serde_json::Value =
        serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    manifest["required_capabilities"] =
        serde_json::json!(["render.primitives", "game_input_snapshot"]);
    fs::write(&path, serde_json::to_vec(&manifest).unwrap()).unwrap();
    let mut host = Host::new();
    let mut c = Coordinator::new(host.load(&path).unwrap(), Bounds::default()).unwrap();
    let id = task(&mut c);
    let work = c
        .begin_task(&id, tasks::Input::Ready(vec![9]), Default::default())
        .unwrap();
    let commit = c.prepare_task(&id, work.execute()).unwrap();
    c.publish_task(&id, commit).unwrap();
    assert_eq!(c.task(&id).unwrap().state().cells, vec![9]);
    assert_eq!(c.generation().memory["counter"], 1);
    assert!(
        c.admit_task(
            "impure_step".into(),
            StateSchema {
                id: "counter@v1".into(),
                tag: 17,
                cells: 1
            },
            State {
                schema_id: "counter@v1".into(),
                cells: vec![0]
            },
            Default::default()
        )
        .is_err()
    );
}

#[test]
fn terminal_task_fault_commits_control_revision_and_preserves_gameplay() {
    let (_host, mut c) = coordinator(Bounds::default());
    let id = c
        .admit_task(
            "wrongschema".into(),
            StateSchema {
                id: "counter@v1".into(),
                tag: 17,
                cells: 1,
            },
            State {
                schema_id: "counter@v1".into(),
                cells: vec![0],
            },
            Default::default(),
        )
        .unwrap();
    let work = c
        .begin_task(&id, tasks::Input::Ready(vec![]), Default::default())
        .unwrap();
    let before = c.generation();
    let commit = c.prepare_task(&id, work.execute()).unwrap();
    let receipt = c.publish_task(&id, commit).unwrap();
    assert!(receipt.failure.is_some());
    let current = c.generation();
    assert_eq!(current.world.state(), before.world.state());
    assert_eq!(current.memory, before.memory);
    assert_eq!(current.world.tick(), before.world.tick());
    assert_ne!(
        current.world.pin().state_revision,
        before.world.pin().state_revision
    );
    assert_eq!(current.tasks[&id].lifecycle, "fault");
    assert_eq!(current.tasks[&id].state, vec![0]);
}

#[test]
fn terminal_outcomes_retain_historical_code_identity_and_code_reservation() {
    let (_host, mut c) = coordinator(Bounds::default());
    let initial_bytes = c.inspect().retained_code_bytes;
    let old = c.generation().world.pin().code_revision.clone();
    let id = c
        .admit_task(
            "done".into(),
            StateSchema {
                id: "counter@v1".into(),
                tag: 17,
                cells: 1,
            },
            State {
                schema_id: "counter@v1".into(),
                cells: vec![4],
            },
            Default::default(),
        )
        .unwrap();
    let work = c
        .begin_task(&id, tasks::Input::Ready(vec![]), Default::default())
        .unwrap();
    let commit = c.prepare_task(&id, work.execute()).unwrap();
    c.publish_task(&id, commit).unwrap();
    c.queue(patch(&c.capture(), 9, StatePolicy::Independent))
        .unwrap();
    assert!(c.activate_next().unwrap().accepted);
    tick(&mut c);
    let current = c.generation();
    let historical = &current.tasks[&id];
    assert_eq!(historical.lifecycle, "done");
    assert_eq!(historical.terminal_result, Some(vec![4]));
    assert_eq!(historical.code_revision, old);
    assert_eq!(historical.code_generation.revision, old);
    assert_ne!(historical.code_revision, current.world.pin().code_revision);
    assert!(c.inspect().retained_code_bytes > initial_bytes);
}

#[test]
fn expired_session_cannot_publish_delayed_task_or_admit_more_work() {
    let (mut host, mut c) = coordinator(Bounds::default());
    let id = task(&mut c);
    let work = c
        .begin_task(&id, tasks::Input::Ready(vec![8]), Default::default())
        .unwrap();
    let commit = c.prepare_task(&id, work.execute()).unwrap();
    let before = c.generation();
    host.shutdown();
    assert!(c.publish_task(&id, commit).is_err());
    assert!(
        c.begin_task(&id, tasks::Input::Ready(vec![8]), Default::default())
            .is_err()
    );
    assert_eq!(c.generation().world.pin(), before.world.pin());
    assert_eq!(c.generation().memory, before.memory);
    assert_eq!(c.task(&id).unwrap().state().cells, vec![0]);
}

#[test]
fn retained_generations_and_audit_are_bounded_and_measured_under_repeated_patches() {
    let (_host, mut c) = coordinator(Bounds {
        retained_generations: 2,
        audit: 3,
        ..Bounds::default()
    });
    let first = c.generation();
    tick(&mut c);
    let p = patch(&c.capture(), 8, StatePolicy::Independent);
    c.queue(p).unwrap();
    let second = c.generation();
    assert_eq!(c.activate_next().unwrap().conflict.as_deref(), Some("busy"));
    drop(first);
    drop(second);
    for n in 1..=32 {
        c.queue(patch(&c.capture(), n, StatePolicy::Independent))
            .unwrap();
        let d = c.activate_next().unwrap();
        assert!(d.accepted, "{d:?}");
        println!("{}", serde_json::to_string(&d).unwrap());
        tick(&mut c);
        let i = c.inspect();
        assert!(i.retained_generations <= 2);
        assert!(i.retained_code_bytes < 32 * 1024 * 1024);
    }
    assert_eq!(c.decisions().len(), 3);
    println!("{}", serde_json::to_string(&c.inspect()).unwrap());
}
