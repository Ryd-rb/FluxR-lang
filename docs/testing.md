# Testing checked and native FluxR programs

`fluxr-cli test-suite` executes checked source from a bounded JSON catalog. Native
Rust items continue to use Cargo's test harness through `fluxr-cli build
--test`. The two routes share the existing checked runtime; neither changes
the language grammar, artifact encoding or JIT implementation. The released
`fluxr-cli test SOURCE REPLAY` command keeps its rule/timeline replay behavior;
checked catalogs use the distinct `test-suite` command.

## Discover tests in checked source

Pass a `.fluxr` file or directory instead of a JSON catalog to discover public
exports named `test_...`. Each discovered test takes zero arguments, declares no
inputs, and returns `bool`. Return `true` to pass; `false` or a runtime trap fails
that case. Ordinary helpers remain checked FluxR functions:

```text
fluxr 1
fn double 1 x int int ret mul x 2
pub test_double 0 bool ret eq call double 1 21 42
pub test_zero 0 bool ret eq call double 1 0 0
```

```sh
fluxr-cli test-suite tests/arithmetic.fluxr
fluxr-cli test-suite tests --mode compare --format json
fluxr-cli test-suite tests --list
fluxr-cli test-suite tests arithmetic.fluxr::test_double --exact
```

Directory discovery recursively reads `.fluxr` files and orders cases by relative
path and export name. Case names are `relative/path.fluxr::test_name`; a single
file uses its basename. Every discovered source must compile, even when it has
no tests or its tests are filtered. Native spans and malformed test signatures
are admission errors. Discovery rejects symlinks, paths outside the catalog path
contract, more than 16,384 directory entries, nesting beyond 32 levels, more than
4,096 cases, source files over 8 MiB, and combined source over 32 MiB. Point it at
the intended test directory. It does not silently skip build or dependency trees.

Discovered tests reuse the existing selection, output, resource limits and
execution modes. Each case owns separate portable/prepared workspaces; a trap
does not stop later cases unless `--fail-fast` is requested. Checked tests have
no mutable global state or supplied native services. This isolation is checked
VM state isolation, not an operating-system process boundary. Source bytes are
snapshotted at admission; later file edits cannot change the run. The report's
catalog identity hashes the generated deterministic catalog, while source
identities separately identify the retained bytes. An empty selection fails
unless `--allow-empty` explicitly permits it.

Use the JSON catalog for arguments, input snapshots, explicit resource limits,
expected traps/compile failures, ignored cases and generated properties. Native
integration tests continue to use the compiled Cargo harness.

Checked applications that need real I/O use `fluxr-app-host test BUNDLE SUITE`. Per-case projects, SQLite state, restart and loopback fixtures let tests exercise production exports and assert their receipts in FluxR. [Application host testing](application-host.md#checked-integration-tests)

## Run the cookbook

Build the CLI with locked dependencies and an external target directory, as in
the [integration guide](integration.md). Then run:

```sh
"$CARGO_TARGET_DIR/release/fluxr-cli" test-suite examples/cookbook/tests.json
"$CARGO_TARGET_DIR/release/fluxr-cli" test-suite examples/cookbook/tests.json \
  --mode compare --test-threads 1 --format json
"$CARGO_TARGET_DIR/release/fluxr-cli" test-suite examples/cookbook/tests.json \
  checked_affine::example --exact
"$CARGO_TARGET_DIR/release/fluxr-cli" test-suite examples/cookbook/tests.json --list
```

The default mode uses the prepared-call API, which may choose a native route or
portable fallback. A prepared handle does not prove native execution. Compare
mode executes both portable and prepared calls and compares exact values or
error text. Reports identify the actual selected routes.

## Catalog and assertions

The catalog has `format: "fluxr-tests-v1"` and a `tests` array. Each test has a
unique `name`, a catalog-relative `source`, an `export`, and `expect`. Optional
`arguments` and `inputs` arrays default to empty. Values use the existing
runtime JSON encoding: `"unit"`, `{"bool": true}`, `{"i64": 7}`, `{"u64": 7}`,
or `{"f32": 1065353216}` for the exact binary32 bits of 1.0. Records, lists and
variants retain their existing ordered Value encoding; see the
[runtime guide](unified-runtime-v1.md).

For example, this retained cookbook case calls the complete
`checked_affine.fluxr` program beside its catalog:

```json
{
  "format": "fluxr-tests-v1",
  "tests": [{
    "name": "checked_affine::example",
    "source": "checked_affine.fluxr",
    "export": "run",
    "arguments": [{"i64": 7}, {"i64": 3}, {"i64": 2}],
    "expect": {"value": {"i64": 23}}
  }]
}
```

Exactly one expectation is required:

| Expectation | Passing condition |
| --- | --- |
| `{"value": VALUE}` | The checked call returns exactly that Value, including floating-point bits. A Boolean assertion export uses `{"value":{"bool":true}}`. |
| `{"error": "substring"}` | The selected export exists, compiles, and returns a runtime error containing the nonempty substring. |
| `{"compile_error": "substring"}` | Parsing or checked compilation fails with the nonempty substring. `export` may be omitted. |

Source I/O errors, missing exports, unsupported native spans and harness errors
cannot satisfy an expected runtime/compilation error. A successful call where
an error was expected fails. Use a specific diagnostic substring; broad text
cannot establish which invariant failed. Regressions that require exact trap
order should also compare exact errors through the Rust API, as the cookbook
does.

Tests may set `limits` with all three existing fields, `instructions`, `cells`
and `frames`. Defaults are 50,000 instructions, 16,384 cells and 64 frames.
Zero is valid for intentional exhaustion tests. A test may set a nonempty
`ignore` reason. Ignored cases remain visible and never count as passed.

## Selection, repetition and parallel execution

| Option | Meaning |
| --- | --- |
| Positional `FILTER` | Select names containing this string. |
| `--exact` | Match the full name; also applies to skip filters. |
| `--skip FILTER` | Exclude matching names; may be repeated. |
| `--list` | List selected cases without compilation or execution. All catalog/source admission checks still run. |
| `--ignored` | Select and run only explicitly ignored tests. |
| `--include-ignored` | Run ordinary and ignored tests; incompatible with `--ignored`. |
| `--fail-fast` | Stop scheduling after an observed failure. Already-started parallel work completes. |
| `--repeat N` | Execute runtime cases 1–100 times. Compilation is cached once per selected source. |
| `--test-threads N` | Use 1–8 workers; default 1. Each test owns its workspaces. |
| `--mode portable`, `prepared`, `compare` | Select the execution comparison described above. |
| `--format text`, `json` | Human-readable output or `fluxr-test-results-v1` JSON on stdout. |
| `--allow-empty` | Explicitly allow an empty selection; otherwise it is an error. |

Reports follow catalog order even when execution is parallel. Parallel
fail-fast does not guarantee which other cases have already started. Reports
separate passed, failed, ignored, filtered and not-run counts. Listing is not a
passing test run. Failure or harness error returns a nonzero process status.
There are no automatic success-producing retries.

## Deterministic property tests

An optional `property` object declares a `seed` (u64), `cases` (1–1024),
`generators` and optional `shrink` Boolean. Property exports must return Boolean
and expect `true`. A property replaces fixed arguments; fixed host snapshot
inputs remain available. Generators must match the export's parameter types,
including the declared element type of an empty list. The supported generators
are:

| Generator | Domain |
| --- | --- |
| `{"kind":"bool"}` | Both Boolean values |
| `{"kind":"i64","min":-100,"max":100}` | Inclusive signed range |
| `{"kind":"u64","min":0,"max":100}` | Inclusive unsigned range |
| `{"kind":"bool_list","min_len":0,"max_len":16}` | Flat Boolean lists with inclusive length bounds |
| `{"kind":"i64_list","min_len":0,"max_len":16,"min":-100,"max":100}` | Flat signed lists with inclusive length and element bounds |
| `{"kind":"u64_list","min_len":0,"max_len":16,"min":0,"max":100}` | Flat unsigned lists with inclusive length and element bounds |

List lengths must satisfy `0 <= min_len <= max_len <= 4096`; zero-length and
fixed-length domains are valid. Integer element ranges use the same inclusive
domains as the scalar generators, including the full i64/u64 ranges. Lists are
homogeneous and flat; nested-list or arbitrary composite generators are not
supported. The catalog format remains `fluxr-tests-v1`.

SplitMix64 gives deterministic input generation from the catalog seed. Existing
scalar-only catalogs retain their seed sequences: every scalar argument consumes
one draw. Each list consumes one length draw, even for a fixed or empty length
domain, followed by one draw per element in list order. Arguments are generated
in catalog order; each repetition restarts the seed. The failing report retains
seed, case index, repetition, original argument values, reduced argument values
and shrink evaluation count. Replaying the same catalog reproduces these inputs
independently of worker count. Copy either reported argument vector into a fixed
case to retain an exact regression independent of future generator changes.

Shrinking visits arguments in declaration order and uses at most **128 candidate
evaluations in total** for a failing case. For each list, it first tries deleting
contiguous chunks, starting with the largest deletion allowed by `min_len` and
trying offsets from left to right. After an unsuccessful pass it halves the
chunk size; after an accepted deletion it restarts with the largest allowed
chunk. It then visits retained elements from left to right, using the existing
scalar reductions: `true` toward `false`, signed integers toward zero clamped
to their declared range, and unsigned integers toward their minimum, with
midpoint attempts for integers. Scalar arguments retain the same reductions.

A candidate is accepted only when it preserves the original failure signature.
Runtime-error failures retain exact error text, so a different trap cannot
replace them; backend disagreements retain the existing mismatch category.
Successful candidates are always rejected. Every accepted value stays within its
declared length and element domains. The report's `shrink_evaluations` counts
the attempts actually executed, and an exhausted budget retains the last
accepted counterexample. Compare mode reserves both backend calls for every
attempt. Shrinking is a bounded reduction, not a proof of a globally minimal
counterexample. It does not implement arbitrary recursive strategies, external
state machines or an entire third-party Rust property-testing ecosystem.
Hand-picked edge cases and independent Rust references remain necessary, and
broader I19 acceptance remains open.

## Reduce a counterexample

Use `fluxr::testing::reducer` when a failure also depends on the input
snapshot, an ordered sequence of calls or the execution limits. The
existing catalog shrinker and `test-suite` format remain unchanged.

Run this example with an external Cargo target directory.

```sh
cargo run --locked --release --example bench_counterexamples
```

[The example](../examples/bench_counterexamples.rs) injects three local
defects. Reassociating `(i64::MAX + 1) + -1` hides the first overflow.
A second comparator changes a returned integer. A third counts one
extra callback when two events occur in a particular order. These are
test doubles. No external callbacks run.

Each JSON line includes the original case, the compact mismatch, a
reduced replay, byte counts, replay count and elapsed microseconds.
`fresh_replay_us` includes checking and authorizing the reduced case
again. The reducer's count covers comparisons during the search,
including the original confirmations. It excludes the separate checks
afterward.

### Record and replay

1. Build a `ReplayCase` with `ReplaySource::new`, an export, the original
   arguments and inputs, ordered events, per-call limits, a failure category,
   the current target and a versioned comparator name. Each event invokes
   the same export independently. Callback counts refer to checked call
   boundaries. Floating-point values use their exact `Value::F32` words.
2. Supply the trusted target, comparator name and local Rust comparator
   independently to `CheckedSandbox::authorize`. The reference runs checked
   portable code. Native source spans and required host services are
   rejected. The target records host architecture, OS and route. Retain
   the build and comparator implementation separately for reproduction.
3. Call `reduce` with a replay count and duration cap. Check `stop` and
   `mismatch` before using the result. A timeout, flaky pair or depleted
   budget can leave only the original case or an intermediate reduction.
4. Save `report.replay.json` byte for byte with its `sha256`. Verify
   `ReplayCase::from_json` against the retained digest. Authorize a fresh
   sandbox and call `replay` to obtain the reference and candidate outcomes.
   The digest detects changes. Trust in a comparator comes from the host.
   Replay data contains source and inputs, so share only the mismatch and
   an approved reference when those data are private.

### What the search checks

Each proposal needs two identical comparisons. Reduction preserves the
failure category and ordered traps on each side. It tries contiguous
event deletions, then root and event arguments and inputs, then limits.
Deletion tries the full length and successively halved chunks from left
to right. Scalar steps try false, zero or a midpoint. Flat lists admit
deletions and scalar steps. Float words, records and variants are opaque.
Instruction, cell and frame budgets try zero and half their current value.
The search restarts on acceptance. `LocalMinimum` means no single step
from this menu preserved the failure. Two observations cannot establish
that every run will agree.

The v1 replay limit is 1 MiB, with up to 256 events and 65,536 input
cells. Reduction accepts at most 4,096 comparisons and 60 seconds. It
also bounds projected invocation count, fuel and cell work across the
original sequence and all attempts. The deadline is cooperative. A
trusted Rust comparator must bound its own work and return promptly.
The harness cannot preempt a stalled callback or isolate hostile code.

## Validate a division rewrite

Use `fluxr::testing::rewrite` to test a specific proposal for an argument-only
unsigned quotient. When the divisor is exactly `2^k` for `0 <= k < 64`,
the logical right shift of the numerator by `k` gives the same integer
quotient. The arithmetic identity says nothing about admission, fuel,
source locations, callbacks or the code emitted by a particular compiler.

The test host pins the checked source, export, generation, revision, target
and divisor. Only the complete `x / y` export is eligible. A different
divisor takes the original path, including the division-by-zero trap.
A successful test grants no authority to install code or alter dispatch.

The default check covers every ordered pair from 0 through 255, the
cross-product of full-width boundary values around powers of two, 512
deterministically generated pairs and 210 combinations of limits and
divisors. Restoring long division in a wider integer type provides an
independent quotient. The checker compares values, ordered resource
failures and arithmetic errors against portable execution and the existing
guarded implementation. Equal inputs are included. Scalar operands have
no mutable storage aliases. Host effects are excluded by admission.

Use `validate` with a `RewriteRequest`, a separately trusted
`RewriteGrant` and `ValidationOptions`. See the
[executable tests](../tests/checked_rewrite.rs) for construction. Check
`semantics_passed` and `native_guard_tested` separately. A portable result
alone does not exercise a native shift. Even a native pass covers only the
observations in the report. It provides no machine-code proof or
performance guarantee.

Five closed test proposals simulate truncating a numerator, losing a
divisor guard, dividing before admission, undercharging an instruction and
recording an extra callback. The callback changes a local observation
counter and makes no service call. A failed admission returns an error
before comparison. For a reproducible mismatch, keep the request and
the reduced witness's `replay.json` and `replay.sha256`. Decode them with
`ReplayCase::from_json`, then use `replay_witness` with the original host
grant. The [reducer](#reduce-a-counterexample) reports whether the result
is locally minimal. It can reach its replay budget before that point,
especially for large divisors and multi-event witnesses. The last confirmed
witness remains replayable. A digest identifies data and conveys no authority.

### Measure the whole trace

Run the [example](../examples/bench_checked_rewrite.rs) on a supported
x86-64 host with an external Cargo target directory.

```sh
cargo run --locked --release --features typed-jit --example bench_checked_rewrite -- 20
```

Each round rotates six arms over the same inputs. The generic and guarded
arms start with separate fresh modules. The validated arm pays for a full
validation, then independently binds and prepares the guarded call. The
portable control forces the interpreter on an ordinary bound handle, so
its total includes the cost of binding that handle. The three Rust arms
measure a division kernel, a checked call and a checked call with the same
specialization. The Rust executable is already compiled.

`total` covers each complete run from setup through destruction. It includes
eight initial calls, the measured loop and its result checks. It excludes
input generation, reference checksums and JSON reporting. `warm` covers the
loop with input indexing, route assertions for the native calls and a
rolling checksum. `validation` and `preparation` are components of the
validated total. Each array gives elapsed nanoseconds, Rust allocation
requests and requested bytes in that order. Requested bytes are cumulative.
The code sizes describe emitted bodies and exclude mapping slack. Compare
paired arms at the same horizon and hit rate before considering a change.

## Admission and safety boundaries

Catalogs reject unknown fields and duplicate JSON keys at every nesting level.
Source paths must be safe relative paths, with no traversal or symlinks below
the catalog directory. Files must be regular files. Sources are read once and
retained for the run. This is trusted local testing, not a concurrently mutated
filesystem or hostile-code sandbox.

| Bound | Maximum |
| --- | ---: |
| Catalog bytes | 8 MiB |
| Individual source / total distinct sources | 8 MiB / 32 MiB |
| Tests | 4,096 |
| Arguments / input values | 64 each |
| Generated list length | 4,096 |
| Generated argument cells per property case | 262,144 |
| Nested test-value depth / visited cells | 32 / 262,144 |
| Per-call instructions / cells / frames | 1,000,000 / 262,144 / 256 |
| Selected invocation reservation | 65,536 backend calls |
| Generated argument cells reserved across the selected run | 4,194,304 |
| Selected instruction reservation | 1,000,000,000 |

Generated argument admission reserves the declared maximum sizes before any
generation: each scalar costs one cell and each list costs `1 + max_len` cells.
Their sum must not exceed 262,144, even if a particular seed would produce
shorter lists. This reservation is separate from the existing fixed-input and
fixed/expected-value checks, and from the per-call VM cell limit. A catalog can
therefore intentionally exercise runtime cell exhaustion without bypassing the
generator's allocation cap. Catalog validation covers every case, including
those later ignored or filtered.

Execution also reserves generated argument cell work across the selected run.
For each selected, nonignored property, multiply its maximum generated argument
cells by `(cases + shrink_allowance) * repeat * backend_count`, where
`shrink_allowance` is 128 when shrinking is enabled and zero otherwise, and
`backend_count` is two in compare mode and one otherwise. The sum must not exceed
4,194,304; fixed cases contribute zero to this additional reservation. This
conservative bound limits cumulative list work and retained property
counterexamples. Its maximum equals the existing 65,536-call limit times the
64-scalar-argument limit, so it does not newly reject scalar-only catalogs that
satisfy the existing reservations.

Invocation and instruction reservations include repeats, both comparison
backends and the maximum possible shrink work. The existing compiler limits
still apply. Checked catalogs neither execute Rust spans nor grant host services.
Use the application/native route
for those integrations. VM fuel cannot interrupt trusted native I/O. For long
qualification runs, apply the external [resource coordinator](resource-safety-v1.md).

The Rust library exposes `fluxr::testing::load`, `run`, immutable suite catalog
inspection, options and structured reports. The CLI adds no shell execution.
The framework's regression suite is `cargo test --locked --test testing`;
the cookbook's independent Rust oracles are in `tests/cookbook.rs`.

## Independent semantic campaigns

`tools/semantic_campaign.py` provides a separate bounded differential campaign
for generated signed-integer/Boolean programs, assignments and branches.
Expected results and exact first traps come from its independent model and
hand-pinned fixtures, rather than agreement between two production routes.
The test-only `semantic_campaign_driver` example reports portable and prepared
observations through the existing Rust API, including the actual prepared
execution route. The campaign uses existing compiler and runtime interfaces.

The campaign includes explicit `generate`, `run`, `replay`, `reduce` and
`mutations` commands. Its case identity binds the program, ordered calls,
limits, source and generator provenance; replay validates retained content
before recomputing expectations. Reduction is bounded and retains the selected
backend and discrepancy class. Mutation checks require passing controls and
the exact frozen faulty outcomes on both routes. See [the campaign guide](semantic-campaign.md) for
commands, limits and exclusions. Generated reports and replay files belong
outside the source tree; committed frozen fixtures remain test inputs.

## Native Cargo tests

Append ordinary libtest arguments after the literal `--` separator:

```sh
"$CARGO_TARGET_DIR/release/fluxr-cli" build project/fluxr.json \
  "$FLUXR_WORK/native-project" --target-dir "$FLUXR_WORK/native-target" \
  --logs "$FLUXR_WORK/native-build" --test -- \
  checked_runtime_isolated --exact --test-threads 1 --nocapture
```

The frontend preserves argument boundaries and forwards the suffix only to the
final `cargo test` invocation. It rejects a suffix without `--test` and rejects
execution arguments with `--no-run`. Native tests retain Rust assertions,
`Result` returns, `#[should_panic]`, ignored tests, output controls, filtering
and test threads. The generated runtime-admission test is a separate test;
tests needing a runtime must initialize their own fixture and must not rely on
another test's execution order.

`tools/unified_tests/run_native_tests.py` builds a real emitted application test
fixture and verifies these behaviors, including an intentional failing test's
nonzero status. Its outputs are external. The builder, locks, runtime embedding
and standalone-export contracts remain in force.

## Design references and scope

The selection/ignore/output conventions follow the official
[rustc test harness documentation](https://doc.rust-lang.org/rustc/tests/index.html).
Deterministic generated cases and reduction are informed by the
[Proptest introduction](https://proptest-rs.github.io/proptest/intro.html).
Explicit not-run results and conservative parallel fail-fast follow the
distinctions described by [cargo-nextest](https://nexte.st/docs/running/).
The implementation uses existing FluxR/standard-library dependencies; it does
not embed or claim full parity with those independent frameworks. Native
process isolation, async test adapters, doctest extraction, arbitrary strategy
composition and third-party reporter formats are separate capabilities.
