# Isolated experiments v1 — FLX-020

`experiments::Manager` owns authenticated, bounded worlds in one executable.
Each world has its own Host identity, publication Coordinator, checked Runtime,
service closures, physics arena, RNG, input/event cursor, tasks and effect record.
World/task identities are the complete FLX-001 session/world/task tuple: local
labels such as `w_1` and `task_2` alone have no authority or global uniqueness.
The legacy single-game Host API and released protocols are unchanged.

`Manager::new` takes a bounded trusted-broker credential map (16–256 bytes per
credential; at most 64 principals) and Budget. `authenticate` compares credential
digests and issues an opaque local Client. Client, World, checkpoint, grant and
proposal constructors are private. Another session, even one authenticated as
the same principal, cannot reuse the first session's world capability. A second
Manager cannot accept its tokens. IDs, source hashes and serialized checkpoint
bytes confer no authority. The embedding transport owns secure credential
delivery; this local adapter is not a hostile-network authentication service.

## Native owner and worker lanes

Production asset pins contain `Rc` device resources. Manager and complete worlds
stay on the native owner thread. `experiments::broker::Broker::bounded(1..=64)`
returns a cloneable thread-safe client and an owner-lane Server. `Server::serve`
runs the bounded request pump. It authenticates every operation through Manager,
keeps private world capabilities in a bounded map, rejects retired/foreign broker
tokens, and reaps expiry at 25 ms receive-poll opportunities. This is a local
typed adapter for FLX-024, not a second serialized control protocol.

Clients perform FLX-018 `RemoteDraft::prepare` and FLX-017 `Work::execute` on their
threads. Neither operation runs under the owner or global admission lock.
`finish_task` checks the original world/task/code/state generation before using
Coordinator `prepare_task`/`publish_task`. Cancellation uses Task::cancel and
invalidates delayed results. Admission acknowledges owned work before executing
checked code. Status uses the last committed bounded observation; pause and
destroy never wait for a worker. Simulations execute bounded FLX-014 quanta on
the owner lane. A quantum already admitted can settle before the next pause;
there is no preemptive wall-clock guarantee. A broker client waits for its own
reply, while other clients can inspect/cancel/submit independently.

No alternate task scheduler or state codec is introduced. Task admission and
publication remain in the existing Coordinator/FLX-017 APIs; FLX-016 Quotas
provide global, per-owner, per-world task dimensions and outstanding work limits.
The normal FLX-016 Control remains available for its existing protocol. The new
adapter binds complete game roots through FLX-018 instead of creating another
independent task-memory owner. The CPU provider profile admits one private
semantic-asset import worker per world; setting `native_jobs=0` disables it.

## Lifecycle, accounting and effects

Worlds start paused. Use create, pause(false), step, pause(true), reset, checkpoint,
fork, rollback and destroy with the authenticated owner. Configure explicit
FLX-019 game/task Schemas before checkpointing. Changing a task set requires
refreshing the complete task classification. Reset reuses FLX-014's fresh native
incarnation and does not reset manager lifetime work or output charges.

Budget reserves the full world envelope before loading/initializing source. It
bounds worlds and sessions; per-principal worlds, tasks and reserved bytes;
global worlds, tasks, bytes and outstanding checked quanta; per-world code/source
revisions, reachable state, checkpoints, checked instructions/cells/frames,
output bytes, asset catalog bytes and TTL. Quanta are charged before execution,
including initialization and failed/discarded attempts. Fork admission conservatively
charges one initializer quantum without rerunning it. A work/result permit stays charged until
settlement or drop. Status reports `outstanding_quanta`, not sampled CPU activity.
Wire output reserves a conservative cell-derived maximum before tick commit
and refunds unused capacity. Default maximum cells are 65,536, instructions
100,000, frames 64; input batches also obey FLX-014's aggregate work ceiling.

Default reservations include retained state 128 MiB, code closure/preparation
allowances, checkpoint cache 16 MiB, output 64 MiB, native snapshot/staging
allowances and asset catalog 64 KiB. Global reservation is 3 GiB; each principal
has 768 MiB; at most eight worlds, two worlds per principal, 16 reachable sessions,
64 reserved tasks, eight tasks per world, four global outstanding quanta and
two outstanding quanta per principal and per world. Reauthentication shares the
same principal quota; one principal cannot consume all global work permits. These are
conservative logical charges, not measured allocations or process RSS. Inspector
output names the owning world, charged work, rejected authorization/work,
cumulative output and reserved bytes. Global pressure reports rejected admission.
FLX-018/019 still enforce actual retained root/code/checkpoint limits.

Destroy linearizes at the same alive flag used by frame commit. No later task
result or request can publish. Root destruction releases native services; retained
checkpoints, drafts and checked work/results keep the world reservation after
destroy. Weak ledgers compact on admission/pressure instead of accumulating
tombstones. Revoke/expiry invalidates all worlds of that exact session; it does
not revoke another independently authenticated session of the same principal.
The owner pump drops expired roots after invalidation. Retained evidence stays
charged until its capability is released. Manager shutdown invalidates all worlds.

Private step calls use Effects::headless: draw intents undergo renderer validation
and are recorded, with no external dispatch. `select_interactive` explicitly
selects one world; `present` accepts a host-owned renderer only for that owner
and re-presents committed intents without running gameplay/RNG. GPU/device pools
belong to that explicitly supplied sink; this experiment profile admits zero
per-world GPU uploads. Semantic CPU asset requests have an explicit authenticated
owner route. External audio, file and network effects have no experiment dispatch
route in this profile. Conformance provider job/assets/audio permissions are
removed. Effects already emitted by an external interactive sink remain emitted;
rollback has FLX-019's existing logical-state guarantee.

## Fork and promotion boundaries

`Coordinator::fork_checkpoint` consumes the locally retained FLX-019 checkpoint
capability and canonical Data envelope. It creates fresh session/world authority,
service registries, resource incarnations and task contexts. It restores the
actual Rapier snapshot (including bodies, contacts, controller state and native
tick/configuration), imports retained CPU assets with independent leases, reissues
conformance handles, and remaps only declared references. It does not rerun game
initialization, copy a mutable native registry, rewind task lifetime charges or
copy pending work. Historical task code is rebound to the new services too.
Immutable state descriptors/paths may share Arc storage; mutable scene/physics
roots never share storage. Asset catalog bytes are copied.

The composed production profile supports nonempty physics and semantic CPU
mesh/audio bindings together; see [PROVIDER_PROFILE.md](PROVIDER_PROFILE.md).
`fork_with_provider(ProductionPhysics|ProductionAssets)` requires the selected
provider to be present in the retained checkpoint. An empty profile cannot stand
in for that qualification. Unsupported host closures and external/device state
still reject with `unsupported_checkpoint_capability`. Conformance tests and the
independent provider-body fixture alone do **not** qualify production composition.

An owner may issue a session-bound proposal-only grant. It permits capture,
checked preparation and promotion through the existing FLX-018 authority/epoch
CAS. It grants no world inspection, native registry access or arbitrary state
import. Two captures of one base have one winner and one structured conflict;
the loser must recapture, rebase and revalidate. Private successful runs remain
evidence; they cannot overwrite newer shared state. This code-only adapter
preserves FLX-018 StatePolicy and native/service identity checks; asset/schema
migrations use Manager `transition_capture` / `StateDraft::prepare` / `migrate`,
retaining FLX-019's explicit qualified transition APIs and the original world
capability. Their complete 4,000,000-instruction maximum is conservatively charged
before migration. Semantic-asset publication uses its own exact-pin route and
complete paused provider transaction.

## Replay a muted trial

Use `Manager::trial(&client, &checkpoint, ForkProvider::QualifiedCheckpoint)`
for a speculative continuation. This uses the same fork, provider checks,
reservation and task coordinator as an ordinary world. The returned
`experiments::trials::Trial` keeps the underlying world private. It starts
ready for replay and cannot be selected for presentation. `base()` identifies
the original checkpoint's world pin, even if the live game has advanced.
Each sibling restores the same starting random stream and advances it
independently. A trial still pays for checkpoint decoding and rebinding.

1. Capture a checkpoint on the authenticated live world. Retain the handle
   while creating siblings. Choose a budget that covers the live owner,
   all siblings and any older handles awaiting disposal.
2. Use `inspect_trial` for the committed state, RNG and resource charges.
   Prepare a local code proposal with `trial_draft`, `Draft::prepare` and
   `promote`. The proposal targets only that trial.
3. Call `trial_inputs(&client, &trial, inputs)` with a bounded sequence of
   complete tick inputs. The first held-key transition and event sequence
   continue the checkpoint cursor. The host checks the entire batch before
   dispatch. It allows one prepared input batch per trial. Dropping the
   batch releases that slot.
4. Pass the single-use result to `replay_trial(&client, &trial, batch)`.
   Dispatch checks the exact world and starting pin under the owner guard.
   A changed pin requires new preparation. The ordinary simulation charges
   work and output. Inspect completed ticks and faults. A later fault can
   leave earlier ticks committed within the trial.
5. Use `admit_trial_task`, `begin_trial_task`, `finish_trial_task` and
   `cancel_trial_task` for ordinary bounded task work. `cancel_trial` stops
   further publication. `discard_trial` consumes the trial. Dropping it
   also stops publication. Outstanding inputs, drafts, work and results
   keep their existing reservations until released.

Discard all trial state and muted effects. To publish an edit to the live
game, obtain a proposal grant on that world, capture its current pin,
prepare the selected code change again and submit it through `promote`.
A result from a sibling cannot stand in for live validation.

From the repository root, set `FLUXR_GAME_TEST_ROOT` to an absolute path
for disposable fixtures outside the checkout. Run
`cargo run --manifest-path crates/fluxr-game-host/Cargo.toml --locked --release --example bench_trial_worlds -- 8`.
The example rotates ordinary and trial forks of one, four and seven
siblings. It disables private asset jobs and provisions the per-owner
world, task and byte budgets to fit each cohort. Each sibling receives
a different checked edit and eight turns. The example uses a rotating
order on a single owner and records the largest difference in completed
turns. This measures progress under that schedule only.

The output includes per-world fork and disposal times, tick dispatch times
and checkpoint time in nanoseconds. Trial dispatch includes input validation
and preparation. Both paths use the same Rust allocation counter. Peak and
live deltas count requested bytes above the pre-fork baseline, including
temporary host work and benchmark bookkeeping. They exclude allocator slack,
device memory and other allocations outside the Rust global allocator.
`reserved` includes the parent and is the separate logical world charge.

## Executable handoff and qualification

Build once (at most two Cargo jobs, external target):

```powershell
cargo build --manifest-path crates/fluxr-game-host/Cargo.toml --example isolation_scenario --target-dir C:/external/host -j 2
C:/external/host/debug/examples/isolation_scenario.exe C:/external/scenario-fixtures
```

The executable launches four independently authenticated client threads, a
bounded owner broker, overlapping checked source preparation and four admitted
task work items, distinct edits/state/RNG/complete task identities, fixed-step
progress and teardown in one PID. It invokes no subprocess/toolchain during
edits; qualification runs it with an empty PATH and checks the executable remains
unchanged. This is same-process concurrency with serialized game commits and
parallel checked task work, not four separate host processes.

FLX-024/027 should consume `examples/experiments/fixture.rs`,
`provider_fixtures.rs`, `game.fluxr` and `tests/experiments.rs`. The generic Provider
fixture runs the same fork/mutation/foreign/stale/forged/teardown assertions
against MemoryService and actual Rapier bodies. The asset fixture exports the
immutable binding/reload/ownership/retirement assertions over an adapter; production
Assets uses `retain_bindings/import_fork` in the composed coordinator route.
`production_provider_fixture.rs` and `production_provider_qualification` exercise
that actual Manager route with nonempty physics, geometry-only GLB and CPU audio.
An unsupported adapter must return an explicit error, never a successful
substitute. FLX-027/025 must run the fixture against their final frozen executable.

Checked traps/fuel failures are terminal task outcomes. Other worlds keep their
own roots and continue. Native aborts, segmentation faults, process termination
and arbitrary trusted Rust extension behavior can terminate every world. A
poisoned world lock rejects further mutation; destroy still invalidates its alive
flag and remaining resources release on last owner drop. There is no process
fault sandbox, distributed isolation or arbitrary crash recovery claim.
