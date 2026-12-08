# Native arena physics v1

FLX-021 implements `fluxr-rapier-arena-v1` within the `arena-rigid-v1`
service profile. The native capability requires a host rebuild; changes to
movement, damage, pickups and other checked rules use the existing executable.
The authoritative descriptor is `schemas/game-api-v1.json`. Regenerate with
`python -B tools/generate_game_api.py`; do not edit the generated bindings.

## Backend and scope

The adapter pins **rapier3d 0.26.1**, binary32, `serde-serialize` and
`enhanced-determinism`, with neither parallel nor SIMD features enabled. The
lockfile pins its dependency graph. This is a deliberately pinned backend,
not a claim to track the newest release. Primary sources checked for this work:

- [Rapier capabilities](https://rapier.rs/docs/) document collisions, sensors,
  contact events and snapshotting.
- [Built-in character controller](https://rapier.rs/docs/user_guides/rust/character_controller/)
  supplies obstacle stopping, slope handling and move-and-slide. The published
  0.26.1 crate's `control/character_controller.rs` fixes the exact API used here.
- [Rapier source/license](https://github.com/dimforge/rapier/blob/v0.26.1/LICENSE)
  and the published crate manifest identify Apache-2.0. Its license is retained
  in `third_party/rapier-LICENSE`. This crate is separate from FluxR's MIT code.

Rapier performs all shape intersection, ray and character collision work. There
is no custom collision solver. The minimum profile has axis-aligned static
boxes, static box sensors and Y-up kinematic capsules. Dynamic bodies, forces,
impulses, joints, rotation, navigation, vehicles and deformables are unsupported.
The shared FLX-001 body counts were proposed ceilings, not a requirement for a
dynamic-box demo. The lower implemented ceiling is **256 entities and 256
colliders per world**, 256 calls per checked transaction, 256 batch entries,
1,024 queued events and 1 MiB per checkpoint. These are admission ceilings,
not hard real-time, RSS, or cross-platform determinism claims.

## Coordinates and timing

Coordinates are right-handed, +Y up, metres. Capsule positions are their centre;
their total height is `2 * (half_segment + radius)`. Box sizes are half extents.
Sizes must be in [0.001, 1000], positions in [-100000, 100000], and character
displacements in [-1000, 1000] per component. Every float must be finite. Masks
are unsigned 32-bit groups with reciprocal membership/filter matching; zero
disables collisions. Ray selection applies its supplied membership mask.

One Rapier step runs at exactly binary32 `1 / 60` seconds per accepted FLX-014
tick, with zero native gravity. FluxR supplies movement and gravity displacement.
The built-in character controller uses 0.01 m absolute skin, 0.1 m ground snap,
sliding enabled, default 45-degree slope limits and no automatic step climbing.
No gameplay rule runs in the native adapter.

Commands execute in checked call order on a private native transaction. A move
batch preflights every length, duplicate, handle and value before changing any
entry. `game_character_move` queues at most one displacement per capsule/tick;
the fixed step applies characters in ascending logical entity ID. Other capsules
are collision obstacles. The query acceleration structure updates after each
movement. Teleports (`game_entity_move`) apply immediately in command order;
they do not sweep, and callers must choose nonpenetrating destinations.

Entity snapshots, rays and sphere queries see staged creation/teleports and the
last accepted character step. Grounding also describes that accepted step.
Rendering can read `game_entity_snapshot` to derive a transform from authoritative
simulation data; a frame which queues a move draws the previously accepted pose.
The new pose becomes available to the following checked frame. Presentation
never advances physics. Ordinary scripts can change this presentation policy
without changing the host. A rejected VM frame, draw admission, contact-capacity
check or native step publishes neither native state nor checked state.

## Identity, contacts and errors

Native collider IDs never cross the generated API. Entity handles use FLX-013's
world/session scoped, generational `Arena`; the mapping to monotonically issued
logical entity IDs stays native. Deletion invalidates the slot incarnation and
advances resource generation. Recreating an entity never revives a deleted ID.
Deleting an entity purges its active and unread contact references, so old events
cannot address a reused slot. A teleport retains entity identity; the next tick
reports contact transitions. Foreign-world validation precedes slot access.

The character controller reports movement contacts, while Rapier's narrow phase
supplies stationary contacts and sensor intersections. Each pair is canonical
`(min logical ID, max logical ID, trigger)`. Begin/end transitions are queued by
tick, pair, trigger, then end before begin. At capacity, **the entire tick returns
`game_busy`**; no contact is silently discarded. Queries have complete bounded
results: rays return zero/one closest handle with logical-ID tie breaking; sphere
queries return up to the world limit, sorted by logical ID.

`game_physics_events(count)` consumes at most 51 complete events. Each group of
five uints is `[tick, handle_a, handle_b, trigger, began]`. Its schema declares
the two handle cells; generated `remap_service_result` rewrites only those cells.
`game_physics_event_count()` explicitly reports unread backlog. A partial read
never implies that the event queue is empty. Failed calls consume call budget.
Unsupported impulses return `game_unsupported` after validating entity ownership;
the conformance-only impulse stub is not advertised as a native capability.

## Snapshot, restore, fork and downstream integration

`Physics` implements the generated `ServiceLifecycle` trait. Snapshot payload
`fluxr-rapier-state-v1` is bound to the exact backend/profile and has a 1 MiB
limit. Snapshots require a tick boundary with no queued movement. The opaque
binary payload includes **all** Rapier body/collider sets, islands, broad/narrow
phases, joints, CCD state, query pipeline, integration/controller settings, logical
entity/counter/velocity/grounding state, camera, contact pairs, queued events,
tick and next logical ID. It is not a transform-only checkpoint. Pipeline scratch
is rebuilt per step and contains no persistent solver state. The adapter has no
native asynchronous jobs to drain.

`stage_restore(bytes, target_owner, budget)` validates the version, bounds,
ownership generation and logical/collider relationships, constructs a private
world, and returns `RestoredPhysics { world, translation }`. Same-world restore
requires a strictly newer resource generation; fork requires a different world
in the same session. Fresh arena scopes invalidate old wire tokens. The returned
map is **old wire uint -> fresh wire uint**, and must be applied only to declared
handle-bearing state fields. Do not rewrite arbitrary integers which happen to
equal a handle. Native contact pairs carry logical IDs and need no token rewrite.

Manifests declare entity-bearing authored state cells with optional
`state_entities`, for example `[[0]]` for the first field of a state record. Each
path indexes record/list cells (maximum 16 levels and 256 explicit paths). Empty
path means the whole state is an entity uint. Zero is the empty-reference token.
The host validates these paths at initialization and before every commit; a
nonzero reference must be live in the candidate native world. This metadata is
bound to the state schema admission and replay provenance. `replay::remap_state`
applies restore/fork translations atomically to these paths. Variable unenumerated
lists and enum payload paths require a later explicit schema extension. Never
infer reference locations from a field name or integer value. Semantic hashing
uses `fluxr-semantic-state-v2`, projects just these declared entity tokens to
logical IDs, and includes the complete native semantic payload.

`Physics::prepare()` returns a non-cloneable staging view; `commit()` checks the
originating arena revision before transferring its roots. Dropping a view cancels
it. `Physics::observation()` retains full checkpoint bytes, a semantic projection
and logical-ID -> current token map, plus a private frozen staging capture for
old-generation reads. World clones are read-only observations; their `commit`
rejects before touching live native state. FLX-018 alone makes a writable root
when publishing code. A separate bounded-evaluation mutex serializes callbacks
and input admission, keeping concurrent retained readers on their own captured
native generation. FLX-019/020 should stage the full checkpoint
alongside checked/task/asset roots, apply the translation, and publish once through
FLX-018. The observation's `fluxr-rapier-observable-v1` semantic bytes include
all entity properties, geometry and poses, material/mask/sensor settings,
controller/integration settings, logical allocator, queued movements, tick,
camera, contacts and events. They exclude wire tokens, owner freshness and
backend traversal/cache layout. Raw backend serialization is not a canonical
semantic identity after removal/recreation; full backend state remains in the
checkpoint, and tests compare future observable continuation under logical
resource remapping. These process-local backend payloads are trusted
host snapshots, not a portable untrusted archive or durable migration format.

`cleanup()` is idempotent and expires handles. Retained-memory reporting separates
arena storage from serialized native payload size; the latter is an estimate of
retained solver data, not allocator overhead or RSS. FLX-022 retains ownership of
asset/audio services. No asset worker or GPU resource is part of this payload.

The focused fixtures in `tests/physics_services.rs` exercise floor/wall/obstacle
positions with 0.03 m contact tolerance (0.05 m tangential accumulated motion),
repeated exact semantic traces, closest rays/layers/stale tokens, trigger begin/end,
bad inputs/capacity, event overflow rejection, full snapshot continuation and
isolated clones. Headless/rendered qualification uses semantic render receipts
and actual render calls; no image comparison or image metadata tests are used.
Execution results and platform limits are retained in the FLX-021 handoff.
