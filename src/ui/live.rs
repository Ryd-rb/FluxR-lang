//! A running UI, shared by the browser, embedded hosts and agent tools.
pub mod game;
use std::collections::BTreeMap;

use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::ui::{
    ChangeSet, Document, Edit, EditBatch, Layout, NodePatch, NodeSpec, Rect,
    catalog::Registry,
    language::CheckedUiProgram,
    web::{self, Theme, WebConfig},
};

const MAX_PROGRAMS: usize = 128;
type RowProvider = dyn Fn(&str, u64) -> Option<Value> + Send + Sync;

struct Binding {
    source: String,
    program: CheckedUiProgram,
    state: Value,
}

impl Binding {
    fn new(source: &str) -> Result<Self> {
        Ok(Self::with_program(
            source,
            CheckedUiProgram::compile(source)?,
        ))
    }
    fn with_program(source: &str, program: CheckedUiProgram) -> Self {
        Self {
            program,
            source: source.into(),
            state: Value::Null,
        }
    }
    fn render(&mut self, context: Value) -> Result<NodeSpec> {
        serde_json::from_value(self.program.render(context)?)
            .context("render must return a FluxR UI node tree")
    }
}

#[cfg(test)]
mod theme_tests {
    use super::*;

    #[test]
    fn source_declares_initial_theme_and_switching_preserves_the_document() {
        for (source, preset) in [
            (include_str!("../../examples/ui/website.fluxr"), "paper"),
            (include_str!("../../examples/ui/game-hud.fluxr"), "nebula"),
            (include_str!("../../examples/ui/trading.fluxr"), "ember"),
        ] {
            let mut ui = LiveUi::from_source(source).unwrap();
            assert_eq!(ui.config().theme.preset.as_deref(), Some(preset));
            let title = ui.document().node(ui.document().root_id()).unwrap().props["windowTitle"]
                .as_str()
                .unwrap();
            assert_eq!(ui.config().title, title);
            let original = ui.inspect(None).unwrap()["node"].clone();
            let revision = ui.document().revision();
            assert!(ui.set_theme_preset(revision, "unknown").is_err());
            assert_eq!(ui.document().revision(), revision);
            let next = ui.set_theme_preset(revision, "graphite").unwrap();
            assert_eq!(next, revision + 1);
            assert_eq!(ui.inspect(None).unwrap()["node"], original);
            assert!(ui.set_theme_preset(revision, "paper").is_err());
            assert_eq!(ui.config().theme.preset.as_deref(), Some("graphite"));
        }
    }

    #[test]
    fn undeclared_program_uses_neutral_preset() {
        let ui = LiveUi::from_source("fluxr 1\npub render 1 context uint uint ret call ui_column 2 call ui_str 1 utf8 \"app\" call ui_array 0\n").unwrap();
        assert_eq!(ui.config().theme.preset.as_deref(), Some("graphite"));
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UiEvent {
    pub expected_revision: u64,
    pub id: String,
    pub event: String,
    #[serde(default)]
    pub value: Value,
}

pub struct LiveUi {
    doc: Document,
    game: Option<game::GameState>,
    bindings: BTreeMap<String, Binding>,
    templates: BTreeMap<String, String>,
    catalog: Registry,
    config: WebConfig,
    provider: Option<Box<RowProvider>>,
    last_layout: Option<Layout>,
    measurements: Option<crate::ui::layout::Measurements>,
    #[cfg(all(feature = "ui-server", not(target_arch = "wasm32")))]
    changes: tokio::sync::watch::Sender<u64>,
}

impl LiveUi {
    pub fn from_source(source: &str) -> Result<Self> {
        let mut binding =
            Binding::with_program(source, CheckedUiProgram::compile_application(source)?);
        let tree = binding.render(Value::Null)?;
        let root = tree.node.id.clone();
        let mut config = WebConfig::default();
        if let Some(title) = tree.node.props.get("windowTitle") {
            config.title = title
                .as_str()
                .context("root windowTitle must be a string")?
                .into();
        }
        if let Some(declared) = tree.node.props.get("theme") {
            let name = declared
                .as_str()
                .context("root theme must be a named preset")?;
            config.theme = Theme::from_preset(name).context("unknown root theme preset")?;
        }
        Ok(Self {
            doc: Document::from_tree(tree)?,
            game: None,
            bindings: BTreeMap::from([(root, binding)]),
            templates: BTreeMap::new(),
            catalog: Registry::default(),
            config,
            provider: None,
            last_layout: None,
            measurements: None,
            #[cfg(all(feature = "ui-server", not(target_arch = "wasm32")))]
            changes: tokio::sync::watch::channel(0).0,
        })
    }

    pub fn document(&self) -> &Document {
        &self.doc
    }
    #[cfg(all(feature = "ui-native", not(target_arch = "wasm32")))]
    pub(super) fn native_row(&self, id: &str, index: u64) -> Option<Value> {
        self.doc
            .row(id, index)
            .cloned()
            .or_else(|| self.provider.as_ref().and_then(|read| read(id, index)))
    }
    pub fn config(&self) -> &WebConfig {
        &self.config
    }
    #[cfg(all(feature = "ui-server", not(target_arch = "wasm32")))]
    pub fn subscribe(&self) -> tokio::sync::watch::Receiver<u64> {
        self.changes.subscribe()
    }

    fn notify(&self) {
        #[cfg(all(feature = "ui-server", not(target_arch = "wasm32")))]
        self.changes.send_if_modified(|r| {
            if *r == self.doc.revision() {
                return false;
            }
            *r = self.doc.revision();
            true
        });
    }

    /// Fetch uncached visible rows from an embedding application's in-memory feed.
    /// The callback runs synchronously during view construction.
    pub fn set_row_provider(
        &mut self,
        revision: u64,
        read: impl Fn(&str, u64) -> Option<Value> + Send + Sync + 'static,
    ) -> Result<u64> {
        let change = self.doc.touch(revision)?;
        self.provider = Some(Box::new(read));
        self.notify();
        Ok(change.revision)
    }
    /// Switch all host presentation tokens without rebuilding the retained tree.
    pub fn set_theme_preset(&mut self, revision: u64, name: &str) -> Result<u64> {
        let mut theme = Theme::from_preset(name).context("unknown theme preset")?;
        theme.radius = self.config.theme.radius;
        theme.density = self.config.theme.density;
        self.set_config(
            revision,
            WebConfig {
                theme,
                ..self.config.clone()
            },
        )
    }

    pub fn set_config(&mut self, revision: u64, mut config: WebConfig) -> Result<u64> {
        ensure!(
            config
                .theme
                .preset
                .as_deref()
                .is_none_or(|name| crate::ui::theme::palette(name).is_some()),
            "unknown theme preset; choose paper, nebula, ember or graphite"
        );
        ensure!(
            matches!(config.theme.mode.as_str(), "light" | "dark"),
            "theme mode must be light or dark"
        );
        ensure!(
            config.theme.accent.len() == 7
                && config.theme.accent.starts_with('#')
                && config.theme.accent[1..]
                    .bytes()
                    .all(|c| c.is_ascii_hexdigit()),
            "theme accent must be #RRGGBB"
        );
        ensure!(
            (0.0..=32.0).contains(&config.theme.radius)
                && (0.6..=1.8).contains(&config.theme.density),
            "theme radius must be 0..32 and density 0.6..1.8"
        );
        if let Some(preset) = config.theme.preset.as_deref().and_then(Theme::from_preset) {
            config.theme.mode = preset.mode;
            config.theme.accent = preset.accent;
        }
        let change = self.doc.touch(revision)?;
        self.config = config;
        self.notify();
        Ok(change.revision)
    }

    pub fn frame_layout(&mut self, viewport: Rect) -> Result<Layout> {
        if self
            .measurements
            .as_ref()
            .is_none_or(|m| m.width != viewport.width)
        {
            self.measurements = Some(crate::ui::layout::Measurements::new(
                &self.doc,
                viewport.width,
            )?);
        }
        Ok(self
            .measurements
            .as_ref()
            .expect("prepared measurement")
            .arrange(&self.doc, viewport)?)
    }

    pub fn view(&mut self, width: u32, height: u32) -> Result<Value> {
        ensure!(
            width <= 16384 && height <= 16384,
            "viewport exceeds 16384 logical pixels"
        );
        let viewport = Rect::new(0.0, 0.0, width as f32, height as f32);
        if self
            .last_layout
            .as_ref()
            .is_none_or(|frame| frame.viewport != viewport)
        {
            self.last_layout = Some(self.frame_layout(viewport)?);
        }
        let frame = self.last_layout.as_mut().expect("layout prepared above");
        frame.revision = self.doc.revision();
        Ok(web::snapshot_with_rows(
            &self.doc,
            frame,
            &self.config,
            |id, row| self.provider.as_ref().and_then(|read| read(id, row)),
        ))
    }

    fn expect(&self, expected: u64) -> Result<()> {
        ensure!(
            expected == self.doc.revision(),
            "revision conflict: expected {expected}, current {}",
            self.doc.revision()
        );
        Ok(())
    }

    pub fn apply(&mut self, batch: EditBatch) -> Result<ChangeSet> {
        let geometry_changed = batch.edits.iter().any(|edit| match edit {
            Edit::Touch | Edit::SetRows { .. } => false,
            Edit::Update { patch, .. } => {
                patch.style.is_some()
                    || patch.kind.is_some()
                    || patch.text.is_some()
                    || patch.virtual_rows.is_some()
                    || patch.clear_virtual_rows
            }
            _ => true,
        });
        let remeasure = geometry_changed
            && batch.edits.iter().any(|e| match e {
                Edit::Update { id, patch } => {
                    patch.text.is_some()
                        || patch.kind.is_some()
                        || patch.virtual_rows.is_some()
                        || patch.clear_virtual_rows
                        || patch.style.as_ref().is_some_and(|s| {
                            self.doc.node(id).is_none_or(|n| {
                                s.layout != n.style.layout
                                    || s.width != n.style.width
                                    || s.height != n.style.height
                                    || s.gap != n.style.gap
                                    || s.padding != n.style.padding
                                    || s.hidden != n.style.hidden
                            })
                        })
                }
                Edit::Touch | Edit::SetRows { .. } => false,
                _ => true,
            });
        let changes = self.doc.apply(batch)?;
        if remeasure {
            self.measurements = None;
        }
        if geometry_changed {
            self.last_layout = None;
        }
        for id in &changes.retired {
            self.bindings.remove(id);
        }
        self.notify();
        Ok(changes)
    }

    fn owner(&self, id: &str) -> Option<String> {
        let mut current = Some(id);
        while let Some(key) = current {
            if self.bindings.contains_key(key) {
                return Some(key.to_owned());
            }
            current = self.doc.parent(key);
        }
        None
    }

    pub fn inspect(&self, id: Option<&str>) -> Result<Value> {
        let node = self
            .doc
            .node(id.unwrap_or(self.doc.root_id()))
            .context("component ID not found")?;
        Ok(
            json!({"revision":self.doc.revision(), "node":node, "parent":self.doc.parent(&node.id),
            "owner":self.owner(&node.id), "cached_rows":self.doc.cached_row_count(&node.id)}),
        )
    }

    /// Register trusted application source under a reusable process-local name.
    pub fn define(&mut self, revision: u64, name: String, source: String) -> Result<u64> {
        self.expect(revision)?;
        ensure!(
            !name.is_empty()
                && name.len() <= 64
                && name
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_')),
            "invalid template name"
        );
        ensure!(
            self.templates.contains_key(&name) || self.templates.len() < MAX_PROGRAMS,
            "template limit reached"
        );
        let _ = CheckedUiProgram::compile(&source)?;
        let changes = self.doc.touch(revision)?;
        self.templates.insert(name, source);
        self.notify();
        Ok(changes.revision)
    }

    pub fn catalog(&self, query: &str) -> Value {
        let query = query.to_lowercase();
        json!({"revision":self.doc.revision(),
            "builtins":self.catalog.iter().filter(|d| d.name.contains(&query) || d.category.contains(&query)).collect::<Vec<_>>(),
            "templates":self.templates.keys().filter(|k|k.to_lowercase().contains(&query)).collect::<Vec<_>>()})
    }

    pub fn source(&self, id: Option<&str>, template: Option<&str>) -> Result<Value> {
        let source = if let Some(name) = template {
            ensure!(id.is_none(), "choose id or template");
            self.templates.get(name).context("template not found")?
        } else {
            let id = id.unwrap_or(self.doc.root_id());
            ensure!(self.doc.node(id).is_some(), "component ID not found");
            &self.bindings[&self.owner(id).context("no source binding")?].source
        };
        Ok(json!({"revision":self.doc.revision(),"source":source}))
    }

    pub fn inject(
        &mut self,
        revision: u64,
        parent: String,
        index: Option<usize>,
        source: Option<&str>,
        template: Option<&str>,
        context: Value,
    ) -> Result<Value> {
        self.expect(revision)?;
        ensure!(
            self.bindings.len() < MAX_PROGRAMS,
            "mounted program limit reached"
        );
        ensure!(self.doc.node(&parent).is_some(), "parent ID not found");
        let source = match (source, template) {
            (Some(source), None) => source,
            (None, Some(name)) => self.templates.get(name).context("template not found")?,
            _ => bail!("supply exactly one of source or template"),
        };
        let mut binding = Binding::new(source)?;
        let tree = binding.render(context)?;
        let id = tree.node.id.clone();
        let change = self.apply(EditBatch {
            expected_revision: revision,
            edits: vec![Edit::InsertTree {
                parent,
                index,
                tree,
            }],
        })?;
        self.bindings.insert(id.clone(), binding);
        Ok(json!({"revision":change.revision,"id":id}))
    }

    /// Replace the event logic at a mount without reconstructing the visible tree.
    pub fn rebind(&mut self, revision: u64, id: String, source: &str, state: Value) -> Result<u64> {
        self.expect(revision)?;
        ensure!(self.doc.node(&id).is_some(), "component ID not found");
        ensure!(
            self.bindings.contains_key(&id) || self.bindings.len() < MAX_PROGRAMS,
            "mounted program limit reached"
        );
        ensure!(
            self.game.is_none() || id != self.doc.root_id(),
            "root rebind requires restarting the typed 2D state"
        );
        super::language::value_cost(&state)?;
        let mut binding = Binding::new(source)?;
        binding.state = state;
        let change = self.doc.touch(revision)?;
        self.bindings.insert(id, binding);
        self.notify();
        Ok(change.revision)
    }

    /// Resolve the hook from retained state. Callers supply event data, never a function name.
    pub fn event(&mut self, input: UiEvent) -> Result<Value> {
        self.expect(input.expected_revision)?;
        let node = self.doc.node(&input.id).context("component ID not found")?;
        ensure!(
            !node.style.hidden && node.props.get("disabled") != Some(&Value::Bool(true)),
            "component is hidden or disabled"
        );
        let mut ancestor = self.doc.parent(&input.id);
        while let Some(id) = ancestor {
            ensure!(
                !self.doc.node(id).is_some_and(
                    |n| n.style.hidden || n.props.get("disabled") == Some(&Value::Bool(true))
                ),
                "ancestor is hidden or disabled"
            );
            ancestor = self.doc.parent(id);
        }
        if self.game.is_some()
            && self.owner(&input.id).as_deref() == Some(self.doc.root_id())
            && let Some(hook) = node.events.get(&input.event)
            && input.event != "scroll"
        {
            return self.game_action(
                json!({"id":input.id,"event":input.event,"hook":hook,"value":input.value}),
            );
        }
        let mut edits = Vec::new();
        if input.event == "scroll" {
            let mut style = node.style.clone();
            if let Some(pixels) = input.value.as_f64() {
                style.scroll_row = 0;
                style.scroll_y = pixels;
            } else {
                ensure!(
                    node.virtual_rows.is_some(),
                    "exact row seek needs a virtual source"
                );
                style.scroll_row = input.value["row"]
                    .as_str()
                    .context("row must be a decimal string")?
                    .parse()?;
                style.scroll_y = input.value["offset"]
                    .as_f64()
                    .context("missing pixel offset")?;
            }
            if !node.events.contains_key("scroll") {
                let changes = self.doc.set_scroll(
                    input.expected_revision,
                    &input.id,
                    style.scroll_row,
                    style.scroll_y,
                )?;
                self.last_layout = None;
                self.notify();
                return Ok(serde_json::to_value(changes)?);
            }
            edits.push(Edit::Update {
                id: input.id.clone(),
                patch: NodePatch {
                    style: Some(style),
                    ..Default::default()
                },
            });
        }
        let mut next = None;
        if let Some(hook) = node.events.get(&input.event) {
            let owner = self
                .owner(&input.id)
                .context("no event source for this component")?;
            let binding = self.bindings.get_mut(&owner).unwrap();
            let context = json!({"id":input.id,"event":input.event,"hook":hook,"value":input.value,"node":node,"state":binding.state});
            let mut result = binding.program.event(context)?;
            edits.extend(
                serde_json::from_value::<Vec<Edit>>(result["edits"].take())
                    .context("invalid edits returned by event")?,
            );
            next = Some((owner, result["state"].take()));
        } else {
            ensure!(!edits.is_empty(), "component has no binding for this event");
        }
        let changes = if edits.is_empty()
            && next
                .as_ref()
                .is_some_and(|(owner, state)| self.bindings[owner].state != *state)
        {
            self.doc.touch(input.expected_revision)?
        } else {
            self.apply(EditBatch {
                expected_revision: input.expected_revision,
                edits,
            })?
        };
        if let Some((owner, state)) = next
            && let Some(binding) = self.bindings.get_mut(&owner)
        {
            binding.state = state;
        }
        self.notify();
        Ok(serde_json::to_value(changes)?)
    }
}
