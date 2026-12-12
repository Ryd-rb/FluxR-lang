use fluxr::collaboration::{
    Change, CheckedChange, CompositionObligation, CompositionOutcome, CompositionPolicy,
    CompositionTask, Edit, Mode, OwnershipRejection, RebaseConflict, RebasePolicy, RebaseRequest,
    Snapshot, Target, VersionedProgram, VersionedSnapshot,
};
use fluxr::structured::{Expr, Invocation, Limits, Source, Stmt, Value};
use std::collections::BTreeMap;

fn fixture(text: &str) -> Snapshot {
    let source = Source::parse_compact(text).unwrap();
    let targets = source
        .functions
        .iter()
        .map(|f| Target {
            id: f.name.clone(),
            function: f.name.clone(),
            receiver: None,
            mode: Mode::Exclusive,
        })
        .collect();
    Snapshot::new(source, targets).unwrap()
}
const SOURCE: &str = "v2 (pub pick (k:i64) i64 (left:i64 right:i64) (= left 0) (= right 1) (if (== k 0) ((ret left)) ((ret right))))";
fn body(text: &str) -> Vec<Stmt> {
    Source::parse_compact(text).unwrap().functions[0]
        .body
        .clone()
}
fn change(base: &Snapshot, body: Vec<Stmt>) -> CheckedChange {
    CheckedChange {
        change: Change {
            author: "worker".into(),
            requires: BTreeMap::new(),
            edits: vec![Edit::ReplaceBody {
                target: "pick".into(),
                expected: base.edit_revision("pick").unwrap(),
                body,
            }],
        },
        behavior_requires: BTreeMap::new(),
    }
}
fn branch(k: i64, value: i64) -> CompositionObligation {
    CompositionObligation {
        export: "pick".into(),
        arguments: vec![Value::I64(k)],
        inputs: vec![],
        limits: Limits {
            instructions: 1000,
            cells: 256,
            frames: 16,
        },
        expected: CompositionOutcome::Value(Value::I64(value)),
    }
}
fn diverged() -> (VersionedProgram, VersionedSnapshot, CheckedChange) {
    let mut program = VersionedProgram::new(fixture(SOURCE));
    let original = program.capture();
    let proposed = change(
        original.snapshot(),
        body(&SOURCE.replace("left 0", "left 3")),
    );
    let sibling = change(
        original.snapshot(),
        body(&SOURCE.replace("right 1", "right 5")),
    );
    let candidate = original.prepare_checked(&[sibling]).unwrap();
    program.activate(candidate, 1).unwrap();
    (program, original, proposed)
}
fn policy(current: &VersionedSnapshot, request: &RebaseRequest) -> RebasePolicy {
    RebasePolicy::new(current, request, vec![branch(1, 5)], vec![branch(0, 3)]).unwrap()
}
fn request(
    program: &VersionedProgram,
    original: &VersionedSnapshot,
    proposed: &CheckedChange,
) -> RebaseRequest {
    program
        .capture()
        .rebase_statement(original, proposed)
        .unwrap()
}
fn refusal(result: Result<RebaseRequest, RebaseConflict>) -> RebaseConflict {
    match result {
        Err(error) => {
            assert!(serde_json::to_vec(&error).unwrap().len() <= 512);
            error
        }
        Ok(_) => panic!("expected conflict"),
    }
}

#[test]
fn exact_siblings_recover_with_retained_examples_and_a_fresh_lease() {
    let (mut program, original, proposed) = diverged();
    let stale = program
        .capture()
        .prepare_checked(std::slice::from_ref(&proposed))
        .unwrap();
    assert!(stale.candidate().accepted.is_empty());
    assert!(!stale.candidate().rejected.is_empty());
    let request = request(&program, &original, &proposed);
    assert_eq!(request.original_change_id(), proposed.id().unwrap());
    assert_eq!(
        request.checked_change().change.requires,
        proposed.change.requires
    );
    assert_eq!(
        request.checked_change().behavior_requires,
        proposed.behavior_requires
    );
    assert_eq!(
        request.original_footprint().writes,
        request.rebased_footprint().writes
    );
    let current = program.capture();
    let policy = policy(&current, &request);
    let candidate = current.prepare_rebase(&request, &policy).unwrap();
    for (k, v) in [(0, 3), (1, 5)] {
        assert_eq!(
            candidate
                .snapshot()
                .module()
                .run(Invocation {
                    export: "pick",
                    arguments: &[Value::I64(k)],
                    inputs: &[],
                    limits: Limits::default(),
                })
                .unwrap(),
            Value::I64(v)
        );
    }
    let grant = program.grant_ownership(&candidate, 1, 10).unwrap();
    program.activate_owned(&grant, candidate, 2, 2).unwrap();
    assert_eq!(program.version().epoch, 2);
    assert!(program.release_ownership(grant).is_err());
    assert_eq!(original.version().epoch, 0);
}

#[test]
fn retained_host_example_catches_semantically_bad_combination() {
    let (program, original, proposed) = diverged();
    let request = request(&program, &original, &proposed);
    let current = program.capture();
    // Existing work relies on left remaining zero. Structural disjointness
    // cannot waive this host requirement, although each individual check passes.
    let policy =
        RebasePolicy::new(&current, &request, vec![branch(0, 0)], vec![branch(0, 3)]).unwrap();
    let conflict = match current.prepare_rebase(&request, &policy) {
        Err(error) => error,
        Ok(_) => panic!("bad combination admitted"),
    };
    assert!(matches!(conflict, RebaseConflict::Composition(w) if w.task == Some(0)));
    let bad_proposal =
        RebasePolicy::new(&current, &request, vec![branch(1, 5)], vec![branch(0, 4)]).unwrap();
    assert!(matches!(
        current.prepare_rebase(&request, &bad_proposal),
        Err(RebaseConflict::Composition(w)) if w.task == Some(1)
    ));
}

#[test]
fn plain_publication_expired_revoked_and_old_epoch_grants_are_fenced() {
    let (mut program, original, proposed) = diverged();
    let request = request(&program, &original, &proposed);
    let current = program.capture();
    let policy = policy(&current, &request);
    let candidate = current.prepare_rebase(&request, &policy).unwrap();
    assert!(
        program
            .activate(candidate, 2)
            .unwrap_err()
            .to_string()
            .contains("ownership")
    );
    let candidate = current.prepare_rebase(&request, &policy).unwrap();
    let grant = program.grant_ownership(&candidate, 1, 3).unwrap();
    assert_eq!(
        program.activate_owned(&grant, candidate, 3, 2).unwrap_err(),
        OwnershipRejection::LeaseExpired
    );
    program.release_ownership(grant).unwrap();
    let candidate = current.prepare_rebase(&request, &policy).unwrap();
    let grant = program.grant_ownership(&candidate, 3, 10).unwrap();
    program.release_ownership(grant).unwrap();
    assert!(program.activate(candidate, 2).is_err());
    let candidate = current.prepare_rebase(&request, &policy).unwrap();
    let grant = program.grant_ownership(&candidate, 3, 10).unwrap();
    let winner = current.prepare_rebase(&request, &policy).unwrap();
    // Same exact source does not transfer a grant between independently checked candidates.
    assert_eq!(
        program.validate_ownership(&grant, &winner, 4).unwrap_err(),
        OwnershipRejection::CandidateChanged
    );
    program.activate_owned(&grant, candidate, 4, 2).unwrap();
    assert_eq!(
        program.activate_owned(&grant, winner, 5, 3).unwrap_err(),
        OwnershipRejection::StaleEpoch
    );
}

#[test]
fn competing_rebases_get_one_reservation_and_one_epoch_winner() {
    let (mut program, original, proposed) = diverged();
    let request = request(&program, &original, &proposed);
    let current = program.capture();
    let policy = policy(&current, &request);
    let first = current.prepare_rebase(&request, &policy).unwrap();
    let second = current.prepare_rebase(&request, &policy).unwrap();
    let grant = program.grant_ownership(&first, 1, 10).unwrap();
    assert!(matches!(
        program.grant_ownership(&second, 1, 10),
        Err(OwnershipRejection::Conflict { .. })
    ));
    program.activate_owned(&grant, first, 2, 2).unwrap();
    assert_eq!(
        program.grant_ownership(&second, 3, 10).unwrap_err(),
        OwnershipRejection::StaleEpoch
    );
}

#[test]
fn explicit_self_declaration_and_behavior_pins_are_never_refreshed() {
    for behavior in [false, true] {
        let (program, original, mut proposed) = diverged();
        if behavior {
            proposed.behavior_requires = original.snapshot().behavior_read_set(["pick"]).unwrap();
        } else {
            proposed
                .change
                .requires
                .insert("pick".into(), original.snapshot().revision("pick").unwrap());
        }
        assert_eq!(
            refusal(program.capture().rebase_statement(&original, &proposed)),
            RebaseConflict::Admission
        );
    }
}

#[test]
fn same_epoch_cross_authority_and_aba_are_refused() {
    let (mut program, original, proposed) = diverged();
    assert_eq!(
        refusal(original.rebase_statement(&original, &proposed)),
        RebaseConflict::NotAdjacent
    );
    let foreign = VersionedProgram::new(program.snapshot().clone());
    assert_eq!(
        refusal(foreign.capture().rebase_statement(&original, &proposed)),
        RebaseConflict::Authority
    );
    let restore = program
        .capture()
        .prepare_replacement(original.snapshot().clone());
    program.activate(restore, 2).unwrap();
    assert_eq!(
        refusal(program.capture().rebase_statement(&original, &proposed)),
        RebaseConflict::NotAdjacent
    );
}

#[test]
fn duplicate_moved_deleted_renamed_and_changed_layout_or_signature_refuse() {
    let cases = [
        SOURCE.replace("(= right 1)", "(= left 0) (= right 1)"),
        SOURCE.replace("(= left 0) (= right 1)", "(= right 1) (= left 0)"),
        SOURCE.replace("(= left 0) ", ""),
        SOURCE.replace("pub pick", "pub renamed"),
        SOURCE.replace("left:i64 right:i64", "right:i64 left:i64"),
        SOURCE.replace("k:i64", "k:i64 extra:i64"),
    ];
    for text in cases {
        let mut program = VersionedProgram::new(fixture(SOURCE));
        let original = program.capture();
        let proposed = change(
            original.snapshot(),
            body(&SOURCE.replace("left 0", "left 3")),
        );
        let replaced = original.prepare_replacement(fixture(&text));
        program.activate(replaced, 1).unwrap();
        assert!(matches!(
            refusal(program.capture().rebase_statement(&original, &proposed)),
            RebaseConflict::TargetChanged | RebaseConflict::Ambiguous | RebaseConflict::Overlap
        ));
    }
    // Identical same-function statements cannot be disambiguated by position.
    let source = SOURCE.replace("(= left 0)", "(= left 0) (= left 0)");
    let mut program = VersionedProgram::new(fixture(&source));
    let original = program.capture();
    let mut pbody = body(&source);
    pbody[0] = Stmt::Set {
        local: "left".into(),
        value: Expr::I64 { value: 3 },
    };
    let proposed = change(original.snapshot(), pbody);
    let sibling = change(
        original.snapshot(),
        body(&source.replace("right 1", "right 5")),
    );
    program
        .activate(original.prepare_checked(&[sibling]).unwrap(), 1)
        .unwrap();
    assert_eq!(
        refusal(program.capture().rebase_statement(&original, &proposed)),
        RebaseConflict::Ambiguous
    );
}

#[test]
fn overlap_lhs_changes_and_local_read_dependencies_refuse() {
    let (program, original, mut proposed) = diverged();
    if let Edit::ReplaceBody { body, .. } = &mut proposed.change.edits[0] {
        body[0] = Stmt::Set {
            local: "right".into(),
            value: Expr::I64 { value: 3 },
        };
    }
    assert_eq!(
        refusal(program.capture().rebase_statement(&original, &proposed)),
        RebaseConflict::Unsupported
    );
    let proposed = change(
        original.snapshot(),
        body(&SOURCE.replace("left 0", "left right")),
    );
    // A changed read of the concurrently written local cannot be rebased.
    assert_eq!(
        refusal(program.capture().rebase_statement(&original, &proposed)),
        RebaseConflict::Overlap
    );
    let source = SOURCE.replace("(= left 0) (= right 1)", "(= right 1) (= left right)");
    let mut program = VersionedProgram::new(fixture(&source));
    let original = program.capture();
    let proposed = change(
        original.snapshot(),
        body(&source.replace("left right", "left (+ right 3)")),
    );
    let sibling = change(
        original.snapshot(),
        body(&source.replace("right 1", "right 5")),
    );
    program
        .activate(original.prepare_checked(&[sibling]).unwrap(), 1)
        .unwrap();
    assert_eq!(
        refusal(program.capture().rebase_statement(&original, &proposed)),
        RebaseConflict::Overlap
    );
}

#[test]
fn changed_callee_new_dependency_and_unknown_effect_refuse() {
    let source = format!(
        "{} (fn helper () i64 () (ret 0)) (fn other () i64 () (ret 1))",
        SOURCE.replace("left 0", "left (call helper)")
    );
    let mut program = VersionedProgram::new(fixture(&source));
    let original = program.capture();
    let proposed = change(
        original.snapshot(),
        body(&source.replace("left (call helper)", "left (+ (call helper) 3)")),
    );
    let mut sibling = change(
        original.snapshot(),
        body(&source.replace("right 1", "right 5")),
    );
    sibling.change.edits.push(Edit::ReplaceBody {
        target: "helper".into(),
        expected: original.snapshot().edit_revision("helper").unwrap(),
        body: vec![Stmt::Return {
            value: Expr::I64 { value: 2 },
        }],
    });
    program
        .activate(original.prepare_checked(&[sibling]).unwrap(), 1)
        .unwrap();
    assert!(matches!(
        refusal(program.capture().rebase_statement(&original, &proposed)),
        RebaseConflict::ReadChanged(_)
    ));
    let mut program = VersionedProgram::new(fixture(&source));
    let original = program.capture();
    let proposed = change(
        original.snapshot(),
        body(&source.replace("left (call helper)", "left (call other)")),
    );
    let sibling = change(
        original.snapshot(),
        body(&source.replace("right 1", "right 5")),
    );
    program
        .activate(original.prepare_checked(&[sibling]).unwrap(), 1)
        .unwrap();
    assert_eq!(
        refusal(program.capture().rebase_statement(&original, &proposed)),
        RebaseConflict::Unsupported
    );
}

#[test]
fn mandatory_composition_is_current_exact_and_fenced_on_replacement() {
    let (mut program, original, proposed) = diverged();
    let request = request(&program, &original, &proposed);
    let task = CompositionTask {
        change: request.checked_change().id().unwrap(),
        author: "worker".into(),
        obligations: vec![branch(0, 3)],
    };
    let composition = CompositionPolicy::new(&program.capture(), vec![task.clone()]).unwrap();
    program.require_composition(composition).unwrap();
    let current = program.capture();
    let policy = policy(&current, &request);
    let candidate = current.prepare_rebase(&request, &policy).unwrap();
    assert!(candidate.composition_report().is_some());
    let grant = program.grant_ownership(&candidate, 1, 10).unwrap();
    let replacement = CompositionPolicy::new(&program.capture(), vec![task]).unwrap();
    program.require_composition(replacement).unwrap();
    assert!(program.activate_owned(&grant, candidate, 2, 2).is_err());
    program.release_ownership(grant).unwrap();
    assert!(program.capture().prepare_rebase(&request, &policy).is_err());
    let fresh_policy = self::policy(&program.capture(), &request);
    let candidate = program
        .capture()
        .prepare_rebase(&request, &fresh_policy)
        .unwrap();
    let grant = program.grant_ownership(&candidate, 2, 10).unwrap();
    program.activate_owned(&grant, candidate, 3, 2).unwrap();
    // Publication consumes policy, and cannot waive the permanent opt-in.
    assert!(program.capture().prepare_rebase(&request, &policy).is_err());
}

#[test]
fn host_policy_requires_both_obligation_sets_and_obeys_existing_bounds() {
    let (program, original, proposed) = diverged();
    let request = request(&program, &original, &proposed);
    let current = program.capture();
    assert!(RebasePolicy::new(&current, &request, vec![], vec![branch(0, 3)]).is_err());
    assert!(RebasePolicy::new(&current, &request, vec![branch(1, 5)], vec![]).is_err());
    assert!(
        RebasePolicy::new(
            &current,
            &request,
            vec![branch(1, 5); 64],
            vec![branch(0, 3)]
        )
        .is_err()
    );
    let mut excessive = branch(0, 3);
    excessive.limits.instructions = 1_000_001;
    assert!(RebasePolicy::new(&current, &request, vec![branch(1, 5)], vec![excessive]).is_err());
    let other_request = self::request(&program, &original, &proposed);
    let policy = policy(&current, &request);
    assert!(current.prepare_rebase(&other_request, &policy).is_err());
}

#[test]
fn unchanged_intermediate_reads_cannot_hide_semantic_overlap() {
    let source = "v2 (pub pick () i64 (x:i64 y:i64) (= x 1) (= y x) (ret y))";
    let mut program = VersionedProgram::new(fixture(source));
    let original = program.capture();
    let proposed = change(
        original.snapshot(),
        body(&source.replace("ret y", "ret (+ y 3)")),
    );
    let sibling = change(original.snapshot(), body(&source.replace("x 1", "x 5")));
    program
        .activate(original.prepare_checked(&[sibling]).unwrap(), 1)
        .unwrap();
    assert_eq!(
        refusal(program.capture().rebase_statement(&original, &proposed)),
        RebaseConflict::Overlap
    );
}

#[test]
fn moving_or_deleting_a_statement_in_same_contract_is_not_a_match() {
    for kind in 0..3 {
        let mut program = VersionedProgram::new(fixture(SOURCE));
        let original = program.capture();
        let proposed = change(
            original.snapshot(),
            body(&SOURCE.replace("left 0", "left 3")),
        );
        let mut concurrent = body(SOURCE);
        match kind {
            0 => concurrent.swap(0, 1),
            1 => {
                concurrent.remove(0);
            }
            _ => {
                concurrent[1] = concurrent[0].clone();
            }
        }
        let sibling = change(original.snapshot(), concurrent);
        program
            .activate(original.prepare_checked(&[sibling]).unwrap(), 1)
            .unwrap();
        assert!(matches!(
            refusal(program.capture().rebase_statement(&original, &proposed)),
            RebaseConflict::Overlap | RebaseConflict::TargetChanged | RebaseConflict::Ambiguous
        ));
    }
}

#[test]
fn old_epoch_lease_cannot_authorize_recovered_work() {
    let mut program = VersionedProgram::new(fixture(SOURCE));
    let original = program.capture();
    let proposed = change(
        original.snapshot(),
        body(&SOURCE.replace("left 0", "left 3")),
    );
    let old_candidate = original
        .prepare_checked(std::slice::from_ref(&proposed))
        .unwrap();
    let old_grant = program.grant_ownership(&old_candidate, 0, 10).unwrap();
    let sibling = change(
        original.snapshot(),
        body(&SOURCE.replace("right 1", "right 5")),
    );
    program
        .activate(original.prepare_checked(&[sibling]).unwrap(), 1)
        .unwrap();
    let request = request(&program, &original, &proposed);
    let current = program.capture();
    let policy = policy(&current, &request);
    let candidate = current.prepare_rebase(&request, &policy).unwrap();
    assert_eq!(
        program
            .activate_owned(&old_grant, candidate, 1, 2)
            .unwrap_err(),
        OwnershipRejection::StaleEpoch
    );
    let candidate = current.prepare_rebase(&request, &policy).unwrap();
    let grant = program.grant_ownership(&candidate, 1, 10).unwrap();
    program.activate_owned(&grant, candidate, 2, 2).unwrap();
}

#[test]
fn unknown_host_effects_and_environment_changes_refuse() {
    let (program, original, mut proposed) = diverged();
    if let Edit::ReplaceBody { body, .. } = &mut proposed.change.edits[0] {
        body[0] = Stmt::Set {
            local: "left".into(),
            value: Expr::HostCall {
                name: "external".into(),
                params: vec![],
                result: fluxr::structured::Type::I64,
                args: vec![],
            },
        };
    }
    assert_eq!(
        refusal(program.capture().rebase_statement(&original, &proposed)),
        RebaseConflict::Unsupported
    );
    let mut program = VersionedProgram::new(fixture(SOURCE));
    let original = program.capture();
    let proposed = change(
        original.snapshot(),
        body(&SOURCE.replace("left 0", "left 3")),
    );
    let replacement =
        original.prepare_replacement(fixture(&SOURCE.replace("v2 ", "v2 (inputs state:i64) ")));
    program.activate(replacement, 1).unwrap();
    assert_eq!(
        refusal(program.capture().rebase_statement(&original, &proposed)),
        RebaseConflict::TargetChanged
    );
}

#[test]
fn required_composition_cannot_be_missing_or_for_another_checked_change() {
    let mut program = VersionedProgram::new(fixture(SOURCE));
    let original = program.capture();
    let proposed = change(
        original.snapshot(),
        body(&SOURCE.replace("left 0", "left 3")),
    );
    let sibling = change(
        original.snapshot(),
        body(&SOURCE.replace("right 1", "right 5")),
    );
    let task = CompositionTask {
        change: sibling.id().unwrap(),
        author: "worker".into(),
        obligations: vec![branch(1, 5)],
    };
    program
        .require_composition(
            CompositionPolicy::new(&program.capture(), vec![task.clone()]).unwrap(),
        )
        .unwrap();
    let candidate = program.capture().prepare_composition(&[sibling]).unwrap();
    program.activate(candidate, 1).unwrap();
    let request = request(&program, &original, &proposed);
    let current = program.capture();
    let policy = policy(&current, &request);
    assert!(matches!(
        current.prepare_rebase(&request, &policy),
        Err(RebaseConflict::Policy)
    ));
    program
        .require_composition(CompositionPolicy::new(&program.capture(), vec![task]).unwrap())
        .unwrap();
    let current = program.capture();
    let fresh_policy = self::policy(&current, &request);
    assert!(matches!(
        current.prepare_rebase(&request, &fresh_policy),
        Err(RebaseConflict::InstalledPolicy(_))
    ));
}

#[test]
fn ambiguous_intervening_control_flow_and_large_statement_lists_refuse() {
    let source = SOURCE.replace("(= right 1)", "(if (== k 2) ((ret 99)) ()) (= right 1)");
    let mut program = VersionedProgram::new(fixture(&source));
    let original = program.capture();
    let proposed = change(
        original.snapshot(),
        body(&source.replace("left 0", "left 3")),
    );
    let sibling = change(
        original.snapshot(),
        body(&source.replace("right 1", "right 5")),
    );
    program
        .activate(original.prepare_checked(&[sibling]).unwrap(), 1)
        .unwrap();
    assert_eq!(
        refusal(program.capture().rebase_statement(&original, &proposed)),
        RebaseConflict::Unsupported
    );
    let source = SOURCE.replace(
        "(= right 1)",
        &format!("{} (= right 1)", "(= left 0) ".repeat(128)),
    );
    let mut program = VersionedProgram::new(fixture(&source));
    let original = program.capture();
    let mut proposed_body = body(&source);
    proposed_body[0] = Stmt::Set {
        local: "left".into(),
        value: Expr::I64 { value: 3 },
    };
    let proposed = change(original.snapshot(), proposed_body);
    let sibling = change(
        original.snapshot(),
        body(&source.replace("right 1", "right 5")),
    );
    program
        .activate(original.prepare_checked(&[sibling]).unwrap(), 1)
        .unwrap();
    assert_eq!(
        refusal(program.capture().rebase_statement(&original, &proposed)),
        RebaseConflict::Unsupported
    );
}

#[test]
fn preceding_conditional_return_cannot_hide_a_reachability_change() {
    let source =
        "v2 (pub pick () i64 (x:i64 y:i64) (= x 0) (if (== x 5) ((ret 99)) ()) (= y 1) (ret y))";
    let mut program = VersionedProgram::new(fixture(source));
    let original = program.capture();
    let proposed = change(original.snapshot(), body(&source.replace("y 1", "y 3")));
    let sibling = change(original.snapshot(), body(&source.replace("x 0", "x 5")));
    program
        .activate(original.prepare_checked(&[sibling]).unwrap(), 1)
        .unwrap();
    assert_eq!(
        refusal(program.capture().rebase_statement(&original, &proposed)),
        RebaseConflict::Unsupported
    );
}
