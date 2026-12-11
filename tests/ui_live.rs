use fluxr::ui::{Edit, EditBatch, RowEdit, live::LiveUi};
use serde_json::json;

#[test]
fn local_application_size_and_injected_size_have_separate_bounds() {
    use fluxr::ui::language::{CheckedUiProgram, MAX_APPLICATION_SOURCE_BYTES, MAX_SOURCE_BYTES};
    let mut source = include_str!("ui/counter2d.fluxr").to_owned();
    source.push_str(&" ".repeat(MAX_SOURCE_BYTES - source.len()));
    assert!(CheckedUiProgram::compile(&source).is_ok());
    source.push(' ');
    assert!(CheckedUiProgram::compile(&source).is_err());
    source.push_str(&" ".repeat(MAX_APPLICATION_SOURCE_BYTES - source.len()));
    let mut app = LiveUi::from_source(&source).unwrap();
    assert!(
        app.rebind(0, "counter".into(), &source, json!(null))
            .is_err()
    );
    source.push(' ');
    assert!(LiveUi::from_source(&source).is_err());
}

#[test]
fn typed_application_checks_its_abi_and_reports_atomic_hud_changes() {
    use fluxr::ui::live::{UiEvent, game::FrameInput};
    let source = include_str!("ui/counter2d.fluxr");
    let mut invalid = LiveUi::from_source(
        &source.replace("mouse_x float mouse_y float", "mouse_y float mouse_x float"),
    )
    .unwrap();
    assert!(
        invalid
            .start_game()
            .unwrap_err()
            .to_string()
            .contains("Input")
    );
    let mut app = LiveUi::from_source(source).unwrap();
    app.start_game().unwrap();
    let first = app.document().revision();
    app.step_game(FrameInput::default()).unwrap();
    assert_eq!(app.document().revision(), first);
    let event = || UiEvent {
        expected_revision: first,
        id: "counter".into(),
        event: "click".into(),
        value: json!(null),
    };
    let change = app.event(event()).unwrap();
    assert_eq!(change["changed"], json!(["counter"]));
    assert_eq!(change["removed"], json!([]));
    assert_eq!(change["revision"], first + 1);
    assert_eq!(app.document().node("counter").unwrap().text, "1");
    assert!(app.event(event()).is_err());
    assert_eq!(app.document().revision(), first + 1);
}

#[test]
fn named_2d_tests_have_independent_invocations_and_identify_failures() {
    let source = include_str!("ui/counter2d.fluxr");
    let run = |checks: &str| {
        let mut ui = LiveUi::from_source(&format!("{source}\n{checks}"))?;
        ui.start_game()?;
        ui.test_game()
    };
    assert_eq!(
        run("pub game_test 0 bool ret true\npub game_test_projection 0 bool ret true").unwrap(),
        2
    );
    assert!(
        run("pub game_test_first 0 bool ret true\npub game_test_second 0 bool ret false")
            .unwrap_err()
            .to_string()
            .contains("game_test_second")
    );
    assert!(run("pub game_test_wrong 0 int ret 1").is_err());
    let many: String = (0..65)
        .map(|i| format!("pub game_test_{i} 0 bool ret true\n"))
        .collect();
    assert!(run(&many).unwrap_err().to_string().contains("at most 64"));
}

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

#[test]
fn desktop_scroll_reuses_intrinsics_and_rebuilds_after_geometry_edits() {
    use fluxr::ui::{NodePatch, Rect, layout, live::UiEvent};
    let mut ui = LiveUi::from_source(include_str!("../examples/ui/trading.fluxr")).unwrap();
    let r = Rect::new(0.0, 44.0, 1000.0, 630.0);
    for mode in [0, 1, 2, 3, 4, 5] {
        let rect = if mode == 4 {
            Rect { width: 360.0, ..r }
        } else {
            r
        };
        if mode == 2 {
            let mut style = ui.document().node("desk-summary").unwrap().style.clone();
            style.hidden = true;
            ui.apply(EditBatch {
                expected_revision: ui.document().revision(),
                edits: vec![Edit::Update {
                    id: "desk-summary".into(),
                    patch: NodePatch {
                        style: Some(style),
                        ..Default::default()
                    },
                }],
            })
            .unwrap();
        }
        ui.event(UiEvent {
            expected_revision: ui.document().revision(),
            id: "trading-desk".into(),
            event: "scroll".into(),
            value: json!(mode * 160),
        })
        .unwrap();
        assert_eq!(
            ui.frame_layout(rect).unwrap(),
            layout(ui.document(), rect).unwrap()
        );
    }
}

#[test]
fn northstar_switches_charts_and_rolls_live_data_without_resetting_agent_props() {
    use fluxr::ui::{NodePatch, live::UiEvent};
    let mut ui = LiveUi::from_source(include_str!("../examples/ui/trading.fluxr")).unwrap();
    for kind in [
        "line",
        "candlestick",
        "ohlc",
        "bar",
        "volume",
        "area",
        "scatter",
        "heatmap",
        "multi_line",
    ] {
        ui.event(UiEvent {
            expected_revision: ui.document().revision(),
            id: "chart-mode".into(),
            event: "change".into(),
            value: json!(kind),
        })
        .unwrap();
        let state = ui.view(1280, 720).unwrap();
        assert_eq!(state["nodes"]["price-chart"]["chart"]["chart_type"], kind);
        assert!(
            state["nodes"]["price-chart"]["chart"]["sampled_points"]
                .as_u64()
                .unwrap()
                >= 6
        );
    }
    ui.apply(EditBatch {
        expected_revision: ui.document().revision(),
        edits: vec![Edit::Update {
            id: "price-chart".into(),
            patch: NodePatch {
                merge_props: Some(
                    serde_json::from_value(json!({"max_marks":12,"chart_type":"volume"})).unwrap(),
                ),
                ..Default::default()
            },
        }],
    })
    .unwrap();
    for _ in 0..96 {
        ui.event(UiEvent {
            expected_revision: ui.document().revision(),
            id: "next-quote".into(),
            event: "click".into(),
            value: serde_json::Value::Null,
        })
        .unwrap();
    }
    let p = &ui.document().node("price-chart").unwrap().props;
    assert_eq!(p["chart_type"], "volume");
    assert_eq!(p["max_marks"], 12);
    assert_eq!(p["points"].as_array().unwrap().len(), 64);
    assert_eq!(p["candles"].as_array().unwrap().len(), 12);
    assert_eq!(p["cells"].as_array().unwrap().len(), 24);
}
