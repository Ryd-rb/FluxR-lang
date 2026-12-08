# Relay Yard state and mechanics design

Pre-freeze design. Values below are preregistered targets, subject to explicit
revision with a retained reason before final scenario sealing. No result has
been observed yet. Final paths must be checked against the admitted source.

## Geometry, input and rules

Training: a 12 m square courtyard, floor at y=0, outer walls at x/z=+/-6,
player spawn (-4, 0.81, -4), target near (-1, 0.81, -4), relay pickup near
(-1, 0.3, -1), and gate near (4, 0.81, 4). Include an internal obstacle so a
wall test can also demonstrate sliding rather than merely stopping at a bound.
Combat: a different floor/wall palette, central cover, two enemies starting in
separate quadrants, one healing pickup and a marked victory area. All geometry
used for collision is created by checked calls to the frozen Rapier services.

Player capsule: 0.35 m radius, 0.45 m half segment, zero native gravity plus
checked downward displacement for ground contact. Baseline speed is 0.15 m/tick
at 60 Hz. Normalize diagonal input or cap each movement vector using checked
math. Do not let diagonal motion bypass the declared speed. Aim has an explicit
cardinal direction and a visible ray; movement can update the default heading.

Proposed input channels: axes 0/1 are movement X/Z; a new nonzero axis 2 turns
aim one cardinal step (positive=clockwise, negative=counterclockwise; release
before turning again); axis 3 selects action (+1=attack, -1=restart). Pickup
and gate use proximity after their prerequisites. Input
floats must be finite and allowed values are bounded. The input mapping is game
logic, not a new host ABI. Final documentation must state the qualified physical
controls, endpoint encoding, edge/held behavior and exact movement convention.
The upstream live mapping is WASD, left/right arrows, Space/R. A checked turn
latch and restart latch prevent a held key from repeatedly turning/restarting.

Health starts at 10. Training target health is 2. Attacks deal 1 damage with a
12-tick cooldown and finite range, using the real closest-hit ray so walls and
the wrong aim direction prevent damage. Combat enemies each have health 3.
Enemy patrol/chase is bounded to its scene; proximity selects chase, and a
24-tick attack cooldown controls damage. A healing pickup restores at most 3
health, capped at 10, exactly once. A relay cell is inventory, not healing.
Training requires movement, an aimed target kill and the relay cell before the
gate opens. Victory requires all combat enemies dead; zero player health loses.
Terminal modes freeze damaging gameplay until restart. A held attack must obey
cooldown; restart must produce one new run per explicit activation.

Physics groups distinguish world, player, targets/enemies and pickup sensors.
Attack ray masks exclude the player's own collider, include world occluders and
valid targets, and start outside the capsule. Use reciprocal collision masks for
native movement. A collider handle in an old scene must never be reused after
destroy/recreate. Visual bodies read authoritative native snapshots; document
the existing one-tick presentation lag after queued character motion.

## Planned observable state

The final source/schema is authoritative; this table names the independent
observations required, not a second mutable state implementation.

| Component | Purpose and independent witness |
| --- | --- |
| scene / mode / run / tick | training or combat; playing/won/lost; restart count and checked step count |
| health / score / relay | preserved player state; health delta matches actual successful enemy attacks |
| training flags | compare flags with native position, target health and consumed pickup |
| player / position | schema-marked entity handle; position agrees with native entity inspection |
| aim X/Z / attack cooldown | explicit facing; misses, occlusion and attack timing are independently tested |
| scene handles | schema-marked bounded entity list; transition releases all outgoing entities |
| enemy handles / health | schema-marked handles, separate bounded integer health list |
| enemy modes / timers | bounded patrol/chase/attack state; native positions and damage intervals agree |
| pickup availability | one-shot collection; reaching an empty location cannot repeat its effect |
| asset identities | actual host-retained mesh/audio bindings; no invented numeric resource handles |
| cue counters | gameplay event counts, paired with actual committed host audio intent receipts |
| migration field | meaningful explicit v2 addition, initialized by the checked migration |

Use a flat readable record with bounded lists rather than one dense untyped
integer vector. Mark actual entity/asset/ticket cells explicitly in the schema.
The provider's entity projection uses exact manifest paths and its Handle schema
requires a live nonzero token. Therefore keep a fixed-size scene handle list in
both scenes, with every slot valid: floor, four walls, cover, target, pickup,
gate, two enemies and five markers/decorations (16 total). Inactive/defeated
actors retain valid handles at declared off-arena parking positions and do not
draw, move, attack or participate in play. A consumed pickup is inactive, never
consumed twice. Transition/restart destroy and recreate all 16 scene slots, then
replace their handles atomically; the player persists only across transition.
No optional empty list, stale dead-actor reference or fake uint-zero handle can
cross the current exact-path projection. Retain the accepted schema descriptor
and all 17 exact entity paths. Asset lookup results and cue tickets may remain
transaction-local if the qualified generic service supports that pattern.

## Expected budgets

At most 32 scene-owned entities, one player, two active enemies, one pickup and
one target; at most 64 draws and 64 native calls per ordinary tick are design
targets. The host's hard limits still govern. Record actual instructions/cells,
resource counts, native calls if exposed, output and retained-root accounting.
Use bounded explicit state machines in ordinary checked frame helpers. Use
accepted resumable tasks only if their generic services fit this actual workload;
do not introduce a second scheduler or claim task coverage from a frame loop.

## Authority and provenance

The coordinator retains the baseline owner capability, configures the exact
checkpoint schema and grants the four connected sessions mutation authority on
the shared target. Each author uses the authoring fork operation under its own
authenticated client to obtain an independently owned private world. Inspection
grants, mutation grants, proposal artifacts and checkpoint ownership are distinct.
An artifact is published only by its issuing session with its original complete
base pin. Same principal names, world IDs or copied JSON are not capabilities.

Freeze the baseline at an idle boundary after importing and actually using a
mesh and audio asset, creating nonempty native physics, and recording the exact
state/schema/pin. Fork then; do not compare independently initialized worlds and
call them checkpoint forks. Inspect each fork before and after the other authors'
changes. Preserve per-world mutable independence, shared immutable asset
ownership, fresh translated handles and unchanged ordinary integer fields.

Four real sessions require four actual active authors, not four Python threads.
The standard-library client only forwards authenticated requests. Scope files and
requests must not contain credentials. Separate per-author capability files are
trusted local delivery, not a hostile same-OS-user security boundary. Do not
change machine permissions/configuration to manufacture isolation.

Seal final traces only after the actual game's baseline is checked and all
preregistered predicates have concrete state paths and native geometry bounds.
Retain every design adjustment and failed attempt alongside the frozen inputs.
