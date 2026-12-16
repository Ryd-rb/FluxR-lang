# Supported scope

The [application host](application-host.md) supports single-command JSON input,
canonical serialization, local schema checks, bounded rationals and pinned
Windows console tools. Optional tool manifests pin a bounded data/dependency
closure and private UTF-8 input file, with opt-in physical-memory floors for
larger jobs. Trusted tools retain the caller's OS permissions. Qualification
of any particular native tool and its dependency closure remains separate.
Supervised tools can opt into a diagnostic-free `unavailable` result for valid
Windows calls that fail before child creation. Configuration errors still trap.

The optional [CPU BERT worker](bert-service.md) provides bounded unpadded
WordPiece sentence vectors via the existing supervised tool contract.
An explicit second mode scores ordered labels with a fixed ModernBERT
uni-encoder. Each mode requires its own compatible checkpoint, tokenizer
and deployment qualification.

[Bound unsigned calls](prepared-execution.md#bind-a-binary-unsigned-export)
reuse a checked two-argument signature and preserve portable trap diagnostics.
Generation checks depend on the host's revision pin. Cancellation is cooperative at entry.
[Guarded division](prepared-execution.md#specialize-a-recurring-divisor)
supports opt-in power-of-two variants for an exact unsigned quotient.
Hosts choose whether to pay the preparation cost.
[Atomic unsigned batches](prepared-execution.md#execute-an-atomic-unsigned-batch)
use a single native crossing for eligible straight-line plans and report the
first failing row without exposing a partial result.
[Checked AVX2 addition](prepared-execution.md#vectorize-checked-unsigned-addition)
preserves the first overflow row on eligible unsigned batches.
[Two-stage fusion](prepared-execution.md#fuse-two-batch-stages) preserves
stage order for checked addition failures and publishes only final output.
[Short-circuit joins](prepared-execution.md#short-circuit-expressions)
preserve the selected path's instruction and cell charges. Arithmetic traps
retain portable diagnostics.
[Integer list scans](prepared-execution.md#borrowed-integer-list-scans)
preserve reverse order, full tag validation and logical copy charges.
Successful calls use the precompiled scan route.
[Opt-in tiering](prepared-execution.md#choose-preparation-by-expected-reuse)
bounds one pending preparation and checks the revision before activation.
The host supplies cost estimates and drives compilation synchronously.

[Behavior queries](behavior-queries.md) report transitive checked dependencies,
source locations and unknown effects with revision-bound pagination.
[Semantic ownership](semantic-ownership.md) permits disjoint reservations
and rechecks opaque local grants and read versions at publication.
[Composition validation](composition.md) binds checked edits and executable
obligations to one publisher revision. Its conclusions cover the supplied cases.
[Explicit statement rebase](statement-rebase.md) checks an edit across
one publication and requires a fresh grant for activation.
[Structured impact](structured-impact.md) reports affected checks and
preparations in shadow mode. All applicable checks remain required.
The [game host](../crates/fluxr-game-host/README.md#live-controls) accepts
XInput controls in the focused Windows game window. Existing frozen executables
keep their original input support. Recorded input remains authoritative for replay.
[Game migration chains](../crates/fluxr-game-host/STATE.md#publish-a-migration-chain)
validate intermediate versions privately and publish the final code and state
together. Recovery uses a retained checkpoint and a fresh publication epoch.
[Muted game trials](../crates/fluxr-game-host/EXPERIMENTS.md#replay-a-muted-trial)
resume pinned inputs on isolated forks and require fresh live publication.
[Continuous runtime publication](continuous-runtime.md) bounds retained
generations and physical calls. Rollback republishes retained code and
state under a new revision. External effects persist.
[Logical schedule replay](task-replay.md) checks recorded decisions
against fresh local task controls. The trace omits raw task payloads.

[Local edit sessions](edit-session-v1.md) reuse a checked program over
stdin and stdout. Preview leaves the active revision unchanged. Explicit
publication replaces the in-memory revision and preserves the input file.
[Short draft handles](edit-session-v1.md#short-draft-handles) bind a compact
reference to a single client and checked draft generation.
[Speculative sessions](edit-session-v1.md#fork-a-speculative-session)
share the checked source while isolating draft work. Promotion requires
the connected owner, the original revision and a live reservation.

[Typed expression completions](current-source-edits-v1.md#ask-for-typed-expression-completions)
give checked examples, prefix guidance and operand types for a pinned edit.
The search is incomplete. Final admission remains mandatory.

[Structural edits](current-source-edits-v1.md#edit-a-block-or-change-local-storage)
use parser positions and recompute block counts. A checked implementation
edit can replace local declarations and statements together.

[Expandable edit contexts](current-source-edits-v1.md#expand-a-brief-context)
start with a declaration and source revision. Agents can request additional
signatures, local types or one surrounding declaration.

[Counterexample reduction](testing.md#reduce-a-counterexample) shrinks
checked inputs, event sequences and budgets while retaining the failure
category and a replay reference.

[Rewrite validation](testing.md#validate-a-division-rewrite) checks one
guarded unsigned division rule. A replayable witness records a rejected
proposal. Validation leaves the execution policy unchanged.

[Repair diagnostics](checked-diagnostics-v1.md) expose the first checked
failure against a pinned revision. Missing operands, enclosing statement
counts and type mismatches include context when the compiler knows it.

[Inline type codes](unified-runtime-v1.md#inline-type-codes) and
[revision-bound node edits](current-source-edits-v1.md#replace-one-node) are
available through Rust and the CLI. The checked AST, artifact codecs and
declaration conflict rules remain unchanged. [Prepared execution](prepared-execution.md)
admits unsigned division, remainder and Boolean negation. Tests include
the cookbook GCD loop, generated AOT kernels, first errors and scarce budgets.
The paired token fixtures and release probes cover finite workloads. Broader
Rust parity, live authoring throughput and platform qualification remain open.

The [live UI library](live-ui.md) ships inside the main Rust crate. Checked
templates, transactional edits, layout, a component catalog and a loopback web
and MCP server are implemented. The [release workloads](live-ui-measurements.md)
measure checked events, layout, sparse rows and local HTTP snapshots. Native
window hosting is available through `ui-native` in the same CLI and crate.
The website, HUD and synthetic trading samples declare distinct shared semantic
palettes; the native toolbar, F6 and MCP can switch them while retaining state.
Both renderers support nine chart modes and share bounded chart geometry. The play2d host runs the checked [Asteroids sample](../examples/games/asteroids/README.md) with renewable inbound asteroid traffic, collision fractures, risk-adjusted mining rewards and a floating, MCP-editable equipment bay. Optional sub-tick drawing smooths motion between fixed simulation steps.
The native widget scope covers these samples; the browser supports the broader
component catalog. Manual visual and assistive-technology qualification remain open.

FluxR 1 is the current application source language. Released timeline, rule and structured formats have their own readers and artifact versions. The [runtime guide](unified-runtime-v1.md) covers current source, and the [migration guide](usage.md) covers older formats.

| Surface | What you can use |
| --- | --- |
| Checked execution | Typed exports, checked integer arithmetic, binary32 values, records, enums, lists and bounded VM execution. The [semantics](current-semantics.md) document specifies traps and resource charging. |
| Embedding and hot replacement | Rust hosts can install checked source, take an immutable module snapshot and guard publication against a stale revision. [Exact-revision evaluation](revision-pinned-evaluation-v1.md) describes the capture and call contract. |
| Native interoperability | A project can compile native Rust and register host services. Trusted callbacks control their own deadlines and external side effects. The [native guide](native-rust-v1.md) describes the ABI and build boundary. |
| Verification | The [cookbook](../examples/cookbook/README.md) and [test runner](testing.md) exercise portable and prepared calls. A prepared call may use the portable fallback. |
| Game host | [Relay Yard](../examples/games/arena/README.md) supplies checked gameplay, licensed assets and three sealed input traces. The [qualification guide](game-qualification-v1.md) distinguishes the original Windows x64 executable, a rebuilt host and a physical render/audio run. |
| Development overlay | Graphical development builds support pausing, annotation and inspection. The [overlay guide](development-overlay.md) documents controls per host and the [web verification guide](../web/verify.md) covers browser behavior. |

Performance results apply to the workload, build and target measured. Native execution and device behavior require checks on the target in question. Physical handheld touch-keyboard, IME and assistive-technology qualification remain open.
