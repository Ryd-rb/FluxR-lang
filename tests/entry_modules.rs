use fluxr::structured::{Invocation, Limits, Module, SourceDocument, Value};

#[test]
fn shared_helpers_keep_each_roots_call_indices_frames_and_metering() {
    // The first and last roots use different slots for divide. Both functions
    // at those slots have the same signature, so a stale call can type check.
    let helpers = "fluxr 1
fn extra 1 n int int ret add n 10
fn divide 1 n int int ret div 12 n
pub shared 1 n int int ret call divide 1 n";
    let roots = "fluxr 1
pub first 1 n int int ret call shared 1 n
pub next_root 1 n int int ret add 1 call shared 1 n
pub shifted 1 n int int ret add call extra 1 n call shared 1 n";
    let full = SourceDocument::compile_entry_modules([helpers, roots]).unwrap();
    assert_eq!(full.len(), 4);
    for (name, value) in [
        ("shared", 4),
        ("first", 4),
        ("next_root", 5),
        ("shifted", 17),
    ] {
        let selected =
            SourceDocument::compile_selected_entry_modules([helpers, roots], |f| f == name)
                .unwrap();
        let module = &full[name];
        let control = &selected[name];
        assert_eq!(module.encode(), control.encode());
        assert_eq!(module.export_signatures(), control.export_signatures());
        assert_eq!(module.export_signatures().len(), 1);
        let run = |m: &Module, n, limits| {
            m.run(Invocation {
                export: name,
                arguments: &[Value::I64(n)],
                inputs: &[],
                limits,
            })
        };
        assert_eq!(
            run(module, 3, Limits::default()).unwrap(),
            Value::I64(value)
        );
        for n in [0, 3] {
            for instructions in 0..=18 {
                for frames in 0..=4 {
                    let limits = Limits {
                        instructions,
                        frames,
                        ..Limits::default()
                    };
                    let actual = run(module, n, limits);
                    let expected = run(control, n, limits);
                    assert_eq!(actual, expected);
                    if let (Err(actual), Err(expected)) = (actual, expected) {
                        assert_eq!(actual.diagnostic(), expected.diagnostic());
                    }
                }
            }
        }
    }
}

#[test]
fn repeated_helpers_do_not_hide_inconsistent_host_signatures_or_leak_across_bundles() {
    let helpers = "fluxr 1
fn read_int 0 int ret host read_value int 0
fn read_bool 0 bool ret host read_value bool 0";
    let roots = "fluxr 1
pub a 0 int ret call read_int 0
pub b 0 bool ret call read_bool 0
pub c 0 bool ret and call read_bool 0 eq 1 call read_int 0";
    let separate =
        SourceDocument::compile_selected_entry_modules([helpers, roots], |f| f != "c").unwrap();
    assert_ne!(
        separate["a"].host_requirements().unwrap(),
        separate["b"].host_requirements().unwrap()
    );
    let err = SourceDocument::compile_entry_modules([helpers, roots]).unwrap_err();
    assert!(
        err.to_string()
            .contains("linking c: inconsistent host signature for read_value")
    );
    let other = SourceDocument::compile_entry_modules([
        "fluxr 1\nfn read_int 0 int ret 42\npub a 0 int ret call read_int 0",
    ])
    .unwrap();
    assert!(other["a"].host_requirements().unwrap().is_empty());
}

#[test]
fn shared_bodies_still_count_toward_each_entry_instruction_limit() {
    let payload = "x".repeat(16_384);
    let text = format!(
        "fluxr 1
pub lhs 0 list uint ret utf8 \"{payload}\"
pub rhs 0 list uint ret utf8 \"{payload}\"
pub both 0 bool ret and empty call lhs 0 empty call rhs 0"
    );
    let err = SourceDocument::compile_entry_modules([text.as_str()]).unwrap_err();
    assert!(
        err.to_string()
            .contains("linking both: module instruction count exceeds limit")
    );
}

#[test]
#[ignore = "matched release linker measurement without a latency threshold"]
fn measure_overlapping_entries() {
    use std::{fmt::Write, hint::black_box, time::Instant};

    let mut helpers = String::from("fluxr 1\nfn step0 1 n int int ret n\n");
    for i in 1..96 {
        writeln!(
            helpers,
            "fn step{i} 1 n int int ret add {i} call step{} 1 n",
            i - 1
        )
        .unwrap();
    }
    for count in [1, 64] {
        let mut roots = String::from("fluxr 1\n");
        for i in 0..count {
            writeln!(roots, "pub root{i} 1 n int int ret call step95 1 add n {i}").unwrap();
        }
        for round in 0..=7 {
            let start = Instant::now();
            let modules = SourceDocument::compile_entry_modules(black_box([
                helpers.as_str(),
                roots.as_str(),
            ]))
            .unwrap();
            let elapsed = start.elapsed();
            assert_eq!(modules.len(), count);
            black_box(&modules);
            println!(
                "roots={count} round={round} link_us={}",
                elapsed.as_micros()
            );
        }
    }
}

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
