use fluxr::collaboration::*;
use fluxr::structured::{Expr, Source, Stmt};
use std::collections::BTreeSet;

fn key(name: &str) -> DeclarationKey {
    DeclarationKey {
        receiver: None,
        name: name.into(),
    }
}
fn snapshot(text: &str, names: &[&str]) -> Snapshot {
    Snapshot::new(
        Source::parse_compact(text).unwrap(),
        names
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
fn base() -> Snapshot {
    snapshot(
        "v1 (fn leaf () i64 () (ret 1))
        (fn helper () i64 () (ret (call leaf)))
        (pub caller () i64 () (ret (call helper)))
        (pub unrelated () i64 () (ret 7))",
        &["leaf", "caller", "unrelated"],
    )
}
fn edited(before: &Snapshot, target: &str, value: Expr) -> Snapshot {
    before
        .prepare(&[Change {
            author: "impact-test".into(),
            requires: Default::default(),
            edits: vec![Edit::ReplaceBody {
                target: target.into(),
                expected: before.edit_revision(target).unwrap(),
                body: vec![Stmt::Return { value }],
            }],
        }])
        .unwrap()
        .snapshot()
        .clone()
}
fn check(id: &str, root: &str, kind: ImpactCheckKind) -> ImpactCheck {
    ImpactCheck {
        id: id.into(),
        kind,
        mandatory: false,
        roots: BTreeSet::from([key(root)]),
        resources: Default::default(),
        unknown: Default::default(),
    }
}
fn checks() -> Vec<ImpactCheck> {
    vec![
        check("caller-test", "caller", ImpactCheckKind::Test),
        check("caller-proof", "caller", ImpactCheckKind::Obligation),
        check("caller-cache", "caller", ImpactCheckKind::Preparation),
        check("unrelated-test", "unrelated", ImpactCheckKind::Test),
    ]
}
fn catalog(before: &Snapshot, after: &Snapshot, checks: Vec<ImpactCheck>) -> ImpactCatalog {
    ImpactCatalog::trusted_complete(
        before,
        after,
        checks,
        Default::default(),
        Default::default(),
    )
    .unwrap()
}
fn selected(receipt: &ImpactReceipt) -> BTreeSet<&str> {
    receipt
        .selected_checks
        .iter()
        .map(|s| s.check.id.as_str())
        .collect()
}
fn assert_full(receipt: &ImpactReceipt) {
    assert!(!receipt.fallback.is_empty());
    assert_eq!(
        receipt.selected_checks.len(),
        receipt.applicable_checks.len()
    );
    assert!(receipt.selected_checks.iter().all(|c| c.full_fallback));
    assert_eq!(receipt.required_checks(), receipt.applicable_checks);
    assert!(receipt.shadow_only);
    assert!(!receipt.omission_authorized);
}

#[test]
fn implementation_change_selects_transitive_tests_obligations_and_preparation_with_causes() {
    let before = base();
    let after = edited(&before, "leaf", Expr::I64 { value: 2 });
    assert_eq!(before.revision("caller"), after.revision("caller"));
    let receipt = ImpactIndex::new(&before, &after)
        .query(Some(&catalog(&before, &after, checks())))
        .unwrap();
    assert_eq!(
        selected(&receipt),
        BTreeSet::from(["caller-test", "caller-proof", "caller-cache"])
    );
    assert_eq!(
        receipt
            .invalidated_symbols
            .iter()
            .map(|s| s.item.clone())
            .collect::<Vec<_>>(),
        vec![key("caller"), key("helper"), key("leaf")]
    );
    assert!(receipt.selected_checks.iter().all(|s| {
        s.causes.iter().any(|c| {
            c.resource == SemanticResource::Body(key("leaf"))
                && c.change == ImpactChangeKind::Implementation
        })
    }));
    assert!(receipt.fallback.is_empty());
    assert_eq!(receipt.required_checks().len(), 4);
    assert!(!receipt.omission_authorized);
    let json = serde_json::to_value(&receipt).unwrap();
    assert_eq!(json["schema"], "fluxr-shadow-impact-v1");
    assert_eq!(json["selected_checks"][0]["check"]["kind"], "test");
}

#[test]
fn mandatory_checks_are_kept_even_without_changes_or_dependency_metadata() {
    let base = base();
    let mut list = checks();
    list[3].mandatory = true;
    list[3].roots.clear();
    let receipt = ImpactIndex::new(&base, &base)
        .query(Some(&catalog(&base, &base, list)))
        .unwrap();
    assert_eq!(selected(&receipt), BTreeSet::from(["unrelated-test"]));
    assert_eq!(receipt.mandatory_checks[0].id, "unrelated-test");
    assert!(receipt.fallback.is_empty());
    assert_eq!(receipt.required_checks().len(), 4);
}

#[test]
fn missing_stale_and_deliberately_omitted_cached_edges_force_full_set() {
    let before = base();
    let after = edited(&before, "leaf", Expr::I64 { value: 3 });
    let old = before.dependency_manifest().unwrap();
    let new = after.dependency_manifest().unwrap();
    let catalog = catalog(&before, &after, checks());
    let valid = ImpactIndex::with_cached_manifests(&before, &after, Some(&old), Some(&new))
        .unwrap()
        .query(Some(&catalog))
        .unwrap();
    assert!(valid.fallback.is_empty());
    let mut omitted = new.clone();
    omitted
        .declarations
        .iter_mut()
        .find(|d| d.declaration == key("helper"))
        .unwrap()
        .callees
        .clear();
    // Keep every advertised snapshot and declaration revision intact: compare
    // actual complete edges rather than trusting self-reported digest pins.
    for (a, b) in [
        (None, Some(&new)),
        (Some(&old), Some(&old)),
        (Some(&old), Some(&omitted)),
    ] {
        let receipt = ImpactIndex::with_cached_manifests(&before, &after, a, b)
            .unwrap()
            .query(Some(&catalog))
            .unwrap();
        assert_full(&receipt);
    }
}

#[test]
fn missing_or_stale_host_catalog_refuses_without_claiming_full_coverage() {
    let before = base();
    let after = edited(&before, "leaf", Expr::I64 { value: 4 });
    assert_eq!(
        ImpactIndex::new(&before, &after).query(None).unwrap_err(),
        ImpactRefusal::FullSuiteRequiredMissingCatalog
    );
    let old_catalog = catalog(&before, &before, checks());
    assert_eq!(
        ImpactIndex::new(&before, &after)
            .query(Some(&old_catalog))
            .unwrap_err(),
        ImpactRefusal::FullSuiteRequiredStaleCatalog
    );
}

#[test]
fn known_unknown_aliases_indirect_calls_and_untrusted_edges_force_full_set() {
    let base = base();
    for unknown in [
        ImpactUnknown::Alias,
        ImpactUnknown::IndirectCall,
        ImpactUnknown::UntrustedDependency,
        ImpactUnknown::MissingDependency,
        ImpactUnknown::Effect,
        ImpactUnknown::NativeItems,
    ] {
        let catalog = ImpactCatalog::trusted_complete(
            &base,
            &base,
            checks(),
            Default::default(),
            BTreeSet::from([unknown]),
        )
        .unwrap();
        let receipt = ImpactIndex::new(&base, &base)
            .query(Some(&catalog))
            .unwrap();
        assert_full(&receipt);
        assert!(receipt.fallback.contains(&ImpactFallback::Unknown(unknown)));
        let mut list = checks();
        list[0].unknown.insert(unknown);
        assert_full(
            &ImpactIndex::new(&base, &base)
                .query(Some(&catalog_from(&base, list)))
                .unwrap(),
        );
    }
}
fn catalog_from(base: &Snapshot, list: Vec<ImpactCheck>) -> ImpactCatalog {
    catalog(base, base, list)
}

#[test]
fn missing_roots_resources_and_check_dependencies_are_never_empty_proofs() {
    let base = base();
    for bad in 0..3 {
        let mut list = checks();
        match bad {
            0 => {
                list[0].roots = BTreeSet::from([key("unknown")]);
            }
            1 => {
                list[0]
                    .resources
                    .insert(SemanticResource::Input("unknown".into()));
            }
            _ => {
                list[0].roots.clear();
            }
        }
        assert_full(
            &ImpactIndex::new(&base, &base)
                .query(Some(&catalog(&base, &base, list)))
                .unwrap(),
        );
    }
}

#[test]
fn duplicate_ids_across_kinds_cannot_alias_different_checks() {
    let base = base();
    let mut list = checks();
    list[1].id = list[0].id.clone();
    assert!(matches!(
        ImpactCatalog::trusted_complete(&base, &base, list, Default::default(), Default::default()),
        Err(ImpactRefusal::FullSuiteRequiredInvalidCatalog(_))
    ));
}

#[test]
fn deletion_and_old_edges_preserve_affected_checks() {
    let before = base();
    let after = snapshot(
        "v1 (pub caller () i64 () (ret 5)) (pub unrelated () i64 () (ret 7))",
        &["caller", "unrelated"],
    );
    let mut list = checks();
    list.push(check(
        "deleted-helper-test",
        "helper",
        ImpactCheckKind::Test,
    ));
    let receipt = ImpactIndex::new(&before, &after)
        .query(Some(&catalog(&before, &after, list)))
        .unwrap();
    assert!(receipt.fallback.is_empty());
    assert!(selected(&receipt).contains("deleted-helper-test"));
    assert!(selected(&receipt).contains("caller-test"));
    assert!(!selected(&receipt).contains("unrelated-test"));
    assert!(
        receipt
            .invalidated_symbols
            .iter()
            .any(|s| s.item == key("helper"))
    );
}

#[test]
fn state_and_effect_changes_without_source_edits_are_explicit() {
    let base = snapshot(
        "v1 (inputs seed:i64) (pub first () i64 () (ret (input seed))) (pub second () i64 () (ret 9))",
        &["first", "second"],
    );
    let list = vec![
        check("a", "first", ImpactCheckKind::Test),
        check("b", "second", ImpactCheckKind::Preparation),
    ];
    let catalog = ImpactCatalog::trusted_complete(
        &base,
        &base,
        list.clone(),
        BTreeSet::from([SemanticResource::Input("seed".into())]),
        Default::default(),
    )
    .unwrap();
    let receipt = ImpactIndex::new(&base, &base)
        .query(Some(&catalog))
        .unwrap();
    assert!(receipt.fallback.is_empty());
    assert_eq!(receipt.selected_checks.len(), 2);
    assert!(
        receipt
            .selected_checks
            .iter()
            .all(|s| s.causes.iter().any(|c| c.change == ImpactChangeKind::State))
    );
    let catalog = ImpactCatalog::trusted_complete(
        &base,
        &base,
        list,
        BTreeSet::from([SemanticResource::Effect("external-service".into())]),
        Default::default(),
    )
    .unwrap();
    let receipt = ImpactIndex::new(&base, &base)
        .query(Some(&catalog))
        .unwrap();
    assert_full(&receipt);
    assert!(receipt.invalidated_resources.iter().any(|r| {
        r.causes
            .iter()
            .any(|c| c.change == ImpactChangeKind::Effect)
    }));
}

#[test]
fn interface_changes_are_distinct_from_implementation_changes() {
    let before = snapshot("v1 (pub value () i64 () (ret 1))", &["value"]);
    let after = snapshot("v1 (fn value () i64 () (ret 1))", &["value"]);
    let receipt = ImpactIndex::new(&before, &after)
        .query(Some(&catalog(
            &before,
            &after,
            vec![check("value-test", "value", ImpactCheckKind::Test)],
        )))
        .unwrap();
    assert_eq!(receipt.selected_checks.len(), 1);
    let causes = &receipt.selected_checks[0].causes;
    assert!(
        causes
            .iter()
            .any(|c| c.change == ImpactChangeKind::Interface)
    );
    assert!(
        !causes
            .iter()
            .any(|c| c.change == ImpactChangeKind::Implementation)
    );
}

#[test]
fn generated_cyclic_graphs_match_complete_behavior_pins_through_edge_changes() {
    let names: Vec<_> = (0..16).map(|i| format!("g{i:02}")).collect();
    let mut text = "v1 ".to_string();
    for (i, name) in names.iter().enumerate() {
        text.push_str(&format!(
            "(fn {name} () i64 () (ret (call {}))) ",
            names[if i == 15 { 5 } else { i + 1 }]
        ));
    }
    let refs: Vec<_> = names.iter().map(String::as_str).collect();
    let mut before = snapshot(&text, &refs);
    for step in 0..48 {
        let value = if step % 3 == 0 {
            Expr::I64 { value: step as i64 }
        } else {
            Expr::Call {
                name: names[(step * 5 + 2) % names.len()].clone(),
                args: vec![],
            }
        };
        let after = edited(&before, &names[step % names.len()], value);
        let list = names
            .iter()
            .map(|n| check(n, n, ImpactCheckKind::Test))
            .collect();
        let receipt = ImpactIndex::new(&before, &after)
            .query(Some(&catalog(&before, &after, list)))
            .unwrap();
        let changed: BTreeSet<_> = names
            .iter()
            .filter(|n| before.behavior_revision(n).unwrap() != after.behavior_revision(n).unwrap())
            .map(String::as_str)
            .collect();
        assert_eq!(selected(&receipt), changed, "edit {step}");
        assert!(receipt.fallback.is_empty());
        before = after;
    }
}

#[test]
fn withheld_changed_output_is_selected_even_with_stable_interface() {
    let before = base();
    let after = edited(&before, "leaf", Expr::I64 { value: 99 });
    // The full host oracle catches a failure after a helper implementation edit.
    let limits = fluxr::structured::Limits::default();
    let run = |snapshot: &Snapshot| {
        snapshot
            .module()
            .run(fluxr::structured::Invocation {
                export: "caller",
                inputs: &[],
                arguments: &[],
                limits,
            })
            .unwrap()
    };
    assert_ne!(run(&before), run(&after));
    let receipt = ImpactIndex::new(&before, &after)
        .query(Some(&catalog(&before, &after, checks())))
        .unwrap();
    assert!(selected(&receipt).contains("caller-test"));
    assert_eq!(receipt.required_checks().len(), 4);
}

#[test]
fn host_service_anywhere_forces_full_set_even_when_unrelated_to_edits() {
    let mut source =
        Source::parse_compact("v1 (pub pure () i64 () (ret 0)) (fn boundary () i64 () (ret 1))")
            .unwrap();
    source.functions[1].body = vec![Stmt::Return {
        value: Expr::HostCall {
            name: "external".into(),
            params: vec![],
            result: fluxr::structured::Type::I64,
            args: vec![],
        },
    }];
    let base = Snapshot::new(source, vec![]).unwrap();
    let catalog = catalog(
        &base,
        &base,
        vec![check("pure-test", "pure", ImpactCheckKind::Test)],
    );
    let receipt = ImpactIndex::new(&base, &base)
        .query(Some(&catalog))
        .unwrap();
    assert_full(&receipt);
    assert!(
        receipt
            .fallback
            .contains(&ImpactFallback::Unknown(ImpactUnknown::Effect))
    );
    assert!(
        receipt
            .invalidated_resources
            .iter()
            .any(|r| r.item == SemanticResource::Effect("external".into()))
    );
}

#[test]
fn resolved_receiver_identity_does_not_conflate_same_named_methods() {
    let mut source = Source::parse_compact(
        "v1 (rec Left value:i64) (rec Right value:i64)
        (fn Left.get (self:Left) i64 () (ret 1)) (fn Right.get (self:Right) i64 () (ret 2))
        (pub choose () i64 () (ret (m (new Left 0) get)))",
    )
    .unwrap();
    let before = Snapshot::new(source.clone(), vec![]).unwrap();
    source.functions[1].body = vec![Stmt::Return {
        value: Expr::I64 { value: 3 },
    }];
    let unrelated = Snapshot::new(source.clone(), vec![]).unwrap();
    let list = vec![check("choose-test", "choose", ImpactCheckKind::Test)];
    let receipt = ImpactIndex::new(&before, &unrelated)
        .query(Some(&catalog(&before, &unrelated, list.clone())))
        .unwrap();
    assert!(receipt.selected_checks.is_empty());
    source.functions[0].body = vec![Stmt::Return {
        value: Expr::I64 { value: 4 },
    }];
    let after = Snapshot::new(source, vec![]).unwrap();
    let receipt = ImpactIndex::new(&before, &after)
        .query(Some(&catalog(&before, &after, list)))
        .unwrap();
    assert_eq!(selected(&receipt), BTreeSet::from(["choose-test"]));
}

#[test]
fn exact_body_and_signature_resources_do_not_claim_transitive_execution_dependencies() {
    let before = base();
    let after = edited(&before, "leaf", Expr::I64 { value: 5 });
    let mut body_check = check("caller-body", "caller", ImpactCheckKind::Preparation);
    body_check.roots.clear();
    body_check
        .resources
        .insert(SemanticResource::Body(key("caller")));
    let mut signature_check = body_check.clone();
    signature_check.id = "leaf-signature".into();
    signature_check.resources = BTreeSet::from([SemanticResource::Signature(key("leaf"))]);
    let receipt = ImpactIndex::new(&before, &after)
        .query(Some(&catalog(
            &before,
            &after,
            vec![body_check, signature_check],
        )))
        .unwrap();
    assert!(receipt.fallback.is_empty());
    assert!(receipt.selected_checks.is_empty());
    assert_eq!(receipt.required_checks().len(), 2);
}

#[test]
fn oversized_identifiers_and_cause_fanout_refuse_full_suite_instead_of_partial_receipts() {
    let base = base();
    let mut list = checks();
    list[0].roots = BTreeSet::from([key(&"x".repeat(257))]);
    assert!(matches!(
        ImpactCatalog::trusted_complete(&base, &base, list, Default::default(), Default::default()),
        Err(ImpactRefusal::FullSuiteRequiredInvalidCatalog(_))
    ));
    let names: Vec<_> = (0..112).map(|i| format!("f{i:03}")).collect();
    let make = |value| {
        let mut text = "v1 ".to_string();
        for name in &names {
            text.push_str(&format!("(fn {name} () i64 () (ret {value})) "));
        }
        snapshot(&text, &[])
    };
    let before = make(1);
    let after = make(2);
    let list = names
        .iter()
        .map(|name| check(name, name, ImpactCheckKind::Test))
        .collect();
    let error = ImpactIndex::new(&before, &after)
        .query(Some(&catalog(&before, &after, list)))
        .unwrap_err();
    assert!(
        matches!(error, ImpactRefusal::FullSuiteRequiredInvalidCatalog(ref s) if s == "impact cause fanout exceeds bounds")
    );
}
