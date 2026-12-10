use fluxr::ui::*;
use serde_json::json;

fn document() -> Document {
    let mut list = Node::new("list", "virtual_list");
    list.style.height = Some(120.0);
    list.virtual_rows = Some(VirtualRows {
        row_count: 1_000_000,
        row_height: 20.0,
        overscan: 2,
    });
    Document::from_tree(NodeSpec {
        node: Node::new("root", "column"),
        children: vec![NodeSpec {
            node: list,
            children: vec![],
        }],
    })
    .unwrap()
}
fn apply(doc: &mut Document, edits: Vec<Edit>) -> ChangeSet {
    doc.apply(EditBatch {
        expected_revision: doc.revision(),
        edits,
    })
    .unwrap()
}
fn write(index: u64, value: &str) -> Edit {
    Edit::SetRows {
        id: "list".into(),
        rows: vec![RowEdit {
            index,
            value: Some(json!(value)),
        }],
    }
}

#[test]
fn failed_batch_preserves_topology_data_and_revision() {
    let mut doc = document();
    apply(&mut doc, vec![write(5, "old")]);
    let before = serde_json::to_value(&doc).unwrap();
    assert!(
        doc.apply(EditBatch {
            expected_revision: doc.revision(),
            edits: vec![
                write(5, "new"),
                Edit::Remove {
                    id: "missing".into()
                }
            ]
        })
        .is_err()
    );
    assert_eq!(serde_json::to_value(&doc).unwrap(), before);
    assert_eq!(doc.row("list", 5), Some(&json!("old")));
    assert!(doc.touch(0).is_err());
}

#[test]
fn sparse_rows_do_not_allocate_the_source_and_layout_is_bounded() {
    let mut doc = document();
    apply(&mut doc, vec![write(999_999, "last")]);
    assert_eq!(doc.cached_row_count("list"), 1);
    let result = layout(&doc, Viewport::new(0.0, 0.0, 800.0, 600.0)).unwrap();
    let range = &result.virtual_ranges[0];
    assert_eq!((range.start, range.end), (0, 8));
    assert_eq!(result.items.len(), 2);
    assert!(serde_json::to_string(&doc).unwrap().len() < 2000);
}

#[test]
fn intermediate_shrink_and_clear_discard_old_and_staged_rows() {
    let mut doc = document();
    apply(&mut doc, vec![write(9, "cached")]);
    apply(
        &mut doc,
        vec![
            write(8, "staged"),
            Edit::ResizeRows {
                id: "list".into(),
                row_count: 5,
            },
            Edit::ResizeRows {
                id: "list".into(),
                row_count: 1_000_000,
            },
        ],
    );
    assert_eq!(doc.cached_row_count("list"), 0);
    apply(&mut doc, vec![write(9, "cached")]);
    apply(
        &mut doc,
        vec![
            write(8, "staged"),
            Edit::Update {
                id: "list".into(),
                patch: NodePatch {
                    clear_virtual_rows: true,
                    ..Default::default()
                },
            },
            Edit::Update {
                id: "list".into(),
                patch: NodePatch {
                    virtual_rows: Some(VirtualRows::default()),
                    ..Default::default()
                },
            },
        ],
    );
    assert_eq!(doc.cached_row_count("list"), 0);
}

#[test]
fn removal_and_id_reuse_retire_handlers_and_row_cache() {
    let mut doc = document();
    apply(&mut doc, vec![write(4, "cached")]);
    let replacement = doc.node("list").unwrap().clone();
    let result = apply(
        &mut doc,
        vec![
            write(3, "staged"),
            Edit::Remove { id: "list".into() },
            Edit::Insert {
                parent: "root".into(),
                index: None,
                node: replacement,
            },
        ],
    );
    assert_eq!(result.retired, vec!["list"]);
    assert!(result.removed.is_empty());
    assert_eq!(doc.cached_row_count("list"), 0);
}

#[test]
fn exact_large_row_seek_keeps_local_geometry_precise() {
    let mut doc = document();
    let exact = 9_007_199_254_740_999u64;
    let mut style = doc.node("list").unwrap().style.clone();
    style.scroll_row = exact;
    style.scroll_y = 5.0;
    apply(
        &mut doc,
        vec![Edit::Update {
            id: "list".into(),
            patch: NodePatch {
                style: Some(style),
                virtual_rows: Some(VirtualRows {
                    row_count: u64::MAX,
                    row_height: 20.0,
                    overscan: 2,
                }),
                ..Default::default()
            },
        }],
    );
    let result = layout(&doc, Viewport::new(0.0, 0.0, 800.0, 600.0)).unwrap();
    let range = &result.virtual_ranges[0];
    assert_eq!(range.start, exact - 2);
    assert_eq!(range.offset_y, -45.0);
    assert!(range.end - range.start <= 4096);
}

#[test]
fn subtree_insert_move_cycle_rejection_and_relayout() {
    let mut doc = document();
    apply(
        &mut doc,
        vec![Edit::InsertTree {
            parent: "root".into(),
            index: Some(0),
            tree: NodeSpec {
                node: Node::new("group", "column"),
                children: vec![NodeSpec {
                    node: Node::new("button", "button"),
                    children: vec![],
                }],
            },
        }],
    );
    assert_eq!(doc.descendants("group"), vec!["group", "button"]);
    let old = layout(&doc, Viewport::new(0.0, 0.0, 400.0, 600.0)).unwrap();
    apply(
        &mut doc,
        vec![Edit::Move {
            id: "list".into(),
            parent: "root".into(),
            index: Some(0),
        }],
    );
    let new = layout(&doc, Viewport::new(0.0, 0.0, 400.0, 600.0)).unwrap();
    assert_ne!(
        old.item("list").unwrap().rect.y,
        new.item("list").unwrap().rect.y
    );
    assert!(
        doc.apply(EditBatch {
            expected_revision: doc.revision(),
            edits: vec![Edit::Move {
                id: "group".into(),
                parent: "button".into(),
                index: None
            }]
        })
        .is_err()
    );
    assert_eq!(doc.parent("group"), Some("root"));
}

#[test]
fn geometry_clips_hidden_nodes_and_shares_remaining_row_width() {
    let mut root = Node::new("root", "row");
    root.style.layout = LayoutMode::Row;
    root.style.padding = 10.0;
    root.style.gap = 5.0;
    let mut fixed = Node::new("fixed", "button");
    fixed.style.width = Some(30.0);
    let mut hidden = Node::new("hidden", "button");
    hidden.style.hidden = true;
    let doc = Document::from_tree(NodeSpec {
        node: root,
        children: vec![fixed, Node::new("auto", "button"), hidden]
            .into_iter()
            .map(|node| NodeSpec {
                node,
                children: vec![],
            })
            .collect(),
    })
    .unwrap();
    let output = layout(&doc, Viewport::new(0.0, 0.0, 600.0, 50.0)).unwrap();
    assert_eq!(output.item("auto").unwrap().rect.width, 545.0);
    assert!(output.item("hidden").is_none());
    assert_eq!(output.hit_test(50.0, 20.0), Some("auto"));
    assert_eq!(output.hit_test(f32::NAN, 20.0), None);
    assert!(layout(&doc, Viewport::new(0.0, 0.0, f32::NAN, 20.0)).is_err());
}

#[test]
fn unknown_wire_fields_are_rejected_and_touch_advances_revision() {
    assert!(serde_json::from_value::<Style>(json!({"widht":100})).is_err());
    assert!(serde_json::from_value::<EditBatch>(json!({"expected_revision":0,"edits":[{"op":"update","id":"root","patch":{"stlye":{}}}]})).is_err());
    let mut doc = document();
    assert_eq!(doc.touch(0).unwrap().revision, 1);
}

#[test]
fn intrinsic_cards_stack_on_narrow_viewports_and_actions_remain_reachable() {
    let mut grid = Node::new("grid", "row");
    grid.style.layout = LayoutMode::Row;
    grid.style.gap = 16.0;
    let cards = (0..3)
        .map(|i| {
            let mut node = Node::new(format!("card{i}"), "card");
            node.style.padding = 16.0;
            node.style.gap = 8.0;
            NodeSpec {
                node,
                children: vec![
                    NodeSpec {
                        node: Node {
                            text: "A useful card title".into(),
                            ..Node::new(format!("title{i}"), "text")
                        },
                        children: vec![],
                    },
                    NodeSpec {
                        node: Node::new(format!("action{i}"), "button"),
                        children: vec![],
                    },
                ],
            }
        })
        .collect();
    let mut doc = Document::from_tree(NodeSpec {
        node: Node::new("root", "column"),
        children: vec![NodeSpec {
            node: grid,
            children: cards,
        }],
    })
    .unwrap();
    let desktop = layout(&doc, Viewport::new(0.0, 0.0, 1200.0, 600.0)).unwrap();
    for i in 0..3 {
        assert!(desktop.item(&format!("action{i}")).is_some());
    }
    let narrow = layout(&doc, Viewport::new(0.0, 0.0, 320.0, 160.0)).unwrap();
    assert!(narrow.item("card0").unwrap().rect.height >= 96.0);
    let region = narrow
        .scroll_regions
        .iter()
        .find(|r| r.id == "root")
        .unwrap();
    assert!(region.max_scroll_y > 0.0);
    let mut style = doc.node("root").unwrap().style.clone();
    style.scroll_y = region.max_scroll_y;
    apply(
        &mut doc,
        vec![Edit::Update {
            id: "root".into(),
            patch: NodePatch {
                style: Some(style),
                ..Default::default()
            },
        }],
    );
    let scrolled = layout(&doc, Viewport::new(0.0, 0.0, 320.0, 160.0)).unwrap();
    assert!(scrolled.item("action2").is_some());
    apply(
        &mut doc,
        vec![
            Edit::Remove { id: "card1".into() },
            Edit::Remove { id: "card2".into() },
        ],
    );
    let shrunk = layout(&doc, Viewport::new(0.0, 0.0, 320.0, 160.0)).unwrap();
    assert_eq!(
        shrunk
            .scroll_regions
            .iter()
            .find(|r| r.id == "root")
            .unwrap()
            .scroll_y,
        0.0
    );
    assert!(shrunk.item("action0").is_some());
}

#[test]
fn virtual_scroll_clamps_after_count_and_viewport_changes() {
    let mut doc = document();
    let mut style = doc.node("list").unwrap().style.clone();
    style.scroll_row = 999_999;
    apply(
        &mut doc,
        vec![Edit::Update {
            id: "list".into(),
            patch: NodePatch {
                style: Some(style),
                ..Default::default()
            },
        }],
    );
    let first = layout(&doc, Viewport::new(0.0, 0.0, 800.0, 600.0)).unwrap();
    assert_eq!(first.scroll_regions[0].scroll_row, 999_994);
    apply(
        &mut doc,
        vec![Edit::ResizeRows {
            id: "list".into(),
            row_count: 2,
        }],
    );
    let shrunk = layout(&doc, Viewport::new(0.0, 0.0, 800.0, 600.0)).unwrap();
    assert_eq!(shrunk.scroll_regions[0].scroll_row, 0);
    assert_eq!(
        (shrunk.virtual_ranges[0].start, shrunk.virtual_ranges[0].end),
        (0, 2)
    );
}

#[test]
fn aggregate_virtual_row_output_is_bounded() {
    let mut root = Node::new("root", "overlay");
    root.style.layout = LayoutMode::Overlay;
    let children = (0..17)
        .map(|i| {
            let mut node = Node::new(format!("list{i}"), "virtual_list");
            node.virtual_rows = Some(VirtualRows {
                row_count: 1_000_000,
                row_height: 1.0,
                overscan: 0,
            });
            NodeSpec {
                node,
                children: vec![],
            }
        })
        .collect();
    let doc = Document::from_tree(NodeSpec {
        node: root,
        children,
    })
    .unwrap();
    assert_eq!(
        layout(&doc, Viewport::new(0.0, 0.0, 1000.0, 1_000_000.0)),
        Err(LayoutError::VirtualRowLimit)
    );
}

#[test]
fn titled_containers_reserve_the_shared_header_and_fields_fit_their_labels() {
    let mut card = Node::new("card", "card");
    card.text = "Panel title".into();
    card.style.padding = 12.0;
    let doc = Document::from_tree(NodeSpec {
        node: Node::new("root", "column"),
        children: vec![NodeSpec {
            node: card,
            children: vec![NodeSpec {
                node: Node::new("input", "input"),
                children: vec![],
            }],
        }],
    })
    .unwrap();
    let frame = layout(&doc, Viewport::new(0.0, 0.0, 800.0, 600.0)).unwrap();
    let card = frame.item("card").unwrap();
    let input = frame.item("input").unwrap();
    assert_eq!(input.rect.y - card.rect.y, 44.0);
    assert_eq!(input.rect.height, 64.0);
    assert_eq!(card.rect.height, 120.0);
}

#[test]
fn checked_website_actions_are_reachable_at_desktop_and_narrow_widths() {
    let mut program =
        language::CheckedUiProgram::compile(include_str!("../examples/ui/website.fluxr")).unwrap();
    let tree: NodeSpec =
        serde_json::from_value(program.render(serde_json::Value::Null).unwrap()).unwrap();
    let mut doc = Document::from_tree(tree).unwrap();
    let desktop = layout(&doc, Viewport::new(0.0, 0.0, 1280.0, 960.0)).unwrap();
    for id in [
        "feature-live-action",
        "feature-check-action",
        "feature-reuse-action",
        "subscribe",
    ] {
        assert!(
            desktop.item(id).is_some(),
            "desktop action {id} must be visible"
        );
    }
    let narrow = layout(&doc, Viewport::new(0.0, 0.0, 320.0, 600.0)).unwrap();
    let root_region = narrow
        .scroll_regions
        .iter()
        .find(|region| region.id == doc.root_id())
        .unwrap();
    let mut style = doc.node(doc.root_id()).unwrap().style.clone();
    style.scroll_y = root_region.max_scroll_y;
    let id = doc.root_id().to_owned();
    apply(
        &mut doc,
        vec![Edit::Update {
            id,
            patch: NodePatch {
                style: Some(style),
                ..Default::default()
            },
        }],
    );
    let scrolled = layout(&doc, Viewport::new(0.0, 0.0, 320.0, 600.0)).unwrap();
    assert!(scrolled.item("feature-reuse-action").is_some());
    assert!(scrolled.item("subscribe").is_some());
}

#[test]
fn node_and_row_values_reject_oversized_or_deep_data_atomically() {
    use model::{MAX_EVENT_HOOKS, MAX_ID_BYTES, MAX_JSON_DEPTH, MAX_NODE_BYTES, MAX_ROW_BYTES};
    assert!(Document::new(Node::new("x".repeat(MAX_ID_BYTES + 1), "text")).is_err());
    let mut node = Node::new("root", "text");
    node.text = "x".repeat(MAX_NODE_BYTES);
    assert!(Document::new(node).is_err());
    let mut node = Node::new("root", "button");
    node.events = (0..=MAX_EVENT_HOOKS)
        .map(|i| (format!("event{i}"), "hook".to_owned()))
        .collect();
    assert!(Document::new(node).is_err());
    let mut deep = json!(0);
    for _ in 0..=MAX_JSON_DEPTH {
        deep = json!([deep]);
    }
    let mut doc = document();
    let before = doc.retained_bytes();
    for value in [json!("x".repeat(MAX_ROW_BYTES)), deep] {
        assert!(
            doc.apply(EditBatch {
                expected_revision: 0,
                edits: vec![Edit::SetRows {
                    id: "list".into(),
                    rows: vec![RowEdit {
                        index: 0,
                        value: Some(value)
                    }]
                }]
            })
            .is_err()
        );
        assert_eq!(doc.revision(), 0);
        assert_eq!(doc.total_cached_rows(), 0);
        assert_eq!(doc.retained_bytes(), before);
    }
}

#[test]
fn sparse_cache_limits_are_global_and_replacement_eviction_and_resize_update_accounting() {
    use model::MAX_CACHED_ROWS;
    let mut doc = document();
    let empty_bytes = doc.retained_bytes();
    apply(
        &mut doc,
        vec![Edit::SetRows {
            id: "list".into(),
            rows: (0..MAX_CACHED_ROWS as u64)
                .map(|index| RowEdit {
                    index,
                    value: Some(json!(index)),
                })
                .collect(),
        }],
    );
    let full_bytes = doc.retained_bytes();
    assert_eq!(doc.total_cached_rows(), MAX_CACHED_ROWS);
    assert!(
        doc.apply(EditBatch {
            expected_revision: doc.revision(),
            edits: vec![write(MAX_CACHED_ROWS as u64, "over")]
        })
        .is_err()
    );
    assert_eq!(doc.retained_bytes(), full_bytes);
    apply(
        &mut doc,
        vec![Edit::SetRows {
            id: "list".into(),
            rows: vec![
                RowEdit {
                    index: 0,
                    value: None,
                },
                RowEdit {
                    index: MAX_CACHED_ROWS as u64,
                    value: Some(json!(0)),
                },
            ],
        }],
    );
    assert_eq!(doc.total_cached_rows(), MAX_CACHED_ROWS);
    assert_eq!(doc.retained_bytes(), full_bytes);
    apply(
        &mut doc,
        vec![Edit::ResizeRows {
            id: "list".into(),
            row_count: 10,
        }],
    );
    assert_eq!(doc.total_cached_rows(), 9);
    apply(
        &mut doc,
        vec![Edit::Update {
            id: "list".into(),
            patch: NodePatch {
                clear_virtual_rows: true,
                ..Default::default()
            },
        }],
    );
    assert_eq!(doc.total_cached_rows(), 0);
    assert_eq!(doc.retained_bytes(), empty_bytes);
}

#[test]
fn total_retained_budget_rejects_accumulated_node_values() {
    let children = (0..150)
        .map(|group| NodeSpec {
            node: Node::new(format!("group{group}"), "column"),
            children: (0..10)
                .map(|index| {
                    let mut node = Node::new(format!("node{group}_{index}"), "text");
                    node.text = "x".repeat(8000);
                    NodeSpec {
                        node,
                        children: vec![],
                    }
                })
                .collect(),
        })
        .collect();
    assert!(
        Document::from_tree(NodeSpec {
            node: Node::new("root", "column"),
            children
        })
        .is_err()
    );
}
