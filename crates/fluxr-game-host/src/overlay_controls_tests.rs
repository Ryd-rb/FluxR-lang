use super::*;
use crate::{
    Host,
    publication::Bounds,
    state_schema::{Schema, Shape},
};
use std::{fs, path::PathBuf};
const SOURCE: &str = "fluxr 1\nenum Draw 8 Clear int R1 none R2 none R3 none Camera none Box none R6 none Overlay none\nrec Frame 3 state int draws list enum Draw close bool\npub gain 0 int ret 1\npub game_init 0 int ret 0\npub game_frame 1 state int record Frame ret new Frame 3 add state call gain 0 list enum Draw 0 false\n";
fn owner(state: bool) -> (Host, Coordinator, Effects) {
    static SERIAL: AtomicU64 = AtomicU64::new(0);
    let root =
        PathBuf::from(std::env::var_os("FLUXR_GAME_TEST_ROOT").expect("external fixture root"))
            .join(format!(
                "overlay-controls-{}-{}",
                std::process::id(),
                SERIAL.fetch_add(1, Ordering::Relaxed)
            ));
    assert!(root.is_absolute() && !root.starts_with(env!("CARGO_MANIFEST_DIR")));
    fs::create_dir_all(root.join("assets")).unwrap();
    fs::write(root.join("game.fluxr"), SOURCE).unwrap();
    fs::write(
        root.join("assets/catalog.json"),
        include_bytes!("../examples/minimal/assets/catalog.json"),
    )
    .unwrap();
    let mut manifest: Json =
        serde_json::from_str(include_str!("../examples/minimal/game.json")).unwrap();
    manifest["required_capabilities"] = json!(["render.primitives"]);
    fs::write(
        root.join("game.json"),
        serde_json::to_vec(&manifest).unwrap(),
    )
    .unwrap();
    let mut host = Host::new();
    let game = host.load(&root.join("game.json")).unwrap();
    let mut owner = Coordinator::new(game, Bounds::default()).unwrap();
    if state {
        owner
            .configure_checkpoints(
                Schema {
                    id: "minimal-counter@v1".into(),
                    shape: Shape::I64,
                },
                BTreeMap::new(),
            )
            .unwrap();
    }
    (host, owner, Effects::headless())
}
fn request(owner: &Coordinator, id: u64, action: Action, artifact: Option<u64>) -> Request {
    Request {
        id,
        expected: owner.generation().world.pin().clone(),
        artifact,
        action,
    }
}
fn run(
    controls: &mut Controls,
    owner: &mut Coordinator,
    effects: &mut Effects,
    req: Request,
) -> Vec<Update> {
    controls.submit(req).unwrap();
    let mut updates = vec![];
    for _ in 0..258 {
        if !controls.pending() {
            return updates;
        }
        updates.push(controls.service(owner, effects).unwrap());
    }
    panic!("bounded service exhausted")
}
fn command(
    controls: &mut Controls,
    owner: &mut Coordinator,
    effects: &mut Effects,
    id: u64,
    action: Action,
    artifact: Option<u64>,
) -> Vec<Update> {
    let req = request(owner, id, action, artifact);
    run(controls, owner, effects, req)
}
#[test]
fn one_tick_per_service_cancel_and_duplicate_do_not_reexecute() {
    let (_host, mut owner, mut effects) = owner(false);
    let mut controls = Controls::new(false);
    let before = owner.generation().world.tick();
    let req = request(&owner, 1, Action::Step(3), None);
    controls.submit(req.clone()).unwrap();
    assert_eq!(
        owner.generation().world.tick(),
        before,
        "submit/pause cannot tick"
    );
    let first = controls.service(&mut owner, &mut effects).unwrap();
    assert_eq!(first.receipt["phase"], "prepared");
    assert_eq!(owner.generation().world.tick(), before + 1);
    assert!(first.draws.is_some());
    controls.cancel();
    let cancelled = controls.service(&mut owner, &mut effects).unwrap();
    assert_eq!(cancelled.receipt["phase"], "cancelled");
    assert_eq!(cancelled.receipt["completed_ticks"], 1);
    assert_eq!(owner.generation().world.tick(), before + 1);
    assert!(!controls.pending());
    let duplicate = run(&mut controls, &mut owner, &mut effects, req.clone());
    assert_eq!(duplicate[0].receipt["duplicate"], true);
    assert_eq!(owner.generation().world.tick(), before + 1);
    assert!(duplicate[0].draws.is_none());
    let mut conflict = req;
    conflict.action = Action::Step(1);
    assert_eq!(controls.submit(conflict).unwrap_err().code, "conflict");
}
#[test]
fn stale_and_foreign_pins_and_mid_batch_intervention_never_mutate() {
    let (_host, mut owner, mut effects) = owner(false);
    let mut controls = Controls::new(false);
    let mut foreign = request(&owner, 1, Action::Step(1), None);
    foreign.expected.world_id = "other".into();
    assert_eq!(
        run(&mut controls, &mut owner, &mut effects, foreign)[0].receipt["error"]["code"],
        "foreign_world"
    );
    let stale = request(&owner, 2, Action::Step(1), None);
    command(
        &mut controls,
        &mut owner,
        &mut effects,
        3,
        Action::Step(1),
        None,
    );
    assert_eq!(controls.submit(stale).unwrap_err().code, "expired");
    let mut stale = request(&owner, 4, Action::Step(1), None);
    stale.expected.state_revision = "0".into();
    let tick = owner.generation().world.tick();
    assert_eq!(
        run(&mut controls, &mut owner, &mut effects, stale)[0].receipt["error"]["code"],
        "stale_world"
    );
    assert_eq!(owner.generation().world.tick(), tick);
    let req = request(&owner, 5, Action::Step(2), None);
    controls.submit(req).unwrap();
    controls.service(&mut owner, &mut effects).unwrap();
    owner
        .simulate(Default::default(), |sim| {
            sim.step(&[Default::default()], &mut effects)
        })
        .unwrap();
    let tick = owner.generation().world.tick();
    assert_eq!(
        controls.service(&mut owner, &mut effects).unwrap().receipt["error"]["code"],
        "stale_world"
    );
    assert_eq!(owner.generation().world.tick(), tick);
}
#[test]
fn restore_code_keeps_current_state_and_exact_source_while_state_restore_rewinds() {
    let (_host, mut owner, mut effects) = owner(true);
    let mut controls = Controls::new(true);
    command(
        &mut controls,
        &mut owner,
        &mut effects,
        1,
        Action::Checkpoint,
        None,
    );
    let artifact = controls.latest_artifact();
    let original = owner.generation().code.clone();
    let patch = serde_json::from_value(json!({"edits":[{"name":"gain","tail":"ret 8"}]})).unwrap();
    owner
        .interactive_preview(patch, [2; 32], &mut effects)
        .unwrap();
    command(
        &mut controls,
        &mut owner,
        &mut effects,
        2,
        Action::Step(1),
        None,
    );
    assert_eq!(owner.generation().world.state(), &Value::I64(8));
    let tick = owner.generation().world.tick();
    let rng = owner.game.world.rng;
    let restored = command(
        &mut controls,
        &mut owner,
        &mut effects,
        3,
        Action::RestoreCode,
        artifact,
    );
    assert_eq!(restored[0].receipt["phase"], "activated");
    assert!(restored[0].draws.is_some());
    assert_eq!(owner.generation().world.state(), &Value::I64(8));
    assert_eq!(owner.generation().world.tick(), tick);
    assert_eq!(owner.game.world.rng, rng);
    assert!(Arc::ptr_eq(&owner.generation().code, &original));
    assert_eq!(owner.generation().code.source, SOURCE);
    assert_eq!(
        owner.generation().world.pin().code_revision,
        original.revision
    );
    command(
        &mut controls,
        &mut owner,
        &mut effects,
        4,
        Action::Step(1),
        None,
    );
    assert_eq!(owner.generation().world.state(), &Value::I64(9));
    let restored = command(
        &mut controls,
        &mut owner,
        &mut effects,
        5,
        Action::RestoreState,
        artifact,
    );
    assert_eq!(restored[0].receipt["phase"], "activated");
    assert!(restored[0].draws.is_none());
    assert_eq!(owner.generation().world.state(), &Value::I64(0));
    assert_eq!(owner.generation().world.tick(), 0);
    assert_eq!(
        restored[0].receipt["result"]["external_effects_reversed"],
        false
    );
}
#[test]
fn checkpoint_replay_uses_explicit_base_and_fixed_inputs_one_tick_at_a_time() {
    let (_host, mut owner, mut effects) = owner(true);
    let mut controls = Controls::new(true);
    command(
        &mut controls,
        &mut owner,
        &mut effects,
        1,
        Action::Checkpoint,
        None,
    );
    let artifact = controls.latest_artifact();
    command(
        &mut controls,
        &mut owner,
        &mut effects,
        2,
        Action::Step(3),
        None,
    );
    let state = owner.generation().world.state().clone();
    let tick = owner.generation().world.tick();
    let rng = owner.game.world.rng;
    let input = owner.game.world.input.clone();
    let replay = command(
        &mut controls,
        &mut owner,
        &mut effects,
        3,
        Action::Replay,
        artifact,
    );
    assert_eq!(
        replay.len(),
        4,
        "one restore turn then three individual ticks"
    );
    assert_eq!(replay[0].receipt["completed_ticks"], 0);
    assert_eq!(replay.last().unwrap().receipt["phase"], "activated");
    assert_eq!(owner.generation().world.state(), &state);
    assert_eq!(owner.generation().world.tick(), tick);
    assert_eq!(owner.game.world.rng, rng);
    assert_eq!(owner.game.world.input, input);
    let again = command(
        &mut controls,
        &mut owner,
        &mut effects,
        4,
        Action::Replay,
        artifact,
    );
    assert_eq!(again.len(), 4);
    assert_eq!(owner.generation().world.state(), &state);
    owner
        .simulate(Default::default(), |sim| {
            sim.step(&[Default::default()], &mut effects)
        })
        .unwrap();
    let tick = owner.generation().world.tick();
    let stale = command(
        &mut controls,
        &mut owner,
        &mut effects,
        5,
        Action::Replay,
        artifact,
    );
    assert_eq!(stale[0].receipt["error"]["code"], "stale_replay");
    assert_eq!(owner.generation().world.tick(), tick);
}
#[test]
fn code_only_capture_unsupported_state_expiry_and_fifo_retention_remain_usable() {
    let (_host, mut owner, mut effects) = owner(false);
    let mut controls = Controls::new(false);
    assert!(!controls.supported_state());
    command(
        &mut controls,
        &mut owner,
        &mut effects,
        1,
        Action::Checkpoint,
        None,
    );
    let expired = controls.latest_artifact();
    for id in 2..=6 {
        command(
            &mut controls,
            &mut owner,
            &mut effects,
            id,
            Action::Checkpoint,
            None,
        );
    }
    assert_eq!(controls.saved.len(), 4);
    let latest = controls.latest_artifact();
    assert_eq!(
        command(
            &mut controls,
            &mut owner,
            &mut effects,
            7,
            Action::RestoreCode,
            expired
        )[0]
        .receipt["error"]["code"],
        "expired"
    );
    assert_eq!(
        command(
            &mut controls,
            &mut owner,
            &mut effects,
            8,
            Action::RestoreState,
            latest
        )[0]
        .receipt["error"]["code"],
        "unsupported"
    );
    assert_eq!(
        command(
            &mut controls,
            &mut owner,
            &mut effects,
            9,
            Action::RestoreCode,
            latest
        )[0]
        .receipt["phase"],
        "activated"
    );
    for id in 10..=90 {
        command(
            &mut controls,
            &mut owner,
            &mut effects,
            id,
            Action::Step(0),
            None,
        );
    }
    assert_eq!(controls.completed.len(), 64);
    assert_eq!(
        controls
            .submit(request(&owner, 1, Action::Checkpoint, None))
            .unwrap_err()
            .code,
        "expired"
    );
    assert_eq!(
        command(
            &mut controls,
            &mut owner,
            &mut effects,
            91,
            Action::Step(1),
            None
        )[0]
        .receipt["phase"],
        "activated"
    );
}
#[test]
fn unsupported_or_oversized_requests_fail_before_any_tick_and_cancelled_replay_stays_partial() {
    let (_host, mut owner, mut effects) = owner(false);
    let mut controls = Controls::new(false);
    assert_eq!(
        command(
            &mut controls,
            &mut owner,
            &mut effects,
            1,
            Action::Replay,
            Some(123)
        )[0]
        .receipt["error"]["code"],
        "unsupported"
    );
    let tick = owner.generation().world.tick();
    assert_eq!(
        command(
            &mut controls,
            &mut owner,
            &mut effects,
            2,
            Action::Step(255),
            None
        )[0]
        .receipt["error"]["code"],
        "resource_limit"
    );
    assert_eq!(owner.generation().world.tick(), tick);
    let (_host, mut owner, mut effects) = self::owner(true);
    let mut controls = Controls::new(true);
    command(
        &mut controls,
        &mut owner,
        &mut effects,
        1,
        Action::Checkpoint,
        None,
    );
    let artifact = controls.latest_artifact();
    command(
        &mut controls,
        &mut owner,
        &mut effects,
        2,
        Action::Step(2),
        None,
    );
    controls
        .submit(request(&owner, 3, Action::Replay, artifact))
        .unwrap();
    controls.service(&mut owner, &mut effects).unwrap();
    controls.cancel();
    let cancelled = controls.service(&mut owner, &mut effects).unwrap();
    assert_eq!(cancelled.receipt["phase"], "cancelled");
    assert_eq!(cancelled.receipt["mutated"], true);
    assert_eq!(owner.generation().world.tick(), 0);
}

#[test]
fn repeated_retained_code_restore_counts_each_admitted_closure_once() {
    let (_host, mut owner, mut effects) = owner(false);
    let mut controls = Controls::new(false);
    command(
        &mut controls,
        &mut owner,
        &mut effects,
        1,
        Action::Checkpoint,
        None,
    );
    let artifact = controls.latest_artifact();
    let code = owner.generation().code.clone();
    let charge = owner.inspect().retained_code_bytes;
    for id in 2..=30 {
        let result = command(
            &mut controls,
            &mut owner,
            &mut effects,
            id,
            Action::RestoreCode,
            artifact,
        );
        assert_eq!(result[0].receipt["phase"], "activated");
        assert!(Arc::ptr_eq(&owner.generation().code, &code));
        assert_eq!(owner.inspect().retained_code_bytes, charge);
    }
    assert_eq!(owner.generation().world.tick(), 0);
}
