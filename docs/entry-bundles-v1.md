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
