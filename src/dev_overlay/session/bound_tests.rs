use super::*;
use protocol::{ErrorCode, Phase, Report, StatePolicy};

fn read_message(path: &Path) -> Message {
    Message::decode(&fs::read(path).unwrap()).unwrap()
}
fn request(report: &Report) -> Request {
    let source = "v2 (pub value () i64 = 7)";
    Request {
        session: report.session.clone(),
        report: report.report,
        attempt: 1,
        candidate: "first".into(),
        module: None,
        expected_code: report.code.clone(),
        state: StatePolicy::CodeIndependent {},
        payload_format: PayloadFormat::ModuleSource,
        payload: source.into(),
        payload_sha256: protocol::sha256(source.as_bytes()),
    }
}

#[test]
fn bound_file_delivery_keeps_authority_and_original_outcome() {
    let mut session = Session::new(
        Config {
            preview_protocol: 2,
            report_dir: std::env::temp_dir(),
            ..Default::default()
        },
        "test".into(),
        "native application",
        "test".into(),
    );
    let mut live = HostSnapshot {
        module: None,
        code: CodePin {
            generation: 1,
            source_sha256: "0".repeat(64),
            native_digest: "1".repeat(64),
            compiler_sha256: "2".repeat(64),
        },
        state_revision: Some("1".into()),
        presentation: None,
        format: PayloadFormat::ModuleSource,
    };
    session.bind_report(live.clone());
    let report_path = session
        .submit(Region::from_points((0., 0.), (1., 1.)), "move", &[], "app")
        .unwrap();
    let dir = report_path.parent().unwrap();
    let Message::Report(report) = read_message(&report_path) else {
        panic!()
    };
    let Message::Capabilities(ordinary) =
        Message::decode(&serde_json::to_vec(&report.annotation["capabilities"]).unwrap()).unwrap()
    else {
        panic!()
    };
    assert!(!ordinary.stepping && !ordinary.replay && !ordinary.restore_state);

    let original = request(&report);
    let send = |n, r: &Request| {
        fs::write(
            dir.join(format!("preview-{n}.json")),
            Message::Request(r.clone()).encode().unwrap(),
        )
        .unwrap()
    };
    let read = |n| match read_message(&dir.join(format!("receipt-{n}.json"))) {
        Message::Receipt(r) => r,
        _ => panic!(),
    };
    fs::write(dir.join("receipt-1.pending"), "occupied").unwrap();
    send(1, &original);
    let prior = live.clone();
    session
        .apply_candidate(
            |_| Ok(prior),
            |source, _| {
                crate::structured::Module::compile_compact(source).map_err(|e| e.to_string())?;
                live.code.generation += 1;
                live.code.source_sha256 = protocol::sha256(source.as_bytes());
                Ok(Some(live.code.clone()))
            },
        )
        .unwrap();
    assert!(!dir.join("receipt-1.json").exists());
    fs::remove_file(dir.join("receipt-1.pending")).unwrap();
    session.next_poll = Instant::now();
    assert!(!session.patch_ready());
    assert_eq!(read(1).phase, Phase::Activated);
    assert_eq!(read(1).presentation, None);
    live.presentation = Some("frame-14".into());
    session.bind_report(live.clone());
    let Message::Receipt(ack) = read_message(&dir.join("presentation-1.json")) else {
        panic!()
    };
    assert_eq!(
        (ack.phase, ack.presentation.as_deref()),
        (Phase::Presented, Some("frame-14"))
    );
    let phases: Vec<_> = std::iter::from_fn(|| session.next_phase()).collect();
    assert!(phases.iter().any(|p| p.contains("Activated")));
    assert!(phases.iter().any(|p| p.contains("presented (frame-14)")));
    send(2, &original);
    session
        .apply_candidate(|_| panic!(), |_, _| panic!())
        .unwrap();
    assert!(read(2).duplicate);
    assert_eq!(read(2).phase, Phase::Activated);
    let mut conflicting = original.clone();
    conflicting.candidate = "different".into();
    send(3, &conflicting);
    assert!(
        session
            .apply_candidate(|_| panic!(), |_, _| panic!())
            .is_err()
    );
    assert_eq!(read(3).error.unwrap().code, ErrorCode::Conflict);
    let mut delayed = original.clone();
    delayed.attempt = 2;
    send(4, &delayed);
    assert!(
        session
            .apply_candidate(|_| Ok(live.clone()), |_, _| panic!())
            .is_err()
    );
    assert_eq!(read(4).error.unwrap().code, ErrorCode::StaleCode);
    let mut foreign = original.clone();
    foreign.session = "other".into();
    foreign.attempt = 100;
    send(5, &foreign);
    assert!(
        session
            .apply_candidate(|_| panic!(), |_, _| panic!())
            .is_err()
    );
    assert_eq!(read(5).phase, Phase::Expired);
    assert_eq!(session.bound.high_water, 2);
    for n in 3..=67 {
        delayed.attempt = n;
        let result = session
            .bound
            .admit(&delayed, n.to_string(), |_| Ok(live.clone()))
            .unwrap_err();
        assert_eq!(result.error.unwrap().code, ErrorCode::StaleCode);
    }
    assert_eq!(session.bound.receipts.len(), protocol::RETAIN);
    send(6, &original);
    assert!(
        session
            .apply_candidate(|_| panic!(), |_, _| panic!())
            .is_err()
    );
    assert_eq!(read(6).phase, Phase::Expired);
    fs::write(dir.join("preview-7.json"), b"{}").unwrap();
    assert!(
        session
            .apply_candidate(|_| panic!(), |_, _| panic!())
            .is_err()
    );
    assert!(dir.join("receipt-7.error.json").is_file());
    session.set_game_controls(true);
    let game_report = session
        .submit(
            Region::from_points((0., 0.), (1., 1.)),
            "controls",
            &[],
            "app",
        )
        .unwrap();
    let Message::Report(game) = read_message(&game_report) else {
        panic!()
    };
    let c = &game.annotation["capabilities"];
    assert_eq!(c["stepping"], true);
    assert_eq!(c["restore_state"], true);
    assert_eq!(c["replay"], true);
    fs::remove_file(game_report).unwrap();
    for name in [
        "report-1.json",
        "presentation-1.json",
        "receipt-7.error.json",
        "preview-7.json",
    ] {
        fs::remove_file(dir.join(name)).unwrap();
    }
    for n in 1..=6 {
        for kind in ["receipt", "preview"] {
            fs::remove_file(dir.join(format!("{kind}-{n}.json"))).unwrap();
        }
    }
    fs::remove_dir(dir).unwrap();
}
