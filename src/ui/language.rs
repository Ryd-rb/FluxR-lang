//! Checked FluxR UI authoring. Every invocation uses the portable VM and a
//! fresh, bounded JSON arena. The only imports are the pure functions below.
use crate::structured::{
    HostServices, Invocation, Limits, Module, SourceDocument, Type, Value as Vm, Workspace,
};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::sync::Mutex;

pub const UI_STDLIB: &str = include_str!("stdlib.fluxr");
pub const MAX_SOURCE_BYTES: usize = 65_536;
pub const MAX_APPLICATION_SOURCE_BYTES: usize = 131_072;
const MAX_VALUE_BYTES: usize = 262_144;
const MAX_VALUE_CELLS: usize = 32_768;
const MAX_ARENA_BYTES: usize = 4 * 1024 * 1024;
const MAX_ARENA_CELLS: usize = 262_144;

/// A checked module revision. The host retains this alongside its injected
/// subtree, so handlers installed by that source remain callable after edits.
pub struct CheckedUiProgram {
    module: Module,
    workspace: Workspace,
    has_event: bool,
}

impl CheckedUiProgram {
    pub fn compile(source: &str) -> Result<Self> {
        Self::compile_bounded(source, MAX_SOURCE_BYTES)
    }

    pub(super) fn compile_application(source: &str) -> Result<Self> {
        Self::compile_bounded(source, MAX_APPLICATION_SOURCE_BYTES)
    }

    fn compile_bounded(source: &str, limit: usize) -> Result<Self> {
        ensure!(
            source.len() <= limit,
            "UI source exceeds {} KiB",
            limit / 1024
        );
        let document = SourceDocument::parse_named("ui.fluxr", source)?;
        ensure!(
            !document.has_native_items(),
            "UI injection accepts checked FluxR only; native items are forbidden"
        );
        ensure!(
            document.source.inputs.is_empty(),
            "UI modules use explicit context arguments only"
        );
        // Compile the complete combined source: imports in unreachable user
        // helpers must not smuggle capabilities into a later replacement.
        let mut combined = UI_STDLIB.to_owned();
        let body = source
            .strip_prefix("fluxr 1")
            .context("UI source must start with fluxr 1")?;
        combined.push('\n');
        combined.push_str(body);
        let module = SourceDocument::parse(&combined)?.compile()?;
        check_signature(&module, "render")?;
        for (name, signature) in module.host_requirements()? {
            let (params, result) = host_signature(&name)
                .with_context(|| format!("UI host capability {name} is forbidden"))?;
            ensure!(
                signature.params == params && signature.result == result,
                "Incorrect UI host signature for {name}"
            );
        }
        let has_event = module.export_signatures().contains_key("event");
        if has_event {
            check_signature(&module, "event")?;
        }
        Ok(Self {
            module,
            workspace: Workspace::default(),
            has_event,
        })
    }

    /// Return a nested engine NodeSpec: {node:{id,kind,...},children:[...]}.
    pub fn render(&mut self, context: Value) -> Result<Value> {
        self.invoke("render", context)
    }

    /// Return {state,edits}. The caller applies the edits atomically and commits
    /// returned state only after that succeeds; render is never replayed here.
    pub fn event(&mut self, context: Value) -> Result<Value> {
        if !self.has_event {
            value_cost(&context)?;
            return Ok(
                json!({"state":context.get("state").cloned().unwrap_or(Value::Null),"edits":[]}),
            );
        }
        let result = self.invoke("event", context)?;
        let object = result
            .as_object()
            .context("UI event must return {state,edits}")?;
        ensure!(
            object.len() == 2 && object.contains_key("state"),
            "UI event must return exactly state and edits"
        );
        ensure!(
            object.get("edits").is_some_and(Value::is_array),
            "UI event edits must be an array"
        );
        Ok(result)
    }

    pub(super) fn signatures(&self) -> &std::collections::BTreeMap<String, (Vec<Type>, Type)> {
        self.module.export_signatures()
    }

    fn game_call(&mut self, name: &str, args: &[Vm], host: &UiHost) -> Result<Vm> {
        Ok(self.module.run_with_host(
            Invocation {
                export: name,
                inputs: &[],
                arguments: args,
                limits: Limits {
                    instructions: 1_000_000,
                    cells: 1_000_000,
                    frames: 128,
                },
            },
            &mut self.workspace,
            host,
        )?)
    }
    pub(super) fn run_typed(&mut self, name: &str, args: &[Vm]) -> Result<Vm> {
        self.game_call(name, args, &UiHost(Mutex::new(Arena::default())))
    }
    pub(super) fn run_json_result(&mut self, name: &str, args: &[Vm]) -> Result<Value> {
        let host = UiHost(Mutex::new(Arena::default()));
        let val = self.game_call(name, args, &host)?;
        Ok(host
            .0
            .into_inner()
            .map_err(|_| anyhow::anyhow!("UI arena poisoned"))?
            .get(&val)?
            .clone())
    }
    pub(super) fn run_action(&mut self, state: Vm, context: Value) -> Result<Vm> {
        let mut arena = Arena::default();
        let ctx = arena.push(context)?;
        self.game_call("game_action", &[state, ctx], &UiHost(Mutex::new(arena)))
    }

    fn invoke(&mut self, export: &str, context: Value) -> Result<Value> {
        let mut arena = Arena::default();
        let argument = arena.push(context)?;
        let host = UiHost(Mutex::new(arena));
        let result = self.module.run_with_host(
            Invocation {
                export,
                inputs: &[],
                arguments: &[argument],
                limits: Limits {
                    instructions: 100_000,
                    cells: 262_144,
                    frames: 48,
                },
            },
            &mut self.workspace,
            &host,
        )?;
        Ok(host
            .0
            .into_inner()
            .map_err(|_| anyhow::anyhow!("UI arena poisoned"))?
            .get(&result)?
            .clone())
    }
}

fn check_signature(module: &Module, name: &str) -> Result<()> {
    ensure!(
        module.export_signatures().get(name) == Some(&(vec![Type::U64], Type::U64)),
        "UI {name} must have signature 1 context uint uint"
    );
    Ok(())
}

fn host_signature(name: &str) -> Option<(Vec<Type>, Type)> {
    use Type::{Bool, I64, List, U64};
    Some(match name {
        "ui_text" => (vec![List(Box::new(U64))], U64),
        "ui_json" | "ui_show" | "ui_arr" => (vec![U64], U64),
        "ui_num" => (vec![U64], I64),
        "ui_int" => (vec![I64], U64),
        "ui_truth" => (vec![U64], Bool),
        "ui_same" => (vec![U64, U64], Bool),
        "ui_get" | "ui_append" | "ui_prepend" | "ui_cat" | "ui_seed" | "ui_update" => {
            (vec![U64, U64], U64)
        }
        "ui_at" => (vec![U64, I64], U64),
        "ui_put" | "ui_on" => (vec![U64, U64, U64], U64),
        "ui_window" => (vec![U64, U64, I64], U64),
        "ui_style" => (vec![U64, U64], U64),
        "ui_node" => (vec![U64, U64, U64, U64, U64], U64),
        "ui_result" => (vec![U64, U64], U64),
        _ => return None,
    })
}

#[derive(Default)]
struct Arena {
    values: Vec<Value>,
    bytes: usize,
    cells: usize,
}
impl Arena {
    fn push(&mut self, value: Value) -> Result<Vm> {
        let (bytes, cells) = value_cost(&value)?;
        ensure!(
            self.values.len() < 8192
                && self.bytes + bytes <= MAX_ARENA_BYTES
                && self.cells + cells <= MAX_ARENA_CELLS,
            "UI JSON arena budget exhausted"
        );
        self.bytes += bytes;
        self.cells += cells;
        let id = self.values.len();
        self.values.push(value);
        Ok(Vm::U64(id as u64))
    }
    fn get(&self, id: &Vm) -> Result<&Value> {
        let Vm::U64(id) = id else {
            bail!("Expected UI JSON handle")
        };
        self.values
            .get(usize::try_from(*id)?)
            .context("Invalid UI JSON handle")
    }
}

// Measure before cloning/serialization, counting keys and escaped string bytes.
// This also bounds recursion in serde_json operations and equality comparisons.
pub(super) fn value_cost(value: &Value) -> Result<(usize, usize)> {
    fn visit(value: &Value, depth: usize, bytes: &mut usize, cells: &mut usize) -> Result<()> {
        ensure!(depth <= 48, "UI JSON depth exceeds 48");
        *cells += 1;
        *bytes += 8;
        match value {
            Value::String(s) => *bytes += s.len() * 6,
            Value::Array(values) => {
                for value in values {
                    visit(value, depth + 1, bytes, cells)?;
                }
            }
            Value::Object(values) => {
                for (key, value) in values {
                    *bytes += key.len() * 6;
                    visit(value, depth + 1, bytes, cells)?;
                }
            }
            _ => (),
        }
        ensure!(
            *bytes <= MAX_VALUE_BYTES && *cells <= MAX_VALUE_CELLS,
            "UI JSON value exceeds byte/cell budget"
        );
        Ok(())
    }
    let (mut bytes, mut cells) = (0, 0);
    visit(value, 0, &mut bytes, &mut cells)?;
    Ok((bytes, cells))
}

struct UiHost(Mutex<Arena>);
impl HostServices for UiHost {
    fn call(&self, name: &str, arguments: &[Vm]) -> std::result::Result<Vm, crate::Error> {
        self.apply(name, arguments)
            .map_err(|e| crate::Error::host(format!("{name}: {e:#}")))
    }
}
impl UiHost {
    fn apply(&self, name: &str, args: &[Vm]) -> Result<Vm> {
        let mut arena = self
            .0
            .lock()
            .map_err(|_| anyhow::anyhow!("UI arena poisoned"))?;
        let get = |i: usize| arena.get(args.get(i).context("Missing UI argument")?);
        let string = |i: usize| get(i)?.as_str().context("Expected UI string");
        let result = match name {
            "ui_text" => {
                let Some(Vm::List(bytes)) = args.first() else {
                    bail!("Expected UTF-8 bytes")
                };
                ensure!(bytes.len() <= MAX_VALUE_BYTES / 6, "UI text exceeds budget");
                let bytes = bytes
                    .iter()
                    .map(|b| match b {
                        Vm::U64(b) => Ok(u8::try_from(*b)?),
                        _ => bail!("Invalid UI byte"),
                    })
                    .collect::<Result<Vec<_>>>()?;
                Value::String(String::from_utf8(bytes)?)
            }
            "ui_json" => serde_json::from_str(string(0)?)?,
            "ui_show" => match get(0)? {
                Value::String(s) => Value::String(s.clone()),
                v => Value::String(serde_json::to_string(v)?),
            },
            "ui_num" => return Ok(Vm::I64(get(0)?.as_i64().context("Expected UI integer")?)),
            "ui_int" => {
                let Some(Vm::I64(n)) = args.first() else {
                    bail!("Expected integer")
                };
                json!(n)
            }
            "ui_truth" => return Ok(Vm::Bool(get(0)?.as_bool().context("Expected boolean")?)),
            "ui_same" => return Ok(Vm::Bool(get(0)? == get(1)?)),
            "ui_arr" => {
                ensure!(get(0)?.is_null(), "arr expects null");
                json!([])
            }
            "ui_get" => match get(0)? {
                Value::Object(object) => object.get(string(1)?).cloned().unwrap_or(Value::Null),
                _ => Value::Null,
            },
            "ui_at" => {
                let Some(Vm::I64(i)) = args.get(1) else {
                    bail!("Expected array index")
                };
                get(0)?
                    .as_array()
                    .context("Expected UI array")?
                    .get(usize::try_from(*i)?)
                    .context("UI array index out of bounds")?
                    .clone()
            }
            "ui_put" => {
                let mut object = get(0)?.as_object().context("Expected UI object")?.clone();
                object.insert(string(1)?.to_owned(), get(2)?.clone());
                Value::Object(object)
            }
            "ui_append" => {
                let mut values = get(0)?.as_array().context("Expected UI array")?.clone();
                values.push(get(1)?.clone());
                Value::Array(values)
            }
            "ui_prepend" => {
                let mut values = get(0)?.as_array().context("Expected UI array")?.clone();
                values.insert(0, get(1)?.clone());
                Value::Array(values)
            }
            "ui_window" => {
                let Some(Vm::I64(capacity)) = args.get(2) else {
                    bail!("Expected window capacity")
                };
                ensure!(
                    (1..=1024).contains(capacity),
                    "Window capacity must be 1..=1024"
                );
                let values = get(0)?.as_array().context("Expected UI array")?;
                let start = values.len().saturating_sub(*capacity as usize - 1);
                let mut values = values[start..].to_vec();
                values.push(get(1)?.clone());
                Value::Array(values)
            }
            "ui_cat" => Value::String(format!("{}{}", string(0)?, string(1)?)),
            "ui_seed" => {
                if get(0)?.is_null() {
                    get(1)?.clone()
                } else {
                    get(0)?.clone()
                }
            }
            "ui_node" => {
                ensure!(
                    get(3)?.is_object() && get(4)?.is_array(),
                    "Node props/children must be object/array"
                );
                json!({"node":{"id":string(0)?,"kind":string(1)?,"text":string(2)?,"props":get(3)?},"children":get(4)?})
            }
            "ui_on" => {
                let mut spec = get(0)?.clone();
                let node = spec
                    .get_mut("node")
                    .and_then(Value::as_object_mut)
                    .context("Expected UI NodeSpec")?;
                let events = node
                    .entry("events")
                    .or_insert_with(|| json!({}))
                    .as_object_mut()
                    .context("Expected events object")?;
                events.insert(string(1)?.to_owned(), Value::String(string(2)?.to_owned()));
                spec
            }
            "ui_style" => {
                ensure!(get(1)?.is_object(), "Expected style object");
                let mut spec = get(0)?.clone();
                spec.get_mut("node")
                    .and_then(Value::as_object_mut)
                    .context("Expected UI NodeSpec")?
                    .insert("style".into(), get(1)?.clone());
                spec
            }
            "ui_update" => {
                ensure!(get(1)?.is_object(), "Expected node patch");
                json!({"op":"update","id":string(0)?,"patch":get(1)?})
            }
            "ui_result" => {
                ensure!(get(1)?.is_array(), "Expected edits array");
                json!({"state":get(0)?,"edits":get(1)?})
            }
            _ => bail!("Forbidden UI capability {name}"),
        };
        arena.push(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checked_authoring_and_events_are_portable_and_movable() {
        fn send<T: Send>() {}
        send::<CheckedUiProgram>();
        let mut program = CheckedUiProgram::compile("fluxr 1\npub render 1 ctx uint uint ret call ui_label 2 call ui_str 1 utf8 \"hello\" call ui_str 1 utf8 \"Hi\"\n").unwrap();
        assert_eq!(program.render(Value::Null).unwrap()["node"]["text"], "Hi");
        assert_eq!(
            program.event(json!({"state":{"x":1}})).unwrap(),
            json!({"state":{"x":1},"edits":[]})
        );
    }

    #[test]
    fn rejects_native_capabilities_and_wrong_import_signatures() {
        for source in [
            "fluxr 1\nrust 12\nfn main() {}\npub render 1 ctx uint uint ret ctx",
            "fluxr 1\npub render 1 ctx uint uint ret host read_file uint 1 uint ctx",
            "fluxr 1\npub render 1 ctx uint uint ret ctx\nfn unused 0 uint ret host read_file uint 0",
            "fluxr 1\npub render 1 ctx uint uint ret host ui_num uint 1 uint ctx",
            "fluxr 1\npub render 0 uint ret 0u",
        ] {
            assert!(CheckedUiProgram::compile(source).is_err(), "{source}");
        }
    }

    #[test]
    fn budgets_fail_without_leaking_invocation_state() {
        let source = "fluxr 1\nfn forever 1 ctx uint uint ret call forever 1 ctx\npub render 1 ctx uint uint ret call forever 1 ctx";
        let mut program = CheckedUiProgram::compile(source).unwrap();
        assert!(program.render(Value::Null).is_err());
        assert!(program.render(Value::Null).is_err());
        assert!(value_cost(&json!("x".repeat(MAX_VALUE_BYTES))).is_err());
        let mut arena = Arena::default();
        for _ in 0..8192 {
            arena.push(Value::Null).unwrap();
        }
        assert!(arena.push(Value::Null).is_err());
        assert!(arena.get(&Vm::U64(u64::MAX)).is_err());
    }

    fn app(source: &str) -> (CheckedUiProgram, crate::ui::model::Document) {
        let mut program = CheckedUiProgram::compile(source).unwrap();
        let tree = serde_json::from_value(program.render(Value::Null).unwrap()).unwrap();
        let doc = crate::ui::model::Document::from_tree(tree).unwrap();
        (program, doc)
    }
    fn event(
        program: &mut CheckedUiProgram,
        doc: &mut crate::ui::model::Document,
        state: Value,
        id: &str,
        value: Value,
    ) -> Value {
        let node = doc.node(id).unwrap();
        let (name, hook) = node.events.iter().next().unwrap();
        let mut result = program
            .event(
                json!({"id":id,"hook":hook,"event":name,"value":value,"node":node,"state":state}),
            )
            .unwrap();
        let edits = serde_json::from_value(result["edits"].take()).unwrap();
        doc.apply(crate::ui::model::EditBatch {
            expected_revision: doc.revision(),
            edits,
        })
        .unwrap();
        result["state"].take()
    }
    #[test]
    fn website_navigation_and_local_signup_preserve_other_live_edits() {
        let (mut program, mut doc) = app(include_str!("../../examples/ui/website.fluxr"));
        let state = event(&mut program, &mut doc, Value::Null, "nav-docs", Value::Null);
        assert_eq!(
            doc.node("hero-title").unwrap().text,
            "Start with a checked function."
        );
        doc.apply(crate::ui::model::EditBatch {
            expected_revision: doc.revision(),
            edits: vec![crate::ui::model::Edit::Update {
                id: "footer".into(),
                patch: crate::ui::model::NodePatch {
                    text: Some("Live agent addition".into()),
                    ..Default::default()
                },
            }],
        })
        .unwrap();
        let state = event(
            &mut program,
            &mut doc,
            state,
            "email",
            json!("local@example.test"),
        );
        let state = event(&mut program, &mut doc, state, "subscribe", Value::Null);
        assert_eq!(state["signups"], 1);
        assert!(
            doc.node("website-status")
                .unwrap()
                .text
                .contains("local@example.test")
        );
        assert_eq!(doc.node("footer").unwrap().text, "Live agent addition");
    }
    #[test]
    fn game_actions_preserve_bounded_health_ammo_and_pause() {
        let (mut program, mut doc) = app(include_str!("../../examples/ui/game-hud.fluxr"));
        let state = event(&mut program, &mut doc, Value::Null, "damage", Value::Null);
        assert_eq!(state["health"], 85);
        let state = event(&mut program, &mut doc, state, "heal", Value::Null);
        assert_eq!(state["health"], 100);
        let state = event(&mut program, &mut doc, state, "fire", Value::Null);
        assert_eq!(state["ammo"], 29);
        assert_eq!(doc.node("score").unwrap().text, "Score 10");
        let state = event(&mut program, &mut doc, state, "pause", Value::Null);
        let state = event(&mut program, &mut doc, state, "fire", Value::Null);
        assert_eq!(state["ammo"], 29);
        assert_eq!(doc.node("game-status").unwrap().text, "Paused");
    }
    #[test]
    fn synthetic_trades_enforce_cash_and_position_and_update_history() {
        let (mut program, mut doc) = app(include_str!("../../examples/ui/trading.fluxr"));
        let state = event(
            &mut program,
            &mut doc,
            Value::Null,
            "paper-sell",
            Value::Null,
        );
        assert_eq!(state["units"], 0);
        let state = event(&mut program, &mut doc, state, "paper-buy", Value::Null);
        assert_eq!(state["units"], 1);
        assert_eq!(state["cash"], 81580);
        assert_eq!(
            doc.node("trade-history").unwrap().props["rows"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        let state = event(&mut program, &mut doc, state, "trade-size", json!(5));
        let state = event(&mut program, &mut doc, state, "paper-buy", Value::Null);
        assert_eq!(state["units"], 1);
        let state = event(&mut program, &mut doc, state, "next-quote", Value::Null);
        assert_eq!(state["tick"], 1);
        assert_eq!(state["price"], 18422);
        assert_eq!(doc.node("quote").unwrap().props["value"], 18422);
    }

    #[test]
    fn synthetic_history_windows_remain_bounded_across_repeated_events() {
        let (mut program, mut doc) = app(include_str!("../../examples/ui/trading.fluxr"));
        let mut state = Value::Null;
        for _ in 0..100 {
            state = event(&mut program, &mut doc, state, "next-quote", Value::Null);
        }
        for _ in 0..20 {
            state = event(&mut program, &mut doc, state, "paper-buy", Value::Null);
            state = event(&mut program, &mut doc, state, "paper-sell", Value::Null);
        }
        assert_eq!(state["points"].as_array().unwrap().len(), 64);
        assert_eq!(state["fills"].as_array().unwrap().len(), 32);
        assert_eq!(state["units"], 0);
    }

    #[test]
    fn named_source_template_mounts_twice_with_independent_handlers() {
        use crate::ui::live::{LiveUi, UiEvent};
        let mut ui = LiveUi::from_source(include_str!("../../examples/ui/website.fluxr")).unwrap();
        let template = include_str!("../../examples/ui/reusable-widget.fluxr");
        ui.define(0, "counter".into(), template.into()).unwrap();
        for name in ["a", "b"] {
            ui.inject(
                ui.document().revision(),
                "website".into(),
                None,
                None,
                Some("counter"),
                json!({"id":name,"title":name}),
            )
            .unwrap();
        }
        for name in ["a", "a", "b"] {
            ui.event(UiEvent {
                expected_revision: ui.document().revision(),
                id: format!("{name}-button"),
                event: "click".into(),
                value: Value::Null,
            })
            .unwrap();
        }
        assert_eq!(ui.document().node("a-value").unwrap().text, "Count 2");
        assert_eq!(ui.document().node("b-value").unwrap().text, "Count 1");
        assert_eq!(
            ui.document().node("hero-title").unwrap().text,
            "Interfaces that stay alive."
        );
    }

    #[test]
    fn sample_controls_and_data_are_reachable_in_wide_and_narrow_layouts() {
        use crate::ui::{Edit, EditBatch, NodePatch, Rect, layout};
        for (source, expected) in [
            (
                include_str!("../../examples/ui/website.fluxr"),
                &[
                    "nav-docs",
                    "hero-title",
                    "feature-live-action",
                    "email",
                    "subscribe",
                ][..],
            ),
            (
                include_str!("../../examples/ui/game-hud.fluxr"),
                &["health", "inventory", "fire", "volume", "subtitles"][..],
            ),
            (
                include_str!("../../examples/ui/trading.fluxr"),
                &[
                    "quote",
                    "price-chart",
                    "order-book",
                    "trade-size",
                    "paper-buy",
                    "trade-history",
                ][..],
            ),
        ] {
            let (_, original) = app(source);
            for width in [360.0, 1280.0] {
                let mut doc = original.clone();
                let viewport = Rect::new(0.0, 0.0, width, 800.0);
                let frame = layout(&doc, viewport).unwrap();
                let max_scroll = frame
                    .scroll_regions
                    .iter()
                    .find(|r| r.id == doc.root_id())
                    .map_or(0.0, |r| r.max_scroll_y);
                let mut seen = std::collections::BTreeSet::new();
                for step in 0..=(max_scroll / 160.0).ceil() as usize {
                    let mut style = doc.node(doc.root_id()).unwrap().style.clone();
                    style.scroll_y = (step as f64 * 160.0).min(max_scroll);
                    doc.apply(EditBatch {
                        expected_revision: doc.revision(),
                        edits: vec![Edit::Update {
                            id: doc.root_id().into(),
                            patch: NodePatch {
                                style: Some(style),
                                ..Default::default()
                            },
                        }],
                    })
                    .unwrap();
                    let frame = layout(&doc, viewport).unwrap();
                    for item in frame.items {
                        if item.clip.height >= 16.0 && item.clip.width >= 24.0 {
                            assert!(
                                item.clip.x >= 0.0 && item.clip.x + item.clip.width <= width + 0.01
                            );
                            seen.insert(item.id);
                        }
                    }
                }
                for id in expected {
                    assert!(seen.contains(*id), "{id} unreachable at width {width}");
                }
            }
        }
    }
}
