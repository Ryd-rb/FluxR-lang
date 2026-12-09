use super::*;
use serde_json::json;

fn request() -> Request {
    let payload = "return source".to_owned();
    Request {
        session: "run".into(),
        report: 1,
        attempt: 1,
        candidate: "candidate".into(),
        module: Some("main".into()),
        expected_code: CodePin {
            generation: 1,
            source_sha256: sha256(b"source"),
            native_digest: sha256(b"native"),
            compiler_sha256: sha256(b"compiler"),
        },
        state: StatePolicy::CodeIndependent {},
        payload_format: PayloadFormat::ModuleSource,
        payload_sha256: sha256(payload.as_bytes()),
        payload,
    }
}

#[test]
fn v2_codec_rejects_bad_digests_counters_and_unknown_or_missing_fields() {
    let message = Message::Request(request());
    let bytes = message.encode().unwrap();
    assert_eq!(Message::decode(&bytes).unwrap(), message);
    for (field, invalid) in [
        ("attempt", json!(0)),
        ("report", json!(MAX_COUNTER + 1)),
        ("payload", json!("tampered")),
        ("schema", json!("fluxr-development-request-v3")),
        (
            "state",
            json!({"policy":"code_independent","state_revision":"invented"}),
        ),
        ("session", json!("é".repeat(129))),
    ] {
        let mut value: Value = serde_json::from_slice(&bytes).unwrap();
        value[field] = invalid;
        assert!(
            Message::decode(&serde_json::to_vec(&value).unwrap()).is_err(),
            "{field}"
        );
    }
    let mut value: Value = serde_json::from_slice(&bytes).unwrap();
    value.as_object_mut().unwrap().remove("module");
    assert!(Message::decode(&serde_json::to_vec(&value).unwrap()).is_err());
    value["module"] = Value::Null;
    value["surprise"] = json!(true);
    assert!(Message::decode(&serde_json::to_vec(&value).unwrap()).is_err());
    assert_eq!(next_counter(MAX_COUNTER - 1).unwrap(), MAX_COUNTER);
    assert!(next_counter(MAX_COUNTER).is_err());
    let mut r = request();
    r.payload = "x".repeat(MAX_PAYLOAD + 1);
    r.payload_sha256 = sha256(r.payload.as_bytes());
    assert!(Message::Request(r).encode().is_err());
    assert!(Message::decode(&vec![0; MAX_WIRE + 1]).is_err());
}

#[test]
fn v1_compatibility_and_v2_phase_projections() {
    assert_eq!(negotiate(None, &[1, 2]), Ok(1));
    assert_eq!(negotiate(Some(2), &[1, 2]), Ok(2));
    assert!(negotiate(Some(3), &[1, 2]).is_err());
    assert!(negotiate(Some(2), &[1]).is_err());
    assert!(legacy_report(&json!({"schema":"fluxr-development-report-v1"})).is_ok());
    assert!(legacy_report(&json!({"schema":"fluxr-development-report-v3"})).is_err());
    assert_eq!(
        legacy_receipt(&json!({"accepted":false,"error":"failed","next_file":"preview-2.fluxr"})),
        Ok(false)
    );
    let r = request();
    let mut receipt = Receipt {
        session: r.session,
        report: r.report,
        attempt: r.attempt,
        candidate: r.candidate,
        payload_sha256: r.payload_sha256,
        phase: Phase::Activated,
        accepted: true,
        code: Some(r.expected_code),
        presentation: None,
        error: None,
        warnings: vec![Problem::new(
            ErrorCode::Observation,
            "Inspector unavailable",
        )],
        duplicate: false,
    };
    let bytes = Message::Receipt(receipt.clone()).encode().unwrap();
    assert!(legacy_receipt(&serde_json::from_slice(&bytes).unwrap()).is_err());
    receipt.phase = Phase::Presented;
    assert!(Message::Receipt(receipt.clone()).encode().is_err());
    receipt.presentation = Some("frame-1".into());
    assert!(Message::Receipt(receipt.clone()).encode().is_ok());
    receipt.accepted = false;
    assert!(Message::Receipt(receipt).encode().is_err());
}

#[test]
fn committed_protocol_fixtures_round_trip_on_the_production_codec() {
    let directory = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("schemas/fixtures/development-overlay-v2");
    let mut count = 0;
    for file in std::fs::read_dir(&directory).unwrap() {
        let path = file.unwrap().path();
        if path.extension().and_then(|s| s.to_str()) != Some("json") {
            continue;
        }
        let raw = std::fs::read(&path).unwrap();
        let msg = Message::decode(&raw).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        assert_eq!(
            serde_json::from_slice::<Value>(&msg.encode().unwrap()).unwrap(),
            serde_json::from_slice::<Value>(&raw).unwrap()
        );
        count += 1;
    }
    assert!(count >= 10);
    for file in std::fs::read_dir(directory.join("invalid")).unwrap() {
        let path = file.unwrap().path();
        assert!(
            Message::decode(&std::fs::read(&path).unwrap()).is_err(),
            "{}",
            path.display()
        );
    }
}

#[test]
fn v2_output_bound_applies_to_extensible_legacy_annotation() {
    let report = Report {
        session: "test".into(),
        report: 1,
        host: "native".into(),
        module: None,
        code: request().expected_code,
        state_revision: None,
        presentation: None,
        annotation: json!({"schema":"fluxr-development-report-v1","area":{"x":0,"y":0,"width":1,"height":1},
            "request":"edit","target":"app","components":[],"events":[],"additional_instructions":"x".repeat(MAX_WIRE)}),
    };
    assert!(Message::Report(report).encode().is_err());
}

#[test]
fn v2_base_checks_require_host_report_and_live_owner_pins() {
    let mut r = request();
    let mut live = r.expected_code.clone();
    let report = Report {
        session: r.session.clone(),
        report: r.report,
        host: "test".into(),
        module: r.module.clone(),
        code: live.clone(),
        state_revision: Some("s1".into()),
        presentation: None,
        annotation: Value::Null,
    };
    assert!(r.check_base(&report, &live, Some("s2")).is_ok());
    r.state = StatePolicy::ExactState {
        state_revision: "s1".into(),
    };
    assert_eq!(
        r.check_base(&report, &live, Some("s2")).unwrap_err().code,
        ErrorCode::StaleState
    );
    live.generation += 1;
    assert_eq!(
        r.check_base(&report, &live, Some("s1")).unwrap_err().code,
        ErrorCode::StaleCode
    );
    r.expected_code = live.clone();
    assert_eq!(
        r.check_base(&report, &live, Some("s1")).unwrap_err().code,
        ErrorCode::StaleCode
    );
}
