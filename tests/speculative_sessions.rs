use fluxr::{
    collaboration::DeclarationKey,
    runtime::{
        RuntimeError,
        edit_session::{
            Base, Counter, EditSession, MAX_SOURCE_BYTES, MAX_SPECULATIVE_SESSIONS,
            MAX_SPECULATIVE_TICKS, PROTOCOL, SpeculativeSession, StructureEdit,
        },
    },
};
use serde_json::{Value, json};

const SOURCE: &str =
    "fluxr 1\npub score 1 x int int ret add x 1\nfn helper 1 x int int ret mul x 2\n";
fn session() -> EditSession {
    EditSession::open("speculative.fluxr", SOURCE, [37; 32]).unwrap()
}
fn declaration() -> DeclarationKey {
    DeclarationKey {
        receiver: None,
        name: "score".into(),
    }
}
fn candidate(branch: &mut SpeculativeSession, n: i64) {
    let generation = branch.begin(&declaration()).unwrap();
    let generation = branch
        .edit(generation, &StructureEdit::Body(format!("ret add x {n}")))
        .unwrap();
    branch.check(generation).unwrap();
}
fn code<T>(result: Result<T, RuntimeError>, expected: &str) {
    match result {
        Err(e) => assert_eq!(e.code, expected, "{e}"),
        Ok(_) => panic!("expected {expected}"),
    }
}
fn wire_publish(
    parent: &mut EditSession,
    client: &fluxr::runtime::edit_session::EditClient,
    body: &str,
) {
    fn request(
        parent: &mut EditSession,
        client: &fluxr::runtime::edit_session::EditClient,
        id: u64,
        command: Value,
    ) -> Value {
        let bytes = serde_json::to_vec(&json!({"protocol":PROTOCOL,"id":id.to_string(),"base":parent.base(),"command":command})).unwrap();
        let value: Value = serde_json::from_slice(&parent.handle_line(client, &bytes)).unwrap();
        assert_eq!(value["ok"], true, "{value}");
        value
    }
    let draft = request(
        parent,
        client,
        1,
        json!({"op":"draft","declaration":{"name":"score"}}),
    )["result"]["draft"]
        .clone();
    request(
        parent,
        client,
        2,
        json!({"op":"edit","draft":draft,"generation":"0","edit":{"body":body}}),
    );
    request(
        parent,
        client,
        3,
        json!({"op":"check","draft":draft,"generation":"1"}),
    );
    request(
        parent,
        client,
        4,
        json!({"op":"publish","draft":draft,"generation":"1"}),
    );
}

#[test]
fn conflicting_siblings_prepare_concurrently_and_keep_readers_stable() {
    use std::sync::{Arc, Barrier};
    let mut parent = session();
    let owner = parent.connect().unwrap();
    let before = parent.pin_source();
    let branches: Vec<_> = (0..2)
        .map(|_| parent.fork(&owner, 0, 100).unwrap())
        .collect();
    let barrier = Arc::new(Barrier::new(2));
    let workers: Vec<_> = branches
        .into_iter()
        .enumerate()
        .map(|(i, mut branch)| {
            let barrier = barrier.clone();
            std::thread::spawn(move || {
                let reader = branch.pin_source().unwrap();
                barrier.wait();
                candidate(&mut branch, 10 + i as i64);
                assert_eq!(reader.source(), SOURCE);
                (branch, reader)
            })
        })
        .collect();
    let mut branches: Vec<_> = workers.into_iter().map(|w| w.join().unwrap()).collect();
    assert_eq!(parent.pin_source().source(), SOURCE);
    assert!(branches[0].0.preview().unwrap().contains("add x 10"));
    assert!(branches[1].0.preview().unwrap().contains("add x 11"));
    let base = parent.base();
    let published = parent
        .promote(&owner, &mut branches[0].0, &base, 1)
        .unwrap();
    assert_eq!(published.epoch, Counter(1));
    assert!(parent.pin_source().source().contains("add x 10"));
    code(
        parent.promote(&owner, &mut branches[1].0, &base, 2),
        "stale_base",
    );
    // Refreshing only the claimed base cannot silently rebase a stale branch.
    code(
        parent.promote(&owner, &mut branches[1].0, &published, 2),
        "stale_base",
    );
    assert!(branches[1].0.preview().unwrap().contains("add x 11"));
    assert_eq!(before.source(), SOURCE);
    for (_, reader) in &branches {
        assert_eq!(reader.source(), SOURCE);
    }
    assert_eq!(parent.speculative_reservations(2).unwrap(), 1);
    drop(branches);
    assert_eq!(parent.speculative_reservations(2).unwrap(), 0);
    assert_eq!(before.base(), &base);
}

#[test]
fn failed_admission_unchecked_and_stale_generation_cannot_publish() {
    let mut parent = session();
    let owner = parent.connect().unwrap();
    let base = parent.base();
    let mut branch = parent.fork(&owner, 0, 10).unwrap();
    code(branch.preview(), "unchecked");
    code(parent.promote(&owner, &mut branch, &base, 0), "unchecked");
    let generation = branch.begin(&declaration()).unwrap();
    code(branch.begin(&declaration()), "resource_limit");
    code(branch.check(generation), "checked");
    code(
        branch.edit(generation, &StructureEdit::Body("ret true".into())),
        "checked",
    );
    code(
        branch.edit(
            generation,
            &StructureEdit::Body("x".repeat(MAX_SOURCE_BYTES + 1)),
        ),
        "resource_limit",
    );
    code(branch.preview(), "unchecked");
    assert_eq!(parent.base(), base);
    let next = branch
        .edit(generation, &StructureEdit::Body("ret x".into()))
        .unwrap();
    code(branch.check(generation), "stale_generation");
    branch.check(next).unwrap();
    let preview = branch.preview().unwrap();
    branch.check(next).unwrap();
    assert_eq!(branch.preview().unwrap(), preview);
    code(
        branch.edit(next, &StructureEdit::Body("ret x".into())),
        "stale_generation",
    );
    assert_eq!(parent.base(), base);
    parent.promote(&owner, &mut branch, &base, 1).unwrap();
    code(branch.preview(), "cancelled");
    assert_eq!(parent.speculative_reservations(1).unwrap(), 0);
}

#[test]
fn cancellation_expiry_and_abandonment_return_every_reservation() {
    let mut parent = session();
    let owner = parent.connect().unwrap();
    let mut branches: Vec<_> = (0..MAX_SPECULATIVE_SESSIONS)
        .map(|_| parent.fork(&owner, 0, 2).unwrap())
        .collect();
    for branch in &mut branches {
        candidate(branch, 9);
    }
    code(parent.fork(&owner, 0, 2), "resource_limit");
    branches[0].cancel();
    assert_eq!(
        parent.speculative_reservations(0).unwrap(),
        MAX_SPECULATIVE_SESSIONS - 1
    );
    let extra = parent.fork(&owner, 0, 2).unwrap();
    drop(extra);
    assert_eq!(
        parent.speculative_reservations(1).unwrap(),
        MAX_SPECULATIVE_SESSIONS - 1
    );
    // Exact deadline expires. Retained work is still charged until disposal.
    assert_eq!(
        parent.speculative_reservations(2).unwrap(),
        MAX_SPECULATIVE_SESSIONS - 1
    );
    assert!(branches[1].cancellation().is_cancelled());
    for branch in &mut branches {
        code(branch.preview(), "cancelled");
    }
    assert_eq!(parent.speculative_reservations(2).unwrap(), 0);
    let mut terminal = parent.fork(&owner, 2, 1).unwrap();
    let token = terminal.cancellation();
    std::thread::spawn(move || token.cancel()).join().unwrap();
    code(terminal.begin(&declaration()), "cancelled");
    assert_eq!(parent.speculative_reservations(2).unwrap(), 0);
    assert_eq!(parent.pin_source().source(), SOURCE);
}

#[test]
fn expiry_never_reuses_a_slot_owned_by_a_detached_worker() {
    use std::sync::mpsc::channel;
    let mut parent = session();
    let owner = parent.connect().unwrap();
    let mut branches: Vec<_> = (0..MAX_SPECULATIVE_SESSIONS)
        .map(|_| parent.fork(&owner, 0, 1).unwrap())
        .collect();
    let mut branch = branches.pop().unwrap();
    let (release, wait) = channel();
    let worker = std::thread::spawn(move || {
        wait.recv().unwrap();
        code(branch.begin(&declaration()), "cancelled");
    });
    assert_eq!(
        parent.speculative_reservations(1).unwrap(),
        MAX_SPECULATIVE_SESSIONS
    );
    code(parent.fork(&owner, 1, 1), "resource_limit");
    release.send(()).unwrap();
    worker.join().unwrap();
    assert_eq!(
        parent.speculative_reservations(1).unwrap(),
        MAX_SPECULATIVE_SESSIONS - 1
    );
    assert!(parent.fork(&owner, 1, 1).is_ok());
    drop(branches);
    assert_eq!(parent.speculative_reservations(1).unwrap(), 0);
}

#[test]
fn foreign_owners_cannot_consume_or_cancel_a_checked_branch() {
    let mut parent = session();
    let owner = parent.connect().unwrap();
    let sibling_owner = parent.connect().unwrap();
    let mut foreign_parent = session();
    let foreign = foreign_parent.connect().unwrap();
    let mut branch = parent.fork(&owner, 0, 2).unwrap();
    candidate(&mut branch, 6);
    let base = parent.base();
    code(
        parent.promote(&sibling_owner, &mut branch, &base, 100),
        "ownership",
    );
    code(
        parent.promote(&foreign, &mut branch, &base, 100),
        "ownership",
    );
    code(
        foreign_parent.promote(&foreign, &mut branch, &base, 100),
        "ownership",
    );
    code(foreign_parent.fork(&owner, 0, 1), "ownership");
    assert!(!branch.cancellation().is_cancelled());
    assert!(branch.preview().unwrap().contains("add x 6"));
    parent.promote(&owner, &mut branch, &base, 1).unwrap();
}

#[test]
fn disconnect_and_parent_drop_cancel_but_keep_pinned_readers_valid() {
    let mut parent = session();
    let owner = parent.connect().unwrap();
    let other = parent.connect().unwrap();
    let mut branch = parent.fork(&owner, 0, 10).unwrap();
    let mut sibling = parent.fork(&other, 0, 10).unwrap();
    let reader = branch.pin_source().unwrap();
    candidate(&mut branch, 3);
    parent.disconnect(&owner);
    assert!(branch.cancellation().is_cancelled());
    assert!(!sibling.cancellation().is_cancelled());
    code(branch.preview(), "cancelled");
    assert_eq!(parent.speculative_reservations(0).unwrap(), 1);
    drop(parent);
    code(sibling.begin(&declaration()), "cancelled");
    assert_eq!(reader.source(), SOURCE);
}

#[test]
fn host_ticks_are_bounded_monotonic_and_independent_of_wire_requests() {
    let mut parent = session();
    let owner = parent.connect().unwrap();
    code(parent.fork(&owner, 0, 0), "resource_limit");
    code(
        parent.fork(&owner, 0, MAX_SPECULATIVE_TICKS + 1),
        "resource_limit",
    );
    code(parent.fork(&owner, u64::MAX, 1), "resource_limit");
    let mut branch = parent.fork(&owner, 5, 1).unwrap();
    code(parent.speculative_reservations(4), "invalid_request");
    code(parent.fork(&owner, 4, 1), "invalid_request");
    candidate(&mut branch, 8);
    let base = parent.base();
    for id in 1..=MAX_SPECULATIVE_TICKS + 1 {
        let bytes = serde_json::to_vec(&json!({"protocol":PROTOCOL,"id":id.to_string(),
            "base":base,"command":{"op":"inspect"}}))
        .unwrap();
        let value: Value = serde_json::from_slice(&parent.handle_line(&owner, &bytes)).unwrap();
        assert_eq!(value["ok"], true, "{value}");
    }
    assert!(!branch.cancellation().is_cancelled());
    code(parent.promote(&owner, &mut branch, &base, 6), "cancelled");
    assert_eq!(parent.base(), base);
    assert_eq!(parent.speculative_reservations(6).unwrap(), 0);
}

#[test]
fn wire_publication_invalidates_even_same_source_aba() {
    let mut parent = session();
    let owner = parent.connect().unwrap();
    let wire = parent.connect().unwrap();
    let mut branch = parent.fork(&owner, 0, 10).unwrap();
    candidate(&mut branch, 7);
    let initial: Base = parent.base();
    // Byte-identical source still creates a new activation epoch.
    wire_publish(&mut parent, &wire, "ret add x 1");
    assert_eq!(parent.base().source_sha256, initial.source_sha256);
    assert_eq!(parent.base().epoch, Counter(1));
    code(
        parent.promote(&owner, &mut branch, &initial, 1),
        "stale_base",
    );
    let refreshed = parent.base();
    code(
        parent.promote(&owner, &mut branch, &refreshed, 1),
        "stale_base",
    );
    assert_eq!(parent.pin_source().source(), SOURCE);
    branch.cancel();
    assert_eq!(parent.speculative_reservations(1).unwrap(), 0);
}

#[test]
fn returning_to_an_earlier_source_never_revives_a_branch() {
    let mut parent = session();
    let owner = parent.connect().unwrap();
    let away = parent.connect().unwrap();
    let back = parent.connect().unwrap();
    let mut branch = parent.fork(&owner, 0, 10).unwrap();
    candidate(&mut branch, 7);
    let initial = parent.base();
    wire_publish(&mut parent, &away, "ret add x 99");
    assert_ne!(parent.base().source_sha256, initial.source_sha256);
    wire_publish(&mut parent, &back, "ret add x 1");
    assert_eq!(parent.base().source_sha256, initial.source_sha256);
    assert_eq!(parent.base().epoch, Counter(2));
    code(
        parent.promote(&owner, &mut branch, &initial, 1),
        "stale_base",
    );
    let refreshed = parent.base();
    code(
        parent.promote(&owner, &mut branch, &refreshed, 1),
        "stale_base",
    );
    assert_eq!(parent.pin_source().source(), SOURCE);
}

#[test]
fn cancellation_before_promotion_preserves_source_and_reclaims_candidate() {
    let mut parent = session();
    let owner = parent.connect().unwrap();
    let mut branch = parent.fork(&owner, 0, 10).unwrap();
    candidate(&mut branch, 42);
    let base = parent.base();
    branch.cancellation().cancel();
    code(parent.promote(&owner, &mut branch, &base, 0), "cancelled");
    assert_eq!(parent.base(), base);
    assert_eq!(parent.pin_source().source(), SOURCE);
    assert_eq!(parent.speculative_reservations(0).unwrap(), 0);
}

#[test]
fn repeated_churn_releases_checked_and_abandoned_branches() {
    let mut parent = session();
    let owner = parent.connect().unwrap();
    let pin = parent.pin_source();
    for n in 0..64 {
        let mut branch = parent.fork(&owner, n, 2).unwrap();
        if n % 2 == 0 {
            candidate(&mut branch, n as i64);
        }
        if n % 3 == 0 {
            branch.cancel();
        }
        drop(branch);
        assert_eq!(parent.speculative_reservations(n).unwrap(), 0);
    }
    assert_eq!(pin.source(), SOURCE);
    assert_eq!(parent.base().epoch, Counter(0));
}
