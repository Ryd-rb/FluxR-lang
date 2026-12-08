# State publication and rollback v1 (FLX-019)

`publication::Coordinator` is the single owner. `transition_capture` reserves
one worker preparation; `TransitionCapture::prepare` compiles the replacement
checked source and pure `Migration`s without reading mutable game state.
`Coordinator::migrate` then enters an explicit paused boundary, captures the
**actual current old-schema** game, task and provider state, transforms and
validates it, stages fresh native incarnations and publishes through FLX-018's
opaque authority/epoch CAS. It never replays previously committed inputs under
the replacement code. A plan with `require_state_revision` rejects intervening
progress; other plans migrate that intervening progress. Running old attempts
are reissued as runnable continuations and their results become stale.

Preparation and migration are separate operations. Share `migration::Progress`
and `Cancellation` before the paused call. Progress reports prepared, paused,
migrating, committed or failed and completed transformations. Cancellation is
checked between calls and immediately before CAS. Each checked call has explicit
instruction/cell/frame limits (at most 1,000,000/65,536/64); total admitted game
and task migration fuel is at most 4,000,000. A terminal task result can require
two calls and is included in the aggregate reservation. This is a bounded paused
policy, not a frame-time or preemptive wall-clock guarantee. A nonterminating
checked migration exhausts fuel and fails, never yields a resumable VM stack.
There are no native callbacks or source native extensions in a migration.
The first checked error remains the returned execution error.

`configure_checkpoints` requires explicit `state_schema::Schema`s for the game
and every task. Schemas include ordered field names, types, nested records,
bounded lists, enum payloads and FLX-013 `Kind` handle markers. The game schema
must match the checked entry type. Task shapes describe the ordered signed-cell
record of FLX-017, with handles represented by their original uint bits.
`UnsupportedReference` rejects compatibility. No integer is remapped merely
because it equals a token. Restore validates every marked reference against the
provider translation and its kind, recursively through game/task/terminal state.
Versioned schema IDs use FLX-017's shared validator. A bounded identity ledger
retains at most 256 game/task-export schema bindings; reusing an ID with another
descriptor rejects, and filling that ledger reports `schema_identity_pressure`.
F32 state is finite and preserves its bit representation, including signed zero.

## Checkpoint data and compatibility

`checkpoint::Data` and `fluxr-world-checkpoint-v1` are independent of source,
semantic, task codec and service ABI versions. `checkpoint()` captures under the
same exclusive boundary and returns an owner-retained `Checkpoint` capability.
`checkpoint.value.bytes()` is a canonical JSON envelope with a SHA-256 of its
canonical data. The data includes schema and fingerprint, native source
identity, exact code/module/native pins, ABI/assets/resource/world identities,
game state, task export/schema/tag/cells/lifecycle/wake/outcome/budgets, simulation
tick/configuration/seed/RNG, complete input/event cursor, pending logical events,
command memory, provider payload versions/hashes and effect watermark.

The envelope is capped at 4 MiB and pre-scanned to at most 96 JSON container
levels before serde allocates its decoded graph. Schema traversal is capped at
24 levels, 4,096 descriptor nodes and 65,536 value cells. Canonical re-encoding
rejects duplicate keys, alternate encodings and unknown fields. Service payloads
retain their own limits and format; FLX-013's format is not changed. Corruption
hashes detect accidental damage, not hostile authorization. Serialized bytes
alone grant no execution capability: restore requires matching retained bytes
and the locally owned complete code generation. Foreign worlds, code, assets,
ABI, native identity and unsupported provider sets reject before publication.

Native stacks/pointers, GPU state, prepared worker results, wall-clock debt and
undocumented external state are excluded. Frame/task/native results retain
their original full pins and are invalid after restore. A checkpoint of a
running task stores its last committed continuation; its work charge survives.
Waiting tickets are reissued with the new task pin; done/cancelled outcomes stay
terminal. Faulted continuations explicitly reject checkpoint capture until a
canonical source-bound diagnostic image is provided. Lifetime instruction,
output and committed-step charges never decrease on restore. Task IDs and host
serials are not read from checkpoint allocator counters.
Host-owned task floors also survive a task disappearing from the live root and
being reintroduced by another rollback. The session task/tombstone quota bounds
these floors; reaching it rejects new task admission rather than growing history.

## Retention and effects

`retention::Retention` owns a bounded checkpoint cache. Evicted entries still
held by readers are tracked by weak references and charged until released.
`checkpoint_pressure()` exposes reachable entries/bytes, pinned retired entries
and refusal counts. Admission evicts eligible owner pins and then returns
`retention_pressure` if external pins still fill the budget. Defaults are four
entries and 64 MiB of logical reservations; configure bounds before retaining
history. Checkpoints retain their complete FLX-018 root, so retired game/task code
also remains visible to generation/code admission. Checkpoint charges include
serialized state, code closure and a bounded VM workspace/tier allowance.
The coordinator also bounds reachable state roots and exposes their reservation,
including native snapshots, task states and preparation reservations. Retained
asset pins and in-flight production jobs remain charged by their existing
provider ledgers and worker quotas, including retired owners; those provider
charges are separate from `Inspection::retained_state_bytes`.
These are conservative logical charges, not exact allocator or RSS measurements.
Unqueued code-only preparations own reservations too: at most queue capacity
plus one, each subject to the code-byte ceiling. Inspection exposes their count
and conservative reserved bytes; dropping/rejecting/activating releases a slot.
The default reachable-state root reservation is 256 MiB; the checkpoint cache
and single prepared-transition reservation have their own bounded budgets.
Production providers retain their own existing resource and worker quotas.

`rollback(checkpoint, RollbackMode::LogicalState)` restores the documented
logical checkpoint as a **new**, monotonically advancing publication, state,
resource and task generation. Tick and deterministic logical state can rewind;
host handle scopes, native ticket incarnations, task IDs and effect IDs cannot.
FLX-013 restores logical IDs into a fresh host-issued scope. The immutable
unit-box primitive can survive: its slot is never deleted or assigned another
resource. Code-only FLX-018 publication continues sharing native resources.

Call `note_irreversible_effect()` **before** dispatching any external effect;
refusal means do not dispatch. An issued ID remains conservatively irreversible
even if dispatch fails. The bounded monotonic ledger stays live on rollback.
The logical rollback receipt lists irreversible IDs since capture.
`RequireReversible` rejects if any exist. Already emitted audio, network traffic,
user input and device presentation are not undone; a client cannot use an
unregistered side effect and claim the strict guarantee. Logical task events
and conformance audio intents are data, not emitted audio.

## Production provider profile for FLX-027 / FLX-025

The coordinator continuity fixture uses **only FLX-013's stateful conformance
service** (`enable_conformance_checkpoints`, `conformance_step`,
`conformance_complete_job`). It proves native logical state, RNG/event replay,
fresh handles/tickets, staged rejection and full-pin completion fencing. These
APIs are clearly identified qualification fixtures; they are not production
physics/audio/assets. Pending conformance jobs reject capture until quiescent.

The supported composed profile uses actual FLX-021 physics snapshots and actual
FLX-022 semantic CPU mesh/audio bindings. The coordinator stages fresh physics
arenas and independent asset leases before the authority CAS. Logical aliases
select exact retained content, while every restored/forked asset and entity gets
a fresh handle. Explicit `state_entities` paths and schema handle markers must
agree. Only marked game/task/terminal cells are remapped; ordinary integers keep
their bits. Semantic-state schema v3 projects marked asset references to logical
asset IDs as well as projecting declared entity paths.

`Manager::semantic_asset_request/status/publish/cancel` is the authenticated,
bounded owner route. Request and publication require the complete expected
WorldPin. Status collects only a private candidate; publication captures current
state at a paused boundary, remaps against the prepared binding set and stages
the complete provider transaction. Accepted publication invalidates cached draw
intents; rejection preserves them. Intervening state progress makes the candidate
stale. Restore invalidates outstanding candidate jobs; cancelled workers must
acknowledge termination before their slot can be reused. Native ticket serials,
handle incarnations and publication generations never rewind.

The explicit qualified service closure and exclusions are documented in
[PROVIDER_PROFILE.md](PROVIDER_PROFILE.md). Unknown provider images, external
asset registries, unclassified references, textures and device/playback roots
still reject. Serialized checkpoints require their local retained asset/code
capabilities; content hashes alone confer no ownership or restore authority.

| Provider | Required production fixture before enabling coordinator restore |
| --- | --- |
| Physics (FLX-021) | Capture contacts, controller/grounding, velocities, query/broadphase state, logical resource IDs and ordered contact cursor; restore at an actual tick boundary; replay pinned inputs and compare documented semantic results; old handles/jobs must reject, including nested marked state. |
| Audio | Capture logical voices/scheduling/assets and pending intents only where supported; preserve already emitted sound/effect ledger, reject strict audible reversal; invalidate old tickets and compare future scheduling under the pinned backend. |
| Assets (FLX-022) | Quiesce or explicitly invalidate workers, pin exact content hashes and CPU/device generations, remap only marked asset/ticket references, preserve retained renderer owners, enforce pinned-history pressure and validate late-job rejection. |

Reuse `tests/state_transactions.rs` as a coordinator fixture: current-state
capture after worker preparation, failure preserving a running attempt, corrupt
and incompatible input, deterministic continuation, nested handle remapping,
delete/create/checkpoint/rollback/recreate, pin pressure and irreversible ledger.
For each production provider record supported payload/profile/version/limits,
quiescence policy, exact command/results and every exclusion. A provider's own
unit snapshot test or a conformance double cannot satisfy this integration gate.

FLX-020's Manager reuses these envelope/schema/retention modules and issues fresh
owner/world identities for an explicitly authorized fork. Code promotion and
state/asset migration remain distinct owner operations.
FLX-031 can target the explicit continuation image and migration API; no stack
serialization or hidden program counter is introduced.

Shared README/requirements/current-status reconciliation belongs to FLX-032.
`Runtime::stage_generation` is an explicit host staging entry point for changed
checked interfaces. It preserves the same registry's monotonic module issuer and
atomically retains the prior registry entry on failure. Ordinary install and the
released remote protocol retain unchanged-interface admission. The coordinator
still validates its captured active interface for every code-only patch; staging
a module alone never migrates or publishes game state.
The executable fixture and source migration examples are under
`examples/state-migration`; ordinary migration preparation/publication invokes
the checked frontend and the already-built host, with no Cargo/rustc subprocess.
`examples/migration_measure.rs` is a matched release measurement of the successful
pure record transform API and a Rust `Value` transform with the same schema and
cancellation checks. Preparation, full coordinator publication and devices are
excluded; its samples support no full-host or hard-real-time performance claim.
