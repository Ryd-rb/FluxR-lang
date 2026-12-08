use fluxr::{runtime::Runtime, structured::Value};

#[test]
fn explicit_staging_changes_interface_without_rewinding_issuer_or_readers() {
    let runtime = Runtime::new();
    let old = "fluxr 1\npub value 0 int ret 7";
    let new =
        "fluxr 1\nrec State 2 score int bonus int\npub value 0 record State ret new State 2 7 9";
    let first = runtime.install("game", None, old).unwrap();
    let retained = runtime
        .capture_pinned(&runtime.snapshot("game").unwrap().pin())
        .unwrap();
    assert_eq!(
        runtime
            .install("game", Some(first.revision), new)
            .unwrap_err()
            .code,
        "interface"
    );
    let second = runtime
        .stage_generation("game", first.revision, new)
        .unwrap();
    assert!(second.revision > first.revision);
    assert_eq!(
        retained
            .snapshot()
            .call("value", &[], &[], Default::default())
            .unwrap()
            .value,
        Value::I64(7)
    );
    assert_eq!(
        runtime
            .call("game", "value", &[], &[], Default::default())
            .unwrap()
            .value,
        Value::Record(vec![Value::I64(7), Value::I64(9)].into())
    );
    assert!(
        runtime
            .stage_generation("game", second.revision, "not source")
            .is_err()
    );
    assert!(
        runtime
            .stage_generation(
                "game",
                second.revision,
                "fluxr 1\nhost missing 0 uint\npub value 0 uint ret call missing 0"
            )
            .is_err()
    );
    assert!(
        runtime
            .stage_generation("game", first.revision, old)
            .is_err()
    );
    assert_eq!(runtime.inspect("game").unwrap().revision, second.revision);
    let returned = runtime
        .stage_generation("game", second.revision, old)
        .unwrap();
    assert!(returned.revision > second.revision);
    assert!(runtime.capture_pinned(&retained.pin()).is_err());
}
