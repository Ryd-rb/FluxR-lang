# Compatibility, ownership and downstream handoff

This accompanies [game runtime contract v1](../game-runtime-contract-v1.md).
Paths marked reserved are proposals, not existing implementations. FLX-001 owns
only these contract documents, schemas, fixtures and their validation tool.

## Compatibility matrix

| Surface | Existing behavior preserved | Proposed additive surface / adapter |
| --- | --- | --- |
| `fluxr 1` source | Current notation and mandatory runtime | No syntax change; task notation in the RFC is descriptive only. |
| Structured semantics and canonical artifacts | Existing internal versions/readers/dictionary pins and exact encodings | No changes; source notation, internal semantic versions and game state schema remain independent. |
| Runtime control v1 | `CONTROL_VERSION=1`, synchronous install/call/inspect/list/remove, existing strict request/response encoding | Separate `fluxr-game-control-v1` endpoint/profile. Do not send new fields/commands to the released decoder or silently reinterpret synchronous Call as task admission. |
| Revision-pinned evaluation | Existing `ModuleInfo` and immutable `ModuleSnapshot` | FLX-015 supplies an additive pinned operation; capture, validate and call the same snapshot. No inspect-then-call-by-name. |
| Collaboration / AH1 / AC1 | Exact revisions, dependency guards, authoring bindings and authority checks | Wire Display revision is mapped to the existing type, never substituted for AH1 context or candidate capability. |
| Native extensions | Source-bound compiled native digest and existing service signatures | Unchanged digest required; changing native code/capabilities builds a new host/ABI explicitly. |
| Stateful stream / FSC1 | Released graph, receipt, checkpoint codecs and stream policies | Game checkpoints wrap their own service/world state; no reinterpretation of FSC1 or assumed global session authority. |
| Assets | Current GLB/material conventions and render boundaries | CPU semantic manifests and world bindings precede device upload observations. No device handle in replay identity. |

Protocol negotiation occurs on the new endpoint before mutation. Unknown protocol,
ABI, mandatory capability or state schema rejects before user code. Required
capabilities are an exact set agreed at session creation. V1 permits no unknown
JSON fields, duplicate object keys or unrecognized variants; optional evolution
uses a separately negotiated profile, not an ignored field. Authentication and
per-world permission checks are host policy and apply to both new and adapter
routes. An adapter may preserve synchronous v1 behavior, but cannot claim the
legacy response contains world/task provenance it never supplied.

## One writer per shared resource

| Path / boundary | Owner | Required coordination |
| --- | --- | --- |
| `docs/game-runtime-contract-v1.md`, `docs/game-runtime-v1/` | FLX-001 | Freeze identities, schema and race decisions before dependents start. |
| `src/structured/agent.rs`, diagnostic/source-map sidecars | FLX-009 | FLX-008/010/030/031 consume; FLX-002 coordinates semantic constants. |
| `src/structured/entry_modules.rs` | FLX-002 | Preserve semantic versions before frontend/cache consumers change linking. |
| `src/runtime.rs` | FLX-015, then FLX-016/017/023 by explicit transfer | Add pinned snapshot calls first; one writer for decoding/protocol changes. |
| Reserved `src/tasks/mod.rs`, `step.rs` | FLX-017 | Consume `Context`, `TaskPin`, `StepResult`; no private task identity. |
| Reserved `src/tasks/control.rs` | FLX-016 | Admission, cancellation, quota/dedup records; core task ownership stays FLX-017. |
| Reserved `src/tasks/telemetry.rs` | FLX-023 | Preserve both attempted input and commit observation, plus FLX-009 diagnostics. |
| Reserved `crates/fluxr-game-host/` lifecycle/CLI | FLX-012 | Own startup/teardown; coordinate Cargo wiring, generated bindings and world root. |
| Reserved game-host `world.rs`, `simulation.rs` | FLX-014 | Fixed ticks, inputs and one generation commit boundary. |
| Reserved game-host `publication.rs` | FLX-018 | Patch/promotion CAS, authority and actual-state migration boundary. |
| Reserved game-host `checkpoint.rs`, `experiment.rs` | FLX-019 / FLX-020 | Staged all-service restore, non-rewound incarnations and separate mutable worlds. |
| Reserved game API schema / generated bindings | FLX-013 | Generate Rust/FluxR/types/docs and handle translation from one ABI source. Generated path finalized with FLX-012 before writing. |
| `src/native_runtime/application.rs` | FLX-003 then FLX-004 | Error propagation before staged whole-frame validation; coordinate later host integration. |
| `src/native_runtime/mesh.rs`, `canvas.rs` | FLX-005 then FLX-006 | Normals, scene queue and explicit camera/clear boundaries before asset changes. |
| Reserved physics / asset services | FLX-021 / FLX-022 | Implement shared hooks; no private checkpoint or resource ABI. |
| Cargo files / workflows | FLX-007 existing gates, FLX-012/013 new wiring, FLX-025 qualification | Transfer ownership explicitly; no concurrent edits to shared metadata. |
| Shared README / requirements / current status | FLX-032 integration | Incorporate focused task evidence and distinguish proposal, implementation and qualification. FLX-001 does not mark product requirements complete. |

## Exact dependent contracts

| Consumer | Consume / produce |
| --- | --- |
| FLX-010 | Consume `CodeRevision`, source/dependency conflict policy and retained AH1 guards. Produce bounded host-owned checked candidate IDs, with exact base/dependency pins. |
| FLX-012 | Own session/world identity issuance and lifetime, profile negotiation, coordinator and immutable `WorldGeneration`; reserve status/cancel lane and teardown accounting. |
| FLX-013 | Generate ABI `fluxr-game-abi-v1`; use `WorldPin`, logical resource IDs, non-rewound handles and service lifecycle hooks. Complete command/state codecs without redefining released Value encoding. |
| FLX-015 | Map `CodeRevision.modules` to `ModuleInfo`, retain exact `ModuleSnapshot`s, reject unavailable/mismatching pins before execution; preserve source/native identity and v1 control. |
| FLX-016 | Implement bounded task admission/dedup and explicit statuses/phases. Receipt identity is the schema's `Context`; never acknowledge execution before admitted ID. |
| FLX-017 | Implement explicit `StepResult` and task generations/sequence; fuel trap terminal, complete command validation before committing a continuation. |
| FLX-018 | Implement root-swap linearization and target CAS; use actual boundary state for migration and reject speculative stale outputs. |
| FLX-019/020 | Implement versioned snapshots, stage-all/commit-once restore, translation and conformance service; no source-world mutable state or receipt provenance sharing. |
| FLX-023/024 | Observe requested and committed context, actual routes and phase durations; never infer execution route or successful publication from preparation. |

Downstream may add implementation details within this contract. Incompatible
identity, result semantics, versioning or conflict changes require a reviewed v2
contract before consumers change. Proposed paths can be finalized once by their
owners without changing the wire contract. The fixture service command names are
conformance-only; they do not prescribe a production physics API.

## Decision log and remaining work

V1 chooses full-world state equality for result commits, host-generated IDs,
no identifier reuse, quiescent snapshots, code-only experiment promotion and a
single atomic world-root publication. These deliberately bound the first host.
No unresolved identity/protocol choice is left to downstream implementers.

The exact native physics backend, generated public game commands and physical
binary state codec remain owned by FLX-013/021. Their payload descriptors must be
versioned, bounded and ABI-bound. The fixture schema's `StateBlob` hex bytes are a
transport representation of an opaque versioned payload, not a new game-language
or Value encoding. Persistent crash recovery, long-term receipt compaction,
device recovery, read-set concurrency and broad platform qualification remain
future capabilities. No target budget or milestone checklist is marked passed
by the contract validator.
