use fluxr::runtime::edit_session::{
    EditClient, EditSession, MAX_HANDLE_REQUESTS, MAX_HANDLES, MAX_IDLE_REQUESTS, PROTOCOL,
};
use serde_json::{Value, json};

const SOURCE: &str =
    "fluxr 1\npub score 1 x int int ret add x 1\nfn helper 1 x int int ret mul x 2\n";
fn session() -> EditSession {
    EditSession::open("handles.fluxr", SOURCE, [37; 32]).unwrap()
}
fn send(s: &mut EditSession, c: &EditClient, id: u64, command: Value, full: bool) -> Value {
    let mut request = json!({"protocol":PROTOCOL,"id":id.to_string(),"command":command});
    if full {
        request["base"] = json!(s.base());
    }
    serde_json::from_slice(&s.handle_line(c, &serde_json::to_vec(&request).unwrap())).unwrap()
}
fn good(value: Value) -> Value {
    assert_eq!(value["ok"], true, "{value}");
    value
}
fn failure(value: Value, expected: &str) {
    assert_eq!(value["ok"], false, "{value}");
    assert_eq!(value["error"]["code"], expected, "{value}");
    assert!(
        value["base"].is_object(),
        "errors retain recovery pins: {value}"
    );
}
fn setup(s: &mut EditSession, c: &EditClient, id: u64) -> Value {
    good(send(
        s,
        c,
        id,
        json!({"op":"draft_handle","declaration":{"name":"score"}}),
        true,
    ))["result"]
        .clone()
}
fn full(op: &str, setup: &Value, generation: u64) -> Value {
    json!({"op":op,"draft":setup["draft"],"generation":generation.to_string()})
}
fn action(handle: &Value, action: Value) -> Value {
    json!({"op":"handle","handle":handle,"action":action})
}
fn refresh(setup: &Value, handle: &Value, generation: u64) -> Value {
    let mut command = full("refresh_handle", setup, generation);
    command["handle"] = handle.clone();
    command
}

#[test]
fn default_replies_and_full_selectors_remain_available() {
    let mut s = session();
    let c = s.connect().unwrap();
    let draft = good(send(
        &mut s,
        &c,
        1,
        json!({"op":"draft","declaration":{"name":"score"}}),
        true,
    ));
    assert!(draft["result"].get("handle").is_none());
    assert!(draft["base"].is_object());
    let pin = &draft["result"];
    let bound = good(send(&mut s, &c, 2, full("bind_handle", pin, 0), true));
    let token = &bound["result"]["handle"];
    let ordinary = good(send(&mut s, &c, 3, full("context", pin, 0), true));
    let compact = good(send(
        &mut s,
        &c,
        4,
        action(token, json!({"op":"context"})),
        false,
    ));
    assert_eq!(ordinary["result"], compact["result"]);
    assert!(compact.get("base").is_none());
    assert!(compact["result"].get("handle").is_none());
    good(send(
        &mut s,
        &c,
        5,
        action(token, json!({"op":"context","brief":false})),
        false,
    ));
    // Reading does not rotate or extend the handle.
    good(send(
        &mut s,
        &c,
        6,
        action(token, json!({"op":"context"})),
        false,
    ));
}

#[test]
fn compact_actions_use_identical_context_dependency_and_checked_proposal_paths() {
    let mut a = session();
    let mut b = session();
    let ca = a.connect().unwrap();
    let cb = b.connect().unwrap();
    let pa = setup(&mut a, &ca, 1);
    let pb = setup(&mut b, &cb, 1);
    for (id, mut command) in [
        (
            2,
            json!({"op":"expand","selection":{"callables":[{"name":"helper"}]}}),
        ),
        (
            3,
            json!({"op":"complete","request":{"before":"add x 1","candidates":["call helper 1 x"]}}),
        ),
        (
            4,
            json!({"op":"suggest","request":{"before":"add x 1","candidates":["call helper 1 x"]}}),
        ),
        (
            5,
            json!({"op":"edit","edit":{"node":["add x 1","call helper 1 x"]}}),
        ),
    ] {
        let compact = good(send(
            &mut a,
            &ca,
            id,
            action(&pa["handle"], command.clone()),
            false,
        ));
        command["draft"] = pb["draft"].clone();
        command["generation"] = "0".into();
        let ordinary = good(send(&mut b, &cb, id, command, true));
        if id < 5 {
            assert_eq!(compact["result"], ordinary["result"]);
        }
    }
    failure(
        send(
            &mut a,
            &ca,
            6,
            action(&pa["handle"], json!({"op":"check"})),
            false,
        ),
        "invalid_handle",
    );
    let bound = good(send(&mut a, &ca, 7, full("bind_handle", &pa, 1), true));
    let token = &bound["result"]["handle"];
    let compact = good(send(
        &mut a,
        &ca,
        8,
        action(token, json!({"op":"preview"})),
        false,
    ));
    let ordinary = good(send(&mut b, &cb, 6, full("preview", &pb, 1), true));
    assert_eq!(compact["result"], ordinary["result"]);
    assert!(
        compact["result"]["report"]["behavior_requires"]
            .to_string()
            .contains("helper")
    );
}

#[test]
fn explicit_continuation_rotates_only_after_success_and_publish_returns_base() {
    let mut s = session();
    let c = s.connect().unwrap();
    let pin = setup(&mut s, &c, 1);
    let old = &pin["handle"];
    let mut command = action(old, json!({"op":"edit","edit":{"body":"ret true"}}));
    command["continue"] = true.into();
    failure(send(&mut s, &c, 2, command, false), "checked");
    good(send(
        &mut s,
        &c,
        3,
        action(old, json!({"op":"context"})),
        false,
    ));
    let mut command = action(
        old,
        json!({"op":"edit","edit":{"node":["add x 1","mul x 2"]}}),
    );
    command["continue"] = true.into();
    let edited = good(send(&mut s, &c, 4, command, false));
    assert!(edited.get("base").is_none());
    assert!(edited["result"].get("draft").is_none());
    assert_eq!(edited["result"]["generation"], "1");
    let next = &edited["result"]["handle"];
    assert_ne!(next, old);
    failure(
        send(&mut s, &c, 5, action(old, json!({"op":"check"})), false),
        "invalid_handle",
    );
    failure(
        send(&mut s, &c, 6, refresh(&pin, old, 1), true),
        "invalid_handle",
    );
    good(send(&mut s, &c, 7, full("check", &pin, 1), true));
    let published = good(send(
        &mut s,
        &c,
        8,
        action(next, json!({"op":"publish"})),
        false,
    ));
    assert_eq!(published["base"]["epoch"], "1");
    failure(
        send(&mut s, &c, 9, action(next, json!({"op":"preview"})), false),
        "invalid_handle",
    );
}

#[test]
fn handles_never_replace_opaque_owner_or_session_authority() {
    let mut s = session();
    let first = s.connect().unwrap();
    let second = s.connect().unwrap();
    let one = setup(&mut s, &first, 1);
    let two = setup(&mut s, &second, 1);
    failure(
        send(
            &mut s,
            &second,
            2,
            action(&one["handle"], json!({"op":"context"})),
            false,
        ),
        "invalid_handle",
    );
    failure(
        send(&mut s, &second, 3, refresh(&one, &one["handle"], 0), true),
        "invalid_handle",
    );
    failure(
        send(&mut s, &second, 4, full("bind_handle", &one, 0), true),
        "ownership",
    );
    let mut foreign = session();
    let fc = foreign.connect().unwrap();
    let fp = setup(&mut foreign, &fc, 1);
    assert_ne!(fp["handle"], one["handle"]);
    failure(
        send(
            &mut foreign,
            &fc,
            2,
            action(&one["handle"], json!({"op":"context"})),
            false,
        ),
        "invalid_handle",
    );
    failure(
        send(
            &mut s,
            &fc,
            2,
            action(&one["handle"], json!({"op":"context"})),
            false,
        ),
        "ownership",
    );
    s.disconnect(&first);
    let replacement = s.connect().unwrap();
    failure(
        send(
            &mut s,
            &replacement,
            1,
            action(&one["handle"], json!({"op":"context"})),
            false,
        ),
        "invalid_handle",
    );
    good(send(
        &mut s,
        &second,
        5,
        action(&two["handle"], json!({"op":"context"})),
        false,
    ));
}

#[test]
fn reordered_declarations_cannot_retarget_a_foreign_reference() {
    let mut before = session();
    let owner = before.connect().unwrap();
    let old = setup(&mut before, &owner, 1);
    let mut reordered = EditSession::open(
        "handles.fluxr",
        "fluxr 1\nfn helper 1 x int int ret mul x 2\npub score 1 x int int ret add x 1\n",
        [37; 32],
    )
    .unwrap();
    let next_owner = reordered.connect().unwrap();
    let next = setup(&mut reordered, &next_owner, 1);
    assert_ne!(old["handle"], next["handle"]);
    failure(
        send(
            &mut reordered,
            &next_owner,
            2,
            action(&old["handle"], json!({"op":"edit","edit":{"body":"ret x"}})),
            false,
        ),
        "invalid_handle",
    );
    let view = good(send(
        &mut reordered,
        &next_owner,
        3,
        action(&next["handle"], json!({"op":"context"})),
        false,
    ));
    assert!(
        view["result"]["declaration"]
            .as_str()
            .unwrap()
            .contains("score")
    );
}

#[test]
fn expiry_requires_explicit_same_generation_refresh_and_never_implicit_retargeting() {
    let mut s = session();
    let c = s.connect().unwrap();
    let pin = setup(&mut s, &c, 1);
    for id in 2..=MAX_HANDLE_REQUESTS + 1 {
        good(send(
            &mut s,
            &c,
            id,
            action(&pin["handle"], json!({"op":"context"})),
            false,
        ));
    }
    failure(
        send(
            &mut s,
            &c,
            MAX_HANDLE_REQUESTS + 2,
            action(&pin["handle"], json!({"op":"context"})),
            false,
        ),
        "expired_handle",
    );
    let refreshed = good(send(
        &mut s,
        &c,
        MAX_HANDLE_REQUESTS + 3,
        refresh(&pin, &pin["handle"], 0),
        true,
    ));
    let next = &refreshed["result"]["handle"];
    assert_ne!(next, &pin["handle"]);
    failure(
        send(
            &mut s,
            &c,
            MAX_HANDLE_REQUESTS + 4,
            action(&pin["handle"], json!({"op":"context"})),
            false,
        ),
        "invalid_handle",
    );
    failure(
        send(
            &mut s,
            &c,
            MAX_HANDLE_REQUESTS + 5,
            refresh(&pin, next, 1),
            true,
        ),
        "stale_handle",
    );
    good(send(
        &mut s,
        &c,
        MAX_HANDLE_REQUESTS + 6,
        action(next, json!({"op":"context"})),
        false,
    ));
    good(send(
        &mut s,
        &c,
        MAX_HANDLE_REQUESTS + 7,
        action(next, json!({"op":"revoke"})),
        false,
    ));
    failure(
        send(
            &mut s,
            &c,
            MAX_HANDLE_REQUESTS + 8,
            refresh(&pin, next, 0),
            true,
        ),
        "invalid_handle",
    );
    // Full selectors are the explicit recovery path after revocation.
    good(send(
        &mut s,
        &c,
        MAX_HANDLE_REQUESTS + 9,
        full("bind_handle", &pin, 0),
        true,
    ));
}

#[test]
fn bounded_eviction_and_token_recycling_fail_closed() {
    let mut s = session();
    let c = s.connect().unwrap();
    let pin = setup(&mut s, &c, 1);
    let mut latest = Value::Null;
    for id in 2..=MAX_HANDLES as u64 + 2 {
        latest = good(send(&mut s, &c, id, full("bind_handle", &pin, 0), true))["result"]["handle"]
            .clone();
        assert_ne!(latest, pin["handle"]);
    }
    failure(
        send(
            &mut s,
            &c,
            MAX_HANDLES as u64 + 3,
            action(&pin["handle"], json!({"op":"context"})),
            false,
        ),
        "invalid_handle",
    );
    failure(
        send(
            &mut s,
            &c,
            MAX_HANDLES as u64 + 4,
            refresh(&pin, &pin["handle"], 0),
            true,
        ),
        "invalid_handle",
    );
    good(send(
        &mut s,
        &c,
        MAX_HANDLES as u64 + 5,
        action(&latest, json!({"op":"context"})),
        false,
    ));
}

#[test]
fn continuation_at_capacity_preserves_unrelated_oldest_mapping() {
    let mut s = session();
    let first = s.connect().unwrap();
    let second = s.connect().unwrap();
    let one = setup(&mut s, &first, 1);
    let two = setup(&mut s, &second, 1);
    for id in 2..MAX_HANDLES as u64 {
        good(send(
            &mut s,
            &second,
            id,
            full("bind_handle", &two, 0),
            true,
        ));
    }
    let renewed = good(send(
        &mut s,
        &first,
        2,
        refresh(&one, &one["handle"], 0),
        true,
    ));
    let mut edit = action(
        &renewed["result"]["handle"],
        json!({"op":"edit","edit":{"body":"ret x"}}),
    );
    edit["continue"] = true.into();
    good(send(&mut s, &first, 3, edit, false));
    // The sibling mapping may now be expired, but must still be refreshable.
    good(send(
        &mut s,
        &second,
        MAX_HANDLES as u64,
        refresh(&two, &two["handle"], 0),
        true,
    ));
}

#[test]
fn identical_source_rollback_and_new_drafts_never_revive_old_handles() {
    let mut s = session();
    let c = s.connect().unwrap();
    let original_base = s.base();
    let first = setup(&mut s, &c, 1);
    good(send(
        &mut s,
        &c,
        2,
        action(&first["handle"], json!({"op":"drop"})),
        false,
    ));
    let second = setup(&mut s, &c, 3);
    assert_ne!(first["handle"], second["handle"]);
    failure(
        send(
            &mut s,
            &c,
            4,
            action(&first["handle"], json!({"op":"context"})),
            false,
        ),
        "invalid_handle",
    );
    let mut command = action(
        &second["handle"],
        json!({"op":"edit","edit":{"body":"ret mul x 2"}}),
    );
    command["continue"] = true.into();
    let edited = good(send(&mut s, &c, 5, command, false));
    let next = &edited["result"]["handle"];
    good(send(
        &mut s,
        &c,
        6,
        action(next, json!({"op":"check"})),
        false,
    ));
    good(send(
        &mut s,
        &c,
        7,
        action(next, json!({"op":"publish"})),
        false,
    ));
    let rollback = setup(&mut s, &c, 8);
    let mut command = action(
        &rollback["handle"],
        json!({"op":"edit","edit":{"body":"ret add x 1"}}),
    );
    command["continue"] = true.into();
    let edited = good(send(&mut s, &c, 9, command, false));
    let next = &edited["result"]["handle"];
    good(send(
        &mut s,
        &c,
        10,
        action(next, json!({"op":"check"})),
        false,
    ));
    good(send(
        &mut s,
        &c,
        11,
        action(next, json!({"op":"publish"})),
        false,
    ));
    assert_eq!(s.base().source_sha256, original_base.source_sha256);
    assert_ne!(s.base().epoch, original_base.epoch);
    failure(
        send(
            &mut s,
            &c,
            12,
            action(&second["handle"], json!({"op":"context"})),
            false,
        ),
        "invalid_handle",
    );
}

#[test]
fn idle_draft_expiry_retires_handles_even_when_source_is_unchanged() {
    let mut s = session();
    let c = s.connect().unwrap();
    let other = s.connect().unwrap();
    let pin = setup(&mut s, &c, 1);
    for id in 1..=MAX_IDLE_REQUESTS + 1 {
        good(send(&mut s, &other, id, json!({"op":"inspect"}), true));
    }
    failure(
        send(
            &mut s,
            &c,
            2,
            action(&pin["handle"], json!({"op":"context"})),
            false,
        ),
        "invalid_handle",
    );
    failure(
        send(&mut s, &c, 3, refresh(&pin, &pin["handle"], 0), true),
        "invalid_handle",
    );
}

#[test]
fn compact_requests_reject_conflicting_pins_and_preserve_full_framing_behavior() {
    let mut s = session();
    let c = s.connect().unwrap();
    failure(
        send(&mut s, &c, 1, json!({"op":"inspect"}), false),
        "invalid_request",
    );
    let pin = setup(&mut s, &c, 1); // missing base did not consume the ID
    let mut invalid = json!({"protocol":PROTOCOL,"id":"2", "base":s.base(),
        "command":action(&pin["handle"], json!({"op":"context"}))});
    invalid["base"]["epoch"] = "1".into();
    failure(
        serde_json::from_slice(&s.handle_line(&c, &serde_json::to_vec(&invalid).unwrap())).unwrap(),
        "stale_base",
    );
    let mut command = action(&pin["handle"], json!({"op":"context"}));
    command["continue"] = true.into();
    failure(send(&mut s, &c, 3, command, false), "invalid_request");
    // Unknown full-selector fields cannot be smuggled into compact actions.
    for op in ["check", "preview", "publish", "drop", "revoke"] {
        failure(
            send(
                &mut s,
                &c,
                4,
                action(&pin["handle"], json!({"op":op,"generation":"999"})),
                false,
            ),
            "invalid_request",
        );
    }
    // In particular, malformed revoke/drop/publish cannot consume the handle.
    good(send(
        &mut s,
        &c,
        4,
        action(&pin["handle"], json!({"op":"context"})),
        false,
    ));
    failure(
        send(
            &mut s,
            &c,
            3,
            action(&pin["handle"], json!({"op":"revoke"})),
            false,
        ),
        "duplicate_id",
    );
    good(send(
        &mut s,
        &c,
        5,
        action(&pin["handle"], json!({"op":"context"})),
        false,
    ));
}
