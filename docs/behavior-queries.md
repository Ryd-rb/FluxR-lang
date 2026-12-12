# Search checked dependencies

Use the [local edit session](edit-session-v1.md) to find declarations by
their transitive effects and resolved calls. Search reads the active base.
It cannot edit a draft or grant access to a service.

Try `fluxr-cli edit-session tests/fixtures/behavior_invoice.fluxr`. Send
the following command inside the usual request with the ready reply's
protocol, base and a fresh request ID.

```json
{
  "op": "behavior",
  "query": {"kind":"input_read","name":"tax"},
  "limits": {"max_items":2,"max_bytes":4096},
  "brief": true
}
```

In this example, `Net.quote` reads `tax`, and `invoice` can reach that read
through a cycle. `Gross.quote` has the same method name and a different
receiver. It does not read `tax`. The uncalled helper `unused` still appears
because the query considers all visible declarations.

| Query object | Matches |
| --- | --- |
| `{"kind":"callers","declaration":{"receiver":"Net","name":"quote"}}` | At least one resolved call edge leads to that exact declaration. A cycle can include the declaration itself. |
| `{"kind":"input_read","name":"tax"}` | A declaration reads that input itself or through a callee. |
| `{"kind":"local_write","declaration":{"name":"adjust"},"local":"total"}` | A path reaches mutation of this specific binding, including list and field updates. |
| `{"kind":"service","name":"audit"}` | A path reaches a call to this visible service contract. |
| `{"kind":"unknown_effects"}` | A host, native or hidden dependency limits static knowledge. |

## Read the evidence

Each row identifies a declaration and its original UTF-8 byte range, with
an exclusive end. The span covers the declaration. `matched: "proven"`
means the checked graph establishes a static match. A path can still be
unreachable at runtime. `possible_unknown` keeps a candidate whose effects
cannot be ruled out. Keep those rows separate from proven matches.
Review `unknown_effects` even on proven rows. Neither missing rows nor
empty effect sets certify purity or authorize skipping tests.

The full response includes transitive input reads, qualified writes,
visible services and the source and declaration revisions. Use `brief: true`
to keep just the declaration, span, match status and unknown effects per row.
The session envelope still carries the source revision and epoch. Both views
return the same ordered matches and continuation. The index has no runtime
allocation evidence. `allocation_evidence: "not_collected"` leaves allocation
and hotness questions open.

For the next page, send the same query and limits with the returned
`next` object as `cursor`. Stop on null. Default limits are 32 rows and
16 KiB. Choose 1 to 256 rows and 512 to 65,536 bytes. The byte limit covers
the full page including room for continuation, before the optional brief
projection and session envelope. Increase the budget if one row will not
fit, then restart from the first page. A changed query, visibility policy,
budget, source or publication epoch invalidates the cursor. Preview keeps
the active base. Publication discards the old index.

## Host visibility

In Rust, construct `collaboration::BehaviorIndex::new_at_epoch` from the
admitted snapshot, its parsed `SourceDocument` and the publication epoch.
Supply a host-owned `BehaviorVisibility` to each `query`. It lists the
declaration keys and service names that may be disclosed. The host must
also authorize the document label, source locations and input schema before
sharing results. Cursors carry no authority. The session exposes the checked
declarations already available through `inspect` and the service contracts
of its checked module. Actual service execution requires separate authority.
