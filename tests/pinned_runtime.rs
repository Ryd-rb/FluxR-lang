//! Revision admission/effect oracles. No image or runtime performance claims.
use fluxr::runtime::*;
use std::{
    io::{Read, Write},
    net::TcpStream,
    sync::{
        Arc, Barrier,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    thread,
    time::Duration,
};

fn fixture() -> (Arc<Runtime>, Arc<AtomicU64>, ModulePin) {
    let runtime = Arc::new(Runtime::new());
    let count = Arc::new(AtomicU64::new(0));
    let host_count = Arc::clone(&count);
    runtime
        .register_host("bump", vec![], Type::U64, move |_| {
            Ok(Value::U64(host_count.fetch_add(1, Ordering::SeqCst) + 1))
        })
        .unwrap();
    let info = runtime
        .install(
            "hot",
            None,
            "fluxr 1\npub value 0 uint ret host bump uint 0",
        )
        .unwrap();
    (runtime, count, ModulePin::from(&info))
}
fn call(expected: ModulePin) -> PinnedCall {
    PinnedCall {
        expected,
        export: "value".into(),
        inputs: vec![],
        arguments: vec![],
        limits: Limits::default(),
    }
}
fn pure(n: u64) -> String {
    format!("fluxr 1\npub value 0 uint ret {n}u")
}

#[test]
fn pinned_identity_rejections_have_zero_effects_and_correct_observation() {
    let (runtime, count, pin) = fixture();
    for wrong in [
        ModulePin {
            revision: pin.revision + 1,
            ..pin.clone()
        },
        ModulePin {
            source_sha256: "f".repeat(64),
            ..pin.clone()
        },
        ModulePin {
            native_digest: Some("e".repeat(64)),
            ..pin.clone()
        },
    ] {
        let receipt = runtime.call_pinned(&call(wrong.clone()));
        assert_eq!(receipt.requested, wrong);
        assert_eq!(receipt.observed, Some(pin.clone()));
        assert!(receipt.executed.is_none());
        assert_eq!(receipt.phase, "admission");
        assert_eq!(receipt.error.unwrap().code, "conflict");
    }
    let missing = ModulePin {
        name: "missing".into(),
        ..pin.clone()
    };
    let receipt = runtime.call_pinned(&call(missing));
    assert_eq!(receipt.error.unwrap().code, "not_found");
    assert!(receipt.observed.is_none() && receipt.executed.is_none());
    assert_eq!(count.load(Ordering::SeqCst), 0);
    let receipt = runtime.call_pinned(&call(pin.clone()));
    assert_eq!(receipt.executed, Some(pin.clone()));
    assert_eq!(receipt.observed, Some(pin));
    assert_eq!(receipt.result.unwrap().value, Value::U64(1));
    assert_eq!(count.load(Ordering::SeqCst), 1);
}

#[test]
fn captured_pin_survives_replace_remove_recreate_before_first_instruction() {
    let (runtime, count, pin) = fixture();
    let (captured, wait) = mpsc::channel();
    let release = Arc::new(Barrier::new(2));
    let (active, expected, go) = (Arc::clone(&runtime), pin.clone(), Arc::clone(&release));
    let worker = thread::spawn(move || {
        // Explicit public seam exposes the former inspect/call race window.
        let snapshot = active.capture_pinned(&expected).unwrap();
        captured.send(()).unwrap();
        go.wait();
        snapshot.call("value", &[], &[], Limits::default())
    });
    wait.recv_timeout(Duration::from_secs(3)).unwrap();
    runtime.install("hot", Some(1), &pure(90)).unwrap();
    runtime.remove("hot", 2).unwrap();
    let recreated = runtime
        .install(
            "hot",
            None,
            "fluxr 1\npub value 0 uint ret host bump uint 0",
        )
        .unwrap();
    assert_eq!(recreated.revision, 3);
    assert_eq!(recreated.source_sha256, pin.source_sha256);
    let stale = runtime.call_pinned(&call(pin.clone()));
    assert_eq!(stale.error.unwrap().code, "conflict");
    assert_eq!(stale.observed.unwrap().revision, 3);
    assert!(stale.executed.is_none());
    runtime.install("hot", Some(3), &pure(99)).unwrap();
    assert_eq!(count.load(Ordering::SeqCst), 0);
    release.wait();
    let receipt = worker.join().unwrap();
    assert_eq!(receipt.executed, Some(pin.clone()));
    assert_eq!(receipt.observed, Some(pin.clone()));
    assert_eq!(receipt.result.unwrap().value, Value::U64(1));
    assert_eq!(count.load(Ordering::SeqCst), 1);
    let stale = runtime.call_pinned(&call(pin));
    assert_eq!(stale.error.unwrap().code, "conflict");
    assert_eq!(stale.observed.unwrap().revision, 4);
    assert!(stale.executed.is_none());
    assert_eq!(count.load(Ordering::SeqCst), 1);
}

#[test]
fn pinned_execution_failure_keeps_original_identity_without_publication_lock() {
    let runtime = Arc::new(Runtime::new());
    let release = Arc::new(Barrier::new(2));
    let (entered, wait) = mpsc::channel();
    let go = Arc::clone(&release);
    runtime
        .register_host("pause", vec![], Type::U64, move |_| {
            entered.send(()).unwrap();
            go.wait();
            Err(RuntimeError::new("host_fixture", "first host failure"))
        })
        .unwrap();
    let pin = ModulePin::from(
        &runtime
            .install(
                "hot",
                None,
                "fluxr 1\npub value 0 uint ret host pause uint 0",
            )
            .unwrap(),
    );
    let (active, request) = (Arc::clone(&runtime), call(pin.clone()));
    let worker = thread::spawn(move || active.call_pinned(&request));
    wait.recv_timeout(Duration::from_secs(3)).unwrap();
    runtime.remove("hot", 1).unwrap();
    runtime.install("hot", None, &pure(2)).unwrap();
    release.wait();
    let receipt = worker.join().unwrap();
    assert_eq!(receipt.executed, Some(pin.clone()));
    assert_eq!(receipt.observed, Some(pin));
    assert_eq!(receipt.phase, "execution");
    assert!(
        receipt
            .error
            .unwrap()
            .message
            .contains("first host failure")
    );
}

#[test]
fn pinned_unknown_export_arguments_and_resource_traps_remain_bounded() {
    let (runtime, count, pin) = fixture();
    let mut request = call(pin.clone());
    request.export = "unknown".into();
    let receipt = runtime.call_pinned(&request);
    assert_eq!(receipt.error.unwrap().code, "not_found");
    assert_eq!(receipt.phase, "checking");
    assert!(receipt.executed.is_none());
    let mut request = call(pin.clone());
    request.arguments.push(Value::Bool(true));
    let receipt = runtime.call_pinned(&request);
    assert!(receipt.error.is_some());
    assert_eq!(receipt.executed, Some(pin.clone()));
    for limits in [
        Limits {
            instructions: 0,
            ..Limits::default()
        },
        Limits {
            cells: 0,
            ..Limits::default()
        },
        Limits {
            frames: 0,
            ..Limits::default()
        },
    ] {
        let receipt = runtime.call_pinned(&PinnedCall {
            limits,
            ..call(pin.clone())
        });
        assert!(receipt.error.is_some());
        assert_eq!(receipt.executed, Some(pin.clone()));
    }
    let receipt = runtime.call_pinned(&PinnedCall {
        limits: Limits {
            instructions: u64::MAX,
            ..Limits::default()
        },
        ..call(pin)
    });
    assert!(receipt.executed.is_none());
    assert_eq!(receipt.error.unwrap().code, "limits");
    assert_eq!(count.load(Ordering::SeqCst), 0);
}

#[test]
fn pinned_profile_is_strict_and_legacy_requests_do_not_gain_new_fields() {
    let (runtime, count, pin) = fixture();
    let valid = serde_json::to_value(PinnedControlRequest {
        protocol: PINNED_CONTROL_PROTOCOL.into(),
        token: "token".into(),
        call: call(pin.clone()),
    })
    .unwrap();
    assert_eq!(valid["call"]["expected"]["revision"], "1");
    for path in ["protocol", "call", "expected", "limits"] {
        let mut malformed = valid.clone();
        let map = match path {
            "protocol" => &mut malformed,
            "call" => &mut malformed["call"],
            "expected" => &mut malformed["call"]["expected"],
            _ => &mut malformed["call"]["limits"],
        };
        map.as_object_mut()
            .unwrap()
            .insert("extra".into(), true.into());
        assert!(serde_json::from_value::<PinnedControlRequest>(malformed).is_err());
    }
    for revision in [
        serde_json::json!(1),
        serde_json::json!("01"),
        serde_json::json!("+1"),
        serde_json::json!("18446744073709551616"),
    ] {
        let mut malformed = valid.clone();
        malformed["call"]["expected"]["revision"] = revision;
        assert!(serde_json::from_value::<PinnedControlRequest>(malformed).is_err());
    }
    let mut malformed = valid.clone();
    malformed["call"]["expected"]
        .as_object_mut()
        .unwrap()
        .remove("native_digest");
    assert!(serde_json::from_value::<PinnedControlRequest>(malformed).is_err());
    let text = serde_json::to_string(&valid).unwrap();
    let duplicate = text.replacen("\"export\":", "\"export\":\"value\",\"export\":", 1);
    assert!(serde_json::from_str::<PinnedControlRequest>(&duplicate).is_err());
    let mut malformed = valid.clone();
    malformed["call"]["arguments"] = serde_json::json!([{"kind":"invented"}]);
    let reply = handle_control_line(&runtime, &serde_json::to_vec(&malformed).unwrap(), "token");
    assert!(matches!(
        reply,
        ControlLineResponse::Legacy(ControlResponse { ok: false, .. })
    ));
    assert!(serde_json::from_value::<ControlRequest>(valid.clone()).is_err());
    assert!(
        serde_json::from_str::<Command>(
            r#"{"op":"call","name":"hot","export":"value","expected_revision":1}"#
        )
        .is_err()
    );
    for (profile, token, code) in [
        ("unsupported", "token", "version"),
        (PINNED_CONTROL_PROTOCOL, "wrong", "authentication"),
    ] {
        let receipt = handle_pinned_control_request(
            &runtime,
            PinnedControlRequest {
                protocol: profile.into(),
                token: token.into(),
                call: call(pin.clone()),
            },
            "token",
        )
        .receipt;
        assert_eq!(receipt.error.unwrap().code, code);
        assert!(receipt.observed.is_none() && receipt.executed.is_none());
    }
    assert_eq!(count.load(Ordering::SeqCst), 0);
}

#[test]
fn pinned_tcp_and_shared_stdio_decoder_return_exact_identity() {
    let (runtime, count, pin) = fixture();
    let token = "0123456789abcdef0123456789abcdef";
    let service = ControlService::start(
        Arc::clone(&runtime),
        "127.0.0.1:0".parse().unwrap(),
        token.into(),
        None,
    )
    .unwrap();
    let request = PinnedControlRequest {
        protocol: PINNED_CONTROL_PROTOCOL.into(),
        token: token.into(),
        call: call(pin.clone()),
    };
    let mut payload = serde_json::to_vec(&request).unwrap();
    payload.push(b'\n');
    let mut stream = TcpStream::connect(service.address()).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    stream.write_all(&payload).unwrap();
    let mut bytes = vec![];
    stream.read_to_end(&mut bytes).unwrap();
    let response: PinnedControlResponse = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(response.receipt.executed, Some(pin.clone()));
    assert_eq!(response.receipt.result.unwrap().value, Value::U64(1));
    let stdio = encode_control_line(handle_control_line(&runtime, &payload, token)).unwrap();
    let response: PinnedControlResponse = serde_json::from_slice(&stdio).unwrap();
    assert_eq!(response.receipt.executed, Some(pin));
    assert_eq!(response.receipt.result.unwrap().value, Value::U64(2));
    assert_eq!(count.load(Ordering::SeqCst), 2);
}

#[test]
fn pinned_output_overflow_preserves_execution_identity_without_replay() {
    let (runtime, count, pin) = fixture();
    let mut receipt = runtime.call_pinned(&call(pin.clone()));
    receipt.result.as_mut().unwrap().value =
        Value::List(Arc::new(vec![Value::U64(u64::MAX); 100_000]));
    let bytes = encode_control_line(ControlLineResponse::Pinned(PinnedControlResponse {
        protocol: PINNED_CONTROL_PROTOCOL.into(),
        receipt,
    }))
    .unwrap();
    assert!(bytes.len() <= MAX_CONTROL_BYTES);
    let response: PinnedControlResponse = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(response.receipt.executed, Some(pin));
    assert_eq!(response.receipt.error.unwrap().code, "output_limit");
    assert_eq!(count.load(Ordering::SeqCst), 1);
}

#[test]
fn real_cli_stdio_and_tcp_pinned_operations_share_snapshot_semantics() {
    use std::process::{Command as Process, Stdio};
    let runtime = Arc::new(Runtime::new());
    let text = pure(41);
    let pin = ModulePin::from(&runtime.install("hot", None, &text).unwrap());
    let mut child = Process::new(env!("CARGO_BIN_EXE_fluxr-cli"))
        .arg("serve")
        .env("FLUXR_CONTROL_TOKEN", "")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    serde_json::to_writer(
        &mut stdin,
        &ControlRequest {
            version: 1,
            token: "".into(),
            command: Command::Install {
                name: "hot".into(),
                expected_revision: None,
                source: text,
            },
        },
    )
    .unwrap();
    stdin.write_all(b"\n").unwrap();
    serde_json::to_writer(
        &mut stdin,
        &PinnedControlRequest {
            protocol: PINNED_CONTROL_PROTOCOL.into(),
            token: "".into(),
            call: call(pin.clone()),
        },
    )
    .unwrap();
    stdin.write_all(b"\n").unwrap();
    drop(stdin);
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let lines: Vec<_> = output
        .stdout
        .split(|b| *b == b'\n')
        .filter(|l| !l.is_empty())
        .collect();
    assert_eq!(lines.len(), 2);
    assert!(
        serde_json::from_slice::<ControlResponse>(lines[0])
            .unwrap()
            .ok
    );
    let response: PinnedControlResponse = serde_json::from_slice(lines[1]).unwrap();
    assert_eq!(response.receipt.executed, Some(pin.clone()));
    assert_eq!(response.receipt.result.unwrap().value, Value::U64(41));

    let token = "0123456789abcdef0123456789abcdef";
    let service =
        ControlService::start(runtime, "127.0.0.1:0".parse().unwrap(), token.into(), None).unwrap();
    let output = Process::new(env!("CARGO_BIN_EXE_fluxr-cli"))
        .args([
            "call-pinned",
            &service.address().to_string(),
            &serde_json::to_string(&pin).unwrap(),
            "value",
        ])
        .env("FLUXR_CONTROL_TOKEN", token)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let response: PinnedControlResponse = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(response.receipt.executed, Some(pin));
    assert_eq!(response.receipt.result.unwrap().value, Value::U64(41));
}
