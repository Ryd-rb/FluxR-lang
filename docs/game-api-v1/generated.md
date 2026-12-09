# Generated game API v1

Generated from `schemas/game-api-v1.json`. Conformance bodies are bounded in-memory test semantics; production owners are FLX-021 (gameplay/physics) and FLX-022 (assets/audio/render bindings).

| Service | Checked signature | Effect | Permission |
| --- | --- | --- | --- |
| `game_entity_create` | `(counter int x float y float z float) -> uint` | Transaction | gameplay |
| `game_entity_snapshot` | `(entity uint) -> list float` | Snapshot | gameplay |
| `game_entity_move` | `(entities list uint xs list float ys list float zs list float) -> unit` | Transaction | gameplay |
| `game_entity_destroy` | `(entity uint) -> unit` | Transaction | gameplay |
| `game_counter_add` | `(entity uint delta int) -> int` | Transaction | gameplay |
| `game_camera_set` | `(x float y float z float) -> unit` | Transaction | camera |
| `game_input_snapshot` | `() -> list float` | Snapshot | input |
| `game_render_bind` | `(entity uint asset uint) -> unit` | Transaction | render |
| `game_audio_play` | `(asset uint gain float) -> uint` | Transaction | audio |
| `game_random_next` | `() -> uint` | Transaction | gameplay |
| `game_physics_impulse` | `(entity uint x float y float z float) -> unit` | Transaction | physics |
| `game_physics_query` | `(x float y float z float radius float) -> list uint` | Snapshot | physics |
| `game_asset_lookup` | `(asset_id uint) -> uint` | Snapshot | assets |
| `game_asset_request` | `(asset_id uint) -> uint` | Job | assets |
| `game_job_poll` | `(ticket uint) -> uint` | Snapshot | jobs |
| `game_asset_resolve` | `(ticket uint) -> uint` | Transaction | assets |
| `game_job_cancel` | `(ticket uint) -> unit` | Transaction | jobs |
| `game_events_take` | `(count uint) -> list uint` | Transaction | gameplay |
| `game_diagnostic` | `(code uint) -> unit` | Transaction | diagnostics |
| `game_physics_box` | `(entity uint half_x float half_y float half_z float membership uint filter uint sensor uint) -> unit` | Transaction | physics |
| `game_physics_capsule` | `(entity uint radius float half_segment float membership uint filter uint) -> unit` | Transaction | physics |
| `game_character_move` | `(entities list uint xs list float ys list float zs list float) -> unit` | Transaction | physics |
| `game_character_grounded` | `(entity uint) -> uint` | Snapshot | physics |
| `game_physics_ray` | `(x float y float z float dx float dy float dz float distance float membership_mask uint) -> list uint` | Snapshot | physics |
| `game_physics_events` | `(count uint) -> list uint` | Transaction | physics |
| `game_physics_event_count` | `() -> uint` | Snapshot | physics |

## Per-service behavior and examples

Examples use valid fixture handles `entity`, `asset`, and `ticket` issued by this world. Arguments are positional in the declared order.

### `game_entity_create`

Create entity and logical counter; bound resources before allocation.

Example arguments: `[1, 0.5, 0.5, 0.5]`.

### `game_entity_snapshot`

Read translation; metres; dense storage stays native.

Example arguments: `["entity"]`.

### `game_entity_move`

Equal lengths; duplicates forbidden; validate whole batch then replace translations atomically.

Example arguments: `[["entity"], [0.5], [0.5], [0.5]]`.

### `game_entity_destroy`

Delete and advance slot incarnation; no old token revival.

Example arguments: `["entity"]`.

### `game_counter_add`

Checked i32 addition; overflow changes nothing.

Example arguments: `["entity", 1]`.

### `game_camera_set`

Set camera translation in metres; orientation fixed for v1.

Example arguments: `[0.5, 0.5, 0.5]`.

### `game_input_snapshot`

Four authoritative input axes/buttons; immutable within staged step.

Example arguments: `[]`.

### `game_render_bind`

Bind CPU asset identity; no GPU pointer exposed.

Example arguments: `["entity", "asset"]`.

### `game_audio_play`

Gain in [0,1]; enqueue logical playback ticket; native dispatch after commit.

Example arguments: `["asset", 0.5]`.

### `game_random_next`

Advance pinned xorshift64 state; transaction must commit to consume randomness.

Example arguments: `[]`.

### `game_physics_impulse`

Newton seconds; conformance records bounded velocity delta only; the native static/kinematic profile rejects Unsupported.

Example arguments: `["entity", 0.5, 0.5, 0.5]`.

### `game_physics_query`

Radius >=0 metres; bounded sphere query sorted by logical entity ID.

Example arguments: `[0.5, 0.5, 0.5, 0.5]`.

### `game_asset_lookup`

Look up an already committed catalog resource in the captured world. Absent/loading resources fail explicitly. This bounded query performs no import, I/O, device operation or job launch.

Example arguments: `[1]`.

### `game_asset_request`

Logical asset ID request; cooperative ticket; reserve before launch.

Example arguments: `[1]`.

### `game_job_poll`

0 pending, 1 complete, 2 cancelled; no event consumption.

Example arguments: `["ticket"]`.

### `game_asset_resolve`

Completed request yields asset handle; pending is Busy; invalid/cancelled is StaleHandle.

Example arguments: `["ticket"]`.

### `game_job_cancel`

Cooperative cancellation; conformance completes immediately; production retains reservation until worker stopped.

Example arguments: `["ticket"]`.

### `game_events_take`

Consume FIFO cursor transactionally; count <=256.

Example arguments: `[1]`.

### `game_diagnostic`

Append bounded event; no native logging before commit.

Example arguments: `[1]`.

### `game_physics_box`

Attach one axis-aligned static box; positive half extents [0.001,1000] metres; 32-bit reciprocal collision masks; sensor 0 or 1. Reject existing collider.

Example arguments: `["entity", 1.0, 1.0, 1.0, 1, 4294967295, 0]`.

### `game_physics_capsule`

Attach one Y-up kinematic capsule; radius and half segment [0.001,1000] metres. Rapier move-and-slide; no implicit gravity, autostep or dynamics.

Example arguments: `["entity", 0.5, 0.5, 1, 4294967295]`.

### `game_character_move`

Queue one displacement per capsule per tick, applied in logical-ID order at 60 Hz. Equal lengths, unique capsules, at most 1000 metres per component. Entire batch preflighted. Include downward movement to model gravity in checked gameplay.

Example arguments: `[["entity"], [0.1], [-0.1], [0.0]]`.

### `game_character_grounded`

0 airborne, 1 grounded after the last accepted backend tick. Movement/query callbacks before step observe the previous result.

Example arguments: `["entity"]`.

### `game_physics_ray`

Closest solid or sensor hit, normalized nonzero direction, distance [0,100000] metres; empty means miss. Membership mask is 32 bits; equal-distance ties use smallest logical ID. Queries see staged teleports/creation and previous accepted capsule movement.

Example arguments: `[0.0, 1.0, 0.0, 0.0, -1.0, 0.0, 100.0, 4294967295]`.

### `game_physics_events`

Consume up to count <=51 complete FIFO events; each is [tick, entity_a, entity_b, trigger_0_or_1, began_0_or_1]. Events ordered by tick, logical entity pair, trigger, end before begin. Destruction purges all references to that entity. Event queue capacity 1024 rejects entire tick with game_busy, never silently drops. Read game_physics_event_count for remaining events.

Example arguments: `[1]`.

### `game_physics_event_count`

Number of unread complete contact/trigger events; use with bounded event reads to detect remaining backlog.

Example arguments: `[]`.
