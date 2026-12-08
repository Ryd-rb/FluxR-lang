# Explicit task steps v1 (FLX-017)

Implemented in `fluxr::tasks`, independently of transport, fair scheduling,
world publication and crash recovery. The checked fixture is
`examples/tasks/bounded_counter.fluxr`; `tests/task_steps.rs` exercises the
normal Runtime install/capture and task admission/execution/publication paths.
No language, semantic, artifact or released control reader changes are involved.
The shared [game runtime contract](game-runtime-contract-v1.md) remains authoritative.

## Checked interface and payload codec

`fluxr-task-step-v1` is an explicit Value codec, not a new source notation.
The export takes `(state, input)` with no module inputs. The task retains its
FLX-015 `PinnedSnapshot`, exact export and a conservatively code-bound interface
SHA-256 of the canonical module plus codec/schema descriptor (including complete
record/enum layouts; it changes on body edits too). The export executes against that retained Module,
using a locally borrowed prepared call; registry replacement and subsequent
native AOT bindings cannot redirect it. Checked host requirements in the task's
complete reachable export closure and authored native digests are rejected at
admission. Unrelated gameplay exports may use owner-lane host services (FLX-018).
Effects must be **returned intents**;
arbitrary registered callbacks cannot join this transaction.

The fixture's declarations show the exact shapes (field order is significant):

| Value | Representation |
| --- | --- |
| State | record `[schema_tag: uint, cells: list int]` |
| Input | bounded `list int`, supplied by an admitted host input/event |
| Command | record `[opcode: uint, logical_id: list uint, value: int]` |
| Continue | variant 0, record `[next_state, commands]` |
| Waiting | variant 1, record `[next_state, commands, selector: list uint, deadline: list uint]` |
| Done | variant 2, record `[result, commands]` |

All three variants require payloads. State descriptors pin an exact versioned
schema ID, numeric tag and fixed signed-cell count. StateBlob's opaque bytes are
signed i64 little-endian cells in order (at most 65,536 bytes); an adapter uses
the descriptor ID and lowercase hex transport representation. No raw Value JSON
is used as a canonical artifact. A different tag/count/ID is incompatible.
The host must retain the descriptor and reject rebinding a schema ID to different
content across task admissions; this core binds each admitted task's descriptor.

Command opcode 0 maps to the shared conformance command `memory_add`, and 1 to
`event_emit`. Values must fit i32. Indices are assigned contiguously from zero in
returned order. IDs/selectors are ASCII `[a-z][a-z0-9_-]{0,63}` encoded as a list
of uint bytes. There are at most 256 intents. This conformance codec does not
replace FLX-013's production game API. Its future adapter must preserve complete
validation/reservation before publication, rather than call game services during
the worker invocation.

Deadline is either an empty list (event/service-ticket only) or a singleton
simulation-tick uint strictly greater than the captured tick. Wall clocks are
not selected by contract v1 and are unsupported. A wake ticket contains session,
world, task ID, task generation, next step sequence, selector and deadline. At
most one ticket exists per task, with no pending wake queue. Event admission
requires equality with that complete ticket; timer admission requires the current
captured tick to meet its deadline. Tickets are host-owned routing data, not
authority. Service completion uses the same event path; native job lifecycle is
owned by FLX-016. Event consumption happens on successful publication, never
merely because a proposal finished computing. Duplicate old tickets cannot
match a subsequent sequence, including another wait on the same selector.

## Transitions and commit boundary

| Before | Operation | After / retained data |
| --- | --- | --- |
| Admission | `Task::new` consumes retained snapshot, context, descriptor, state and limits | Runnable; no checked code executed |
| Runnable | `begin(context, Ready(payload), quantum)` | Running, one owned StepWork |
| Waiting | `begin(context, Event(ticket,payload) or Tick)` | Running; wake reserved, not consumed |
| Running | `StepWork::execute` | Private StepProposal; live state unchanged |
| Running | `prepare_commit` validates all state/intents, host stages all commands | Private StepCommit; live state unchanged |
| Running | `publish` of Continue | State and sequence advance once; Runnable |
| Running | `publish` of Waiting | State and sequence advance once; Waiting with a fresh ticket |
| Running | `publish` of Done | Commands and bounded terminal result commit; sequence advances once; Done; last explicit state retained |
| Running | Publish checked trap, invalid result, failed reservation/precondition, or output exhaustion | Fault control record; state/sequence unchanged; no effects; original checked Error/diagnostic retained |
| Runnable/Waiting | Aggregate step/work exhaustion at begin | Fault control record, no invocation; state/sequence unchanged |
| Any nonterminal | `cancel` | Generation advances; Cancelled; running/staged proposals stale |
| Done/Fault/Cancelled | cancel/begin | Terminal immutable; cancel returns false, begin rejects |
| Any boundary | Wrong context/ticket or duplicate delivery | Stale; no state/effect change |

Preparation checks the full FLX-001 Context and the exact executed ModulePin.
Publication rechecks that **same full Context**, including world state revision,
code epoch and task generation/sequence. No callback or I/O runs in publish.
State/result and wake-ticket ownership is allocated during preparation; publish
only moves those values. Receipts retain attempted export, exact argument-pair
SHA-256, admitted fuel/cell/frame quantum, full captured Context, executed pin,
interface digest and actual route on success and checked failure. The argument
digest uses serde_json's encoding of the exact `(state, input)` Value pair for
receipt provenance, without redefining released artifacts or wire encodings.
The generic staging callback returns an owned private effects root/reservation;
failure drops the entire stage. Stale publication drops the reservation as well.
Rust `Drop` must release only private reservations, never dispatch effects.

FLX-016 calls begin under the exclusive coordinator, sends only StepWork to its
worker lane, and later stages its proposal outside the publication lock.
Under the coordinator it calls publish, installs the returned staged effects
root together with the task/control record and event cursor, advances world
state_revision, and exposes **one** new world root. The coordinator must validate
authority, resource quotas and input/event preconditions before root transfer.
This library does not own the world's state_revision or effect outbox. The
single-owner harness in the tests demonstrates the boundary; it is not the
future concurrent game-host coordinator or game-control transport.

On stale results, FLX-016 must settle the outstanding attempt by cancellation
(or a later explicitly authorized restart mechanism); it must not retry a
Running task. Dropped work also requires cancellation. The core retains no VM
workspace after invocation. Cancellation can invalidate results before or after
preparation; completion published first makes a later cancel a terminal no-op.
Cancellation receipt alone never proves an outstanding worker has stopped.

## Bounds and downstream integration

Each admitted quantum is nonzero and no greater than the task's fuel/cell/frame
limits; admission also checks the retained Runtime's configurable ceilings.
Lifetime instructions are conservatively charged by the **whole admitted
quantum before execution**, including traps/discarded work. This is a safe upper
bound, not an instruction-use measurement. Committed-step limits, fixed state
bytes, input bytes and cumulative successful semantic output bytes are separate.
Output charges state/result bytes, command fields/IDs and wait selector/deadline;
it excludes transport receipts, diagnostics and the shared immutable code owner.
The outer host must bound task/worker counts, descriptors, receipts, outbox/native
allocations and tombstones. Core storage retains only current state, one bounded
terminal result/error and at most one wake/work item, not prior step histories.

FLX-018 can use prepare/publish as its task safe point: compare captured complete
contexts against the current world, publish a single generation, and reject
stale proposals without relabeling their input. The core never adopts registry
replacement. FLX-019 may checkpoint explicit committed state/result, descriptor,
limits and identities only at quiescent boundaries; restoring requires a new
generation and explicit schema/revision policy. No checkpoint, schema migration,
automatic revision adoption or distributed/durable exactly-once behavior is
implemented here. Identity issuance, session-wide schema uniqueness, authority,
transport, fair admission and production game-host wiring remain downstream.

`examples/task_steps_bench.rs` supplies a reproducible release host-step baseline
and an independent recurrence control. It reports execution separately from
source install/capture/preparation. Its Rust control omits VM metering and general
schema/context/intent validation, so it establishes correctness and timing scope,
not an optimized Rust performance-parity claim.

Shared README/requirements/current-status integration is handed to FLX-032.
