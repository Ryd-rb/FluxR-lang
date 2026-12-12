use fluxr::collaboration::*;
use fluxr::structured::SourceDocument;
use std::collections::BTreeSet;

const GRAPH: &str = "fluxr 1
inputs 1 state int
rec A 1 n int
rec B 1 n int
method A get 1 self record A int ret input state
method B get 1 self record B int ret field self n
fn leaf 0 int do 1 scratch int 2 set scratch input state ret scratch
fn cycle_a 0 int ret add call leaf 0 call cycle_b 0
fn cycle_b 0 int ret call cycle_a 0
pub root 0 int ret call cycle_a 0
pub method_a 0 int ret m new A 1 1 get 0
pub method_b 0 int ret m new B 1 1 get 0
pub boundary 0 int ret host secret_service int 0
fn unreachable 0 int ret input state
pub pure 0 int ret 0
";
fn key(name: &str) -> DeclarationKey {
    DeclarationKey {
        receiver: None,
        name: name.into(),
    }
}
fn setup(text: &str, epoch: u64) -> (BehaviorIndex, BehaviorVisibility) {
    let doc = SourceDocument::parse_named("oracle.fluxr", text).unwrap();
    let snap = Snapshot::new(doc.source.clone(), Vec::new()).unwrap();
    let policy = BehaviorVisibility {
        declarations: doc
            .source
            .functions
            .iter()
            .map(|f| DeclarationKey {
                receiver: f.receiver.clone(),
                name: f.name.clone(),
            })
            .collect(),
        service_names: BTreeSet::from(["secret_service".into()]),
    };
    (
        BehaviorIndex::new_at_epoch(&snap, &doc, epoch).unwrap(),
        policy,
    )
}
fn query(
    index: &BehaviorIndex,
    visibility: &BehaviorVisibility,
    query: BehaviorQuery,
) -> BehaviorPage {
    index
        .query(&query, visibility, None, BehaviorLimits::default())
        .unwrap()
}
fn names(page: &BehaviorPage) -> Vec<&str> {
    page.rows
        .iter()
        .map(|r| r.declaration.name.as_str())
        .collect()
}

#[test]
fn checked_recursive_graph_methods_unreachable_and_local_writes() {
    let (index, policy) = setup(GRAPH, 7);
    let page = query(
        &index,
        &policy,
        BehaviorQuery::InputRead {
            name: "state".into(),
        },
    );
    let proven: Vec<_> = page
        .rows
        .iter()
        .filter(|r| r.matched == BehaviorMatch::Proven)
        .map(|r| {
            (
                r.declaration.receiver.as_deref(),
                r.declaration.name.as_str(),
            )
        })
        .collect();
    assert_eq!(
        proven,
        vec![
            (None, "cycle_a"),
            (None, "cycle_b"),
            (None, "leaf"),
            (None, "method_a"),
            (None, "root"),
            (None, "unreachable"),
            (Some("A"), "get")
        ]
    );
    assert!(!names(&page).contains(&"method_b"));
    let boundary = page
        .rows
        .iter()
        .find(|r| r.declaration == key("boundary"))
        .unwrap();
    assert_eq!(boundary.matched, BehaviorMatch::PossibleUnknown);
    assert!(
        boundary
            .unknown_effects
            .contains(&UnknownEffect::HostService)
    );
    let callers = query(
        &index,
        &policy,
        BehaviorQuery::Callers {
            declaration: key("leaf"),
        },
    );
    assert_eq!(names(&callers), vec!["cycle_a", "cycle_b", "root"]);
    let cycle = query(
        &index,
        &policy,
        BehaviorQuery::Callers {
            declaration: key("cycle_a"),
        },
    );
    assert_eq!(names(&cycle), vec!["cycle_a", "cycle_b", "root"]);
    let services = query(
        &index,
        &policy,
        BehaviorQuery::Service {
            name: "secret_service".into(),
        },
    );
    assert_eq!(names(&services), vec!["boundary"]);
    assert!(
        services.rows[0]
            .unknown_effects
            .contains(&UnknownEffect::HostService)
    );
    let writes = query(
        &index,
        &policy,
        BehaviorQuery::LocalWrite {
            declaration: key("leaf"),
            local: "scratch".into(),
        },
    );
    let proven: Vec<_> = writes
        .rows
        .iter()
        .filter(|r| r.matched == BehaviorMatch::Proven)
        .map(|r| r.declaration.name.as_str())
        .collect();
    assert_eq!(proven, vec!["cycle_a", "cycle_b", "leaf", "root"]);
    for row in &page.rows {
        assert_eq!(
            &GRAPH[row.location.span.start..row.location.span.end]
                .split_whitespace()
                .next()
                .unwrap(),
            &if row.declaration.receiver.is_some() {
                "method"
            } else if ["root", "method_a", "boundary"].contains(&row.declaration.name.as_str()) {
                "pub"
            } else {
                "fn"
            }
        );
        assert_eq!(row.location.source.document, "oracle.fluxr");
    }
    assert!(page.static_observations && page.analysis_only);
    assert_eq!(page.allocation_evidence, "not_collected");
}

#[test]
fn hidden_dependencies_and_service_contracts_are_not_disclosed_or_pure() {
    let (index, mut policy) = setup(GRAPH, 7);
    policy.declarations.remove(&key("leaf"));
    policy.service_names.clear();
    let page = query(
        &index,
        &policy,
        BehaviorQuery::InputRead {
            name: "state".into(),
        },
    );
    let root = page
        .rows
        .iter()
        .find(|r| r.declaration == key("root"))
        .unwrap();
    assert_eq!(root.matched, BehaviorMatch::PossibleUnknown);
    assert!(
        root.unknown_effects
            .contains(&UnknownEffect::HiddenDependency)
    );
    let json = serde_json::to_string(&page).unwrap();
    assert!(!json.contains("leaf"));
    assert!(!json.contains("secret_service"));
    assert!(json.contains("undisclosed_service"));
    assert!(
        index
            .query(
                &BehaviorQuery::Callers {
                    declaration: key("leaf")
                },
                &policy,
                None,
                BehaviorLimits::default()
            )
            .is_err()
    );
    assert!(
        index
            .query(
                &BehaviorQuery::Service {
                    name: "secret_service".into()
                },
                &policy,
                None,
                BehaviorLimits::default()
            )
            .is_err()
    );
    let unknown = query(&index, &policy, BehaviorQuery::UnknownEffects);
    assert!(!names(&unknown).contains(&"pure"));
}

#[test]
fn pagination_is_stable_bounded_and_pinned_to_source_query_policy_epoch_and_limits() {
    let (index, policy) = setup(GRAPH, 7);
    let q = BehaviorQuery::InputRead {
        name: "state".into(),
    };
    let limits = BehaviorLimits {
        max_items: 1,
        max_bytes: 4096,
    };
    let first = index.query(&q, &policy, None, limits).unwrap();
    let cursor = first.next.as_ref().unwrap();
    let roundtrip: BehaviorCursor =
        serde_json::from_str(&serde_json::to_string(cursor).unwrap()).unwrap();
    let mut names = first
        .rows
        .iter()
        .map(|r| r.declaration.clone())
        .collect::<Vec<_>>();
    let mut next = Some(roundtrip);
    while let Some(c) = next {
        let page = index.query(&q, &policy, Some(&c), limits).unwrap();
        assert!(serde_json::to_vec(&page).unwrap().len() <= limits.max_bytes);
        names.extend(page.rows.iter().map(|r| r.declaration.clone()));
        next = page.next;
    }
    assert_eq!(
        names,
        query(&index, &policy, q.clone())
            .rows
            .into_iter()
            .map(|r| r.declaration)
            .collect::<Vec<_>>()
    );
    let (other_epoch, _) = setup(GRAPH, 8);
    let (other_source, _) = setup(&format!("{GRAPH}\n"), 7);
    let (other_snapshot, _) = setup(&GRAPH.replace("ret 0", "ret 9"), 7);
    for other in [&other_epoch, &other_source, &other_snapshot] {
        assert!(other.query(&q, &policy, Some(cursor), limits).is_err());
    }
    assert!(
        index
            .query(
                &BehaviorQuery::UnknownEffects,
                &policy,
                Some(cursor),
                limits
            )
            .is_err()
    );
    let mut hidden = policy.clone();
    hidden.declarations.remove(&key("pure"));
    assert!(index.query(&q, &hidden, Some(cursor), limits).is_err());
    assert!(
        index
            .query(&q, &policy, Some(cursor), BehaviorLimits::default())
            .is_err()
    );
    assert!(
        index
            .query(
                &q,
                &policy,
                None,
                BehaviorLimits {
                    max_items: 0,
                    ..limits
                }
            )
            .is_err()
    );
    assert!(
        index
            .query(
                &q,
                &policy,
                None,
                BehaviorLimits {
                    max_bytes: 512,
                    ..limits
                }
            )
            .is_err()
    );
    let mut forged = serde_json::to_value(cursor).unwrap();
    forged["offset"] = usize::MAX.into();
    let forged: BehaviorCursor = serde_json::from_value(forged).unwrap();
    assert!(index.query(&q, &policy, Some(&forged), limits).is_err());
    let mut skipped = serde_json::to_value(cursor).unwrap();
    skipped["offset"] = 2.into();
    let skipped: BehaviorCursor = serde_json::from_value(skipped).unwrap();
    assert!(index.query(&q, &policy, Some(&skipped), limits).is_err());
    let hex = serde_json::to_value(&first).unwrap();
    assert_eq!(hex["snapshot"].as_str().unwrap().len(), 64);
    assert_eq!(hex["rows"][0]["revision"].as_str().unwrap().len(), 64);
}

#[test]
fn native_boundaries_are_unknown_and_source_mismatch_is_refused() {
    let text = "fluxr 1\nrust 0\n\npub main 0 int ret 1\n";
    let (index, policy) = setup(text, 0);
    let page = query(&index, &policy, BehaviorQuery::UnknownEffects);
    assert_eq!(page.rows.len(), 1);
    assert!(
        page.rows[0]
            .unknown_effects
            .contains(&UnknownEffect::NativeItems)
    );
    let doc = SourceDocument::parse_named("a", GRAPH).unwrap();
    let other = SourceDocument::parse_named("b", &GRAPH.replace("ret 0", "ret 9")).unwrap();
    let snapshot = Snapshot::new(other.source, Vec::new()).unwrap();
    assert!(BehaviorIndex::new(&snapshot, &doc).is_err());
    let mut changed_source = doc.clone();
    changed_source.source = snapshot_source();
    let same_ast = Snapshot::new(changed_source.source.clone(), Vec::new()).unwrap();
    assert!(BehaviorIndex::new(&same_ast, &changed_source).is_err());
    let mut native = SourceDocument::parse_named("n", text).unwrap();
    let same = Snapshot::new(native.source.clone(), Vec::new()).unwrap();
    native.native_spans.clear();
    assert!(BehaviorIndex::new(&same, &native).is_err());
    let mut native = SourceDocument::parse_named("n", text).unwrap();
    native.native_digest.clear();
    assert!(BehaviorIndex::new(&same, &native).is_err());
}

fn snapshot_source() -> fluxr::structured::Source {
    SourceDocument::parse("fluxr 1\npub other 0 int ret 1")
        .unwrap()
        .source
}
