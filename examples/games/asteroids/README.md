# Drifter / Fracture Field

An endless asteroid mining game written entirely in checked FluxR 1.
`game.fluxr` owns movement, aiming, weapons, swept projectile collisions,
fragmentation, drifting rock collisions, pickups, generation, streaming,
upgrades, drawing commands and the retained HUD. The generic `play2d` runtime supplies a window, bounded VM
execution, primitive drawing, keyboard/mouse/XInput snapshots and the existing
UI/MCP transport. There is no game-specific Rust host or native gameplay.

From either repository root, with the generic CLI already built:

```text
fluxr-cli play2d examples/games/asteroids/game.fluxr
fluxr-cli check-play2d examples/games/asteroids/game.fluxr
```

To build and run the reusable runtime from source:

```text
cargo run --release --features ui-native --bin fluxr-cli -- play2d examples/games/asteroids/game.fluxr
```

The running application prints its local browser HUD and MCP endpoint. Those
surfaces share the native game's authoritative inventory and purchase rules.
Use the sidebar buttons to buy upgrades, repair, pause or restart. Small windows
can scroll the sidebar. Each gun and thruster card shows the full progression,
current equipment and the next upgrade's material cost. Earlier tiers are the
prerequisites for later ones; a click purchases exactly one tier.

## Play

Thrust toward a rock and fire to fracture it. A large rock becomes two medium
rocks; each medium becomes two small rocks. A hit on a small rock explodes it
into material. Rock-to-rock impacts fracture **both** colliders using the same
size rules. Larger parents never award material. Fly close enough to pull in
the smallest rocks' drops. Ferrite is blue, copper is amber and crystal is mint.
Every small rock awards ferrite and copper; richer rocks also award crystal.
Drops attract within 220 world units and collect within 30. They expire after
35 seconds, so moving through the debris matters. Destroy several rocks within
four seconds of each other to grow the salvage chain and score multiplier.
Only player-shot small-rock explosions advance score and chain; autonomous
collisions still create loot.

The starting sector contains one large asteroid, one medium asteroid, and two
small ones. Fly into neighboring sectors without firing to watch other rocks
collide. Each sector's seed sets its mix of sizes and its crossing paths.
Some rocks drift past the group. Others approach from different directions
and reach the same part of the field at different times. Their actual positions
and radii decide whether they hit.

Each irregular outline spins at its own seeded rate and can turn in either
direction. Rotation leaves the circular collision radius unchanged. Fragments
inherit motion, separate across the impact direction, and have 0.35 seconds of
collision grace.

The ship keeps momentum when thrust is released. Boost spends fuel; releasing
boost recharges it. Shields recharge slowly. Collision damage knocks the ship
away and grants a short protection window. Repairs restore hull to 100 and can
recover a disabled ship if its retained inventory can pay. Restart begins a
fresh flight with no inventory or upgrades.

| Action | Keyboard / mouse | XInput controller |
| --- | --- | --- |
| Thrust | WASD or arrow keys | Left stick |
| Aim | Move mouse over the play area | Right stick |
| Fire | Left mouse or Space | Right trigger; A when sidebar has no focus |
| Boost | Shift while thrusting | B while thrusting |
| Brake | Release thrust and coast | Left trigger |
| Select sidebar controls | Mouse; Tab then Enter | D-pad up/down, A to activate |
| Restart after ship loss | Sidebar Restart | B or sidebar Restart |

Mouse movement and right-stick input select the active aiming device. Diagonal
thrust is normalized. The source checks controller input through the same
typed input record as keyboard/mouse; no physical controller qualification is
claimed by the headless checks.

## Upgrade branches

Prices below are the cost to enter the named tier. All costs and eligibility
checks live in FluxR and are identical through mouse, controller, browser and
MCP activation.

| Gun | Ferrite | Copper | Crystal | Pattern / shot strength |
| --- | ---: | ---: | ---: | --- |
| I Mining pulse | Initial | Initial | Initial | Single / 1 |
| II Twin pulse | 10 | 4 | 0 | Twin / 1 |
| III Scatter core | 28 | 12 | 5 | Three-shot fan / 2 |
| IV Rail prism | 60 | 28 | 16 | Tight twin / 4 |
| V Nova fan | 110 | 48 | 32 | Five-shot fan / 5 |

Every valid hit fractures the struck size immediately; strength does not mean
that a rock needs several hits to break. Higher strength adds fragment impulse
and lets a projectile retain its remaining strength after a hit. It resumes
from the earliest contact on the next step, allowing stronger shots to pierce
additional rocks without skipping a nearer target. New fragments' grace also
prevents one impact from instantly consuming their entire fragmentation tree.

| Thruster | Ferrite | Copper | Crystal | Cruise speed cap |
| --- | ---: | ---: | ---: | ---: |
| I Drift | Initial | Initial | Initial | 260 |
| II Impulse | 8 | 3 | 0 | 325 |
| III Ion | 16 | 6 | 0 | 390 |
| IV Arc | 24 | 9 | 4 | 455 |
| V Warp | 32 | 12 | 8 | 520 |

Boost multiplies the speed and acceleration caps by 1.8. The three shield
upgrades cost respectively 18/8/0, 36/16/4 and 54/24/8 materials, raising shield
capacity from 50 to 70, 90 and 110. A hull repair costs 6 ferrite and 2 copper;
repairing a full hull spends nothing. Insufficient resources and maximum tiers
never deduct inventory.

## Bounds and checks

The source retains a 3×3 window of 768-unit source sectors. Each sector reserves
two sets of seven slots. Each set can start with one large rock or with smaller
rocks occupying some of its descendant slots. The nine loaded sectors share a
fixed total of 126 slots and can have at most 72 live rocks. Every active large
or medium rock already has room for its fragments. There
are at most 72 shots, 96 material drops and 64 sparks. Destroyed parents and
leaves remain tombstones while their source sector stays loaded, so mining
does not immediately respawn them.
Crossing a sector boundary rebases the ship, camera and active objects into
nearby coordinates. Integer sector coordinates identify the surrounding world;
there is no growing visited-sector cache. Rocks drift straight across interior
sector boundaries without invisible walls. Their source-sector provenance is
retained for streaming: actors retire when that source sector leaves the
window, even if they have drifted into another sector. Actors also retire
beyond the outside 1536-unit simulation boundary. These retirements award no
material. Evicted sectors regenerate their original deterministic roots if
revisited; permanent world history is not retained. Existing material drops
remain independent until pickup or expiration. This game has no enemy ships or
audio assets.

At the material-drop cap, a new award consolidates into an existing cargo drop,
preserving all ferrite, copper and crystal amounts and refreshing that drop's
lifetime. It is not discarded or silently credited to the player's inventory.
Pick up that cargo to receive the combined material. Ordinary expired drops
still disappear after their advertised lifetime.

`check-play2d` compiles the complete checked source, invokes `game_test` and the
independent `game_test_NAME` checked cases, and
checks an initial simulation step, the bounded draw command schema and HUD
edits. Named checked test helpers cover:

- Exact, insufficient and capped purchases; repairs; material awards and pickup.
- Nearest relative swept hits on moving targets, fresh-shot muzzle safety,
  every fragmentation tier, and stronger projectiles retaining strength.
- Both colliders fracturing, child separation, grace expiry, and no parent loot
  or autonomous score farming.
- Exact cargo conservation at the drop cap, pickup and expiration cleanup.
- A loaded 72-leaf/72-shot step and 72 clustered simultaneous leaf contacts,
  including exact material totals. A collider leaves the pending contact list
  after its first fracture, bounding repeated contact work.
- Deterministic generation, retained destroyed rocks, interior boundary
  crossing, coordinate rebasing and explicit provenance retirement.
- The zero-input opening, autonomous contacts away from the origin, the mix
  of sizes and drift speeds, and deterministic clockwise and counterclockwise
  rotation.
- Keyboard thrust, stick and mouse aim, boost fuel, pause, and checked UI hooks.
- The HUD revision changing only when its displayed state changes.

The HUD uses targeted edits and a revision key covering every displayed value.
Tests inspect gameplay, typed state and bounded command contracts. They do not
create or compare images. Visual feel and real controller use require manual
play.
