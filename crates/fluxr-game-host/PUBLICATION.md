# Atomic gameplay publication v1 â€” FLX-018

`publication::Coordinator` is the exclusive native owner of a `Game`. Its local
API composes FLX-010 structural edits, FLX-014 fixed steps, FLX-015 exact retained
snapshots, FLX-017 task proposals, and FLX-022 retained semantic asset bindings.
It introduces no code revision counter: `VersionedProgram` issues publication
epochs (initially zero), the private Runtime issues module revisions, and the
existing host issues state revisions and ticks. Source notation, checked semantic
versions, ABI, state schema and these counters remain distinct.

This is an in-process trusted-host interface. It does not expose a network
listener, change released runtime control v1, or implement FLX-019 migrations.
`PrepareRequest` and `ControlRequest` are additive local protocol handlers;
JSON cannot reconstruct an opaque activatable candidate. The transport owner
must bound/decode request bytes before deserialization and authenticate callers.

## Prepare, validate, queue, activate, reject, inspect

1. Construct `Coordinator::new(game, Bounds)` immediately after loading the game
   and optionally admitting its immutable semantic assets. A later coordinator
   cannot reset the program epoch. `Game` ownership transfers to the coordinator.
2. Obtain `capture()` on the owner thread. Send this immutable handle to a bounded
   preparation worker. `Capture::open_source` takes the actual compiler producer
   digest; `CurrentSource` returns body tickets and prepares same-base structural
   proposals. `Capture::prepare` consumes `PreparedEdit::into_parts` without
   replacing its authority. `prepare_request` is the bounded body-edit adapter.
   It composes all requested bodies through FLX-010, rejects any partially
   accepted composition, checks the complete candidate and warms both entries.
3. Preparation performs source parsing, complete checking, service/interface and
   schema validation, Runtime snapshot capture, and code-byte admission off the
   simulation path. The private Runtime registry is only a staging namespace;
   neither workers nor observers resolve active code through it. Rejected
   preparations may consume Runtime revisions. Retained active snapshots remain
   valid if a staging entry changes or is removed/recreated. One source document
   is the complete code closure in this host profile: all helpers/nominal types
   and service requirements are captured together. Multi-module linking is not
   advertised by this profile.
4. Transfer the opaque `PreparedPatch` through `queue()`. Queue IDs are issued by
   the host and never reused within this coordinator. Queue and retained-code
   reservations reject before admission. A native worker must not retain an
   unbounded number of captures or unqueued preparations.
5. Call `activate_next()` at the next owner-selected boundary **after committed
   tick T and before admitting tick T+1**, or between task steps. Explicitly
   calling `reject_next(reason)` instead records cancellation. No file watcher or
   implicit publication occurs. Queue order is FIFO; a competing candidate must
   recapture/reprepare after conflict. Retry never relabels a stale candidate.
6. `inspect`, `decisions`, and `handle(ControlRequest)` expose bounded decisions,
   full expected/observed world identities, accepted/rejected edit IDs, conflict
   kind, publication epoch, activation tick, and separate preparation/publication
   nanosecond durations measured by `Instant`. Durations are elapsed monotonic
   wall time, not CPU time. `preparation_scope` distinguishes `prepare`'s runtime
   candidate admission from `prepare_request`'s complete structural-plus-runtime
   path; compiler-producer acquisition by the caller is excluded. Drain/report decisions before the audit ring evicts
   them when durable audit is required.

`StatePolicy::Independent` preserves the latest committed world state at the
boundary; moving simulation does not accidentally prevent a code-only edit.
`ExactRevision(r)` must name the captured state revision and must still match at
activation. It conservatively protects all state reads. Fine-grained read-set
revalidation and automatic rebase are not implemented. State schema/descriptor,
service requirements, entry signatures, ABI and semantic assets cannot change
through a code-only patch; FLX-019 must add explicit migration policy.

## Linearization and failure phases

The coordinator requires `&mut self` for every state-changing operation. That
exclusive borrow is its admission/commit fence; a host sharing it across threads
must use one external mutex/owner lane. Heavy preparation never borrows it.
Existing bounded workers can remain in flight while admission is fenced.

Activation first rechecks world/session, complete module/dependency identity,
base epoch, ABI, schema, semantic assets, state policy, and retained-generation
capacity. It reserves the next state counter and allocates the complete replacement
observation, including predicted cancelled task observations, before calling
`VersionedProgram::activate`. That is the last operation returning a recoverable
failure: it checks opaque authority, stale/ABA epoch and exhaustion. Only success
updates code/world pins, invalidates incompatible tasks, and installs the new
immutable observation root. The root replacement is the externally observable
linearization point. The private authoring program cannot be observed between
its CAS and that root replacement because admission and inspection require the
same owner. Rust allocation aborts/panics are not recoverable transactions.

Before that point, parsing, compilation, unsupported interface/schema/native
changes, code reservation, cancellation, stale reads, dependency changes and
final authority/CAS conflict leave active code and committed state intact.
Rejection consumes only the queued candidate and records a bounded decision.
It does **not** cancel tasks, clear outstanding attempts, invalidate wake tickets,
advance task generations, or change simulation RNG/input. Ending the exclusive
borrow resumes admission immediately. The adversarial final-authority test
rejects a foreign opaque candidate with identical content/epoch while old work
is Running; that exact old proposal then publishes successfully.

Accepted patches cancel nonterminal old tasks through `Task::cancel`, advancing
their task generation. They retain historical state/status within the bounded
task table. Already terminal tasks stay terminal. Explicit restart/adoption of
task state into a new code generation belongs to FLX-019; there is no stack
rewrite or implicit continuation migration. Current admission always issues
generation zero, and this coordinator cancels each admitted task at most once,
so cancellation cannot exhaust its generation counter.

## Logical operations and worker results

`generation()` returns one immutable `Arc<Generation>` containing exact code,
world state/input/RNG/configuration, schema/asset identities, retained semantic
asset bindings, logical command effects, and task observations. Hold that one
handle through an observation; acquiring another starts a new observation.
Old handles retain their complete old code/helper closure. They cannot publish
through a name lookup. Host-service evaluation remains owner-lane work; retained
snapshots are not a grant for concurrent mutable service callbacks.
FLX-022 device bindings retain their existing main-thread `Rc` ownership. Keep
the complete generation on that owner until a pure worker finishes; transfer
code and semantic state together from that one captured root to the worker.
Neither this API nor the concurrency fixture sends device pins across threads.

`simulate(configuration, closure)` creates FLX-014's warm prepared simulation
outside `Simulation::step`, then holds its borrow through a logical tick batch.
It cannot activate code halfway through a tick. The owner chooses bounded
batches using the existing 256-tick/aggregate work limits. The compiled tiers
were warmed at load/preparation; reentering a simulation resolves retained
exports and a fresh workspace, without parsing/checking/compiling source in a
tick. Reuse an existing simulation within a batch. Paused/debt/presentation
settings belong to that simulation scope, not a persistent coordinator clock.

`commit_frame` is a device-free delayed-result adapter: it validates the complete
captured `WorldPin`, validates draw intents, then commits once. A duplicate
frame fails against the advanced state revision. Rendered ticks continue to use
FLX-004's one-use renderer reservation and postcommit dispatch semantics through
`Simulation`; a semantic code patch does not change retained asset bindings.

`admit_task`, `begin_task`, `prepare_task`, `publish_task` consume the actual
FLX-017 `StepWork/StepProposal/StepCommit`. The captured context includes world,
task generation, step sequence, code closure, input-state revision and tick.
Preparation stages bounded `MemoryAdd/EventEmit` logical intents into a private
root. Publication rechecks that exact context and atomically transfers the task
state, world revision, and logical effects. Delayed, foreign, cancelled, or
duplicate results cannot apply commands. The owned work/result API also prevents
ordinary callers from cloning a response; a test supplies two independently
produced identical contexts to exercise final duplicate rejection explicitly.
These logical events have not escaped to audio/network devices. Production
effect providers must reserve every effect before publication and dispatch once
after commit; already emitted external effects cannot be undone.
A terminal task fault publishes a separate control observation and advances
`state_revision`, preserving its prior payload, gameplay state and effect queues.

## Bounds, measurements and downstream contracts

Defaults: four queued candidates, eight externally retained observation
generations, 32 MiB retained **accounted code bytes** (source + canonical module
encoding + state descriptor), 64 tasks including terminal tombstones, and 64
audit decisions. Configurable maxima are checked. Logical effects retain at most
1,024 memory IDs and 1,024 events; task state/commands/fuel retain FLX-017 bounds.
Old observation retention applies backpressure before mutation. Generations and
assets are released by ordinary reference ownership, never forced reclamation.
Task records and their immutable observations retain the actual historical code
owner, complete code revision, interface/schema identity and terminal outcome;
those code owners remain charged to the same code-byte reservation after patches.
There is no unbounded completed-result history or implicit task-ID reuse.

Accounted code bytes are an explicit budget measure, not allocator or process
RSS. The staging registry retains at most one module plus its Runtime core;
caller-owned captures/preparations/workspaces and external immutable observation
state add memory under their own admission limits. Qualification retains measured
process private/working-set memory separately where available. Publication has
bounded candidate/task/audit operations; measured latency is workload/platform
evidence, not a hard real-time guarantee or Rust parity claim.

FLX-019 should extend this root and final boundary, staging migration on the
actual boundary state, reserving resources and checking counters before the last
fallible CAS. FLX-020 should own a separate coordinator per world, use opaque
captures and complete contexts, and never turn a serialized world ID/report into
authority. FLX-011 can consume preparation timings and exact retained closures.
FLX-032 owns shared README/requirements/current-status reconciliation.

## Interactive development inbox

The interactive game accepts one inbox preparation at a time. The owner captures its current publication snapshot and keeps rendering and processing controls while a worker parses and checks the body edits. Ctrl+F9 requests cancellation. Parsing or linking already in progress may finish its current phase. Closing the game cancels the attempt and joins the worker.

At the next owner safe point, the host rechecks the envelope and captured world, trial-evaluates against the permitted state, validates render resources and commits through the ordinary publication coordinator. Version 2 file delivery records preparation, activation and the subsequent observed frame independently. See [native preview files](../../docs/development-overlay-native-v2.md) for the corresponding filenames and retry behavior.

## Build once and run the live-patch example

```powershell
$env:CARGO_BUILD_JOBS='2'
$env:CARGO_TARGET_DIR='C:\external\game-host-target'
cargo build --locked --manifest-path crates/fluxr-game-host/Cargo.toml --example live_patch
# Save the executable path before clearing PATH; no Rust toolchain is needed here.
$exe=Join-Path $env:CARGO_TARGET_DIR 'debug\examples\live_patch.exe'
$env:PATH=''
& $exe crates/fluxr-game-host/examples/live-patch/game.json
```

The executable keeps one PID, evaluates state 3, prepares a structural patch on a
worker, activates at boundary tick 1, rejects an old delayed frame, then reaches
state 13 at tick 2. It verifies its executable digest stays unchanged and emits
structured observations. This device-free fixture qualifies live checked
gameplay publication; it makes no visual or cross-platform determinism claim.
`tests/publication.rs` and module tests cover contention, protected dependencies,
coherent readers, state-sensitive rejection, foreign authority/worlds, module ABA,
stale/duplicate task results, compile/type/resource failures, bounded retention
and repeated-patch timing observations. No image tests are created or run.
