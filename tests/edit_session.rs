use fluxr::runtime::edit_session::{
    EditClient, EditSession, MAX_CLIENTS, MAX_IDLE_REQUESTS, MAX_REQUEST_BYTES, MAX_RESPONSE_BYTES,
    MAX_SOURCE_BYTES, PROTOCOL,
};
use serde_json::{Value, json};

const SOURCE: &str =
    "fluxr 1\npub score 1 x int int ret add x 1\nfn helper 1 x int int ret mul x 2\n";
fn new_session() -> EditSession {
    EditSession::open("session.fluxr", SOURCE, [37; 32]).unwrap()
}
fn request(session: &mut EditSession, client: &EditClient, id: u64, command: Value) -> Value {
    let bytes = serde_json::to_vec(&json!({"protocol":PROTOCOL,"id":id.to_string(),
        "base":session.base(),"command":command}))
    .unwrap();
    let response = session.handle_line(client, &bytes);
    assert!(response.len() <= MAX_RESPONSE_BYTES);
    serde_json::from_slice(&response).unwrap()
}
fn draft(session: &mut EditSession, client: &EditClient, id: u64) -> String {
    let response = request(
        session,
        client,
        id,
        json!({"op":"draft","declaration":{"name":"score"}}),
    );
    assert_eq!(response["ok"], true, "{response}");
    assert_eq!(response["result"]["generation"], "0");
    response["result"]["draft"].as_str().unwrap().into()
}
fn pin(op: &str, draft: &str, generation: u64) -> Value {
    json!({"op":op,"draft":draft,"generation":generation.to_string()})
}
fn edit(draft: &str, generation: u64, edit: Value) -> Value {
    let mut command = pin("edit", draft, generation);
    command["edit"] = edit;
    command
}
fn code(response: &Value, expected: &str) {
    assert_eq!(response["ok"], false, "{response}");
    assert_eq!(response["error"]["code"], expected, "{response}");
}

#[test]
fn explicit_publication_changes_only_the_retained_session() {
    let mut session = new_session();
    let client = session.connect().unwrap();
    let before = serde_json::to_value(session.base()).unwrap();
    let id = draft(&mut session, &client, 1);
    code(
        &request(&mut session, &client, 2, pin("publish", &id, 0)),
        "unchecked",
    );
    let edited = request(
        &mut session,
        &client,
        3,
        edit(&id, 0, json!({"node":["add x 1","mul x 2"]})),
    );
    assert_eq!(edited["result"]["generation"], "1", "{edited}");
    code(
        &request(&mut session, &client, 4, pin("check", &id, 0)),
        "stale_generation",
    );
    let preview = request(&mut session, &client, 5, pin("preview", &id, 1));
    assert_eq!(preview["ok"], true, "{preview}");
    assert_eq!(
        preview["result"]["source"],
        SOURCE.replace("add x 1", "mul x 2")
    );
    assert_eq!(preview["result"]["analysis_only"], true);
    assert_eq!(serde_json::to_value(session.base()).unwrap(), before);
    let inspected = request(
        &mut session,
        &client,
        6,
        json!({"op":"inspect","declaration":{"name":"score"}}),
    );
    assert!(
        inspected["result"]["declaration"]
            .as_str()
            .unwrap()
            .contains("add x 1")
    );
    let published = request(&mut session, &client, 7, pin("publish", &id, 1));
    assert_eq!(published["ok"], true, "{published}");
    assert_eq!(published["base"]["epoch"], "1");
    assert_ne!(published["base"]["source_sha256"], before["source_sha256"]);
    code(
        &request(&mut session, &client, 8, pin("preview", &id, 1)),
        "ownership",
    );
    let after = request(
        &mut session,
        &client,
        9,
        json!({"op":"inspect","declaration":{"name":"score"}}),
    );
    assert!(
        after["result"]["declaration"]
            .as_str()
            .unwrap()
            .contains("mul x 2")
    );
}

#[test]
fn duplicate_ids_stale_base_and_failed_admission_do_not_publish() {
    let mut session = new_session();
    let client = session.connect().unwrap();
    let base = serde_json::to_value(session.base()).unwrap();
    let id = draft(&mut session, &client, 1);
    code(
        &request(&mut session, &client, 1, pin("drop", &id, 0)),
        "duplicate_id",
    );
    code(
        &request(&mut session, &client, 0, pin("drop", &id, 0)),
        "duplicate_id",
    );
    code(
        &request(
            &mut session,
            &client,
            2,
            edit(&id, 0, json!({"body":"ret true"})),
        ),
        "checked",
    );
    assert_eq!(serde_json::to_value(session.base()).unwrap(), base);
    assert_eq!(
        request(&mut session, &client, 3, pin("context", &id, 0))["ok"],
        true
    );
    let bytes = serde_json::to_vec(&json!({"protocol":PROTOCOL,"id":"4",
        "base":{"source_sha256":"0".repeat(64),"epoch":"0"},"command":{"op":"inspect"}}))
    .unwrap();
    code(
        &serde_json::from_slice(&session.handle_line(&client, &bytes)).unwrap(),
        "stale_base",
    );
    code(
        &request(&mut session, &client, 4, json!({"op":"inspect"})),
        "duplicate_id",
    );
    assert_eq!(
        request(
            &mut session,
            &client,
            5,
            edit(&id, 0, json!({"body":"ret x"}))
        )["ok"],
        true
    );
}

#[test]
fn opaque_clients_own_drafts_and_disconnect_reclaims_slots() {
    let mut session = new_session();
    let first = session.connect().unwrap();
    let second = session.connect().unwrap();
    let first_draft = draft(&mut session, &first, 1);
    let second_draft = draft(&mut session, &second, 1);
    assert_ne!(first_draft, second_draft);
    code(
        &request(&mut session, &second, 2, pin("drop", &first_draft, 0)),
        "ownership",
    );
    let mut foreign_session = new_session();
    let foreign = foreign_session.connect().unwrap();
    code(
        &request(&mut session, &foreign, 3, json!({"op":"inspect"})),
        "ownership",
    );
    session.disconnect(&first);
    code(
        &request(&mut session, &first, 2, pin("check", &first_draft, 0)),
        "ownership",
    );
    assert_eq!(
        request(&mut session, &second, 3, pin("context", &second_draft, 0))["ok"],
        true
    );
    let mut clients = vec![];
    for _ in 1..MAX_CLIENTS {
        clients.push(session.connect().unwrap());
    }
    assert!(session.connect().is_err());
    session.disconnect(&clients.pop().unwrap());
    assert!(session.connect().is_ok());
}

#[test]
fn filled_contexts_are_invalid_even_when_generation_is_refreshed() {
    let mut session = new_session();
    let client = session.connect().unwrap();
    let id = draft(&mut session, &client, 1);
    assert_eq!(
        request(
            &mut session,
            &client,
            2,
            edit(&id, 0, json!({"body":"ret x"}))
        )["ok"],
        true
    );
    for (offset, op) in ["context", "expand", "complete", "suggest", "edit"]
        .iter()
        .enumerate()
    {
        let mut command = pin(op, &id, 1);
        match *op {
            "context" => command["brief"] = false.into(),
            "expand" => command["selection"] = json!({"callables":[{"name":"helper"}]}),
            "complete" | "suggest" => command["request"] = json!({"before":"add x 1"}),
            _ => command["edit"] = json!({"body":"ret x"}),
        }
        code(
            &request(&mut session, &client, offset as u64 + 3, command),
            "stale_generation",
        );
    }
    assert_eq!(
        request(&mut session, &client, 8, pin("check", &id, 1))["ok"],
        true
    );
    assert_eq!(
        request(&mut session, &client, 9, pin("drop", &id, 1))["ok"],
        true
    );
}

#[test]
fn malformed_framing_unknown_duplicate_fields_and_counters_are_rejected() {
    let mut session = new_session();
    let client = session.connect().unwrap();
    for bytes in [b"{".as_slice(), b"{}\n{}", b"\xff", b"null", b""] {
        code(
            &serde_json::from_slice(&session.handle_line(&client, bytes)).unwrap(),
            "invalid_request",
        );
    }
    let valid =
        json!({"protocol":PROTOCOL,"id":"1","base":session.base(),"command":{"op":"inspect"}});
    for field in ["id", "base", "command"] {
        let mut invalid = valid.clone();
        match field {
            "id" => invalid["id"] = "01".into(),
            "base" => invalid["base"]["epoch"] = 0.into(),
            _ => invalid["command"]["unexpected"] = true.into(),
        }
        code(
            &serde_json::from_slice(
                &session.handle_line(&client, &serde_json::to_vec(&invalid).unwrap()),
            )
            .unwrap(),
            "invalid_request",
        );
    }
    let duplicate = serde_json::to_string(&valid).unwrap().replacen(
        "\"id\":\"1\"",
        "\"id\":\"1\",\"id\":\"1\"",
        1,
    );
    code(
        &serde_json::from_slice(&session.handle_line(&client, duplicate.as_bytes())).unwrap(),
        "invalid_request",
    );
    code(
        &serde_json::from_slice(&session.handle_line(&client, &vec![b' '; MAX_REQUEST_BYTES + 1]))
            .unwrap(),
        "invalid_request",
    );
    assert_eq!(
        request(&mut session, &client, 1, json!({"op":"inspect"}))["ok"],
        true
    );
}

#[test]
fn retained_drafts_are_bounded_released_and_expire_under_other_client_traffic() {
    let mut session = new_session();
    let client = session.connect().unwrap();
    let other = session.connect().unwrap();
    let id = draft(&mut session, &client, 1);
    code(
        &request(
            &mut session,
            &client,
            2,
            json!({"op":"draft","declaration":{"name":"score"}}),
        ),
        "resource_limit",
    );
    for n in 1..=MAX_IDLE_REQUESTS + 1 {
        assert_eq!(
            request(&mut session, &other, n, json!({"op":"inspect"}))["ok"],
            true
        );
    }
    code(
        &request(&mut session, &client, 3, pin("context", &id, 0)),
        "ownership",
    );
    let next = draft(&mut session, &client, 4);
    assert_ne!(next, id);
    assert_eq!(
        request(&mut session, &client, 5, pin("drop", &next, 0))["ok"],
        true
    );
    assert_ne!(draft(&mut session, &client, 6), next);
}

#[test]
fn expandable_context_and_typed_suggestions_reuse_owned_tickets() {
    let mut session = new_session();
    let client = session.connect().unwrap();
    let id = draft(&mut session, &client, 1);
    let mut expand = pin("expand", &id, 0);
    expand["selection"] = json!({"callables":[{"name":"helper"}],"surrounding":{"name":"helper"}});
    assert_eq!(request(&mut session, &client, 2, expand)["ok"], true);
    for (i, op) in ["complete", "suggest"].iter().enumerate() {
        let mut command = pin(op, &id, 0);
        command["request"] = json!({"before":"add x 1","candidates":["call helper 1 x"]});
        assert_eq!(
            request(&mut session, &client, i as u64 + 3, command)["ok"],
            true
        );
    }
    assert_eq!(
        request(
            &mut session,
            &client,
            5,
            edit(&id, 0, json!({"node":["add x 1","call helper 1 x"]}))
        )["ok"],
        true
    );
    let checked = request(&mut session, &client, 6, pin("check", &id, 1));
    assert_eq!(checked["ok"], true, "{checked}");
    let reads = checked["result"]["report"]["behavior_requires"].to_string();
    assert!(reads.contains("helper"), "{reads}");
}

#[test]
fn publication_releases_other_clients_and_rejects_their_previous_base() {
    let mut session = new_session();
    let first = session.connect().unwrap();
    let second = session.connect().unwrap();
    let one = draft(&mut session, &first, 1);
    let two = draft(&mut session, &second, 1);
    let old_base = session.base();
    assert_eq!(
        request(
            &mut session,
            &first,
            2,
            edit(
                &one,
                0,
                json!({"implementation":"do @i n 2 set n add x 4 ret n"})
            )
        )["ok"],
        true
    );
    assert_eq!(
        request(&mut session, &first, 3, pin("check", &one, 1))["ok"],
        true
    );
    assert_eq!(
        request(&mut session, &first, 4, pin("publish", &one, 1))["ok"],
        true
    );
    let stale = serde_json::to_vec(
        &json!({"protocol":PROTOCOL,"id":"2","base":old_base,"command":pin("preview", &two, 0)}),
    )
    .unwrap();
    code(
        &serde_json::from_slice(&session.handle_line(&second, &stale)).unwrap(),
        "stale_base",
    );
    code(
        &request(&mut session, &second, 3, pin("check", &two, 0)),
        "ownership",
    );
    let new = draft(&mut session, &second, 4);
    assert_ne!(two, new);
}

#[test]
fn invalid_open_and_oversize_candidate_are_rejected() {
    assert!(EditSession::open("bad", SOURCE, [0; 32]).is_err());
    assert!(EditSession::open("bad", "fluxr 1\npub main 0 int ret true", [2; 32]).is_err());
    assert!(EditSession::open(&"a".repeat(257), SOURCE, [2; 32]).is_err());
    assert!(EditSession::open("big", &" ".repeat(MAX_SOURCE_BYTES + 1), [2; 32]).is_err());
    let native = "native-fn foreign 0 usize 1 tail int 1usize";
    assert!(
        EditSession::open(
            "native",
            &format!("fluxr 1\n{native}\npub value 0 uint ret 7u"),
            [2; 32]
        )
        .is_err()
    );
    let padded = format!("{SOURCE}{}", " ".repeat(MAX_SOURCE_BYTES - SOURCE.len()));
    let mut bounded = EditSession::open("padded", &padded, [2; 32]).unwrap();
    let client = bounded.connect().unwrap();
    let base = serde_json::to_value(bounded.base()).unwrap();
    let id = draft(&mut bounded, &client, 1);
    let edited = request(
        &mut bounded,
        &client,
        2,
        edit(&id, 0, json!({"body":"ret add x 123456789"})),
    );
    if edited["ok"] == true {
        code(
            &request(&mut bounded, &client, 3, pin("check", &id, 1)),
            "resource_limit",
        );
    } else {
        code(&edited, "checked");
    }
    assert_eq!(serde_json::to_value(bounded.base()).unwrap(), base);
    let first = new_session();
    let second = new_session();
    let one: Value = serde_json::from_slice(&first.ready()).unwrap();
    let two: Value = serde_json::from_slice(&second.ready()).unwrap();
    assert_eq!(one["base"], two["base"]);
    assert_eq!(one["result"]["limits"]["drafts_per_client"], 1);
}

#[test]
fn competing_host_clients_keep_independent_owned_drafts() {
    use std::sync::{Arc, Barrier, Mutex};
    let mut session = new_session();
    let first = session.connect().unwrap();
    let second = session.connect().unwrap();
    let shared = Arc::new(Mutex::new(session));
    let barrier = Arc::new(Barrier::new(2));
    let threads: Vec<_> = [first, second]
        .into_iter()
        .enumerate()
        .map(|(i, client)| {
            let session = shared.clone();
            let barrier = barrier.clone();
            std::thread::spawn(move || {
                barrier.wait();
                let id = draft(&mut session.lock().unwrap(), &client, 1);
                let response = request(
                    &mut session.lock().unwrap(),
                    &client,
                    2,
                    edit(&id, 0, json!({"body":format!("ret add x {}", i + 10)})),
                );
                assert_eq!(response["ok"], true, "{response}");
                let checked = request(
                    &mut session.lock().unwrap(),
                    &client,
                    3,
                    pin("check", &id, 1),
                );
                assert_eq!(checked["ok"], true, "{checked}");
                id
            })
        })
        .collect();
    let ids: Vec<_> = threads
        .into_iter()
        .map(|thread| thread.join().unwrap())
        .collect();
    assert_ne!(ids[0], ids[1]);
    assert_eq!(
        serde_json::to_value(shared.lock().unwrap().base()).unwrap()["epoch"],
        "0"
    );
}
