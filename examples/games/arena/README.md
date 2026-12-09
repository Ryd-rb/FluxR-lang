# Relay Yard

Current checked FluxR gameplay for the frozen `fluxr-game-host-v1` executable.
The host source is pinned at `25322c41e648092d11f99bd090945c7f3a5f9d46`;
its qualified Windows x64 release binary has SHA-256
`30382f99689bf633307850878d17e00365268cf6cf23315de4be06e27ce74344`.
No Cargo/rustc invocation is required for this example or its ordinary edits.

Launch that existing executable with the absolute path to `game.json`. WASD
moves across the courtyard, left/right arrow press edges turn the visible aim
ray through four directions, Space attacks, and R restarts. Release arrows/R
between activations. Attacks repeat while held, subject to the checked cooldown.
Collect the relay cell and destroy the red training target, then reach the gate
at (4,4). The combat arena has two enemies and a one-use healing pickup.
The overhead green bar shows health; the yellow bar shows score. The health bar
changes color for victory/defeat. All movement and combat are checked rules;
static collision and capsule movement use the real Rapier provider.

`game.fluxr` is the complete admitted code closure. Logical modules are readable
named helpers in that one document. `state-schema.json` explicitly classifies
the player and 16 scene handle slots. The scene pool is replaced on transition;
the player, health, score, inventory and aim persist. Inactive actors remain in
valid off-arena slots. Restart recreates the whole run with fresh entity handles.
Native movement becomes visible in the next frame's snapshot, as specified by
the host's queued-movement contract.

`assets/catalog.json` imports a rigid beacon and six short sound cues at startup.
They are original simple geometry/PCM generated for this example, distributed
under the repository MIT license retained in `assets/LICENSE`. No third-party
media, textures, skinned characters, native gameplay or hidden host build is used.
The beacon uses existing rigid Draw.Mesh units: millimetre placement, milliradian
yaw and millionth scale. Audio stages checked intents and dispatches only after
commit; experiments retain muted logical cue receipts. Staging tickets are not
stored in game state.

The preregistered mechanics, independent-author protocol and scope drafts are
in `DESIGN.md`, `PROTOCOL.md`, `agent-exercise.json` and `author-briefs.json`.
`tests/endpoint.py` reuses the qualified upstream authoring client. Its unit
fixtures validate the driver only; actual acceptance requires retained game,
production-provider and four-real-author execution evidence. Implementation and
qualification are in progress; this README does not claim final acceptance.
