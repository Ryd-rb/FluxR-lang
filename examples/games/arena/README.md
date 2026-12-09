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
fixtures validate the driver only. The retained FLX-027 evidence qualifies the
game, production-provider composition and four actual overlapping authors on
Windows x64 release. See `QUALIFICATION.md` for exact scopes and limitations.

Final tuning is 0.18 m/tick movement, a 0.25 aim dead zone, a camera following
35% of player translation, a 10-tick attack cooldown, healing of at most four
health, and a 30-tick enemy attack interval. The real scene author moved cover
to (1,1,0.75) and published the taller blue beacon. Placement edits take effect
when checked scene creation runs on transition/restart; code publication itself
preserves current state. The original beacon remains as a licensed baseline
variant; the startup catalog selects `beacon-scene-assets.glb`.

With an existing authenticated endpoint, the reusable scenarios accept its safe
endpoint metadata, your private credential-file reference and a new output
directory. They never start a compiler or implement game rules:

```text
python -B examples/games/arena/tests/scenarios.py ENDPOINT.json CREDENTIAL_REFERENCE.json OUTPUT --case win
python -B examples/games/arena/tests/scenarios.py ENDPOINT.json CREDENTIAL_REFERENCE.json OUTPUT --case lose_restart
python -B examples/games/arena/tests/scenarios.py ENDPOINT.json CREDENTIAL_REFERENCE.json OUTPUT --case cover_occlusion
python -B examples/games/arena/tests/replay.py ENDPOINT.json CREDENTIAL_REFERENCE.json examples/games/arena/tests/traces/win.json NEW_OUTPUT
```

Endpoint metadata supplies `port`, `host_pid`, `sha256` and the absolute
`upstream_client` path to the qualified host's `examples/authoring/client.py`.
The private credential reference supplies `author` and `secret`; keep it outside
source and transcripts. Use your own available author identity and connection.
The host's `AUTHORING.md` describes provisioning and the standard-library broker.
Sealed records are specific to their exact retained provenance. Full records
use bounded existing Input/Step calls; they do not extend the host's 128-tick
Tools Replay operation. The replay driver checks every semantic tick hash and
the final independent outcome. No image tests are created or run.
