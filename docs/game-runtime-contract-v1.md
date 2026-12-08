# Game runtime contract v1 — FLX-001

Status: **proposed implementation contract**, reviewed against
`b21f2052241b64affa58bc98290e027b434bd7f4`. The fixtures exercise a contract
model, not a running game host. No platform or performance qualification is
claimed. The normative words MUST and MUST NOT describe downstream obligations.

The contract artifacts are [schemas and examples](game-runtime-v1/README.md),
[compatibility and ownership](game-runtime-v1/integration.md), and the
[race table](game-runtime-v1/races.json). These files define one first-milestone
contract; implementers must change its version before incompatible wire changes.

## Existing guarantees and the missing boundary

`Runtime::install_inner` in `src/runtime.rs` prepares checked modules before
taking the publication lock. `Runtime::publish` checks the expected module
revision, unchanged checked interface, host signatures and source-bound native
digest. `Runtime::snapshot` retains an immutable `ModuleSnapshot`; executing that
same snapshot avoids an inspect/call race. `ModuleInfo::revision` is a runtime
counter, while `source_sha256` identifies exact source bytes. Neither is a world
state revision. These are existing primitives, not new competing registries.

`collaboration::Revision` is a 32-byte snapshot identity, represented here by its
lowercase hexadecimal Display form. `versioned::ProgramVersion` pairs that
snapshot with an epoch. `VersionedProgram::activate` checks authority and epoch,
including ABA, but deliberately does not enforce tests or couple external state.
AH1 body contexts and the existing dependency checks remain authoritative for
source edits; serialized reports are not publication capabilities.

The existing native application `Program` in
`src/native_runtime/application.rs` owns a fixed `Module`. It does not yet supply
the world coordinator, resumable-task scheduler, isolation or atomic migration
specified below. No new behavior follows merely from adding these documents.

## Identities and exact observations

The schema's `$defs` are the shared wire vocabulary. Native Rust types should
wrap these distinct concepts instead of using interchangeable integers.

| Identity | Meaning and authority |
| --- | --- |
| `session_id` | Host-generated opaque identifier for one process lifetime; never restored from a checkpoint. |
| `world_id` | Host-generated identifier unique within the session; removed IDs are tombstoned and never reused. Human labels are separate. |
| `code_revision.program_snapshot` | Existing collaboration `Revision`, using its Display encoding; immutable checked source/declaration snapshot. |
| `code_revision.modules` | Sorted unique module pins from `ModuleInfo`: name, runtime revision, exact source SHA-256 and nullable native digest. The host retains and calls those exact `ModuleSnapshot`s. |
| `publication_epoch` | Per-world monotone code activation counter, matching the role of `ProgramVersion::epoch`; advances even for reactivation of equal source. |
| `state_revision` | Per-world monotone counter for each committed logical state transaction, including patch, restore and asset binding changes. Never rewound. |
| `tick` | Last committed simulation tick; may rewind on restore. It is not a concurrency token. |
| `task_id` | Host-generated task identity, unique within a session and never reused, including after retention eviction. |
| `task_generation` | Monotone incarnation of an existing task after migration/restart/restore/cancellation invalidation; never rewound. |
| `step_sequence` | Next step eligible to commit in this task generation; successful Continue, Waiting or Done commits advance it once. Failed attempts do not. |
| `state_schema_id` | Exact versioned game/task-state schema identity, bound to its retained descriptor and codec. Same name with different content is rejected. |
| `asset_revision` | SHA-256 of the retained immutable semantic asset manifest. Device preparation is excluded. |
| `resource_generation` | Per-world non-rewound incarnation counter for resource tables; increments on restore, deletion/rebinding and migration that invalidates handles. |
| `abi_version` | Exact native capability ABI, initially `fluxr-game-abi-v1`; independent of language, control, task and state-schema versions. |
| `request_id` | Session-scoped idempotency key with host-retained request bytes and result; never an authorization token. |

Wire counters use canonical decimal strings (`0` or a nonzero digit followed by
digits), checked to `u64::MAX`; this preserves exact values in JavaScript clients.
No counter wraps. Exhaustion faults before mutation. IDs are bounded opaque ASCII
strings; hashes identify content, not authority. Module names keep existing
runtime admission rules. Sorted module names and exact digests are validated in
addition to JSON structure. This protocol does not redefine canonical FluxR
artifacts, their hashing, or the collaboration revision algorithm.

A `WorldPin` contains all world identities above; a `Context` adds a nullable
`TaskPin`. Every response repeats the exact requested input context and reports
the observed context from a single coordinator boundary. A result computed for
an older context reports that input even when rejected against a newer context.
Task receipts also identify export, arguments/input digest, budgets, attempted
step, route, and first trap through their operation payload/telemetry. Faults
before world lookup return the requested context and an explicit null observed
context; they must not invent a current world. Transport errors before decoding
are transport errors, not attributed gameplay results.

The JSON examples contain illustrative hashes and host-issued IDs, not real
source digests or bearer capabilities. Requests carry no authentication secret;
authentication, per-world grants and host-issued candidate/ticket lookup precede
admission. Merely knowing an ID never grants authority.

## One authoritative commit boundary

Each world has one coordinator that publishes an immutable `WorldGeneration`
containing the code snapshot, schema descriptors, game state, task records,
native-service roots, semantic asset bindings, input/event cursors and RNG state.
All readers capture one generation. A tick, step, patch, restore, fork import or
asset binding update must not expose mixed roots. Workers never write live roots.

Preparation captures a generation, executes bounded work outside its publication
lock, validates *every* command and reserves all bounded resources. The safe
point is between committed ticks or task steps; no checked stack is rewritten.
Under the coordinator lock, recheck authority, expected pins, cancellation and
quotas, then atomically swap the complete root. **That root swap is the logical
linearization point.** Commit records, task state and the reserved effect outbox
belong to that same root. If staging, migration, validation, reservation or the
final check fails, discard staging and release reservations; all old roots and
effect queues remain intact. A terminal task fault is recorded by a separate
control transaction after rejecting the failed gameplay proposal: it retains
game/native state and queues, but advances `state_revision` for the terminal task
record. That control transaction reports `logical_commit=true`; this flag means
a world-root swap, not successful gameplay execution or emitted effects. If its
input task generation has already changed, the fault record is stale as well.
Allocation needed for publication is reserved
before the lock. No user/native callback runs under the publication lock.

Queries that consume events, advance RNG, create tickets, or mutate native state
are effects. Workers receive a staged state/service view. Read-only queries use
immutable snapshots. Consumed cursors/RNG state commit with commands or are
discarded with the attempted step, preserving first-trap and metering behavior.
An arbitrary native function cannot be made transactional by documentation;
callbacks without staging semantics cannot participate in these steps.

An effect key is `(session_id, world_id, state_revision, command_index)` of the
committed transaction. Dispatch consumes only committed outbox records and
deduplicates within the retained in-process ledger. Audio/network/device errors
after swap are `effect_dispatch` faults with `logical_commit=true`; they cannot
retroactively reject or undo the transaction. Retry only explicitly idempotent
effects with the same key. Non-idempotent uncertain network effects become
`delivery_unknown`, requiring explicit caller resolution. A lost process loses
this ledger: no durable exactly-once or crash-recovery claim is made. Rollback
does not retract emitted audio or network traffic.

| State-changing operation | Boundary and rejection behavior |
| --- | --- |
| Source submission / structural edit | Register checked immutable candidate in bounded candidate store; source/dependency guards are checked first. Active world unchanged. |
| Task admission | Insert task record and reserve quota under coordinator; acknowledge ID before any user code runs. Duplicate admission returns same ID. |
| Successful task step / tick | Complete root swap after whole-command validation/reservation and pin recheck. Failed execution leaves logical state unchanged. |
| Waiting/event delivery | Waiting state commits normally. Wakeup atomically reserves an event for the generation/sequence; event consumption happens only in a successful step commit. |
| Cancellation | Commit cancellation flag and advance task generation under coordinator. Queued work cannot start; running work may finish but cannot commit. |
| Patch / promotion | Swap prepared code, migrated actual boundary state, schemas and services together, using target pins and candidate authority. |
| Checkpoint | Register immutable bounded snapshot from one captured generation; world state unchanged, checkpoint-store quota changes atomically. |
| Restore | Stage checkpoint into fresh service/resource tables; swap as a new state revision and code epoch, advance task/resource incarnations. |
| Fork | Register a new world with independent mutable roots, fresh IDs and resource translation. The source is unchanged. |
| Asset publication | Swap ready CPU semantics and world binding table atomically; advance state and resource generations. Device readiness is a separate observation. |
| Native-job submission/completion | Register cooperative ticket before launching work. Completion is only a staged proposal; commit requires original world/task pins. |
| Terminal task fault | Reject failed gameplay proposal, then atomically record terminal fault metadata against still-current task pins. Advance state revision; retain prior task payload, game/native state and effect queues. |
| Remove world/task | Atomically tombstone identity and invalidate task/ticket generations; defer physical cleanup until all captured readers release roots. |

## Three conflicts, with different remedies

1. **Source/dependency:** AH1/current-source edit guards compare the target body,
   declaration environment and all depended-on symbol revisions before composing
   a candidate. Overlap or changed dependency is `conflict/source`; explicit
   resolution is required. Disjoint edits may be rebased only by recapturing and
   checking the complete composed candidate. Syntactic independence is no proof
   of semantic correctness.
2. **Publication:** compare the complete target code revision and publication
   epoch, ABI, authority and candidate dependency pins at activation. A mismatch
   is `conflict/publication`; do not silently take the newest candidate. Recapture,
   revalidate and submit a new request ID. Equal source after ABA still conflicts.
3. **State/task result:** require world/session, code/epoch, state revision,
   schema/assets/resource generation and task ID/generation/step to match the
   captured input. A mismatch is `stale_result`; drop all commands and continuation.
   Re-execute against fresh input; never relabel old work as current. The first
   milestone uses full-world state revision equality, without permissive read-set
   validation. Two speculative steps in one world therefore cannot both commit.

The [race table](game-runtime-v1/races.json) fixes the boundary outcomes, including
cancellation versus completion, duplicate requests, removal and migration.

## Bounded persistent tasks and admission

The initial task is an ordinary checked `step(state, input)` export repeatedly
called against a retained code snapshot. This is contract notation, not new
FluxR syntax. The exact Value codec and generated type wrappers are supplied by
FLX-013/017; state bytes must match a pinned schema descriptor.

- `Continue(next_state, commands)` commits next state and becomes runnable.
- `Waiting(next_state, event, commands)` commits next state and becomes waiting
  for a bounded event selector or tick deadline. A waiter owns no VM stack.
- `Done(result, commands)` commits commands and a bounded terminal result.

Only a successfully returned, fully validated step supplies a continuation.
Fuel exhaustion, a checked trap, invalid commands or incompatible state are
terminal `fault`/`incompatible_schema` outcomes; never implicit yielding. Failed
steps retain the last committed explicit state for inspection, consume attempted
execution budgets, and cannot be resumed at a hidden program counter. Retry as
a new task or explicit task restart with a new generation and captured inputs.

Task lifecycle: `queued -> running -> runnable | waiting | done | fault`;
`runnable -> running`, `waiting -> runnable`, and any nonterminal state may become
`cancel_requested -> cancelled`. Done/fault/cancelled are immutable terminal
outcomes; a late cancellation returns the already committed terminal result.
Cancellation first makes running results stale, then reports whether execution
has actually stopped. Cancellation acceptance is not evidence that native work
has terminated. Progress and read-only status remain available in a reserved
control lane while checked execution uses a separate bounded worker lane.

Round-robin runnable worlds, then tasks, admitting at most one step per task per
round and one committing step per world at a time. Use finite per-step VM limits
and bounded native callbacks; VM fuel cannot preempt arbitrary Rust. Scheduler
fairness is measured as rounds and queue delay, not a hard real-time promise.
At capacity return `busy` before user execution; never silently drop queued work.

Cooperative native jobs have a host-issued ticket bound to input context,
deadline, byte/work reservation and declared cancellation mode (`cooperative` or
`non_cancellable_until_complete`). Poll/cancel are bounded. Completed jobs return
data proposals, not direct world writes. Ticket cleanup retains pending
reservations until termination or transfers their charged ownership to an
explicit retired-job pool. Late completions cannot commit to migrated worlds.

Request IDs are retained for the session, up to 65,536 keys. Same ID plus exact
request bytes returns the retained admission/terminal receipt without another
execution; same ID with different bytes returns `conflict/request`. Decoders reject
duplicate/unknown fields and nonfinite numbers; the host retains exact bounded
UTF-8 request bytes, not a new canonical artifact encoding. Concurrent duplicates
join the same in-progress record. On key exhaustion return `busy` and require a
new session; do not evict tombstones and accidentally re-execute old effects.
Once returned, a receipt is immutable: repeating task admission returns its
original admission receipt, even if the task has since completed. Current task
status uses a separately identified inspection request. Replayed receipts retain
their original observed context; they do not claim a fresh world observation.
Clients resolve lost responses with the same bytes/ID. A deliberate semantic
retry or rebase uses a new ID. This is in-process deduplication only.

| Response | Phase / retry rule |
| --- | --- |
| `busy` | `admission` or `reservation`; no user work if admission refused. Retry after advertised ticks or quota release with a new ID after a terminal busy result. |
| `conflict` | `source`, `publication` or `admission`; explicit subtype and current pins. Recapture/recheck; overlapping semantic changes require resolution. |
| `stale_result` | `commit`; no logical commit. Discard output and run fresh work. |
| `incompatible_schema` | `checking` or `migration`; supply explicit checked migration or compatible code. |
| `cancelled` | `execution` or `commit`; no pending result can commit; stopping of native work reported separately. |
| `fault` | Exact first failing phase: `decoding`, `checking`, `execution`, `reservation`, `migration`, `commit`, `effect_dispatch` or `cleanup`. Do not retry a trap as continuation. |

## Native-service lifecycle and assets

Every service registers `(service_id, payload_version, abi_version)` and a
bounded retained descriptor. Hooks are host API contracts, not serialized
function pointers:

| Hook | Required behavior |
| --- | --- |
| `snapshot(generation, budget)` | Immutable versioned payload, logical resource IDs, dependencies, exact input context and charged retained bytes; no mutation. |
| `stage_restore(payload, target, translation, budget)` | Validate version/ABI and build private state; return a staged root and reservations or discard everything. No live replacement. |
| `fork(snapshot, fresh_world, translation, budget)` | Share immutable content only; clone mutable native state and create fresh handle incarnations. |
| `commit(staged_root)` | Infallible root ownership transfer by coordinator after all reservation checks; no I/O/callback. |
| `cleanup(retired_root)` | Idempotent deferred release after readers/jobs retire; report failures and retained charges. Never invalidate another world's roots. |
| `retained_memory(root)` | Report logical payload, external allocations, shared immutable bytes (once per owner), staged bytes and in-flight reservations separately. Unknown external bytes preclude admission to a hard budget. |

Each service declares whether in-flight jobs block snapshot, are cancelled and
drained, or are represented by replayable versioned logical inputs. Raw threads,
pointers, OS/device handles and unrepeatable I/O are not checkpoint payloads.
Default v1 checkpoint policy is **quiesce and drain**; a timeout fails checkpoint
without publishing. Restore failure of any service destroys every staged service
and retains the old world. No partial native restore is visible.

The required conformance service is an in-memory ordered map from logical object
ID to bounded signed-integer counter plus a bounded event FIFO and seeded RNG.
Its snapshot includes exact counters, event cursors and RNG state in
`fluxr-memory-service-v1`; fork mutation must not affect its parent. Tests must
cover version/ABI mismatch, restore failure injected after one staged object,
logical-ID translation, cleanup twice, retained-charge release and a late job.
This is a downstream implementation acceptance service, not implemented here.
For this conformance payload, objects are sorted unique logical IDs with signed
32-bit counters; the event cursor is an index into its retained FIFO. RNG state
is a nonzero u64 encoded as 16 lowercase hex digits. The conformance generator is
xorshift64: apply `x ^= x << 13`, `x ^= x >> 7`, `x ^= x << 17` in that order,
masking to 64 bits after each assignment, and return the new unsigned state.
This fixes a small test service; production gameplay RNG has its own pinned
descriptor and must not silently inherit or change this algorithm.

A logical resource ID identifies replay-visible content/entity identity and is
preserved through restore. A usable handle additionally binds session, world,
resource generation, slot and non-rewound slot incarnation. Deletion/recreation
never revives a stale handle; counter exhaustion rejects. Translation maps logical
IDs to fresh handles during fork/restore and validates references before swap.
Receipts retain original session/world/task provenance even when logical state is
replayed; they must not be rewritten into new-world historical evidence.

Immutable decoded assets may be shared by content digest. Mutable bindings,
playback cursors and entity references belong to the world. CPU readiness means
bytes are imported, checked, dependency-complete and suitable for simulation.
Device readiness means uploads/renderer resources are available for a particular
device incarnation. Headless logic depends only on CPU readiness. Device loss or
pending upload produces an explicit unavailable/placeholder rendering observation
without changing simulation semantics. Failed replacement retains prior CPU
bindings and prior valid device resources. Device readiness is neither an asset
revision nor authority to mutate a world.

## End-to-end sequence and migration

1. Capture live world, source context and dependency pins. Check source using
   the Rust frontend, prepare the complete candidate and enforce native digest /
   host capability identity. No Cargo/rustc for ordinary checked edits or assets.
2. Admit an isolated fork with independent mutable services, quotas and IDs.
   Run bounded tasks and deterministic fixed ticks against pinned code/assets/
   input events. Record exact inputs, routes, traps and committed state changes.
3. Submit a candidate and bounded evidence referencing the experiment and the
   expected live target context. Evidence proves only its declared observations;
   it does not grant publication permission or overwrite newer live state.
4. Prepare patch/migration off the simulation path. At a safe point capture the
   **actual activation-boundary state**. A migration precomputed from an older
   state is rejected unless all intervening changes are explicitly accounted for;
   v1 uses rejection/retry. Default promotion transfers code/assets, not an
   experiment's mutable world; state import is explicit restore with its own CAS.
5. Quiesce required services, validate staged migration and all commands/resources,
   recheck expected code/epoch/state/assets/schema and authority, invalidate
   in-flight tasks/tickets by advancing incarnations, then swap one generation.
6. Publish before/after pins and effect receipts. Old immutable revisions remain
   retained while referenced and charged. Rollback stages a checkpoint into a
   **new** epoch/state revision/incarnation; it never rewinds freshness counters
   or makes prior results current. Ordinary patch code cannot change native ABI.

## First host profile and proposed budgets

The initial profile is `arena-rigid-v1`: Linux GNU x86-64 and Windows x86-64,
checked gameplay, rigid GLB geometry, a small native physics service, deterministic
headless simulation and optional windowed rendering. Both platforms are separate
qualification targets: `x86_64-unknown-linux-gnu` and
`x86_64-pc-windows-msvc`. Current native-runtime/typed-jit capability makes these
reasonable initial targets; it is not evidence that either game profile passes.
Physics determinism is scoped to the pinned host build, platform, numeric/backend
configuration, source, assets, input stream, seed and fixed timestep. No cross-OS
bitwise equivalence or animated/skinned-asset qualification is promised.

Representative game: two arena scenes, four agents, one host PID, one live world
plus two experiments, 256 dynamic and 1,024 static bodies per world, 128 rigid
visible instances, 32 task records per world, fixed 60 Hz simulation. All limits
below are **proposed defaults/targets, not measured results**. Admission applies
the lower of these defaults and runtime/native capability ceilings.

| Bound or target | Proposed value |
| --- | --- |
| Worlds / agent clients | 8 worlds / 16 clients per session |
| Task records / runnable steps | 32 per world, 256 per session / one per world at a time |
| Pending control / reserved status lane | 128 mutation requests / 32 status or cancel requests |
| Request / response / source | 2 MiB / 2 MiB / 8 MiB existing source ceiling; large source uses separately bounded local loader, never oversized control messages |
| Per-step VM work | 100,000 instructions, 65,536 cells, 64 frames; native work has a separate finite deadline/work budget |
| Explicit task state / commands | 64 KiB / 256 commands and 256 KiB serialized command bytes per step |
| World mutable payload / staged payload | 64 MiB / 64 MiB; shared immutable content has separate 256 MiB session budget |
| Retained code / candidate / checkpoints | 8 inactive revisions or 32 MiB retained source (whichever first), 64 candidates, 4 checkpoints per world / 64 MiB each |
| Native jobs / reservations | 8 per world, 32 per session; all tickets charged until stopped |
| Request receipts / event backlog | 65,536 keys per session / 1,024 events per world; overflow returns busy, no silent history loss |
| Warm edit-to-committed-visible target | p50 <100 ms, p95 <250 ms on the declared representative workload |
| Fixed-tick CPU target / control response target | p95 <8 ms / p95 <50 ms under admitted execution pressure |

Referenced revisions cannot be evicted to satisfy these limits; reject admission
with `busy` until references retire. Report retained source/compiled/native/
staged/shared memory separately; these payload limits are not process RSS caps.
Measure preparation/checking, queue, execution, migration, commit and visibility
separately with monotonic-clock durations in microseconds, sample counts and
percentiles. Include cold/warm phase, host build hash, platform, protocol/ABI,
configuration, exact input/observed pins, attempted step, actual route and fallback
reason, VM fuel/cells, native work, retained bytes, cancellation state and fault
phase. Missing fields are explicit null plus reason, never zero or an inferred
native route. Visual output requires manual review; semantic tests must not use
automated image comparisons or raster metadata.

## First-milestone acceptance and decisions

- [ ] Four real agent clients use one unchanged host executable and process.
- [ ] One live world and at least two isolated experiments share immutable code
  and assets without sharing mutable game/native/task/RNG state.
- [ ] Bounded explicit tasks survive successful steps; fuel traps stay terminal.
- [ ] Competing checked patches produce one CAS winner and one explicit conflict;
  stale worker results are rejected, with migration/rollback preserving invariants.
- [ ] Ordinary checked gameplay and asset edits run without Cargo/rustc; native
  ABI changes require a separate host build.
- [ ] Each platform passes its own headless/service/teardown qualification and
  manual windowed review. Performance targets are measured separately.

Decisions frozen for v1: full-world state CAS; no task-ID reuse; code-only default
promotion; in-process deduplication; quiescent service snapshots; optional device
readiness; existing runtime/collaboration identities. Deferred: active-stack
rewriting, crash recovery, distributed replication, semantic auto-merge,
cross-platform deterministic physics, durable external exactly-once effects,
read-set speculative commits and hard real-time guarantees. Native physics
backend and generated game command catalog are FLX-013/021 decisions within this
ABI; new capabilities or incompatible semantics require a new ABI/profile.
