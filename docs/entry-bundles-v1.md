# Entry bundle version contract

`SourceDocument::compile_entry_modules` and
`SourceDocument::compile_selected_entry_modules` accept current `fluxr 1`
documents. The notation header remains version 1. The current reader produces
structured semantic version 2, which admits `minidx`.

The linker takes the semantic version from the first parsed document and requires
every subsequent document to agree. Each independently admitted public entry
preserves that version. It does not derive semantics from the notation number or
select the maximum among conflicting document versions. The current reader
produces only one semantic version, so mixed versions cannot currently be
supplied through this string-based API.

Full and selected bundles retain the existing declaration checks, argument-only
profile, reachable-function selection, host requirements and per-entry resource
limits. A failed parse, version agreement or module compilation returns an error
without publishing a partial map. Application loading links before setting up
its state directory.

This contract does not change legacy reader admission or artifact envelope
versions. Structured version 1 still excludes `minidx`; version 2 execution,
canonical encodings and resource accounting use the existing compiler/runtime.

`tests/entry_modules.rs` covers direct, full, selected and transitive helper
parity, including canonical bytes, signatures and exact errors under matched
instruction, cell and frame limits. The existing scan oracle remains in
`tests/jit_scan.rs`. The application-host regression in `application.rs` loads
bundle files through `application::link`, executes a linked entry and checks
that failed application opens create no state directory.

## Linking and executing repeated code

A link can share an immutable checked function body across entries in that
bundle. The linker checks every referenced call slot against the entry's
function order. It retains at most one reusable layout per declaration during
linking. Each entry still checks its own reachable instruction count and host
signatures. A separate link starts with an empty cache. A caller that changes a
parsed document loses its original source locations when the fingerprint no
longer matches.

The portable compiler can store a list of four or more constant byte values
as one instruction when the list and each value have the same source origin.
This includes expanded text literals. Distinct source locations on explicitly
written elements remain available for traps. The budget counts every original
load and the list constructor. Each execution creates a fresh list and pays the
same cell charges. Canonical source and encoded module bytes are unchanged.

Run the opt-in measurements from the repository root with the same toolchain,
target and release settings on each revision.

```sh
cargo test --locked --release --test entry_modules -- --ignored --exact measure_overlapping_entries --nocapture
cargo test --locked --release --test structured_diagnostics -- --ignored --exact measure_literal_lists --nocapture
```

The first probe times linking one or 64 exports with 96 shared helpers. The
second alternates two source spellings of the same 4,096-byte list, checks
the artifact bytes, and times compilation and 256 executions separately.
Exclude round zero as warmup. These probes have no timing thresholds.
