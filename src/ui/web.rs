//! Bounded browser snapshots and a dependency-free semantic client.
use crate::ui::{Document, Layout};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub const INDEX_HTML: &str = include_str!("assets/index.html");
pub const CLIENT_JS: &str = include_str!("assets/client.js");
pub const STYLE_CSS: &str = include_str!("assets/style.css");

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Theme {
    /// Named palette. None preserves explicit legacy mode/accent configuration.
    #[serde(default)]
    pub preset: Option<String>,
    /// `dark` or `light` when no preset is selected.
    pub mode: String,
    /// Six-digit CSS hex color. Other CSS expressions are never evaluated.
    pub accent: String,
    pub radius: f32,
    pub density: f32,
}
impl Default for Theme {
    fn default() -> Self {
        Self {
            preset: Some("graphite".into()),
            mode: "dark".into(),
            accent: "#c1c9d6".into(),
            radius: 10.0,
            density: 1.0,
        }
    }
}

impl Theme {
    pub fn from_preset(name: &str) -> Option<Self> {
        let palette = crate::ui::theme::palette(name)?;
        Some(Self {
            preset: Some(name.into()),
            mode: if name == "paper" { "light" } else { "dark" }.into(),
            accent: palette.accent.into(),
            ..Default::default()
        })
    }

    /// Base semantic tokens. Custom mode/accent users additionally override accent.
    pub fn palette(&self) -> crate::ui::theme::Palette {
        self.preset
            .as_deref()
            .and_then(crate::ui::theme::palette)
            .unwrap_or_else(|| {
                if self.mode == "light" {
                    crate::ui::theme::LIGHT
                } else {
                    crate::ui::theme::palette("graphite").unwrap()
                }
            })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct WebConfig {
    pub title: String,
    pub theme: Theme,
}
impl Default for WebConfig {
    fn default() -> Self {
        Self {
            title: "FluxR UI".into(),
            theme: Theme::default(),
        }
    }
}

/// Only visible layout nodes and visible sparse row values cross this boundary.
/// Exact u64 row coordinates are decimal strings in the browser-facing snapshot.
/// The retained Document and MCP model continue to use typed u64 values.
pub fn snapshot(document: &Document, layout: &Layout, config: &WebConfig) -> Value {
    snapshot_with_rows(document, layout, config, |_, _| None)
}

/// Retrieve only visible uncached values from a host-owned source. The provider
/// is invoked synchronously, at most the aggregate visible-row budget times.
pub fn snapshot_with_rows(
    document: &Document,
    layout: &Layout,
    config: &WebConfig,
    mut provider: impl FnMut(&str, u64) -> Option<Value>,
) -> Value {
    let mut nodes = serde_json::Map::new();
    let visible: std::collections::BTreeSet<&str> =
        layout.items.iter().map(|item| item.id.as_str()).collect();
    let mut children: std::collections::BTreeMap<&str, Vec<&str>> =
        std::collections::BTreeMap::new();
    for item in &layout.items {
        if let Some(parent) = document.parent(&item.id) {
            if visible.contains(parent) {
                children.entry(parent).or_default().push(item.id.as_str());
            }
        }
    }
    for item in &layout.items {
        if let Some(node) = document.node(&item.id) {
            // Avoid serializing or scanning the retained child vector: layout
            // already visited and ordered precisely the visible relationships.
            let mut value = json!({"id":node.id,"kind":node.kind,"text":node.text,
                "props":node.props,"style":node.style,"events":node.events,
                "children":children.get(node.id.as_str()).map(Vec::as_slice).unwrap_or(&[]),
                "virtual_rows":node.virtual_rows});
            if node.kind == "chart" {
                value["chart"] = serde_json::to_value(crate::ui::chart::build(
                    &node.props,
                    item.rect.width,
                    item.rect.height,
                ))
                .expect("bounded finite chart geometry serializes");
            }
            value["style"]["scroll_row"] = json!(node.style.scroll_row.to_string());
            if let Some(data) = &node.virtual_rows {
                value["virtual_rows"]["row_count"] = json!(data.row_count.to_string());
            }
            nodes.insert(item.id.clone(), value);
        }
    }
    let mut frame = serde_json::to_value(layout).expect("finite layout serializes");
    // `scroll_regions` contains the effective (clamped) scroll pair. Keep exact
    // row seeks independent of JavaScript's floating point integer precision.
    if let Some(regions) = frame
        .get_mut("scroll_regions")
        .and_then(Value::as_array_mut)
    {
        for region in regions {
            for key in ["scroll_row", "max_scroll_row"] {
                if let Some(row) = region.get(key).and_then(Value::as_u64) {
                    region[key] = json!(row.to_string());
                }
            }
        }
    }
    let mut rows = serde_json::Map::new();
    let mut remaining = crate::ui::layout::MAX_FRAME_ROWS as usize;
    for (index, range) in layout.virtual_ranges.iter().enumerate() {
        let value = &mut frame["virtual_ranges"][index];
        value["start"] = json!(range.start.to_string());
        value["end"] = json!(range.end.to_string());
        value["total_rows"] = json!(range.total_rows.to_string());
        // Keep this boundary bounded even for a caller-supplied Layout.
        let count = range
            .end
            .saturating_sub(range.start)
            .min(crate::ui::layout::MAX_VISIBLE_ROWS)
            .min(remaining as u64);
        remaining -= count as usize;
        let end = range.start.saturating_add(count);
        rows.insert(
            range.id.clone(),
            Value::Array(
                (range.start..end)
                    .map(|row| {
                        let value = document
                            .row(&range.id, row)
                            .cloned()
                            .or_else(|| provider(&range.id, row));
                        json!({"index":row.to_string(),"value":value})
                    })
                    .collect(),
            ),
        );
    }
    json!({"revision":document.revision(),"root":document.root_id(),"nodes":nodes,"layout":frame,"rows":rows,"config":{"title":config.title,"theme":config.theme,"palette":config.theme.palette()}})
}

fn escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

/// A safe, readable static semantic export. The live browser uses the same model
/// through `/state` and attaches controls in `client.js`; this export has no
/// application-supplied HTML or executable event attributes.
pub fn render_html(document: &Document, layout: &Layout, config: &WebConfig) -> String {
    let mut html = format!(
        "<!doctype html><html lang=\"en\"><meta charset=\"utf-8\"><title>{}</title><body><main aria-label=\"{}\">",
        escape(&config.title),
        escape(&config.title)
    );
    for item in &layout.items {
        let Some(node) = document.node(&item.id) else {
            continue;
        };
        let label = node
            .props
            .get("label")
            .and_then(Value::as_str)
            .unwrap_or(&node.text);
        let label = escape(label);
        let id = escape(&node.id);
        let disabled = if node.props.get("disabled").and_then(Value::as_bool) == Some(true) {
            " disabled"
        } else {
            ""
        };
        match node.kind.as_str() {
            "chart" => {
                let chart = crate::ui::chart::build(&node.props, item.rect.width, item.rect.height);
                html.push_str(&format!(
                    "<figure data-node=\"{id}\"><figcaption>{label}</figcaption><p>{}</p></figure>",
                    escape(&chart.summary)
                ));
            }
            "button" | "toggle" => html.push_str(&format!(
                "<button data-node=\"{id}\" type=\"button\"{disabled}>{label}</button>"
            )),
            "input" | "textarea" | "date_picker" | "combobox" => {
                let value = escape(
                    node.props
                        .get("value")
                        .and_then(Value::as_str)
                        .unwrap_or(""),
                );
                if node.kind == "textarea" {
                    html.push_str(&format!("<label>{label}<textarea data-node=\"{id}\"{disabled}>{value}</textarea></label>"));
                } else {
                    html.push_str(&format!("<label>{label}<input data-node=\"{id}\" value=\"{value}\"{disabled}></label>"));
                }
            }
            "checkbox" | "switch" => {
                let checked = if node
                    .props
                    .get("checked")
                    .or_else(|| node.props.get("value"))
                    .and_then(Value::as_bool)
                    == Some(true)
                {
                    " checked"
                } else {
                    ""
                };
                let role = if node.kind == "switch" {
                    " role=\"switch\""
                } else {
                    ""
                };
                html.push_str(&format!("<label><input data-node=\"{id}\" type=\"checkbox\"{role}{checked}{disabled}>{label}</label>"));
            }
            "heading" => html.push_str(&format!("<h2 data-node=\"{id}\">{label}</h2>")),
            "separator" => html.push_str("<hr>"),
            "alert" => html.push_str(&format!(
                "<div data-node=\"{id}\" role=\"alert\">{label}</div>"
            )),
            _ => html.push_str(&format!(
                "<section data-node=\"{id}\" aria-label=\"{label}\">{}</section>",
                escape(&node.text)
            )),
        }
    }
    html.push_str("</main></body></html>");
    html
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{Node, NodeSpec, Rect, Style, VirtualRows, layout};
    fn spec(id: &str, kind: &str) -> NodeSpec {
        NodeSpec {
            node: Node::new(id, kind),
            children: vec![],
        }
    }
    #[test]
    fn named_themes_and_explicit_custom_config_round_trip() {
        for name in crate::ui::theme::PRESETS {
            let theme: Theme = serde_json::from_value(json!({"preset":name})).unwrap();
            assert_eq!(theme.palette(), crate::ui::theme::palette(name).unwrap());
            assert_eq!(
                Theme::from_preset(name).unwrap().preset.as_deref(),
                Some(*name)
            );
        }
        let custom: Theme =
            serde_json::from_value(json!({"mode":"light","accent":"#123456"})).unwrap();
        assert_eq!(custom.preset, None);
        assert_eq!(custom.mode, "light");
        assert_eq!(custom.accent, "#123456");
        assert_eq!(
            serde_json::from_value::<Theme>(serde_json::to_value(&custom).unwrap()).unwrap(),
            custom
        );
        assert_eq!(Theme::default().preset.as_deref(), Some("graphite"));
        assert!(Theme::from_preset("unknown").is_none());
    }
    #[test]
    fn snapshot_projects_shared_chart_without_changing_retained_props() {
        let mut root = spec("root", "page");
        let mut child = spec("prices", "chart");
        child.node.props = json!({"chart_type":"multi_line","series":[{"name":"a","points":[1,2]},{"name":"b","points":[3,4]}]}).as_object().unwrap().clone();
        let expected = child.node.props.clone();
        root.children.push(child);
        let doc = Document::from_tree(root).unwrap();
        let frame = layout(&doc, Rect::new(0.0, 0.0, 400.0, 300.0)).unwrap();
        let view = snapshot(&doc, &frame, &WebConfig::default());
        assert_eq!(view["nodes"]["prices"]["props"], json!(expected));
        let chart: crate::ui::chart::Chart =
            serde_json::from_value(view["nodes"]["prices"]["chart"].clone()).unwrap();
        assert_eq!(chart.sampled_points, 4);
        assert_eq!(chart.series, vec!["a", "b"]);
        assert!(chart.summary.contains("2 series"));
        assert!(render_html(&doc, &frame, &WebConfig::default()).contains("2 series"));
    }
    #[test]
    fn static_export_escapes_text_and_uses_labelled_native_controls() {
        let mut root = spec("root", "page");
        let mut child = spec("x\" onclick=\"bad", "switch");
        child.node.text = "<script>alert('x')</script>".into();
        child.node.props.insert("checked".into(), json!(true));
        root.children.push(child);
        let doc = Document::from_tree(root).unwrap();
        let frame = layout(&doc, Rect::new(0.0, 0.0, 400.0, 300.0)).unwrap();
        let html = render_html(&doc, &frame, &WebConfig::default());
        assert!(html.contains("type=\"checkbox\" role=\"switch\" checked"));
        assert!(html.contains("&lt;script&gt;"));
        assert!(!html.contains("<script>"));
        assert!(!html.contains("\" onclick=\""));
    }
    #[test]
    fn snapshot_omits_offscreen_nodes_and_materializes_only_visible_rows() {
        let mut root = spec("root", "page");
        let mut list = spec("list", "virtual_list");
        list.node.style = Style {
            height: Some(100.0),
            ..Default::default()
        };
        list.node.virtual_rows = Some(VirtualRows {
            row_count: u64::MAX,
            row_height: 20.0,
            overscan: 1,
        });
        let mut hidden = spec("hidden", "text");
        hidden.node.style.hidden = true;
        root.children = vec![list, hidden];
        let doc = Document::from_tree(root).unwrap();
        let frame = layout(&doc, Rect::new(0.0, 0.0, 400.0, 300.0)).unwrap();
        let view = snapshot(&doc, &frame, &WebConfig::default());
        assert!(view["nodes"].get("hidden").is_none());
        assert_eq!(
            view["layout"]["virtual_ranges"][0]["total_rows"],
            u64::MAX.to_string()
        );
        assert!(view["rows"]["list"].as_array().unwrap().len() <= 7);
        assert!(view.to_string().len() < 5000);
    }

    #[test]
    fn snapshot_preserves_visible_topology_without_offscreen_child_vectors() {
        let mut root = spec("root", "container");
        for index in 0..400 {
            let mut child = spec(&format!("child_{index}"), "text");
            child.node.style.height = Some(40.0);
            root.children.push(child);
        }
        let doc = Document::from_tree(root).unwrap();
        let frame = layout(&doc, Rect::new(0.0, 0.0, 400.0, 100.0)).unwrap();
        let view = snapshot(&doc, &frame, &WebConfig::default());
        assert_eq!(
            view["nodes"]["root"]["children"],
            json!(["child_0", "child_1", "child_2"])
        );
        assert_eq!(view["nodes"].as_object().unwrap().len(), 4);
        for item in &frame.items {
            let node = doc.node(&item.id).unwrap();
            let mut expected = serde_json::to_value(node).unwrap();
            expected["children"] = json!(
                node.children
                    .iter()
                    .filter(|id| frame.item(id).is_some())
                    .collect::<Vec<_>>()
            );
            expected["style"]["scroll_row"] = json!(node.style.scroll_row.to_string());
            assert_eq!(view["nodes"][&item.id], expected);
        }
        assert!(view.to_string().len() < 5000);
    }
}
