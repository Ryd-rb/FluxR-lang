use fluxr::collaboration::{Change, CheckedChange, Edit, Mode, Rejection, Snapshot, Target};
use fluxr::structured::{Binding, Invocation, Limits, SourceDocument, Type, Value};

fn base() -> Snapshot {
    let doc = SourceDocument::parse("fluxr 1\npub sign @ii x ret x\npub other @i ret 0").unwrap();
    let targets = ["sign", "other"].map(|name| Target {
        id: name.into(),
        function: name.into(),
        receiver: None,
        mode: Mode::Exclusive,
    });
    Snapshot::new(doc.source, targets.into()).unwrap()
}

fn implementation(
    base: &Snapshot,
    author: &str,
    locals: Vec<Binding>,
    tail: &str,
) -> CheckedChange {
    let doc = SourceDocument::parse(&format!("fluxr 1\npub sign @ii x {tail}")).unwrap();
    CheckedChange {
        change: Change {
            author: author.into(),
            requires: Default::default(),
            edits: vec![Edit::ReplaceImplementation {
                target: "sign".into(),
                expected: base.edit_revision("sign").unwrap(),
                locals,
                body: doc.source.functions[0].body.clone(),
            }],
        },
        behavior_requires: base.behavior_read_set(["sign"]).unwrap(),
    }
}

fn binding(name: &str, ty: Type) -> Binding {
    Binding {
        name: name.into(),
        ty,
    }
}

#[test]
fn layout_participates_in_checked_code_reuse_and_declaration_conflicts() {
    let base = base();
    let tail = "do 1 n int 2 set n add x 1 ret n";
    let valid = implementation(&base, "ok", vec![binding("n", Type::I64)], tail);
    let invalid = implementation(&base, "bad", vec![binding("n", Type::Bool)], tail);
    let wire = serde_json::to_vec(&valid).unwrap();
    let decoded: CheckedChange = serde_json::from_slice(&wire).unwrap();
    assert_eq!(decoded.id().unwrap(), valid.id().unwrap());
    for proposals in [[decoded, invalid.clone()], [invalid, valid.clone()]] {
        let candidate = base.prepare_checked(&proposals).unwrap();
        assert_eq!(candidate.accepted, [valid.id().unwrap()]);
        assert!(matches!(
            candidate.rejected.values().next(),
            Some(Rejection::Invalid(_))
        ));
        let next = candidate.snapshot();
        let manual = SourceDocument::parse(&format!(
            "fluxr 1\npub sign @ii x {tail}\npub other @i ret 0"
        ))
        .unwrap()
        .compile()
        .unwrap();
        assert_eq!(next.module().encode(), manual.encode());
        assert_eq!(
            next.module()
                .run(Invocation {
                    export: "sign",
                    inputs: &[],
                    arguments: &[Value::I64(5)],
                    limits: Limits::default(),
                })
                .unwrap(),
            Value::I64(6)
        );
        assert_ne!(base.revision("sign"), next.revision("sign"));
        assert_eq!(base.revision("other"), next.revision("other"));
        assert!(
            next.prepare_checked(std::slice::from_ref(&valid))
                .unwrap()
                .accepted
                .is_empty()
        );
    }
    // Both alternatives compile and return the same value. The local slot types
    // still differ, so neither can be selected as the declaration's new layout.
    let a = implementation(&base, "one", vec![binding("n", Type::I64)], "ret x");
    let b = implementation(&base, "two", vec![binding("n", Type::Bool)], "ret x");
    let result = base.prepare_checked(&[a, b]).unwrap();
    assert_eq!(result.snapshot().id(), base.id());
    assert_eq!(result.rejected.len(), 2);
    assert!(
        result
            .rejected
            .values()
            .all(|r| matches!(r, Rejection::Conflict(_)))
    );
}

#[test]
fn an_invalid_local_rejects_all_edits_in_its_proposal() {
    let base = base();
    for locals in [
        vec![binding("x", Type::I64)],
        vec![binding("n", Type::Record("Absent".into()))],
        vec![binding("n", Type::Bool), binding("n", Type::Bool)],
        (0..256)
            .map(|i| binding(&format!("n{i}"), Type::I64))
            .collect(),
    ] {
        let mut bad = implementation(&base, "bad", locals, "ret 2");
        bad.change.edits.push(Edit::ReplaceBody {
            target: "other".into(),
            expected: base.revision("other").unwrap(),
            body: SourceDocument::parse("fluxr 1\npub other @i ret 4")
                .unwrap()
                .source
                .functions[0]
                .body
                .clone(),
        });
        let result = base.prepare_checked(&[bad]).unwrap();
        assert!(matches!(
            result.rejected.values().next(),
            Some(Rejection::Invalid(_))
        ));
        assert_eq!(result.snapshot().id(), base.id());
    }
}
