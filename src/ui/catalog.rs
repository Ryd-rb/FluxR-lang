//! Built-in semantic components. These are native FluxR controls inspired by the
//! composition and theme-token conventions of shadcn/ui, not a React binding.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// A component's public contract. Custom entries render as safe containers;
/// applications supply behavior through the same retained event hooks.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComponentDefinition {
    pub name: String,
    pub category: String,
    pub semantic: String,
    pub events: Vec<String>,
    /// `control`, `display`, or `composition`; compositions make no promise of
    /// unimplemented domain behavior (for example execution or drag resizing).
    pub implementation: String,
    pub description: String,
    pub supported_props: Vec<String>,
    /// A valid nested NodeSpec that agents can insert and customize.
    pub example: serde_json::Value,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Registry {
    entries: BTreeMap<String, ComponentDefinition>,
}

impl Default for Registry {
    fn default() -> Self {
        Self {
            entries: builtin_components()
                .into_iter()
                .map(|d| (d.name.clone(), d))
                .collect(),
        }
    }
}

impl Registry {
    pub fn get(&self, name: &str) -> Option<&ComponentDefinition> {
        self.entries.get(name)
    }
    pub fn iter(&self) -> impl Iterator<Item = &ComponentDefinition> {
        self.entries.values()
    }
    /// Register a component contract. Arbitrary HTML, scripts and DOM attributes
    /// are deliberately outside the registry's data format.
    pub fn register(&mut self, definition: ComponentDefinition) -> Result<(), String> {
        if !valid_name(&definition.name) || definition.events.iter().any(|e| !valid_name(e)) {
            return Err(
                "component and event names must be lowercase ASCII tokens (1..=64 bytes)".into(),
            );
        }
        if self.entries.contains_key(&definition.name) {
            return Err("component already registered".into());
        }
        self.entries.insert(definition.name.clone(), definition);
        Ok(())
    }
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
}

/// Default controls and useful application compositions. Event names are passed
/// to `Node.events` (for example `change` or `click`).
pub fn builtin_components() -> Vec<ComponentDefinition> {
    let definitions: &[(&str, &str, &str, &[&str])] = &[
        ("page", "layout", "main", &[]),
        ("container", "layout", "group", &[]),
        ("row", "layout", "group", &[]),
        ("column", "layout", "group", &[]),
        ("grid", "layout", "group", &[]),
        ("stack", "layout", "group", &[]),
        ("card", "layout", "region", &[]),
        ("sidebar", "navigation", "navigation", &[]),
        ("navigation", "navigation", "navigation", &[]),
        ("breadcrumb", "navigation", "navigation", &[]),
        ("pagination", "navigation", "navigation", &["change"]),
        ("separator", "display", "separator", &[]),
        ("scroll_area", "layout", "region", &["scroll"]),
        ("resizable", "layout", "group", &[]),
        ("text", "display", "text", &[]),
        ("heading", "display", "heading", &[]),
        ("label", "forms", "label", &[]),
        ("kbd", "display", "text", &[]),
        ("badge", "display", "status", &[]),
        ("avatar", "display", "img", &[]),
        ("skeleton", "display", "status", &[]),
        ("spinner", "display", "status", &[]),
        ("empty", "display", "status", &[]),
        ("button", "forms", "button", &["click"]),
        ("button_group", "forms", "group", &[]),
        ("toggle", "forms", "button", &["change"]),
        ("toggle_group", "forms", "group", &["change"]),
        ("input", "forms", "textbox", &["input", "change", "submit"]),
        ("textarea", "forms", "textbox", &["input", "change"]),
        ("checkbox", "forms", "checkbox", &["change"]),
        ("switch", "forms", "switch", &["change"]),
        ("radio_group", "forms", "radiogroup", &["change"]),
        ("select", "forms", "combobox", &["change"]),
        ("combobox", "forms", "combobox", &["input", "change"]),
        ("slider", "forms", "slider", &["input", "change"]),
        ("date_picker", "forms", "textbox", &["change"]),
        ("calendar", "forms", "group", &["change"]),
        ("field", "forms", "group", &[]),
        ("form", "forms", "form", &["submit"]),
        ("progress", "feedback", "progressbar", &[]),
        ("alert", "feedback", "alert", &[]),
        ("toast", "feedback", "status", &["dismiss"]),
        ("tooltip", "overlay", "tooltip", &[]),
        ("dialog", "overlay", "dialog", &["open", "close"]),
        ("alert_dialog", "overlay", "alertdialog", &["open", "close"]),
        ("sheet", "overlay", "dialog", &["open", "close"]),
        ("drawer", "overlay", "dialog", &["open", "close"]),
        ("popover", "overlay", "group", &["open", "close"]),
        (
            "dropdown_menu",
            "overlay",
            "menu",
            &["change", "open", "close"],
        ),
        (
            "context_menu",
            "overlay",
            "menu",
            &["change", "open", "close"],
        ),
        ("menubar", "navigation", "menubar", &[]),
        ("command", "navigation", "search", &["input", "change"]),
        ("tabs", "navigation", "tablist", &["change"]),
        ("accordion", "layout", "group", &["change"]),
        ("collapsible", "layout", "group", &["change"]),
        ("table", "data", "table", &["sort", "select"]),
        ("data_table", "data", "table", &["sort", "select"]),
        ("virtual_list", "data", "list", &["scroll", "select"]),
        ("chart", "data", "figure", &[]),
        ("stat", "data", "group", &[]),
        ("order_book", "trading", "table", &["sort", "select"]),
        ("price_ticker", "trading", "status", &[]),
        ("trade_ticket", "trading", "form", &["submit"]),
        ("position_table", "trading", "table", &["sort", "select"]),
        ("hud", "game", "region", &[]),
        ("health_bar", "game", "meter", &[]),
        ("inventory", "game", "grid", &["select"]),
        ("crosshair", "game", "img", &[]),
        ("minimap", "game", "figure", &[]),
        ("scoreboard", "game", "table", &["sort", "select"]),
        ("hotbar", "game", "toolbar", &["select"]),
    ];
    definitions.iter().map(|(name, category, semantic, events)| {
        let composition = matches!(*name,"page"|"container"|"row"|"column"|"grid"|"stack"|"card"|"sidebar"|"navigation"|"breadcrumb"|"resizable"|"button_group"|"menubar"|"field"|"form"|"trade_ticket"|"hud"|"scroll_area");
        let description = match *name {
            "resizable" => "Layout composition only; no drag-resize gesture is implemented.",
            "grid" => "Layout composition; Style row/column/overlay determines child placement.",
            "trade_ticket" => "Labelled form composition with submit hook; no broker or order execution behavior.",
            "form" => "Labelled form composition; include a button child with props.type=submit to activate the form submit hook.",
            "order_book" | "position_table" | "scoreboard" => "Semantic sortable table using supplied columns and rows; select hook receives index and row.",
            "context_menu" | "dropdown_menu" => "Native details action list; explicit button activation, not a right-click or ARIA menu implementation.",
            "calendar" | "date_picker" => "Native browser date control, including its platform calendar picker.",
            "avatar" => "Accessible initials avatar; remote image loading is not supported.",
            "chart" => "Live chart. chart_type accepts line, candlestick, ohlc, bar, volume, area, scatter, heatmap or multi_line. Use points, cells or named series; max_marks bounds display detail.",
            "minimap" => "Accessible labelled schematic of supplied x/y points in percent coordinates.",
            "virtual_list" => "Only visible source rows are materialized; scroll uses exact u64 row seeks and bounded native scrollbar geometry.",
            "tabs" => "Keyboard-selectable tab strip; child props.tab matches selected value to show a panel.",
            "toast" => "Status message with explicit dismiss hook; lifetime belongs to application state.",
            _ if composition => "Retained semantic layout composition; children, Style, and application event hooks define behavior.",
            _ => "Native semantic control or safe display; event hooks execute in the checked application host.",
        };
        // Allowlisted subtree tokens, never arbitrary CSS: surface, foreground,
        // border, accent (hex); radius; font_family (system/serif/mono);
        // font_size, font_weight, text_align, opacity.
        let mut props = vec!["label","description","disabled","variant","appearance"];
        match *name {
            "input"|"textarea"|"combobox"|"date_picker"|"calendar" => props.extend(["value","placeholder","required","invalid","type","min","max","step","maxLength"]),
            "button" => props.push("type"),
            "checkbox"|"switch" => props.extend(["checked","value"]),
            "slider"|"progress"|"health_bar" => props.extend(["value","min","max","step"]),
            "select"|"tabs"|"radio_group"|"toggle_group"|"inventory"|"hotbar"|"command"|"dropdown_menu"|"context_menu" => props.extend(["value","options"]),
            "table"|"data_table"|"order_book"|"position_table"|"scoreboard" => props.extend(["columns","rows"]),
            "chart" => props.extend(["chart_type","points","candles","series","cells","max_marks"]),
            "minimap" => props.push("points"),
            "dialog"|"alert_dialog"|"sheet"|"drawer" => props.extend(["open","trigger"]),
            "accordion"|"collapsible" => props.push("items"),
            "pagination" => props.extend(["pages","value","options"]),
            "heading" => props.push("level"),
            "toggle"|"stat"|"price_ticker" => props.push("value"),
            _ => {},
        }
        if *name == "combobox" { props.push("options"); }
        let example_props = match *name {
            "select"|"tabs"|"radio_group"|"toggle_group"|"inventory"|"hotbar"|"command"|"dropdown_menu"|"context_menu" => serde_json::json!({"options":[{"label":"First","value":"first"},{"label":"Second","value":"second"}],"value":"first"}),
            "table"|"data_table"|"order_book"|"position_table"|"scoreboard" => serde_json::json!({"columns":[{"key":"name","label":"Name"},{"key":"value","label":"Value"}],"rows":[{"name":"Example","value":42}]}),
            "chart" => serde_json::json!({"points":[2,4,3,7,5,8]}),
            "minimap" => serde_json::json!({"points":[{"x":50,"y":50},{"x":20,"y":30}]}),
            "slider"|"progress"|"health_bar" => serde_json::json!({"value":65,"max":100}),
            "input"|"textarea"|"combobox" => serde_json::json!({"value":"","placeholder":"Enter a value"}),
            "stat"|"price_ticker" => serde_json::json!({"value":"1,234","description":"+2.4% today"}),
            _ => serde_json::json!({}),
        };
        let semantic = match *name { "resizable"|"grid"|"inventory"|"hotbar"|"dropdown_menu"|"context_menu"|"menubar" => "group", "label" => "text", _ => semantic };
        let mut example = serde_json::json!({"node":{"id":format!("example_{name}"),"kind":name,"text":name.replace('_'," "),"props":example_props},"children":[]});
        if *name == "virtual_list" { example["node"]["virtual_rows"] = serde_json::json!({"row_count":1000000,"row_height":24,"overscan":2}); }
        ComponentDefinition {
            name: (*name).into(), category: (*category).into(), semantic: semantic.into(),
            // Raw hooks observe this node, preserve native defaults, and never
            // synthesize extra click/change activations. Continuous events use
            // a bounded queue with latest-value coalescing.
            events: events.iter().copied().chain(["focus","blur","key","pointer"]).map(str::to_owned).collect(),
            implementation: if composition {"composition"} else if events.is_empty() {"display"} else {"control"}.into(),
            description:description.into(), supported_props:props.into_iter().map(str::to_owned).collect(), example,
        }
    }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn default_registry_has_unique_semantic_controls_and_domain_compositions() {
        let all = builtin_components();
        let registry = Registry::default();
        assert_eq!(registry.iter().count(), all.len());
        assert!(all.len() >= 60);
        for definition in all {
            assert!(valid_name(&definition.name));
        }
        assert_eq!(registry.get("switch").unwrap().semantic, "switch");
        assert!(
            registry
                .get("dialog")
                .unwrap()
                .events
                .contains(&"open".into())
        );
        assert!(registry.get("order_book").is_some());
        assert!(registry.get("health_bar").is_some());
    }
    #[test]
    fn custom_registry_rejects_duplicate_and_unsafe_names() {
        let mut registry = Registry::default();
        let mut definition = registry.get("card").unwrap().clone();
        definition.name = "custom_panel".into();
        registry.register(definition.clone()).unwrap();
        assert!(registry.register(definition.clone()).is_err());
        definition.name = "<script>".into();
        assert!(registry.register(definition).is_err());
    }
}
