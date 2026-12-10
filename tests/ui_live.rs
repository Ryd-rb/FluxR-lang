use fluxr::ui::{Edit, EditBatch, RowEdit, live::LiveUi};
use serde_json::json;

#[test]
fn virtual_table_reserves_its_column_header_above_the_scroll_window() {
    use fluxr::ui::{Document, Node, Rect, VirtualRows, layout};
    let mut table = Node::new("quotes", "data_table");
    table.virtual_rows = Some(VirtualRows {
        row_count: 1_000_000,
        row_height: 20.0,
        overscan: 0,
    });
    let doc = Document::new(table).unwrap();
    let frame = layout(&doc, Rect::new(0.0, 0.0, 600.0, 132.0)).unwrap();
    assert_eq!(frame.virtual_ranges[0].offset_y, 32.0);
    assert_eq!(frame.virtual_ranges[0].end, 5);
    assert_eq!(frame.scroll_regions[0].viewport_height, 100.0);
}

#[test]
fn data_updates_reuse_geometry_but_views_read_current_values() {
    let source = include_str!("../examples/ui/depth-monitor.fluxr");
    let mut ui = LiveUi::from_source(source).unwrap();
    let revision = ui
        .set_row_provider(0, |_, row| Some(json!([row, "live"])))
        .unwrap();
    let first = ui.view(1000, 700).unwrap();
    let index = first["rows"]["depth"][0]["index"]
        .as_str()
        .unwrap()
        .parse::<u64>()
        .unwrap();
    assert_eq!(first["rows"]["depth"][0]["value"], json!([index, "live"]));
    let change = ui
        .apply(EditBatch {
            expected_revision: revision,
            edits: vec![Edit::SetRows {
                id: "depth".into(),
                rows: vec![RowEdit {
                    index,
                    value: Some(json!([index, "new"])),
                }],
            }],
        })
        .unwrap();
    let second = ui.view(1000, 700).unwrap();
    assert_eq!(second["layout"]["revision"], change.revision);
    assert_eq!(first["layout"]["items"], second["layout"]["items"]);
    assert_eq!(second["rows"]["depth"][0]["value"], json!([index, "new"]));
    let patch = serde_json::from_value(json!({"style":{"height":52,"scroll_row":3000}})).unwrap();
    ui.apply(EditBatch {
        expected_revision: change.revision,
        edits: vec![Edit::Update {
            id: "depth".into(),
            patch,
        }],
    })
    .unwrap();
    let moved = ui.view(400, 500).unwrap();
    assert_eq!(moved["layout"]["viewport"]["width"].as_f64(), Some(400.0));
    assert_ne!(
        first["layout"]["virtual_ranges"],
        moved["layout"]["virtual_ranges"]
    );
    assert!(moved["rows"]["depth"].as_array().unwrap().len() <= 6);
}

#[test]
fn a_native_hud_button_runs_its_checked_handler() {
    use fluxr::ui::live::UiEvent;
    let mut app = LiveUi::from_source(include_str!("../examples/ui/native-hud/hud.fluxr")).unwrap();
    app.event(UiEvent {
        expected_revision: 0,
        id: "beacon".into(),
        event: "click".into(),
        value: serde_json::Value::Null,
    })
    .unwrap();
    assert_eq!(
        app.document().node("signal").unwrap().text,
        "Beacon transmitting"
    );
}
