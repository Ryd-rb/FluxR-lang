//! Stateless JSON-RPC dispatcher. Each request targets the same live document.
use anyhow::{Context, Result, bail};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::ui::{
    EditBatch,
    language::UI_STDLIB,
    live::{LiveUi, UiEvent},
};

pub const VERSIONS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26"];

pub fn error(id: Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}})
}

pub fn handle(ui: &mut LiveUi, request: Value) -> Option<Value> {
    let bad = || Some(error(Value::Null, -32600, "Invalid Request"));
    if request.get("jsonrpc") != Some(&json!("2.0")) {
        return bad();
    }
    let Some(method) = request["method"].as_str() else {
        return bad();
    };
    let Some(id) = request.get("id") else {
        return if method.starts_with("notifications/") {
            None
        } else {
            bad()
        };
    };
    if !(id.is_string() || id.is_i64() || id.is_u64()) {
        return bad();
    }
    let params = &request["params"];
    if !params.is_null() && !params.is_object() {
        return Some(error(id.clone(), -32602, "Invalid params"));
    }
    let result = match method {
        "initialize" => {
            let Some(requested) = params["protocolVersion"].as_str() else {
                return Some(error(id.clone(), -32602, "Missing protocolVersion"));
            };
            json!({"protocolVersion":if VERSIONS.contains(&requested){requested}else{VERSIONS[0]},
                "capabilities":{"tools":{}},"serverInfo":{"name":"fluxr-ui","version":env!("CARGO_PKG_VERSION")},
                "instructions":"Call ui_inspect for the current root and revision. Discover components with ui_catalog and checked authoring helpers with ui_guide. Mutations require the observed revision. On conflict, inspect again."})
        }
        "ping" => json!({}),
        "tools/list" => json!({"tools":tool_list()}),
        "tools/call" => {
            let Some(name) = params["name"].as_str() else {
                return Some(error(id.clone(), -32602, "Missing tool name"));
            };
            if !TOOL_NAMES.contains(&name) {
                return Some(error(id.clone(), -32602, "Unknown tool"));
            }
            let args = params.get("arguments").cloned().unwrap_or(json!({}));
            match call(ui, name, args) {
                Ok(value) => {
                    json!({"content":[{"type":"text","text":value.to_string()}],"isError":false})
                }
                Err(e) => {
                    json!({"content":[{"type":"text","text":format!("{e:#}")}],"isError":true})
                }
            }
        }
        _ => return Some(error(id.clone(), -32601, "Method not found")),
    };
    Some(json!({"jsonrpc":"2.0","id":id,"result":result}))
}

const TOOL_NAMES: &[&str] = &[
    "ui_catalog",
    "ui_guide",
    "ui_inspect",
    "ui_view",
    "ui_source",
    "ui_apply",
    "ui_define",
    "ui_inject",
    "ui_rebind",
    "ui_event",
    "ui_theme",
];

fn tool_list() -> Vec<Value> {
    let string = json!({"type":"string"});
    let integer = json!({"type":"integer","minimum":0});
    let source = json!({"type":"string","maxLength":65536});
    let revision = json!({"type":"integer","minimum":0,"description":"Observed document revision"});
    let mut list = Vec::new();
    let mut add = |name: &str, description: &str, properties: Value, required: &[&str]| {
        list.push(json!({"name":name,"description":description,
            "inputSchema":{"type":"object","properties":properties,"required":required,"additionalProperties":false}}));
    };
    add(
        "ui_catalog",
        "Find default component kinds and named FluxR templates by name or category.",
        json!({"query":string}),
        &[],
    );
    add(
        "ui_guide",
        "Read UI authoring helpers, edit examples and event contracts.",
        json!({}),
        &[],
    );
    add(
        "ui_inspect",
        "Inspect a retained node, its parent, ordered children, hooks, owner and revision. Defaults to the root.",
        json!({"id":string}),
        &[],
    );
    add(
        "ui_view",
        "Compute visible geometry and virtual row values at a viewport size in logical pixels.",
        json!({"width":integer,"height":integer}),
        &["width", "height"],
    );
    add(
        "ui_source",
        "Read the checked source that owns a node or defines a named template. Defaults to the application source.",
        json!({"id":string,"template":string}),
        &[],
    );
    add(
        "ui_apply",
        "Apply ordered structural, property and sparse row edits atomically. ui_guide lists the wire formats. Failure leaves the previous revision active.",
        json!({"expected_revision":revision,"edits":{"type":"array","items":{"type":"object","required":["op"],
        "properties":{"op":{"enum":["insert","insert_tree","update","move","remove","set_rows","resize_rows","touch"]}}}}}),
        &["expected_revision", "edits"],
    );
    add(
        "ui_define",
        "Check and register reusable FluxR source in this process. Replacing a definition affects future injections.",
        json!({"expected_revision":revision,"name":string,"source":source}),
        &["expected_revision", "name", "source"],
    );
    add(
        "ui_inject",
        "Render source or a registered template with context and mount its tree and handlers under parent. IDs must be unique.",
        json!({"expected_revision":revision,"parent":string,"index":integer,"source":source,"template":string,"context":{}}),
        &["expected_revision", "parent"],
    );
    add(
        "ui_rebind",
        "Install checked event logic and initial state at a stable node ID, preserving the visible tree.",
        json!({"expected_revision":revision,"id":string,"source":source,"state":{}}),
        &["expected_revision", "id", "source"],
    );
    add(
        "ui_event",
        "Dispatch a semantic event through its bound FluxR hook, committing state and UI edits together.",
        json!({"expected_revision":revision,"id":string,"event":string,"value":{}}),
        &["expected_revision", "id", "event"],
    );
    add(
        "ui_theme",
        "Replace browser and native presentation. Set config.theme.preset to paper, nebula, ember or graphite for a complete palette. For custom mode/accent omit preset or set it null. Read ui_view for title/theme; palette is derived and must not be sent back.",
        json!({"expected_revision":revision,"config":{"type":"object","additionalProperties":false,"properties":{
            "title":string,"theme":{"type":"object","additionalProperties":false,"properties":{
                "preset":{"enum":["paper","nebula","ember","graphite",null]},
                "mode":{"enum":["light","dark"]},"accent":{"type":"string","pattern":"^#[0-9a-fA-F]{6}$"},
                "radius":{"type":"number","minimum":0,"maximum":32},"density":{"type":"number","minimum":0.6,"maximum":1.8}
            }}
        }}}),
        &["expected_revision", "config"],
    );
    list
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Search {
    #[serde(default)]
    query: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Inspect {
    id: Option<String>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Source {
    id: Option<String>,
    template: Option<String>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Size {
    width: u32,
    height: u32,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Definition {
    expected_revision: u64,
    name: String,
    source: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Injection {
    expected_revision: u64,
    parent: String,
    index: Option<usize>,
    source: Option<String>,
    template: Option<String>,
    #[serde(default)]
    context: Value,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Rebind {
    expected_revision: u64,
    id: String,
    source: String,
    #[serde(default)]
    state: Value,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Theme {
    expected_revision: u64,
    config: crate::ui::web::WebConfig,
}

fn call(ui: &mut LiveUi, name: &str, args: Value) -> Result<Value> {
    use serde_json::from_value as read;
    anyhow::ensure!(args.is_object(), "tool arguments must be an object");
    match name {
        "ui_catalog" => Ok(ui.catalog(&read::<Search>(args)?.query)),
        "ui_guide" => {
            anyhow::ensure!(
                args.as_object().is_some_and(|o| o.is_empty()),
                "ui_guide has no arguments"
            );
            Ok(json!({"stdlib":UI_STDLIB,"guide":include_str!("authoring.md")}))
        }
        "ui_inspect" => ui.inspect(read::<Inspect>(args)?.id.as_deref()),
        "ui_view" => {
            let p: Size = read(args)?;
            ui.view(p.width, p.height)
        }
        "ui_source" => {
            let p: Source = read(args)?;
            ui.source(p.id.as_deref(), p.template.as_deref())
        }
        "ui_apply" => Ok(serde_json::to_value(
            ui.apply(read::<EditBatch>(args).context("invalid edit batch")?)?,
        )?),
        "ui_define" => {
            let p: Definition = read(args)?;
            Ok(json!({"revision":ui.define(p.expected_revision,p.name,p.source)?}))
        }
        "ui_inject" => {
            let p: Injection = read(args)?;
            ui.inject(
                p.expected_revision,
                p.parent,
                p.index,
                p.source.as_deref(),
                p.template.as_deref(),
                p.context,
            )
        }
        "ui_rebind" => {
            let p: Rebind = read(args)?;
            Ok(json!({"revision":ui.rebind(p.expected_revision,p.id,&p.source,p.state)?}))
        }
        "ui_event" => ui.event(read::<UiEvent>(args)?),
        "ui_theme" => {
            let p: Theme = read(args)?;
            Ok(json!({"revision":ui.set_config(p.expected_revision,p.config)?}))
        }
        _ => bail!("unknown tool"),
    }
}
