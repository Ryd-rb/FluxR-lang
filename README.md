# FluxR

Build live interfaces with [FluxR UI](docs/live-ui.md). The main Rust crate
includes checked components, runtime editing through MCP and virtual data views.
Run the website, game HUD and synthetic trading desk in a browser or a dedicated
native window. Each sample declares its own theme in FluxR. Northstar includes nine live chart modes.
Play [Asteroids](examples/games/asteroids/README.md), a game authored entirely in checked FluxR.

For smaller agent requests, [inline type codes](docs/unified-runtime-v1.md#inline-type-codes)
encode a signature in one whitespace-delimited token. For example,
`pub ratio @uuu x y ret div x y` takes two unsigned arguments and returns
their checked quotient. Use
`fluxr-cli type-codes SOURCE` for a checked projection. Request a single
declaration with [`fluxr-cli edit-context SOURCE DECLARATION_JSON --agent`](docs/current-source-edits-v1.md#expand-a-brief-context)
and use [`edit-node`](docs/current-source-edits-v1.md#replace-one-node) to
prepare a change against the inspected revision. Use
[`edit-structure`](docs/current-source-edits-v1.md#edit-a-block-or-change-local-storage)
to insert statements, replace blocks or change a function's locals and body
together. Ask for [typed completions](docs/current-source-edits-v1.md#ask-for-typed-expression-completions)
with `edit-context --suggest` or `--complete` before filling an expression.
For repeated edits, start [`fluxr-cli edit-session SOURCE`](docs/edit-session-v1.md).
Use [short draft handles](docs/edit-session-v1.md#short-draft-handles)
to avoid repeating a full selector on each request.
Rust hosts can [fork a speculative session](docs/edit-session-v1.md#fork-a-speculative-session)
to prepare independent candidates against one pinned source.
Use [behavior queries](docs/behavior-queries.md) to locate callers, input
reads, local writes and service dependencies.
Hosts can [reserve semantic resources](docs/semantic-ownership.md)
to prepare independent edits in one file under a common publication epoch.
For changes that must land together, [check the combined candidate](docs/composition.md)
against each author's requirements before publication.
To recover a stale statement after a sibling edit,
[request a checked rebase](docs/statement-rebase.md).
[Trace affected checks](docs/structured-impact.md) across two snapshots
while keeping the full suite mandatory.
[Play with a keyboard or Windows controller](crates/fluxr-game-host/README.md#live-controls)
in a locally built game host.
[Replay muted trials](crates/fluxr-game-host/EXPERIMENTS.md#replay-a-muted-trial)
to compare game changes from the same checkpoint.
[Upgrade game and task state](crates/fluxr-game-host/STATE.md#publish-a-migration-chain)
through multiple schemas in a single publication.
Use [continuous runtime publication](docs/continuous-runtime.md) to switch
future calls while older calls finish against their pinned generations.
For local failure analysis, [record and replay task schedules](docs/task-replay.md)
against a fresh control instance.
The [typed JIT and Rust AOT](docs/prepared-execution.md)
support unsigned division, remainder and Boolean negation on eligible paths.
Rust hosts can [bind a binary unsigned export](docs/prepared-execution.md#bind-a-binary-unsigned-export)
once and check the revision, cancellation flag and resource limits on each call.
For recurring power-of-two divisors, hosts can measure
[guarded division](docs/prepared-execution.md#specialize-a-recurring-divisor)
against the generic binding.
Use [atomic batches](docs/prepared-execution.md#execute-an-atomic-unsigned-batch)
to process contiguous unsigned rows and publish output only on success.
[Vector batches](docs/prepared-execution.md#vectorize-checked-unsigned-addition)
offer opt-in AVX2 for checked unsigned addition.
[Two-stage batch fusion](docs/prepared-execution.md#fuse-two-batch-stages)
can eliminate an intermediate buffer for compatible additions.
The typed JIT supports [short-circuit expressions](docs/prepared-execution.md#short-circuit-expressions)
with checked scalar operands across branches.
[Borrowed list scans](docs/prepared-execution.md#borrowed-integer-list-scans)
support checked sum and membership without copying the input on eligible calls.
Rust hosts can also [choose when to prepare code](docs/prepared-execution.md#choose-preparation-by-expected-reuse)
using measured costs and a forecast for the current revision.
For a failed check, request a [repair diagnostic](docs/checked-diagnostics-v1.md)
with `fluxr-cli check-json SOURCE --repair SOURCE_SHA256 4096`.
Rust test hosts can [reduce a counterexample](docs/testing.md#reduce-a-counterexample)
and replay the failure against its pinned source. They can also
[check a guarded division rewrite](docs/testing.md#validate-a-division-rewrite)
before measuring its cost.

FluxR is a compact, checked language for programs embedded in Rust applications. A host can load a module, call its exports, and replace checked code while it runs. The portable VM and supported native execution paths use the same checked semantics.

## Run your first program

The [hello example](examples/unified/hello.fluxr) exports a function named `main`. It takes zero arguments and returns a signed integer.

```text
fluxr 1
pub main 0 int ret add 40 2
```

From the repository root, use Cargo with the toolchain pinned in `rust-toolchain.toml`. The first run downloads the locked dependencies. To keep build products outside the checkout, set `CARGO_TARGET_DIR` to a sibling directory as shown in the [build guide](docs/integration.md).

```sh
cargo run --locked --bin fluxr-cli -- run examples/unified/hello.fluxr main '[]'
```

The result contains `{"i64":42}`. To try loops and unsigned integers, run Euclid’s algorithm with two arguments.

```sh
cargo run --locked --bin fluxr-cli -- run examples/cookbook/gcd.fluxr run '[{"u64":48},{"u64":18}]'
```

The result contains `{"u64":6}`. The [cookbook](examples/cookbook/README.md) pairs each FluxR program with its Rust implementation and executable tests.

## Explore the language

| To | Start here |
| --- | --- |
| Write checked functions and understand types, traps and execution limits | [Language and runtime](docs/unified-runtime-v1.md) · [Checked semantics](docs/current-semantics.md) |
| Embed FluxR in Rust and replace code in a running host | [Runtime API and live injection](docs/unified-runtime-v1.md#live-injection-into-a-compiled-process) · [Native interoperability](docs/native-rust-v1.md) |
| Check a project, inspect diagnostics or run its tests | [Frontend](docs/frontend-v1.md) · [Diagnostics](docs/checked-diagnostics-v1.md) · [Test runner](docs/testing.md) |
| Build an application or try a playable checked example | [Application host](docs/application-host.md) · [Relay Yard](examples/games/arena/README.md) |
| Compute local sentence vectors or ordered label scores with a pinned tool | [CPU BERT service](docs/bert-service.md) |
| Inspect a running graphical development build | [Development overlay](docs/development-overlay.md) · [Web host verification](web/verify.md) |

See the [build and verification guide](docs/integration.md) for contributor commands and [supported scope](docs/current-status.md) for platform and device limits. FluxR is distributed under the [MIT license](LICENSE).
