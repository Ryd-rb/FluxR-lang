use fluxr::runtime::edit_session::{EditClient, EditSession, PROTOCOL};
use serde_json::{Value, json};
use std::collections::BTreeSet;

const SOURCE: &str = include_str!("fixtures/behavior_invoice.fluxr");

struct Client {
    session: EditSession,
    owner: EditClient,
    id: u64,
}

impl Client {
    fn new() -> Self {
        let mut session = EditSession::open("invoice", SOURCE, [1; 32]).unwrap();
        let owner = session.connect().unwrap();
        Self {
            session,
            owner,
            id: 0,
        }
    }

    fn send(&mut self, command: Value) -> Value {
        self.id += 1;
        let req = json!({"protocol":PROTOCOL,"id":self.id.to_string(),"base":self.session.base(),"command":command});
        let bytes = self
            .session
            .handle_line(&self.owner, &serde_json::to_vec(&req).unwrap());
        serde_json::from_slice(&bytes).unwrap()
    }

    fn ok(&mut self, command: Value) -> Value {
        let reply = self.send(command);
        assert_eq!(reply["ok"], true, "{reply}");
        reply["result"].clone()
    }
}

fn proven(page: &Value) -> BTreeSet<String> {
    page["rows"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["matched"] == "proven")
        .map(|r| {
            let key = &r["declaration"];
            let name = key["name"].as_str().unwrap();
            key["receiver"]
                .as_str()
                .map_or_else(|| name.to_owned(), |record| format!("{record}.{name}"))
        })
        .collect()
}

#[test]
fn session_search_distinguishes_overloads_transitive_mutations_and_unknown_services() {
    let mut client = Client::new();
    for (selector, expected) in [
        (
            json!({"kind":"callers","declaration":{"name":"quote","receiver":"Net"}}),
            "adjust band booked bracket invoice",
        ),
        (
            json!({"kind":"callers","declaration":{"name":"quote","receiver":"Gross"}}),
            "saved",
        ),
        (
            json!({"kind":"local_write","declaration":{"name":"adjust"},"local":"total"}),
            "adjust band booked bracket invoice",
        ),
        (
            json!({"kind":"input_read","name":"tax"}),
            "Net.quote adjust band booked bracket invoice unused",
        ),
        (json!({"kind":"service","name":"audit"}), "booked notify"),
        (json!({"kind":"unknown_effects"}), "booked notify"),
    ] {
        let page = client.ok(json!({"op":"behavior","query":selector}));
        let short = client.ok(json!({"op":"behavior","query":selector,"brief":true}));
        assert_eq!(short["analysis_only"], true);
        assert_eq!(short["next"], page["next"]);
        assert_eq!(
            short["rows"].as_array().unwrap().len(),
            page["rows"].as_array().unwrap().len()
        );
        assert!(short.to_string().len() < page.to_string().len());
        assert_eq!(page["analysis_only"], true);
        assert_eq!(page["static_observations"], true);
        assert_eq!(page["allocation_evidence"], "not_collected");
        assert!(page["next"].is_null());
        assert_eq!(
            proven(&page),
            expected.split_whitespace().map(str::to_owned).collect(),
            "{selector}"
        );
        for (i, row) in page["rows"].as_array().unwrap().iter().enumerate() {
            let summary = &short["rows"][i];
            for field in ["matched", "unknown_effects", "declaration"] {
                assert_eq!(summary[field], row[field]);
            }
            let span = &row["location"]["span"];
            assert_eq!(summary["span"], *span);
            let body = &SOURCE
                [span["start"].as_u64().unwrap() as usize..span["end"].as_u64().unwrap() as usize];
            assert!(body.contains(row["declaration"]["name"].as_str().unwrap()));
            if row["declaration"]["name"] == "notify" || row["declaration"]["name"] == "booked" {
                assert!(
                    row["unknown_effects"]
                        .as_array()
                        .unwrap()
                        .contains(&json!("host_service"))
                );
            }
        }
    }
    let selector = json!({"kind":"service","name":"other"});
    let forged = client.send(json!({"op":"behavior","query":selector,"service_names":["other"]}));
    assert_eq!(forged["error"]["code"], "invalid_request");
    let denied = client.send(json!({"op":"behavior","query":selector}));
    assert_eq!(denied["error"]["code"], "invalid_query");
}

#[test]
fn publication_expires_pages_and_rebuilds_read_facts() {
    let mut client = Client::new();
    let query = json!({"kind":"input_read","name":"tax"});
    let mut cmd = json!({"op":"behavior","query":query,"limits":{"max_items":2,"max_bytes":4096}});
    let first = client.ok(cmd.clone());
    assert_eq!(first["epoch"], "0");
    assert_eq!(first, client.ok(cmd.clone()));
    assert!(first["next"].is_object());
    cmd["brief"] = json!(true);
    let short = client.ok(cmd.clone());
    assert_eq!(short["next"], first["next"]);
    cmd["cursor"] = first["next"].clone();
    assert_ne!(short, client.ok(cmd.clone()));
    let draft = client.ok(json!({"op":"draft","declaration":{"name":"quote","receiver":"Net"}}));
    let id = &draft["draft"];
    let filled = client.ok(
        json!({"op":"edit","draft":id,"generation":draft["generation"],
        "edit":{"node":["add field self amount input tax","field self amount"]}}),
    );
    let gen_id = &filled["generation"];
    client.ok(json!({"op":"preview","draft":id,"generation":gen_id}));
    client.ok(cmd.clone());
    client.ok(json!({"op":"publish","draft":id,"generation":gen_id}));
    let rejected = client.send(cmd);
    assert_eq!(rejected["error"]["code"], "invalid_query");
    let fresh = client.ok(json!({"op":"behavior","query":query}));
    assert_eq!(fresh["epoch"], "1");
    assert_eq!(proven(&fresh), BTreeSet::from(["unused".into()]));
    assert_ne!(first["snapshot"], fresh["snapshot"]);
}
