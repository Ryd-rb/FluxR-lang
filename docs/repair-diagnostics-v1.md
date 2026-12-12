# Pinned repair diagnostics

The [check-json repair option](checked-diagnostics-v1.md#request-repair-context)
exposes the same report to CLI clients.

`structured::diagnostics::diagnose_source(DiagnosticRequest)` checks one current
FluxR source document and returns a read-only `DiagnosticReport`. It does not
return an executable program or accept a recovered prefix. Ordinary parsing,
checking, diagnostic JSON and frontend protocol 1 retain their existing contract.

```rust
use fluxr::structured::diagnostics::{diagnose_source, DiagnosticRequest};
let report = diagnose_source(DiagnosticRequest {
    document: "main.fluxr",
    source: "fluxr 1\npub main 0 int ret add 1",
    expected_revision: None, // supply the exact original SHA-256 when repairing
    max_json_bytes: 4096,
})?;
let json = report.to_json_limited(4096)?;
assert_eq!(report.status, "rejected");
Ok::<(), &'static str>(())
```

The source identity hashes the exact original UTF-8 bytes, including whitespace
and native items. A supplied revision must equal the lowercase SHA-256 digest.
A mismatch yields `stale_source` before parsing and carries no compiler diagnostic
or repair context. Other report statuses are `checked` and `rejected`.

Rejected reports retain the existing diagnostic codes and original half-open
UTF-8 byte coordinates, including `[len,len)` at EOF. The optional `context`
identifies an owning checked function when proven, expected and received kinds
or types, and the innermost counted statement block when known. A missing fixed
prefix operand at EOF has a one-based `missing_operand_index` and `operand_count`.
Its hint asks for an expression and a complete recheck. A malformed subtree does
not acquire its parent's missing-operand hint. Unknown details remain absent and
the projection does not guess replacement literals, missing counts or types.
Parser received tokens are represented by kind, without copying their content.

Requests allow at most 8 MiB of source and 256 bytes of document label. Output
budgets must be 80 through 65,536 bytes. Configuration, input-limit and output-limit
failures return an explicit Rust `Err`. Both request evaluation and
`to_json_limited` reject insufficient budgets to preserve coordinates,
source identities and context. They return only complete JSON within the budget.

Apply any repair to the pinned source and rerun full checking. The report
does not predict how often a model will repair a failure.
