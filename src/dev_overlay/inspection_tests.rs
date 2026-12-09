use super::*;
use inspection::*;
use protocol::{CodePin, Message, PayloadFormat};
use serde_json::json;

#[test]
fn inspection_freezes_selection_pin_history_and_admitted_declaration() {
    let path = "level.fluxr";
    let source = "fluxr 1\npub second 1 arg uint uint ret 1u\n";
    let code = |source: &str, generation| CodePin {
        generation,
        source_sha256: protocol::sha256(source.as_bytes()),
        native_digest: "1".repeat(64),
        compiler_sha256: "2".repeat(64),
    };
    let snapshot = |s: &str, g| HostSnapshot {
        code: code(s, g),
        module: Some(path.into()),
        presentation: Some(format!("p{g}")),
        state_revision: Some(g.to_string()),
        format: PayloadFormat::ModuleSource,
    };
    let temp = std::env::temp_dir();
    let mut session = Session::new(
        Config {
            preview_protocol: 2,
            report_dir: temp,
            ..Default::default()
        },
        "test".into(),
        "native",
        String::new(),
    );
    let first = snapshot(source, 1);
    let revised = source.replace("1u", "2u");
    let second = snapshot(&revised, 2);
    let doc = crate::structured::SourceDocument::parse_named(path, source).unwrap();
    assert!(SourceRef::producer(path, &doc, "second", &second.code).is_none());
    let span = SourceRef::producer(path, &doc, "second", &first.code).unwrap();
    assert!(source[span.start_byte..span.end_byte].contains("ret 1u"));
    assert!(
        session
            .submit_selection(Region::default(), "no selection", "app")
            .is_err()
    );
    session.bind_report(first.clone());
    let area = Region::from_points((0., 0.), (4., 4.));
    let row = Component {
        id: "hero".into(),
        kind: "actor".into(),
        bounds: area,
    };
    let mut meta = Metadata::new(Stability::Stable, BoundsMethod::ClientRect);
    meta.source = Some(span);
    let metadata = MetadataMap::from([(row.id.clone(), meta)]);
    session.event("hero", "before selection");
    session
        .capture_selection(
            area,
            std::slice::from_ref(&row),
            "app",
            &metadata,
            json!({"tick":5}),
            true,
        )
        .unwrap();
    session.bind_report(second.clone());
    session.event("hero", "new generation");
    let file = session.submit(area, "old draft", &[], "app").unwrap();
    let dir = file.parent().unwrap().to_owned();
    let Message::Report(report) = Message::decode(&std::fs::read(&file).unwrap()).unwrap() else {
        panic!()
    };
    assert_eq!(report.code, first.code);
    assert_eq!(report.presentation.as_deref(), Some("p1"));
    assert_eq!(
        report.annotation["event_range"],
        json!({"first":1,"last":1})
    );
    assert_eq!(report.annotation["events"][0]["action"], "before selection");
    assert_eq!(
        report.annotation["components"][0]["metadata"]["source"]["source_sha256"],
        first.code.source_sha256
    );
    assert_eq!(report.annotation["more_components"], true);
    session
        .capture_selection(area, &[row], "app", &metadata, json!({"tick":6}), false)
        .unwrap();
    let other = session.submit(area, "new draft", &[], "app").unwrap();
    let Message::Report(report) = Message::decode(&std::fs::read(&other).unwrap()).unwrap() else {
        panic!()
    };
    assert_eq!(report.annotation["events"].as_array().unwrap().len(), 1);
    assert_eq!(report.annotation["events"][0]["action"], "new generation");
    assert!(report.annotation["components"][0]["metadata"]["source"].is_null());
    for path in [file, other] {
        std::fs::remove_file(path).unwrap();
    }
    std::fs::remove_dir(dir).unwrap();
}

#[test]
fn inspection_selection_uses_a_bounded_deterministic_subset() {
    let area = Region::from_points((0., 0.), (50., 50.));
    let mut rows: Vec<_> = (0..4096)
        .rev()
        .map(|i| Component {
            id: format!("item-{i:04}"),
            kind: "widget".into(),
            bounds: area,
        })
        .collect();
    let clock = std::time::Instant::now();
    let (a, more) = inspection::select(&rows, area);
    let ids: Vec<_> = a.into_iter().map(|c| c.id.clone()).collect();
    let elapsed = clock.elapsed();
    assert!(more);
    assert_eq!(ids.len(), MAX_COMPONENTS);
    rows.reverse();
    let (b, _) = inspection::select(&rows, area);
    assert!(ids.iter().eq(b.iter().map(|c| &c.id)));
    eprintln!(
        "selection_rows=4096 retained={} serialized_row_bytes={} elapsed_ns={}",
        ids.len(),
        serde_json::to_vec(&b).unwrap().len(),
        elapsed.as_nanos()
    );
}
