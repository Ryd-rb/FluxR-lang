# Trace changes to affected checks

Use `fluxr::collaboration::ImpactIndex` to compare two admitted structured
snapshots. A changed helper can affect every caller even when the caller's
signature and body are unchanged. The query follows resolved edges in both
snapshots, including cycles, removed edges and unregistered helpers.

This is a shadow comparison. Run **all** checks in the independent host
catalog, including when a receipt suggests a smaller observation pass.
`required_checks()` returns the complete applicable list. A receipt cannot
authorize an omission, an activation or a prepared-code cache hit.

## Build the catalog

Give each `ImpactCheck` a unique ID across tests, obligations and preparation
keys. A preparation ID identifies host work that may need rebuilding.
Mark mandatory checks explicitly. Use declaration roots for transitive
behavioral dependencies. Name both the receiver and the function for a
method. Use semantic resources for specific additional dependencies, such
as a target contract, input or record layout. A resource naming just the
body of a caller cannot describe the behavior of all its callees.

```rust
use fluxr::collaboration::{
    DeclarationKey, ImpactCatalog, ImpactCheck, ImpactCheckKind, ImpactIndex, Snapshot,
};
use fluxr::structured::Source;

let make = |n: i64| {
    let source = Source::parse_compact(&format!(
        "v2 (fn helper () i64 = {n}) (pub run () i64 = (call helper))"
    )).unwrap();
    Snapshot::new(source, vec![]).unwrap()
};
let before = make(0);
let after = make(1);
let check = ImpactCheck {
    id: "run-result".into(),
    kind: ImpactCheckKind::Test,
    mandatory: false,
    roots: [DeclarationKey { name: "run".into(), receiver: None }].into(),
    resources: Default::default(),
    unknown: Default::default(),
};
let catalog = ImpactCatalog::trusted_complete(
    &before, &after, vec![check], Default::default(), Default::default()
).unwrap();
let receipt = ImpactIndex::new(&before, &after).query(Some(&catalog)).unwrap();
assert_eq!(receipt.selected_checks[0].check.id, "run-result");
assert_eq!(receipt.required_checks().len(), 1);
assert!(receipt.shadow_only && !receipt.omission_authorized);
```

The host owns the complete check set, roots, fixtures, runtime inputs,
external actions and their dependencies. The fourth argument to
`trusted_complete` includes changed resources outside the source comparison.
The fifth records uncertainties applying to the whole catalog. Use a check's
`unknown` field for uncertainties specific to that check. Declare unknown
aliases, indirect calls and untrusted edges even when some roots are known.
A host that silently omits a root can make a shadow prediction unsound.

## Interpret the receipt

The `fluxr-shadow-impact-v1` receipt carries both snapshot revisions,
invalidated symbols and resources, applicable and mandatory IDs, selected
checks and fallback reasons. A selection can have multiple causes. Inspect
each change classification and its source resource to distinguish interface,
implementation, state and effect changes.

Use `ImpactIndex::with_cached_manifests` to check cached graphs. It compares
each complete manifest with the compiler's graph, so omitting a single
resolved edge fails even when snapshot IDs agree. Missing or stale graphs,
unresolved dependencies and uncertain effects select the full set.
A missing, invalid or stale host catalog cannot establish the denominator.
On any error, recover the current trusted catalog and run the complete suite.

The catalog allows up to 4,096 checks and 16,384 dependencies including
declared host changes. IDs and dependency names are bounded to 256 bytes.
The query also limits graph work and the number of cause records. A refusal
preserves the full validation requirement.

## Reproduce the shadow comparison

Run `cargo run --locked --release --example bench_shadow_impact -- 12`.
The example generates 32 exports per graph and checks independent functions,
chains, trees, cycles, sparse calls, traps, deletions and four kinds of
uncertainty. The test inputs and expected failures are withheld from the
selector. One mandatory test runs in every selection. All 32 tests run on
both snapshots, then the candidate is also observed on the selected set.
The candidate pass order rotates. A missed failure or unequal repeated
observation fails the example.

Timings are nanoseconds. Compare `full_ns` with the sum of `index_ns`,
`catalog_ns`, `query_ns` and `selected_ns` to estimate the cost of a
hypothetical selected pass. Actual shadow work also includes `full_ns` and
`baseline_ns`. Snapshot preparation is recorded separately as `compile_ns`.
The costs cover local portable checks and exclude external scheduling.
Finite agreement on these generated graphs cannot establish completeness
for other applications or authorize skipping tests.
