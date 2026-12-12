use fluxr::runtime::edit_session::{MAX_REQUEST_BYTES, MAX_RESPONSE_BYTES, PROTOCOL};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    io::{BufRead, BufReader, Write},
    process::{Child, ChildStdout, Command, Stdio},
};

const CLI: &str = env!("CARGO_BIN_EXE_fluxr-cli");
const FILE: &str = "tests/fixtures/edit_context_chain.fluxr";
const ORIGINAL: &str = include_str!("fixtures/edit_context_chain.fluxr");

fn digest(bytes: impl AsRef<[u8]>) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

struct Transport {
    child: Child,
    output: BufReader<ChildStdout>,
    base: Value,
}

impl Transport {
    fn start() -> Self {
        // A prebuilt client must work with neither Cargo nor rustc available.
        let mut child = Command::new(CLI)
            .args(["edit-session", FILE])
            .env("PATH", "")
            .env("CARGO", "missing-cargo-for-checked-session")
            .env("RUSTC", "missing-rustc-for-checked-session")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let output = BufReader::new(child.stdout.take().unwrap());
        let mut session = Self {
            child,
            output,
            base: json!({"source_sha256":digest(ORIGINAL),"epoch":"0"}),
        };
        let ready = session.read();
        assert_eq!(ready["ok"], true);
        assert_eq!(ready["base"], session.base);
        assert_eq!(ready["result"]["status"], "ready");
        assert_eq!(
            ready["result"]["compiler_sha256"],
            digest(std::fs::read(CLI).unwrap())
        );
        session
    }

    fn read(&mut self) -> Value {
        let mut bytes = Vec::new();
        self.output.read_until(b'\n', &mut bytes).unwrap();
        assert!(bytes.ends_with(b"\n") && bytes.len() <= MAX_RESPONSE_BYTES + 1);
        let value: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(value["protocol"], PROTOCOL);
        value
    }

    fn send(&mut self, data: &[u8]) {
        let writer = self.child.stdin.as_mut().unwrap();
        writer.write_all(data).unwrap();
        writer.flush().unwrap();
    }

    fn request(&mut self, id: u64, command: Value) -> Value {
        let msg =
            json!({"protocol":PROTOCOL,"id":id.to_string(),"base":self.base,"command":command});
        self.send(format!("{msg}\n").as_bytes());
        let reply = self.read();
        assert_eq!(reply["id"], id.to_string(), "{reply}");
        reply
    }

    fn ok(&mut self, id: u64, command: Value) -> Value {
        let reply = self.request(id, command);
        assert_eq!(reply["ok"], true, "{reply}");
        assert_eq!(reply["base"], self.base);
        reply["result"].clone()
    }

    fn rejected(&mut self, id: u64, command: Value, code: &str) {
        let reply = self.request(id, command);
        assert_eq!(reply["ok"], false, "{reply}");
        assert_eq!(reply["error"]["code"], code, "{reply}");
        assert!(reply["result"].is_null());
    }

    fn close(mut self, success: bool) {
        drop(self.child.stdin.take());
        assert_eq!(self.child.wait().unwrap().success(), success);
        let mut extra = Vec::new();
        assert_eq!(self.output.read_until(b'\n', &mut extra).unwrap(), 0);
    }
}

impl Drop for Transport {
    fn drop(&mut self) {
        drop(self.child.stdin.take());
        let _ = self.child.wait();
    }
}

#[test]
fn two_prebuilt_clients_recover_from_errors_and_only_publish_in_memory() {
    let mut a = Transport::start();
    let mut b = Transport::start();
    let inspect = json!({"op":"inspect","declaration":{"name":"score"},"brief":true});
    let old = a.ok(1, inspect.clone());
    assert_eq!(old, b.ok(1, inspect.clone()));
    a.send(b"{broken\n");
    let malformed = a.read();
    assert_eq!(malformed["error"]["code"], "invalid_request");
    assert!(malformed["id"].is_null());
    let begin = json!({"op":"draft","declaration":{"name":"score"}});
    let draft = a.ok(2, begin.clone());
    let foreign = b.ok(2, begin);
    assert_ne!(draft["draft"], foreign["draft"]);
    assert_eq!(draft["context"], old);
    let pin = |op: &str, generation: &str| json!({"op":op,"draft":draft["draft"],"generation":generation});
    b.rejected(3, pin("drop", "0"), "ownership");
    a.rejected(2, pin("drop", "0"), "duplicate_id");
    let mut expand = pin("expand", "0");
    expand["selection"] = json!({"callables":[{"name":"step"}]});
    assert!(
        a.ok(3, expand)["signatures"]
            .as_str()
            .unwrap()
            .contains("step")
    );
    let mut ask = pin("suggest", "0");
    ask["request"] = json!({"before":"add n 1","prefix":"n"});
    assert_eq!(a.ok(4, ask)["examples"], json!(["n"]));
    let mut edit = pin("edit", "0");
    edit["edit"] = json!({"insert":[0,1,"next unknown"]});
    a.rejected(5, edit.clone(), "checked");
    edit["edit"] = json!({"insert":[0,1,"next n"]});
    let filled = a.ok(6, edit);
    assert_eq!(filled["generation"], "1");
    a.rejected(7, pin("check", "0"), "stale_generation");
    a.rejected(8, pin("publish", "1"), "unchecked");
    assert_eq!(a.ok(9, pin("check", "1"))["status"], "checked");
    let preview = a.ok(10, pin("preview", "1"));
    let new = ORIGINAL
        .replace("n 2 set", "n 3 set")
        .replace("1 x ret add n", "1 x next n ret add n");
    assert_eq!(preview["publication"], "none");
    assert_eq!(preview["source"], new);
    assert_eq!(a.ok(11, inspect.clone()), old);
    let published = a.request(12, pin("publish", "1"));
    assert_eq!(published["result"]["publication"], "in_memory");
    assert_eq!(
        published["base"],
        json!({"epoch":"1","source_sha256":digest(&new)})
    );
    a.rejected(13, inspect.clone(), "stale_base");
    a.base = published["base"].clone();
    assert_eq!(
        a.ok(14, inspect.clone())["declaration"],
        new.lines().last().unwrap()
    );
    assert_eq!(b.ok(4, inspect), old);
    b.close(true); // EOF with an abandoned draft.
    a.close(true);
    assert_eq!(std::fs::read(FILE).unwrap(), ORIGINAL.as_bytes());
}

#[test]
fn incomplete_and_oversized_frames_end_the_connection_without_processing_followups() {
    for mut bytes in [b"{}".to_vec(), vec![b' '; MAX_REQUEST_BYTES + 1]] {
        let mut session = Transport::start();
        if bytes.len() > MAX_REQUEST_BYTES {
            bytes.extend_from_slice(b"\n{}\n");
        }
        session.send(&bytes);
        drop(session.child.stdin.take());
        assert_eq!(session.read()["error"]["code"], "invalid_request");
        session.close(false);
    }
}
