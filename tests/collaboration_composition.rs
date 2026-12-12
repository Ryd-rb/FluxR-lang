use fluxr::collaboration::{
    Change, CheckedChange, CompositionFailure, CompositionObligation, CompositionOutcome,
    CompositionPhase, CompositionPolicy, CompositionTask, Edit, Mode, Snapshot, Target,
    VersionedProgram,
};
use fluxr::structured::{Expr, Invocation, Limits, Source, Stmt, Type, Value};
use std::collections::BTreeMap;

fn snapshot(text: &str, targets: &[&str]) -> Snapshot {
    Snapshot::new(
        Source::parse_compact(text).unwrap(),
        targets
            .iter()
            .map(|name| Target {
                id: (*name).into(),
                function: (*name).into(),
                receiver: None,
                mode: Mode::Exclusive,
            })
            .collect(),
    )
    .unwrap()
}

fn fixture(guard: &str) -> Snapshot {
    snapshot(
        &format!("v1 (pub a () i64 () (ret 0)) (pub b () i64 () (ret 0)) {guard}"),
        &["a", "b", "guard"],
    )
}

fn edit(base: &Snapshot, target: &str, value: i64) -> CheckedChange {
    CheckedChange {
        change: Change {
            author: target.into(),
            requires: BTreeMap::new(),
            edits: vec![Edit::ReplaceBody {
                target: target.into(),
                expected: base.edit_revision(target).unwrap(),
                body: vec![Stmt::Return {
                    value: Expr::I64 { value },
                }],
            }],
        },
        behavior_requires: BTreeMap::new(),
    }
}

fn obligation(export: &str, expected: Value) -> CompositionObligation {
    CompositionObligation {
        export: export.into(),
        arguments: vec![],
        inputs: vec![],
        limits: Limits {
            instructions: 1000,
            cells: 256,
            frames: 16,
        },
        expected: CompositionOutcome::Value(expected),
    }
}

fn task(change: &CheckedChange, obligations: Vec<CompositionObligation>) -> CompositionTask {
    CompositionTask {
        change: change.id().unwrap(),
        author: change.change.author.clone(),
        obligations,
    }
}

fn install(program: &mut VersionedProgram, tasks: Vec<CompositionTask>) {
    let policy = CompositionPolicy::new(&program.capture(), tasks).unwrap();
    program.require_composition(policy).unwrap();
}

fn assert_failure(
    program: &mut VersionedProgram,
    changes: &[CheckedChange],
    reason: CompositionFailure,
) -> fluxr::collaboration::CompositionWitness {
    let before = program.version();
    let failure = match program.capture().prepare_composition(changes) {
        Ok(_) => panic!("expected composition refusal"),
        Err(error) => error,
    };
    assert_eq!(failure.reason, reason);
    assert_eq!(program.version(), before);
    assert!(serde_json::to_vec(&failure).unwrap().len() <= 512);
    failure
}

#[test]
fn clean_textual_merge_can_violate_both_isolated_requirements() {
    let base = fixture("(pub guard () i64 () (ret (* (call a) (call b))))");
    let changes = [edit(&base, "a", 3), edit(&base, "b", 5)];
    let merged = base.prepare_checked(&changes).unwrap();
    assert_eq!(merged.accepted.len(), 2);
    assert!(merged.rejected.is_empty());
    assert_eq!(
        merged
            .snapshot()
            .module()
            .run(Invocation {
                export: "guard",
                inputs: &[],
                arguments: &[],
                limits: Limits::default()
            })
            .unwrap(),
        Value::I64(15)
    );
    let mut program = VersionedProgram::new(base);
    install(
        &mut program,
        changes
            .iter()
            .map(|change| task(change, vec![obligation("guard", Value::I64(0))]))
            .collect(),
    );
    let failure = assert_failure(&mut program, &changes, CompositionFailure::Obligation);
    assert_eq!(failure.phase, CompositionPhase::Order);
    assert_eq!(failure.task, Some(0));
    assert_eq!(failure.other_task, Some(1));
    assert_eq!(failure.obligation, Some(0));
    assert!(failure.observed.is_some());
}

#[test]
fn contradictory_host_obligations_for_the_same_invocation_are_refused() {
    let base = fixture("(pub guard () i64 () (ret (+ (call a) (call b))))");
    let changes = [edit(&base, "a", 1), edit(&base, "b", 2)];
    let mut program = VersionedProgram::new(base);
    install(
        &mut program,
        vec![
            task(&changes[0], vec![obligation("guard", Value::I64(1))]),
            task(&changes[1], vec![obligation("guard", Value::I64(2))]),
        ],
    );
    let failure = assert_failure(&mut program, &changes, CompositionFailure::Obligation);
    assert_eq!(failure.phase, CompositionPhase::Order);
}

#[test]
fn disjoint_edits_check_only_their_own_isolated_obligations_and_publish() {
    let base = fixture("(pub guard () i64 () (ret 0))");
    let changes = [edit(&base, "a", 3), edit(&base, "b", 5)];
    let tasks = vec![
        task(&changes[0], vec![obligation("a", Value::I64(3))]),
        task(&changes[1], vec![obligation("b", Value::I64(5))]),
    ];
    let mut program = VersionedProgram::new(base);
    install(&mut program, tasks);
    // Transport order does not change policy order or admission.
    let candidate = program
        .capture()
        .prepare_composition(&[changes[1].clone(), changes[0].clone()])
        .unwrap();
    let report = candidate.composition_report().unwrap();
    assert_eq!(report.isolated_edits, 2);
    assert_eq!(report.permitted_orders, 2);
    assert_eq!(report.blocked_orders, 0);
    assert_eq!(report.obligation_checks, 8);
    program.activate(candidate, 10).unwrap();
    assert_eq!(program.version().epoch, 1);
    // The permanent gate survives consumption, and a fresh host policy restores
    // admission for subsequent work rather than leaving the publisher stuck.
    let legacy = program.capture().prepare_checked(&[]).unwrap();
    assert!(program.activate(legacy, 11).is_err());
    let next = edit(program.snapshot(), "a", 7);
    install(
        &mut program,
        vec![task(&next, vec![obligation("a", Value::I64(7))])],
    );
    let candidate = program.capture().prepare_composition(&[next]).unwrap();
    program.activate(candidate, 12).unwrap();
    assert_eq!(program.version().epoch, 2);
}

#[test]
fn final_check_catches_a_three_way_interaction_that_all_pairs_miss() {
    let base = snapshot(
        "v1 (pub a () i64 () (ret 0)) (pub b () i64 () (ret 0)) (pub c () i64 () (ret 0)) (pub guard () i64 () (ret (* (* (call a) (call b)) (call c))))",
        &["a", "b", "c", "guard"],
    );
    let changes = [
        edit(&base, "a", 1),
        edit(&base, "b", 1),
        edit(&base, "c", 1),
    ];
    let mut program = VersionedProgram::new(base);
    install(
        &mut program,
        changes
            .iter()
            .map(|change| task(change, vec![obligation("guard", Value::I64(0))]))
            .collect(),
    );
    let failure = assert_failure(&mut program, &changes, CompositionFailure::Obligation);
    assert_eq!(failure.phase, CompositionPhase::Combined);
    assert_eq!(failure.other_task, None);
}

#[test]
fn combined_arithmetic_trap_and_budget_exhaustion_are_not_hidden() {
    for guard in [
        "(pub guard () i64 () (ret (/ 10 (- 2 (+ (call a) (call b))))))",
        "(pub guard () i64 () (if (== (+ (call a) (call b)) 2) ((while true ()) (ret 10)) ((ret 10))))",
    ] {
        let base = fixture(guard);
        let changes = [edit(&base, "a", 1), edit(&base, "b", 1)];
        let mut program = VersionedProgram::new(base);
        let mut case = obligation("guard", Value::I64(10));
        case.limits.instructions = 100;
        install(
            &mut program,
            changes
                .iter()
                .map(|change| task(change, vec![case.clone()]))
                .collect(),
        );
        assert_failure(&mut program, &changes, CompositionFailure::Obligation);
    }
}

#[test]
fn expected_traps_are_exact_and_use_each_tasks_own_budget() {
    let base = fixture("(pub guard () i64 () (ret (/ 1 0)))");
    let changes = [edit(&base, "a", 1), edit(&base, "b", 1)];
    let mut trap = obligation("guard", Value::Unit);
    let error = base
        .module()
        .run(Invocation {
            export: "guard",
            arguments: &[],
            inputs: &[],
            limits: trap.limits,
        })
        .unwrap_err();
    trap.expected = CompositionOutcome::Trap(error.to_string());
    let mut budget = obligation("a", Value::Unit);
    budget.limits.instructions = 0;
    budget.expected = CompositionOutcome::Trap("module instruction budget exhausted".into());
    let mut program = VersionedProgram::new(base);
    install(
        &mut program,
        vec![
            task(&changes[0], vec![trap]),
            task(&changes[1], vec![budget]),
        ],
    );
    let candidate = program.capture().prepare_composition(&changes).unwrap();
    assert_eq!(candidate.composition_report().unwrap().obligation_checks, 8);
    program.activate(candidate, 0).unwrap();
}

#[test]
fn explicit_state_arguments_inputs_and_returns_are_pinned_without_mutation() {
    let base = snapshot(
        "v1 (inputs host:i64) (pub a () i64 () (ret 0)) (pub b () i64 () (ret 0)) (pub guard (state:i64) i64 () (ret (+ (+ state (input host)) (* (call a) (call b)))))",
        &["a", "b", "guard"],
    );
    let changes = [edit(&base, "a", 1), edit(&base, "b", 1)];
    let mut state = obligation("guard", Value::I64(30));
    state.arguments = vec![Value::I64(10)];
    state.inputs = vec![Value::I64(20)];
    let original = state.clone();
    let mut program = VersionedProgram::new(base);
    install(
        &mut program,
        changes
            .iter()
            .map(|change| task(change, vec![state.clone()]))
            .collect(),
    );
    assert_failure(&mut program, &changes, CompositionFailure::Obligation);
    assert_eq!(state.arguments, original.arguments);
    assert_eq!(state.inputs, original.inputs);
}

fn host_body() -> Vec<Stmt> {
    vec![Stmt::Return {
        value: Expr::HostCall {
            name: "callback".into(),
            params: vec![],
            result: Type::I64,
            args: vec![],
        },
    }]
}

#[test]
fn unknown_effects_in_unexecuted_branches_and_transitive_reads_are_refused() {
    let base = fixture("(pub guard () i64 () (ret 0))");
    let mut change = edit(&base, "a", 1);
    if let Edit::ReplaceBody { body, .. } = &mut change.change.edits[0] {
        *body = vec![Stmt::If {
            test: Expr::Bool { value: false },
            then: host_body(),
            otherwise: vec![Stmt::Return {
                value: Expr::I64 { value: 1 },
            }],
        }];
    }
    let mut program = VersionedProgram::new(base);
    install(
        &mut program,
        vec![task(&change, vec![obligation("guard", Value::I64(0))])],
    );
    assert_failure(&mut program, &[change], CompositionFailure::UnknownEffects);

    let mut source = Source::parse_compact("v1 (fn helper () i64 () (ret 0)) (pub a () i64 () (ret (call helper))) (pub b () i64 () (ret 0)) (pub guard () i64 () (ret 0))").unwrap();
    source.functions[0].body = host_body();
    let base = Snapshot::new(
        source,
        ["a", "b", "guard"]
            .map(|name| Target {
                id: name.into(),
                function: name.into(),
                receiver: None,
                mode: Mode::Exclusive,
            })
            .to_vec(),
    )
    .unwrap();
    let mut change = edit(&base, "b", 2);
    change.behavior_requires = base.behavior_read_set(["a"]).unwrap();
    let mut program = VersionedProgram::new(base);
    install(
        &mut program,
        vec![task(&change, vec![obligation("guard", Value::I64(0))])],
    );
    assert_failure(&mut program, &[change], CompositionFailure::UnknownEffects);
}

#[test]
fn unchanged_effectful_obligation_export_is_never_executed() {
    let mut source =
        Source::parse_compact("v1 (pub a () i64 () (ret 0)) (pub guard () i64 () (ret 0))")
            .unwrap();
    source.functions[1].body = host_body();
    let base = Snapshot::new(
        source,
        vec![Target {
            id: "a".into(),
            function: "a".into(),
            receiver: None,
            mode: Mode::Exclusive,
        }],
    )
    .unwrap();
    let change = edit(&base, "a", 1);
    let mut program = VersionedProgram::new(base);
    install(
        &mut program,
        vec![task(&change, vec![obligation("guard", Value::I64(0))])],
    );
    assert_failure(&mut program, &[change], CompositionFailure::UnknownEffects);
}

#[test]
fn dependencies_stale_pins_and_missing_tasks_cannot_be_waived() {
    let base = fixture("(pub guard () i64 () (ret (call a)))");
    let mut reader = edit(&base, "b", 1);
    reader.behavior_requires = base.behavior_read_set(["guard"]).unwrap();
    let writer = edit(&base, "a", 1);
    let changes = [reader, writer];
    let mut program = VersionedProgram::new(base);
    install(
        &mut program,
        vec![
            task(&changes[0], vec![obligation("b", Value::I64(1))]),
            task(&changes[1], vec![obligation("a", Value::I64(1))]),
        ],
    );
    assert_failure(&mut program, &changes, CompositionFailure::Admission);
    assert_failure(
        &mut program,
        &changes[..1],
        CompositionFailure::TaskMismatch,
    );
    assert_failure(
        &mut program,
        &[changes[0].clone(), changes[0].clone()],
        CompositionFailure::TaskMismatch,
    );
}

#[test]
fn all_legacy_publication_paths_are_gated_and_policy_replacement_fences_receipts() {
    let base = fixture("(pub guard () i64 () (ret 0))");
    let change = edit(&base, "a", 1);
    let tasks = vec![task(&change, vec![obligation("a", Value::I64(1))])];
    let mut program = VersionedProgram::new(base.clone());
    let old_capture = program.capture();
    install(&mut program, tasks.clone());
    let before = program.version();
    let replacement = program.capture().prepare_replacement(base);
    assert!(program.activate(replacement, 0).is_err());
    let legacy = old_capture.prepare(&[change.change.clone()]).unwrap();
    assert!(program.activate(legacy, 0).is_err());
    let legacy = program
        .capture()
        .prepare_checked(std::slice::from_ref(&change))
        .unwrap();
    let grant = program.grant_ownership(&legacy, 0, 10).unwrap();
    assert!(program.activate_owned(&grant, legacy, 1, 0).is_err());
    assert_eq!(program.version(), before);
    program.release_ownership(grant).unwrap();
    let receipt = program
        .capture()
        .prepare_composition(std::slice::from_ref(&change))
        .unwrap();
    install(&mut program, tasks);
    assert!(program.activate(receipt, 0).is_err());
    let receipt = program.capture().prepare_composition(&[change]).unwrap();
    program.activate(receipt, 0).unwrap();
}

#[test]
fn publisher_authority_epoch_and_aba_fence_policy_and_candidates() {
    let base = fixture("(pub guard () i64 () (ret 0))");
    let mut program = VersionedProgram::new(base.clone());
    let change = edit(&base, "a", 1);
    let tasks = vec![task(&change, vec![obligation("a", Value::I64(1))])];
    let old_policy = CompositionPolicy::new(&program.capture(), tasks.clone()).unwrap();
    let mut foreign = VersionedProgram::new(base.clone());
    let foreign_policy = CompositionPolicy::new(&foreign.capture(), tasks.clone()).unwrap();
    assert!(program.require_composition(foreign_policy).is_err());
    install(&mut program, tasks);
    let stale = program
        .capture()
        .prepare_composition(std::slice::from_ref(&change))
        .unwrap();
    let foreign_candidate = program
        .capture()
        .prepare_composition(std::slice::from_ref(&change))
        .unwrap();
    assert!(foreign.activate(foreign_candidate, 0).is_err());
    let first = program.capture().prepare_composition(&[change]).unwrap();
    program.activate(first, 0).unwrap();
    let restore = edit(program.snapshot(), "a", 0);
    install(
        &mut program,
        vec![task(&restore, vec![obligation("a", Value::I64(0))])],
    );
    let candidate = program.capture().prepare_composition(&[restore]).unwrap();
    program.activate(candidate, 0).unwrap();
    assert_eq!(program.snapshot().id(), base.id());
    assert!(program.require_composition(old_policy).is_err());
    assert!(program.activate(stale, 0).is_err());
}

#[test]
fn malformed_argument_or_unknown_export_cannot_satisfy_an_expected_trap() {
    for (export, args, expected) in [
        ("missing", vec![], "unknown export missing"),
        (
            "guard",
            vec![],
            "host argument or input count differs from interface",
        ),
        (
            "guard",
            vec![Value::Bool(true)],
            "host value differs from I64",
        ),
    ] {
        let base = fixture("(pub guard (n:i64) i64 () (ret n))");
        let change = edit(&base, "a", 1);
        let mut case = obligation(export, Value::Unit);
        case.arguments = args;
        case.expected = CompositionOutcome::Trap(expected.into());
        let mut program = VersionedProgram::new(base);
        install(&mut program, vec![task(&change, vec![case])]);
        assert_failure(&mut program, &[change], CompositionFailure::Admission);
    }
}

#[test]
fn host_policy_bounds_and_exact_checked_envelope_are_enforced() {
    let base = fixture("(pub guard () i64 () (ret 0))");
    let change = edit(&base, "a", 1);
    let mut program = VersionedProgram::new(base);
    assert!(CompositionPolicy::new(&program.capture(), vec![]).is_err());
    let empty = task(&change, vec![]);
    assert!(CompositionPolicy::new(&program.capture(), vec![empty]).is_err());
    let valid = task(&change, vec![obligation("a", Value::I64(1))]);
    assert!(CompositionPolicy::new(&program.capture(), vec![valid.clone(); 17]).is_err());
    let mut huge = valid.clone();
    huge.obligations[0].arguments =
        vec![Value::List(std::sync::Arc::new(vec![Value::Unit; 65_537]))];
    assert!(CompositionPolicy::new(&program.capture(), vec![huge]).is_err());
    let mut budget = valid.clone();
    budget.obligations[0].limits.instructions = 1_000_001;
    assert!(CompositionPolicy::new(&program.capture(), vec![budget]).is_err());
    let mut deep = Value::Unit;
    for _ in 0..34 {
        deep = Value::Variant(0, Some(std::sync::Arc::new(deep)));
    }
    let mut nested = valid.clone();
    nested.obligations[0].expected = CompositionOutcome::Value(deep);
    assert!(CompositionPolicy::new(&program.capture(), vec![nested]).is_err());
    install(&mut program, vec![valid]);
    let mut forged = change.clone();
    forged.change.author = "other".into();
    assert_failure(&mut program, &[forged], CompositionFailure::TaskMismatch);
    let mut forged = change;
    forged.behavior_requires = program.snapshot().behavior_read_set(["b"]).unwrap();
    assert_failure(&mut program, &[forged], CompositionFailure::TaskMismatch);
}
