# Authoritative project frontend v1

`structured::frontend::handle_json(bytes)` and `fluxr-cli frontend-json` expose
the Rust checked reader and checker without generating Rust or executing an
export. The CLI reads one complete request from stdin through EOF and writes
one complete JSON response to stdout. Protocol failures are response envelopes;
inspect `ok` and `status` even when the process exits zero. Process/I/O failures
remain distinct transport errors. There is no daemon, hidden Cargo invocation,
automatic compiler installation or arbitrary native compilation.

Send exactly these fields (including an empty `documents` for the handshake):

```json
{"protocol":1,"operation":"contract","documents":[]}
```

```json
{"protocol":1,"operation":"check","documents":[{"document":"scene.fluxr","source":"fluxr 1\npub main 0 int ret 7"}]}
```

Operations are `contract`, `parse` and `check`. Unknown/duplicate fields at every
request-object level, unsupported versions/operations and trailing JSON fail
explicitly. `parse` uses the common reader but returns `status: "unchecked"`
and empty exports. It does not imply semantic admission. `check` calls
`SourceDocument::parse_named(...).compile()` just as runtime installation does;
it returns `status: "checked"` only after every document succeeds. Documents are
checked independently, not linked together; entry-bundle linking is a separate
existing API. A declared native span is metadata, not permission to install
new native capabilities in an existing host.

Every envelope has `protocol`, `compiler_contract`, `language_version`,
`diagnostic_schema`, `limits`, `ok`, `status`, `documents`, `diagnostic`, `error`.
The contract is `fluxr-checked-frontend-v1`, protocol 1, source notation 1,
diagnostic schema 1. Each document records:

- `source`: caller document label and `revision`, SHA-256 of exact original UTF-8
  bytes including native items, whitespace and literal spelling.
- `semantic_version`: the reader's semantic version (currently 2), independent
  of notation, protocol, diagnostics and artifact encodings.
- `has_checked`: whether the reader found checked declarations.
- `exports`: sorted name-to-`[parameter_types,result_type]` map from the compiled
  module. Types reuse `structured::Type` serde: `unit`, `bool`, `i64`, `u64`,
  `f32`, or single-field `record`/`enum`/recursive `list` objects.
- `native_spans`: ordered exact half-open original UTF-8 byte ranges; and
  `native_digest`: the unchanged common reader's framed native identity.

No executable, AOT code or checked metadata is returned on failure, including a
failure later in a batch or during response serialization. Language rejection
has `status: "rejected"` and the first [FLX-009 diagnostic](checked-diagnostics-v1.md).
Framing, version and aggregate budget errors have `status: "error"`, a distinct
tooling `error`, and no diagnostic. The released runtime control error envelope
still has its existing schema; this interface consumes the additive sidecar.

Limits are 256 documents, unique labels at most 256 UTF-8 bytes, 8 MiB aggregate
original source, 50,462,720 request bytes (six-byte JSON escaping plus label and
framing allowance), 2 MiB response bytes and one diagnostic. Reader/checker
node, declaration, depth and compiled-instruction limits remain unchanged.
Serialization stops before appending an overflowing fragment and returns a
small tooling error instead of partial metadata. Output is deterministic for
the same request and compiler, with no timing fields. Library `evaluate(Request)`
exposes the same admission and object metadata; use `handle_json` for bounded
wire output. It does not accept or return a compiled executable.

Python orchestration uses an explicitly supplied `--compiler` or
`FLUXR_COMPILER` and verifies the handshake before checking. Receipts also pin
the executable's SHA-256. Missing/incompatible compilers fail with installation
guidance. Build that compiler once as an installation concern, then use:

```sh
python3 -B tools/fluxr.py check PROJECT.json --compiler /path/to/fluxr-cli
python3 -B tools/fluxr.py build PROJECT.json OUTPUT --compiler /path/to/fluxr-cli \
  --target-dir EXTERNAL_APPLICATION_TARGET --logs EXTERNAL_LOGS
```

`check` reads the manifest and source catalog, requests checked metadata and
validates project paths/roles; it writes no generated Rust and starts neither
Cargo nor rustc. Python projects only reader-approved native spans, verifies
their exact endpoints/framed digest and never parses checked syntax or converts
binary32 literals. Build validates AOT source/contract/export receipts in an
external preparation directory before exporting a new output. Existing outputs
are never overwritten. Compiler timeout, nonzero exit, malformed/truncated JSON,
pipe overflow or identity/inventory mismatch cannot promote an output. Stdout
is capped at 2 MiB, stderr at 64 KiB, and the caller timeout must be finite and
positive. The compiler is a trusted local executable, not a hostile-code sandbox.
Native compilation, lock projection and their ordinary build logs retain the
existing builder behavior after frontend admission.

Legacy Python `parse_source`, `emit` and `export` remain **unchecked syntax-only
projections** for compatibility, with explicit unchecked status in their object
or CLI receipt. They can reject syntax the authoritative reader would admit;
they do not decide checked build admission. Their generated application still
uses the mandatory runtime admission gate. `compile_checked_bindings` refuses
unchecked project objects. Never treat a legacy projected export list as checked.

Conformance lives in `tools/unified_tests/frontend_corpus.json`, consumed by
`tests/frontend_protocol.rs` and `tools/unified_tests/test_frontend.py`. Repeated
segments compactly freeze boundary cases without storing megabytes of padding.
Run the Python suite with `FLUXR_TEST_COMPILER` pointing to the existing binary.
Run the Rust measurement with `cargo test --locked --test frontend_protocol
frontend_warm_check_latency -- --ignored --exact --nocapture`; pair it with
`tools/unified_tests/measure_frontend.py --compiler ... --output NEW_EXTERNAL.json`.
These report small-workload in-process checks separately from process startup
and end-to-end client checks. They exclude one-time bootstrap and claim no
latency threshold, production workload qualification or cross-platform parity.
