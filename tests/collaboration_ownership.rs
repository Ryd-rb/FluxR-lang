use fluxr::collaboration::{
    Change, Edit, Mode, OwnershipRejection, SemanticResource, Snapshot, Target, VersionedCandidate,
    VersionedProgram,
};
use fluxr::structured::{Expr, Source, Stmt, Type};

fn key(name: &str) -> fluxr::collaboration::DeclarationKey {
    fluxr::collaboration::DeclarationKey {
        receiver: None,
        name: name.into(),
    }
}
fn snapshot() -> Snapshot {
    make(Source::parse_compact("v1 (fn helper () i64 () (ret 1)) (pub left () i64 () (ret (call helper))) (pub right () i64 () (ret (call helper))) (pub reader () i64 () (ret (call left)))").unwrap())
}
fn make(source: Source) -> Snapshot {
    let targets = source
        .functions
        .iter()
        .map(|f| Target {
            id: f.name.clone(),
            function: f.name.clone(),
            receiver: f.receiver.clone(),
            mode: Mode::Exclusive,
        })
        .collect();
    Snapshot::new(source, targets).unwrap()
}
fn edit(program: &VersionedProgram, name: &str, value: i64) -> VersionedCandidate {
    program
        .capture()
        .prepare(&[Change {
            author: "worker".into(),
            requires: Default::default(),
            edits: vec![Edit::ReplaceBody {
                target: name.into(),
                expected: program.snapshot().edit_revision(name).unwrap(),
                body: vec![Stmt::Return {
                    value: Expr::I64 { value },
                }],
            }],
        }])
        .unwrap()
}
fn preserved_call(program: &VersionedProgram, name: &str, callee: &str) -> VersionedCandidate {
    program
        .capture()
        .prepare(&[Change {
            author: "worker".into(),
            requires: Default::default(),
            edits: vec![Edit::ReplaceBody {
                target: name.into(),
                expected: program.snapshot().edit_revision(name).unwrap(),
                body: vec![Stmt::Return {
                    value: Expr::Binary {
                        kind: fluxr::structured::Binary::Add,
                        left: Box::new(Expr::Call {
                            name: callee.into(),
                            args: vec![],
                        }),
                        right: Box::new(Expr::I64 { value: 1 }),
                    },
                }],
            }],
        }])
        .unwrap()
}

#[test]
fn same_file_disjoint_writers_share_helpers_but_only_one_publishes() {
    let mut program = VersionedProgram::new(snapshot());
    let left = preserved_call(&program, "left", "helper");
    let right = preserved_call(&program, "right", "helper");
    let lg = program.grant_ownership(&left, 1, 10).unwrap();
    let rg = program.grant_ownership(&right, 1, 10).unwrap();
    assert!(
        lg.footprint()
            .reads
            .iter()
            .any(|read| read.resource == SemanticResource::Declaration(key("helper")))
    );
    assert!(
        !lg.footprint()
            .writes
            .contains(&SemanticResource::Declaration(key("helper")))
    );
    program.validate_ownership(&lg, &left, 2).unwrap();
    program.activate_owned(&lg, left, 2, 20).unwrap();
    assert_eq!(
        program.activate_owned(&rg, right, 2, 21).unwrap_err(),
        OwnershipRejection::StaleEpoch
    );
    // Stale live handles cannot block the next epoch.
    let next = edit(&program, "right", 8);
    assert!(program.grant_ownership(&next, 3, 10).is_ok());
}

#[test]
fn overlap_has_a_stable_reason_and_rejects_without_revoking_the_winner() {
    let mut program = VersionedProgram::new(snapshot());
    let left = edit(&program, "left", 2);
    let other = edit(&program, "left", 3);
    let grant = program.grant_ownership(&left, 0, 10).unwrap();
    let expected = OwnershipRejection::Conflict {
        resource: SemanticResource::Declaration(key("left")),
        lease: grant.id(),
    };
    assert_eq!(
        program.grant_ownership(&other, 0, 10).unwrap_err(),
        expected
    );
    assert_eq!(
        program.grant_ownership(&other, 0, 10).unwrap_err(),
        expected
    );
    program.validate_ownership(&grant, &left, 1).unwrap();
    program.release_ownership(grant).unwrap();
    assert!(program.grant_ownership(&other, 1, 10).is_ok());
}

#[test]
fn indirect_reader_conflicts_in_both_admission_orders() {
    for writer_first in [true, false] {
        let mut program = VersionedProgram::new(snapshot());
        let writer = edit(&program, "helper", 9);
        let reader = preserved_call(&program, "reader", "left");
        let (first, second) = if writer_first {
            (&writer, &reader)
        } else {
            (&reader, &writer)
        };
        let grant = program.grant_ownership(first, 0, 5).unwrap();
        assert_eq!(
            program.grant_ownership(second, 0, 5).unwrap_err(),
            OwnershipRejection::Conflict {
                resource: SemanticResource::Declaration(key("helper")),
                lease: grant.id()
            }
        );
    }
}

#[test]
fn explicit_reads_are_retained_even_when_not_called_by_changed_code() {
    let mut program = VersionedProgram::new(snapshot());
    let read = program
        .capture()
        .prepare(&[Change {
            author: "reader".into(),
            requires: [(
                "right".into(),
                program.snapshot().revision("right").unwrap(),
            )]
            .into(),
            edits: vec![Edit::ReplaceBody {
                target: "helper".into(),
                expected: program.snapshot().edit_revision("helper").unwrap(),
                body: vec![Stmt::Return {
                    value: Expr::I64 { value: 10 },
                }],
            }],
        }])
        .unwrap();
    let writer = edit(&program, "right", 11);
    let grant = program.grant_ownership(&read, 0, 5).unwrap();
    assert!(
        grant
            .footprint()
            .reads
            .iter()
            .any(|read| read.resource == SemanticResource::Declaration(key("right")))
    );
    assert!(matches!(
        program.grant_ownership(&writer, 0, 5),
        Err(OwnershipRejection::Conflict { .. })
    ));
}

#[test]
fn signatures_bodies_and_stable_keys_are_separate() {
    let before = snapshot();
    let mut source = Source::parse_compact("v1 (fn helper () i64 () (ret 1)) (pub left () i64 () (ret (call helper))) (pub right () i64 () (ret (call helper))) (pub reader () i64 () (ret (call left)))").unwrap();
    source.functions.reverse();
    let reordered = make(source.clone());
    assert!(
        before
            .ownership_footprint(&reordered)
            .unwrap()
            .writes
            .is_empty()
    );
    source
        .functions
        .iter_mut()
        .find(|f| f.name == "right")
        .unwrap()
        .export = false;
    let changed = make(source);
    let footprint = before.ownership_footprint(&changed).unwrap();
    assert!(
        footprint
            .writes
            .contains(&SemanticResource::Signature(key("right")))
    );
    assert!(
        !footprint
            .writes
            .contains(&SemanticResource::Body(key("right")))
    );
    let json = serde_json::to_value(&footprint).unwrap();
    assert_eq!(json["schema"], "fluxr-semantic-ownership-v1");
    assert!(json["reads"].is_array());
}

#[test]
fn signature_replacement_conflicts_with_readers() {
    let mut program = VersionedProgram::new(snapshot());
    let mut source = Source::parse_compact("v1 (fn helper () i64 () (ret 1)) (pub left () i64 () (ret (call helper))) (pub right () i64 () (ret (call helper))) (pub reader () i64 () (ret (call left)))").unwrap();
    source.functions[0].export = true;
    let replacement = program.capture().prepare_replacement(make(source));
    let reader = preserved_call(&program, "reader", "left");
    let grant = program.grant_ownership(&reader, 0, 5).unwrap();
    assert!(matches!(
        program.grant_ownership(&replacement, 0, 5),
        Err(OwnershipRejection::Conflict { .. })
    ));
    program.validate_ownership(&grant, &reader, 1).unwrap();
}

#[test]
fn rename_and_delete_pin_both_old_and_new_identity_without_guessing() {
    let before = make(
        Source::parse_compact("v1 (pub old () i64 () (ret 1)) (pub unused () i64 () (ret 2))")
            .unwrap(),
    );
    let after = make(Source::parse_compact("v1 (pub renamed () i64 () (ret 1))").unwrap());
    let footprint = before.ownership_footprint(&after).unwrap();
    for name in ["old", "unused", "renamed"] {
        assert!(
            footprint
                .writes
                .contains(&SemanticResource::Declaration(key(name)))
        );
    }
    assert_eq!(
        footprint
            .reads
            .iter()
            .find(|read| read.resource == SemanticResource::Declaration(key("renamed")))
            .unwrap()
            .revision,
        None
    );
    let mut program = VersionedProgram::new(before);
    let candidate = program.capture().prepare_replacement(after);
    let grant = program.grant_ownership(&candidate, 0, 5).unwrap();
    program.activate_owned(&grant, candidate, 1, 1).unwrap();
}

#[test]
fn schema_state_keys_conflict_with_readers_and_pin_layout_versions() {
    let before = snapshot();
    let mut source = Source::parse_compact("v1 (fn helper () i64 () (ret 1)) (pub left () i64 () (ret (call helper))) (pub right () i64 () (ret (call helper))) (pub reader () i64 () (ret (call left)))").unwrap();
    source.inputs.push(fluxr::structured::Binding {
        name: "state".into(),
        ty: Type::I64,
    });
    let after = make(source);
    let footprint = before.ownership_footprint(&after).unwrap();
    assert!(
        footprint
            .writes
            .contains(&SemanticResource::Input("state".into()))
    );
    let mut program = VersionedProgram::new(after);
    let reader = preserved_call(&program, "reader", "left");
    let grant = program.grant_ownership(&reader, 0, 5).unwrap();
    let replacement = program.capture().prepare_replacement(before);
    assert!(matches!(
        program.grant_ownership(&replacement, 0, 5),
        Err(OwnershipRejection::Conflict { .. })
    ));
    program.validate_ownership(&grant, &reader, 1).unwrap();
}

#[test]
fn unknown_host_effects_fail_closed_but_remain_inspectable() {
    let mut source = Source::parse_compact("v1 (pub boundary () i64 () (ret 1))").unwrap();
    let before = make(source.clone());
    source.functions[0].body = vec![Stmt::Return {
        value: Expr::HostCall {
            name: "audit".into(),
            params: vec![],
            result: Type::I64,
            args: vec![],
        },
    }];
    let after = make(source);
    let footprint = before.ownership_footprint(&after).unwrap();
    assert!(
        footprint
            .writes
            .contains(&SemanticResource::Effect("audit".into()))
    );
    assert!(!footprint.unknown_effects.is_empty());
    let mut program = VersionedProgram::new(before);
    let candidate = program.capture().prepare_replacement(after);
    assert!(matches!(
        program.grant_ownership(&candidate, 0, 5),
        Err(OwnershipRejection::UnknownEffects(_))
    ));
}

#[test]
fn foreign_grants_wrong_candidates_and_invalid_attempts_preserve_authority() {
    let mut left = VersionedProgram::new(snapshot());
    let mut right = VersionedProgram::new(snapshot());
    let candidate = edit(&left, "left", 2);
    let changed = edit(&left, "right", 3);
    let own = edit(&right, "left", 2);
    let grant = left.grant_ownership(&candidate, 1, 5).unwrap();
    let other = right.grant_ownership(&own, 1, 5).unwrap();
    assert_eq!(
        right.validate_ownership(&grant, &own, 2).unwrap_err(),
        OwnershipRejection::Authority
    );
    assert_eq!(
        left.validate_ownership(&grant, &changed, 2).unwrap_err(),
        OwnershipRejection::CandidateChanged
    );
    assert_eq!(
        left.validate_ownership(&grant, &candidate, 99).unwrap_err(),
        OwnershipRejection::LeaseExpired
    );
    assert_eq!(
        left.validate_ownership(&grant, &candidate, 2).unwrap_err(),
        OwnershipRejection::LeaseExpired
    );
    right.validate_ownership(&other, &own, 2).unwrap();
}

#[test]
fn expiry_clock_abandonment_and_no_renewal_are_bounded() {
    let mut program = VersionedProgram::new(snapshot());
    let candidate = edit(&program, "left", 2);
    assert_eq!(
        program.grant_ownership(&candidate, 2, 2).unwrap_err(),
        OwnershipRejection::InvalidLease
    );
    let grant = program.grant_ownership(&candidate, 2, 5).unwrap();
    assert_eq!(
        program
            .validate_ownership(&grant, &candidate, 1)
            .unwrap_err(),
        OwnershipRejection::ClockRegression
    );
    assert_eq!(
        program
            .validate_ownership(&grant, &candidate, 5)
            .unwrap_err(),
        OwnershipRejection::LeaseExpired
    );
    assert!(matches!(
        program.grant_ownership(&candidate, 6, 9),
        Err(OwnershipRejection::Conflict { .. })
    ));
    let old_id = grant.id();
    drop(grant);
    let next = program.grant_ownership(&candidate, 6, 9).unwrap();
    assert!(next.id() > old_id);
    program.release_ownership(next).unwrap();
    assert!(program.grant_ownership(&candidate, 6, 9).is_ok());
}

#[test]
fn legacy_publication_and_aba_fence_grants() {
    let mut program = VersionedProgram::new(snapshot());
    let base = program.snapshot().clone();
    let candidate = edit(&program, "left", 2);
    let grant = program.grant_ownership(&candidate, 0, 10).unwrap();
    program
        .activate(program.capture().prepare(&[]).unwrap(), 1)
        .unwrap();
    assert_eq!(
        program
            .validate_ownership(&grant, &candidate, 1)
            .unwrap_err(),
        OwnershipRejection::StaleEpoch
    );
    program
        .activate(program.capture().prepare_replacement(base), 2)
        .unwrap();
    assert_eq!(
        program
            .validate_ownership(&grant, &candidate, 2)
            .unwrap_err(),
        OwnershipRejection::StaleEpoch
    );
    assert_eq!(program.version().epoch, 2);
}
#[test]
fn positional_input_abi_reordering_is_not_a_name_only_noop() {
    let mut source = Source::parse_compact("v1 (pub value () i64 () (ret 1))").unwrap();
    source.inputs = ["first", "second"]
        .map(|name| fluxr::structured::Binding {
            name: name.into(),
            ty: Type::I64,
        })
        .to_vec();
    let before = make(source.clone());
    source.inputs.reverse();
    let after = make(source);
    let footprint = before.ownership_footprint(&after).unwrap();
    assert!(footprint.writes.contains(&SemanticResource::Environment));
    assert!(
        !footprint
            .writes
            .iter()
            .any(|resource| matches!(resource, SemanticResource::Input(_)))
    );
    let mut program = VersionedProgram::new(before);
    let reader = edit(&program, "value", 2);
    let grant = program.grant_ownership(&reader, 0, 5).unwrap();
    let replacement = program.capture().prepare_replacement(after);
    assert!(matches!(
        program.grant_ownership(&replacement, 0, 5),
        Err(OwnershipRejection::Conflict { .. })
    ));
    program.validate_ownership(&grant, &reader, 1).unwrap();
}

#[test]
fn same_result_candidate_receipts_cannot_share_a_grant() {
    let mut program = VersionedProgram::new(snapshot());
    let first = edit(&program, "left", 2);
    let second = edit(&program, "left", 2);
    assert_eq!(first.snapshot().id(), second.snapshot().id());
    let grant = program.grant_ownership(&first, 1, 5).unwrap();
    assert_eq!(
        program.validate_ownership(&grant, &second, 2).unwrap_err(),
        OwnershipRejection::CandidateChanged
    );
    program.validate_ownership(&grant, &first, 2).unwrap();
}

#[test]
fn target_contract_only_replacements_conflict_with_transitive_users() {
    let base = make(
        Source::parse_compact(
            "v1 (pub helper () f32 () (ret 5f)) (pub reader () f32 () (ret (call helper)))",
        )
        .unwrap(),
    );
    let source = Source::parse_compact(
        "v1 (pub helper () f32 () (ret 5f)) (pub reader () f32 () (ret (call helper)))",
    )
    .unwrap();
    let replacement = Snapshot::new(
        source,
        vec![
            Target {
                id: "helper".into(),
                function: "helper".into(),
                receiver: None,
                mode: Mode::MinF32,
            },
            Target {
                id: "reader".into(),
                function: "reader".into(),
                receiver: None,
                mode: Mode::Exclusive,
            },
        ],
    )
    .unwrap();
    let footprint = base.ownership_footprint(&replacement).unwrap();
    assert_eq!(
        footprint.writes,
        vec![SemanticResource::TargetContract("helper".into())]
    );
    let mut program = VersionedProgram::new(base);
    let reader = program
        .capture()
        .prepare(&[Change {
            author: "reader".into(),
            requires: [(
                "helper".into(),
                program.snapshot().revision("helper").unwrap(),
            )]
            .into(),
            edits: vec![Edit::ReplaceBody {
                target: "reader".into(),
                expected: program.snapshot().edit_revision("reader").unwrap(),
                body: vec![Stmt::Return {
                    value: Expr::F32 {
                        bits: 3.0f32.to_bits(),
                    },
                }],
            }],
        }])
        .unwrap();
    let grant = program.grant_ownership(&reader, 0, 5).unwrap();
    let candidate = program.capture().prepare_replacement(replacement);
    assert!(matches!(
        program.grant_ownership(&candidate, 0, 5),
        Err(OwnershipRejection::Conflict { .. })
    ));
    program.validate_ownership(&grant, &reader, 1).unwrap();
}

#[test]
fn recursive_closures_are_sorted_bounded_and_keep_indirect_reads() {
    let before = make(Source::parse_compact("v1 (fn a () i64 () (ret (call b))) (fn b () i64 () (ret (call a))) (pub root () i64 () (ret (call a)))").unwrap());
    let mut program = VersionedProgram::new(before);
    let candidate = preserved_call(&program, "root", "a");
    let grant = program.grant_ownership(&candidate, 0, 5).unwrap();
    for name in ["a", "b", "root"] {
        assert_eq!(
            grant
                .footprint()
                .reads
                .iter()
                .filter(|read| read.resource == SemanticResource::Declaration(key(name)))
                .count(),
            1
        );
    }
    let writer = edit(&program, "b", 0);
    assert!(matches!(
        program.grant_ownership(&writer, 0, 5),
        Err(OwnershipRejection::Conflict { .. })
    ));
    program.validate_ownership(&grant, &candidate, 1).unwrap();
}

#[test]
fn schema_change_cannot_hide_unchanged_host_effects() {
    let mut source = Source::parse_compact("v1 (pub boundary () i64 () (ret 1))").unwrap();
    source.functions[0].body = vec![Stmt::Return {
        value: Expr::HostCall {
            name: "secret".into(),
            params: vec![],
            result: Type::I64,
            args: vec![],
        },
    }];
    let before = make(source.clone());
    source.inputs.push(fluxr::structured::Binding {
        name: "new_state".into(),
        ty: Type::I64,
    });
    let after = make(source);
    let footprint = before.ownership_footprint(&after).unwrap();
    assert!(
        footprint
            .writes
            .contains(&SemanticResource::Effect("secret".into()))
    );
    let mut program = VersionedProgram::new(before);
    let candidate = program.capture().prepare_replacement(after);
    assert!(matches!(
        program.grant_ownership(&candidate, 0, 5),
        Err(OwnershipRejection::UnknownEffects(_))
    ));
}

#[test]
fn ambiguous_duplicate_symbols_are_rejected_before_resource_identity() {
    let source =
        Source::parse_compact("v1 (pub same () i64 () (ret 1)) (pub same () i64 () (ret 2))")
            .unwrap();
    assert!(Snapshot::new(source, vec![]).is_err());
}
