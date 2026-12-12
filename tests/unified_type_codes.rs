use fluxr::{
    Error,
    structured::{
        HostServices, Invocation, Limits, Module, Source, SourceDocument, Value, Workspace,
    },
};
use std::sync::Mutex;

include!("../benchmarks/unified-codes-v1/mix.rs");
include!("../benchmarks/unified-codes-v1/route.rs");

const MIX: (&str, &str) = (
    include_str!("../benchmarks/unified-codes-v1/mix.before.fluxr"),
    include_str!("../benchmarks/unified-codes-v1/mix.after.fluxr"),
);
const ROUTE: (&str, &str) = (
    include_str!("../benchmarks/unified-codes-v1/route.before.fluxr"),
    include_str!("../benchmarks/unified-codes-v1/route.after.fluxr"),
);

fn pair((long, short): (&str, &str)) -> (Module, Module) {
    let a = SourceDocument::parse(long).unwrap();
    let b = SourceDocument::parse(short).unwrap();
    assert_eq!(a.source, b.source);
    let a = a.compile().unwrap();
    let b = b.compile().unwrap();
    assert_eq!(a.encode(), b.encode());
    assert_eq!(a.unified_text().unwrap(), long.trim_end());
    assert_eq!(a.unified_text_with_type_codes().unwrap(), short.trim_end());
    assert_eq!(b.unified_text_with_type_codes().unwrap(), short.trim_end());
    (a, b)
}

#[test]
fn arithmetic_matches_rust_and_expanded_limits() {
    let (a, b) = pair(MIX);
    for [x, y, z, w, n] in [
        [4, 7, 10, 3, 7],
        [u64::MAX, 0, 0, 0, 1 << 63],
        [1, 2, 3, 4, 0],
        [u64::MAX, 1, 0, 1, 0],
    ] {
        let arguments = [x, y, z, w, n].map(Value::U64);
        let run = |m: &Module, limits| {
            m.run_portable_with(
                Invocation {
                    export: "mix",
                    inputs: &[],
                    arguments: &arguments,
                    limits,
                },
                &mut Workspace::default(),
            )
        };
        let expected = mix(x, y, z, w, n).map(Value::U64);
        assert_eq!(run(&b, Limits::default()).ok(), expected);
        for instructions in 0..=20 {
            for cells in 0..=20 {
                let limits = Limits {
                    instructions,
                    cells,
                    frames: 1,
                };
                assert_eq!(run(&a, limits), run(&b, limits));
            }
        }
    }
}

#[derive(Default)]
struct Log(Mutex<Vec<Vec<Value>>>);
impl HostServices for Log {
    fn call(&self, name: &str, arguments: &[Value]) -> Result<Value, Error> {
        assert_eq!(name, "send");
        self.0.lock().unwrap().push(arguments.to_vec());
        Ok(Value::Unit)
    }
}
#[test]
fn service_signatures_and_callback_order_survive_expansion() {
    let (a, b) = pair(ROUTE);
    let args = |ids: &[u64], x: &[f32], y: &[f32], z: &[f32]| {
        let floats = |items: &[f32]| {
            Value::List(
                items
                    .iter()
                    .map(|n| Value::F32(n.to_bits()))
                    .collect::<Vec<_>>()
                    .into(),
            )
        };
        vec![
            Value::List(
                ids.iter()
                    .copied()
                    .map(Value::U64)
                    .collect::<Vec<_>>()
                    .into(),
            ),
            floats(x),
            floats(y),
            floats(z),
        ]
    };
    let mut expected = Vec::new();
    route(&[u64::MAX], &[1.0], &[-0.0], &[3.5], |ids, x, y, z| {
        expected.push(args(ids, x, y, z))
    });
    let run = |m: &Module, limits| {
        let host = Log::default();
        let value = m.run_with_host(
            Invocation {
                export: "route",
                inputs: &[],
                arguments: &expected[0],
                limits,
            },
            &mut Workspace::default(),
            &host,
        );
        (value, host.0.into_inner().unwrap())
    };
    assert_eq!(
        run(&b, Limits::default()),
        (Ok(Value::Unit), expected.clone())
    );
    for instructions in 0..=24 {
        for cells in 0..=64 {
            let limits = Limits {
                instructions,
                cells,
                frames: 1,
            };
            assert_eq!(run(&a, limits), run(&b, limits));
        }
    }
}

#[test]
fn nested_lists_bindings_and_nominal_fallback_round_trip() {
    pair((
        "fluxr 1\ninputs 2 k bool v list list int\nrec R 2 ok bool nums list list int\npub read 0 record R ret new R 2 input k input v",
        "fluxr 1\ninputs @blli k v\nrec R @blli ok nums\npub read 0 record R ret new R 2 input k input v",
    ));
    pair((
        "fluxr 1\npub ping 0 unit ret host ping unit 0",
        "fluxr 1\npub ping @v ret host ping @v",
    ));
    let text = "fluxr 1\npub eval @ii x ret add x 1\nrust 4\nitem";
    let doc = SourceDocument::parse(text).unwrap();
    let span = &doc.native_spans[0];
    assert_eq!(&text[span.start..span.end], "rust 4\nitem");
    let span = doc.source_map().functions()[0].body_span();
    assert_eq!(&text[span.start..span.end], "ret add x 1");
}

#[test]
fn rejects_malformed_shapes_excess_depth_and_legacy_use() {
    for s in [
        "pub a @ ret 1",
        "pub a @il x ret x",
        "pub a @r x ret x",
        "pub a @iü x ret x",
        "pub a @ii ret 0",
        "pub a @i ret host send @",
        "pub a @i do @ 1 ret 0",
        "inputs @x foo",
        "rec R @l x",
        "pub a @i ret host send @ii",
    ] {
        assert!(
            SourceDocument::parse(&format!("fluxr 1\n{s}")).is_err(),
            "{s}"
        );
    }
    let long = format!(
        "fluxr 1\npub a @i{} {}ret 1",
        "i".repeat(256),
        "x ".repeat(256)
    );
    assert!(SourceDocument::parse(&long).is_ok());
    assert!(SourceDocument::parse(&long.replacen("@i", "@ii", 1)).is_err());
    let nested = format!("fluxr 1\npub a @{}i ret 1", "l".repeat(31));
    assert!(SourceDocument::parse(&nested).is_ok());
    assert!(SourceDocument::parse(&nested.replace('@', "@l")).is_err());
    let bad = SourceDocument::parse("fluxr 1\npub a @iu x ret x").unwrap();
    assert!(bad.compile().is_err());
    assert!(Source::parse_agent("fa1 v2 pub a @ii x ret x").is_err());
}

#[test]
fn cli_emits_checked_source_and_refuses_a_stale_node_request() {
    use std::process::Command;
    let cli = env!("CARGO_BIN_EXE_fluxr-cli");
    let path = "benchmarks/unified-codes-v1/mix.after.fluxr";
    let printed = Command::new(cli)
        .args(["type-codes", "benchmarks/unified-codes-v1/mix.before.fluxr"])
        .output()
        .unwrap();
    assert!(printed.status.success(), "{:?}", printed.stderr);
    assert_eq!(printed.stdout, MIX.1.trim_end().as_bytes());
    let key = r#"{"receiver":null,"name":"mix"}"#;
    let inspection = Command::new(cli)
        .args(["edit-context", path, key])
        .output()
        .unwrap();
    assert!(inspection.status.success());
    let context: serde_json::Value = serde_json::from_slice(&inspection.stdout).unwrap();
    let pin = context["source"]["revision"].as_str().unwrap();
    let brief = Command::new(cli)
        .args(["edit-context", path, key, "--brief"])
        .output()
        .unwrap();
    assert!(brief.status.success());
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&brief.stdout).unwrap(),
        serde_json::json!({
            "analysis_only": true,
            "source": context["source"],
            "declaration": MIX.1.lines().nth(1).unwrap()
        })
    );
    let invalid = Command::new(cli)
        .args(["edit-context", path, key, "--unknown"])
        .output()
        .unwrap();
    assert!(!invalid.status.success());
    assert!(invalid.stdout.is_empty());
    let request = include_str!("../benchmarks/unified-codes-v1/mix.node.json");
    let edit = |revision: &str| {
        Command::new(cli)
            .args(["edit-node", path, key, revision, request])
            .output()
            .unwrap()
    };
    let changed = edit(pin);
    assert!(
        changed.status.success(),
        "{:?}",
        String::from_utf8_lossy(&changed.stderr)
    );
    assert_eq!(
        changed.stdout,
        MIX.1.replace("add x y", "mul x y").as_bytes()
    );
    let stale = edit(&"0".repeat(64));
    assert!(!stale.status.success());
    assert!(stale.stdout.is_empty());
    assert_eq!(std::fs::read(path).unwrap(), MIX.1.as_bytes());
}
