use fluxr::structured::{Invocation, Limits, Module, SourceDocument, Value};

#[test]
fn current_source_minidx_keeps_its_semantic_version_in_entry_bundles() {
    let text = "fluxr 1\npub pick 1 xs list float uint ret minidx xs";
    let direct = SourceDocument::parse(text).unwrap().compile().unwrap();
    let bundled = SourceDocument::compile_entry_modules([text]).unwrap();
    assert_eq!(direct.encode(), bundled["pick"].encode());
}

fn assert_scan_routes(documents: &[&str], direct_text: &str) {
    let direct = SourceDocument::parse(direct_text)
        .unwrap()
        .compile()
        .unwrap();
    let full = SourceDocument::compile_entry_modules(documents.iter().copied()).unwrap();
    let selected =
        SourceDocument::compile_selected_entry_modules(documents.iter().copied(), |name| {
            name == "pick"
        })
        .unwrap();
    assert_eq!(selected.len(), 1);
    for module in [&full["pick"], &selected["pick"]] {
        assert_eq!(module.encode(), direct.encode());
        assert_eq!(module.export_signatures(), direct.export_signatures());
        assert_eq!(
            module.host_requirements().unwrap(),
            direct.host_requirements().unwrap()
        );
    }
    let cases: &[(&[u32], u64)] = &[
        (&[3.0f32.to_bits(), 1.0f32.to_bits()], 1),
        (&[], 0),
        (&[1.0f32.to_bits(), 1.0f32.to_bits()], 0),
        (&[0, 0x8000_0000], 0),
        (&[0x8000_0000, 0], 0),
        (&[0x7fc0_0041, (-1.0f32).to_bits()], 0),
    ];
    for &(bits, expected) in cases {
        let arguments = [Value::List(
            bits.iter()
                .copied()
                .map(Value::F32)
                .collect::<Vec<_>>()
                .into(),
        )];
        let run = |module: &Module, limits| {
            module.run(Invocation {
                export: "pick",
                inputs: &[],
                arguments: &arguments,
                limits,
            })
        };
        assert_eq!(
            run(&direct, Limits::default()).unwrap(),
            Value::U64(expected)
        );
        for instructions in 0..=12 {
            for cells in 0..=10 {
                for frames in 0..=3 {
                    let limits = Limits {
                        instructions,
                        cells,
                        frames,
                    };
                    let expected = run(&direct, limits);
                    for module in [&full["pick"], &selected["pick"]] {
                        assert_eq!(run(module, limits), expected, "{bits:?} {limits:?}");
                    }
                }
            }
        }
    }
}

#[test]
fn direct_full_and_selected_minidx_routes_preserve_values_and_exact_resource_errors() {
    let text = "fluxr 1\npub pick 1 xs list float uint ret minidx xs";
    assert_scan_routes(&[text], text);
}

#[test]
fn transitive_minidx_helper_preserves_signatures_and_selected_entry_behavior() {
    let helper = "fluxr 1\nfn scan 1 xs list float uint ret minidx xs";
    let caller = "fluxr 1\npub pick 1 xs list float uint ret call scan 1 xs";
    let direct = format!("{helper}\n{}", caller.strip_prefix("fluxr 1\n").unwrap());
    assert_scan_routes(&[helper, caller], &direct);

    // An unselected root's unresolved dependency must not enter the chosen module.
    let unrelated = "fluxr 1\npub other 0 uint ret call missing 0";
    let selected =
        SourceDocument::compile_selected_entry_modules([helper, caller, unrelated], |name| {
            name == "pick"
        })
        .unwrap();
    assert_eq!(selected.len(), 1);
    assert!(SourceDocument::compile_entry_modules([helper, caller, unrelated]).is_err());
    // Selecting an unrelated valid root also excludes the version-gated helper.
    let selected = SourceDocument::compile_selected_entry_modules(
        [helper, caller, "fluxr 1\npub other 0 uint ret 7u"],
        |name| name == "other",
    )
    .unwrap();
    assert_eq!(selected.len(), 1);
    assert_eq!(
        selected["other"]
            .run(Invocation {
                export: "other",
                inputs: &[],
                arguments: &[],
                limits: Limits::default(),
            })
            .unwrap(),
        Value::U64(7)
    );
}

#[test]
fn cross_document_calls_preserve_single_entry_exports_and_exact_host_grants() {
    let modules = SourceDocument::compile_entry_modules([
        "fluxr 1\nfn inc 1 x int int ret add x 1",
        "fluxr 1\npub left 0 int ret call inc 1 5\npub right 0 int ret host clock int 0",
    ])
    .unwrap();
    assert_eq!(modules.len(), 2);
    let left = &modules["left"];
    assert!(left.host_requirements().unwrap().is_empty());
    assert_eq!(
        left.export_signatures().keys().collect::<Vec<_>>(),
        vec!["left"]
    );
    assert_eq!(
        left.run(Invocation {
            export: "left",
            inputs: &[],
            arguments: &[],
            limits: Limits::default()
        })
        .unwrap(),
        Value::I64(6)
    );
    assert_eq!(modules["right"].host_requirements().unwrap().len(), 1);
}

#[test]
fn entry_modules_reject_duplicates_unknown_dependencies_and_native_items() {
    let twice = "fluxr 1\npub x 0 int ret 1";
    assert!(SourceDocument::compile_entry_modules([twice, twice]).is_err());
    assert!(
        SourceDocument::compile_entry_modules(["fluxr 1\npub x 0 int ret call missing 0"]).is_err()
    );
    assert!(
        SourceDocument::compile_entry_modules([twice, "fluxr 1\nnative-use core::fmt"]).is_err()
    );
    assert!(SourceDocument::compile_entry_modules(["fluxr 1\nfn private 0 int ret 3"]).is_err());
    assert!(SourceDocument::compile_entry_modules([
        "fluxr 1\nrec P 1 n int\nmethod P get 1 self record P int ret field self n\npub x 0 int ret 1",
    ]).is_err());
    assert!(
        SourceDocument::compile_entry_modules([
            "fluxr 1\nrec P 1 n int\npub x 0 int ret 1",
            "fluxr 1\nrec P 1 n bool\npub y 0 int ret 2",
        ])
        .is_err()
    );
}
