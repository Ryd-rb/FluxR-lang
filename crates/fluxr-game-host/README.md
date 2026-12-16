# Persistent checked-source game host v1

`fluxr-game-host` runs current `fluxr 1` gameplay in one native executable and
an optional window/device context. The fixed 60 Hz simulation also runs headless;
native coordinators publish checked gameplay through
[atomic gameplay publication](PUBLICATION.md).
see [simulation and replay v1](SIMULATION.md). A game close flag retires that session and loads the
next manifest in the same process. Escape or window closure stops the host.
Source loading never starts a compiler, emits Rust or creates a Cargo project.

Build once (pinned toolchain, two jobs, an external target for this lock graph):

```powershell
$env:CARGO_BUILD_JOBS = '2'
$env:CARGO_TARGET_DIR = 'C:\external\fluxr-game-host-target'
cargo build --locked --manifest-path crates/fluxr-game-host/Cargo.toml
```

Then use only the existing executable for ordinary source/data changes:

```powershell
C:\external\fluxr-game-host-target\debug\fluxr-game-host.exe --capabilities
C:\external\fluxr-game-host-target\debug\fluxr-game-host.exe crates/fluxr-game-host/examples/minimal/game.json C:\games\another\game.json
```

The included scene moves a unit box for three simulation ticks and closes automatically.
To keep a game running, change its `Frame.close` expression to `false`. A stopped
game can be loaded again, including after editing its source, using another
manifest argument. In a development build, press F12 to annotate the running
game and preview checked edits through its [development overlay](../../docs/development-overlay.md).
Native coordinators activate explicit prepared candidates through the publication API. An interactive
network control endpoint remains downstream. Loading and preparation stay outside
the frame hot path.

## Manifest and checked entry contract

[manifest.schema.json](manifest.schema.json) and
[the example](examples/minimal/game.json) describe profile `fluxr-game-host-v1`.
The loader rejects duplicate/unknown fields, unsupported versions or capabilities,
bad budgets, native identity changes and invalid canonical resource roots before
activation. Manifest/catalog limits are 16 KiB each; source is at most 8 MiB.
Paths must consist of normal relative components and resolve inside the bundle
(catalog paths inside the asset root); required files/directories must exist.
These are trusted local files, with no hostile concurrent-filesystem guarantee.

One source document may contain helpers, records and enums. The authoritative
Rust frontend and unified Runtime compile/admit it. No compact-source inference,
native injection or second grammar is used. Current notation remains independent
of semantic, artifact, host profile, game ABI and state-schema versions. Released
entry-bundle linking remains unchanged, including its semantic-version fix.

The checked signatures are:

```text
game_init() -> State
game_frame(State) -> Frame
Frame {state: State, draws: list enum Draw, close: bool}
```

`State` may be any checked type. `Frame` has exactly those named fields in that
order; module inputs are excluded. The host retains the reachable state type
descriptor, binding each versioned `state_schema_id` to its exact digest for the
process lifetime (at most 1,024 IDs). Reusing an ID with a different descriptor
rejects; ordinary body edits and unrelated render declarations keep the schema.
Each invocation has manifest instruction/cell limits (1..=1,000,000) and at most
64 VM frames. Fuel exhaustion is terminal, never a resumable yield.

`Draw` uses the existing native canvas's ordered tags and payloads: 0 clear RGBA
integer, 4 camera, 5 box, 6 line, 7 overlay. See the example for camera/box record
layouts. Reserved tags 1ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬ÃƒÂ¢Ã¢â€šÂ¬Ã…â€œ3 are unsupported; every command is decoded and validated
before state publication. The existing limit is 32,768 draws. Preloaded assets
are explicitly limited to catalog
`{"schema":"fluxr-game-primitives-v1","resources":["unit-box"]}`. No asset I/O
occurs while drawing. Native static-box/capsule physics is described in
[PHYSICS.md](PHYSICS.md); staged GLB/texture/audio asset readiness is described in
[ASSETS.md](ASSETS.md). The conformance memory provider is not advertised as a
production service.

The generated `game_input_snapshot` ABI is registered immutably against one
host-owned world, with four finite binary32 axes `[D-A, W-S, 0, 0]`, sampled before
evaluation, and at most 256 native calls per step. A game using it must declare
that capability. `game_random_next` adds the pinned, transactional seeded RNG
service; callers must declare it too. Entity, camera and physics services are
registered from the same generated catalog; every native service shares the
256-call tick budget. `render.primitives` is mandatory. Missing services fail
explicitly. Checked native items always reject with a rebuild diagnostic.
Optional `native_identity` pins `--capabilities`' SHA-256 of length-framed compiled
adapter sources and the generated API schema; a mismatch requires a separate
native host build. It is not a binary digest or an AOT source binding. The
executable's own digest can be retained separately for deployment qualification.

## Ownership and downstream boundary

`Host` issues process-lifetime session and non-reused world IDs. It admits one
active game; stop is idempotent and expires its FLX-013 arena, releasing all
resource slots. A fresh arena scope rejects old handles in the next session.
Host shutdown/drop also invalidates a retained game's lease and resources.
The publication module supplies local typed mutation handlers. The trusted-local
[authoring front door](AUTHORING.md) exposes the accepted Manager/Tools APIs to
authenticated local clients. Remote network authority remains downstream.

`Game` retains `CodeGeneration`, `WorldGeneration`, immutable source/catalog bytes,
the canonical asset root, typed service bindings and a primitive resource identity.
`CodeGeneration::prepare` returns a `PreparedGame` borrowing the exact retained
`ModuleSnapshot`. It is called once before the session loop and reuses a VM
workspace; frames perform no registry lookup or export preparation. Execution
checks the code digest and owning session/world. `CandidateFrame` carries the
complete captured FLX-001 `WorldPin`; commit rejects stale or cross-world results.
Pins use the collaboration `Snapshot::id`, exact runtime module pins, canonical
decimal counter strings, ABI and exact catalog-byte asset revision. Source and
device observations are separate identities.

The executable's main thread exclusively owns the window, renderer and world.
For each fixed tick it projects authoritative input, evaluates a candidate,
obtains the renderer's exclusive one-use admission token (or validates intents
headlessly), commits gameplay/native physics/input/RNG/tick, then consumes the token to dispatch.
Failed evaluation/admission retains prior semantic state. Postcommit dispatch
faults remain committed and are never replayed. Presentation can repeat the last
scene without creating ticks or consuming gameplay randomness. This reuses the
FLX-004 canvas admission and FLX-003 failure distinctions without changing the
legacy native application loop.

[Simulation and replay v1](SIMULATION.md) defines clock, complete input snapshots,
projection into the unchanged generated ABI, RNG, pause/step/reset/replay,
provenance, state hashing, partial-progress receipts, catch-up overload and the
explicit downstream boundary for FLX-018/019/020/021/024. Production effects must
stage every service and reserve bounded resources before publication. Shared
provider admission remains governed by [STATE.md](STATE.md) and
[PROVIDER_PROFILE.md](PROVIDER_PROFILE.md). Multiple isolated worlds use
[EXPERIMENTS.md](EXPERIMENTS.md); the additive [AUTHORING.md](AUTHORING.md) adapter
provides checked patches/migrations, checkpoint/rollback and semantic assets over
one bounded stdio owner pump. Native physics is described in PHYSICS.md.

## Outcomes and validation

JSON lines distinguish `host_started`, `session_started`, `frame_completed`,
`runtime_failure`, `session_closed`, `session_stopped` and `host_shutdown`.
Faults contain code, stage, message and commit/tick context. A malformed first
game exits 1 before opening a window. Later rejected games do not activate;
remaining manifests can run. Runtime faults retire the failed session, allow the
next game, and make the final process exit 1. Normal closes exit 0. Early backend
return without completed host shutdown exits 1. Standard output is a local
bounded-per-event diagnostic stream, not the negotiated game control protocol.

```powershell
$env:FLUXR_GAME_TEST_ROOT = 'C:\external\retained-game-test-inputs'
cargo test --locked --manifest-path crates/fluxr-game-host/Cargo.toml
cargo test --locked --manifest-path crates/fluxr-game-host/Cargo.toml --test lifecycle prebuilt_host_runs_consecutive_games_and_distinguishes_failure_from_close -- --ignored --exact --nocapture --test-threads=1
```

The second command actually launches the prebuilt host with an empty PATH, runs
the renderer, presents consecutive games, induces a trap and rejected draw, and
checks lifecycle/state/resource contracts. It requires a working graphics target.
No images are captured, encoded, compared or tested. Tests retain external fixture
inputs/process logs. Platform evidence is reported by the task owner; compilation
alone qualifies no platform. The FLX-012 execution receipt covers Windows x64 only;
Linux/macOS, visual appearance, audio and performance equivalence are unqualified.
FLX-032 owns shared README/requirements/status reconciliation.

Staged asset imports, generation lifetimes, headless admission and the no-build
replacement fixture are documented in [ASSETS.md](ASSETS.md). The regular GAME.json
path also accepts the bounded rigid/audio catalog and checked cue services in
[PRESENTATION.md](PRESENTATION.md), using the existing commit and render boundaries.

The executable accepts `--authoring CONFIG.json [--render]`. Four independently
authenticated local clients can use one unchanged prebuilt host; the standard
library broker, persistent SDK, CLI and external wire fixture are in
`examples/authoring/`. This is trusted local development with logical world
isolation, not a native fault sandbox. Normal playable `GAME.json` controls are
D/A, W/S, Right/Left and Space/R on axes 0-3. Authoring/Tools worlds always use
recorded input, including in rendered mode. See AUTHORING.md for bounds, exact
key bits, credentials and provider/render qualification exclusions.

## Live controls

Build the current host and launch it with the path to `game.json`. On Windows
the focused game window also accepts XInput. On handhelds, enable the embedded
controller and select Gamepad mode. Give a newly connected device up to two
seconds to appear. No keyboard remapper is needed.

| Input | Keyboard | Windows controller |
|---|---|---|
| Horizontal movement | D / A | D-pad or left stick right / left |
| Vertical movement | W / S | D-pad or left stick up / down |
| Secondary direction | Right / Left arrow | Right / left bumper |
| Positive action | Space | A |
| Negative action | R | Menu (Start) |

Games decide what each action does. The D-pad overrides the same pad's
left stick. The stick uses the stronger axis, with horizontal winning ties,
and ignores magnitudes below 12,000 on both axes. Connected pads and the
keyboard share the same held bits. Opposite directions cancel. Release any
held action or bumper after connecting or returning to the game before
pressing it again. The host stops polling controllers in the background.

To check device availability on Windows, run
`cargo test --locked --manifest-path crates/fluxr-game-host/Cargo.toml --bin fluxr-game-host physical_xinput_available -- --ignored`.
This checks for a responding controller. Verify physical turns and button
bindings manually in the game.
