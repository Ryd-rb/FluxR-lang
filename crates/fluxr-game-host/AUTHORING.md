# Trusted local multi-author front door

Build the host once before the explicit game freeze. The resulting executable
accepts `--authoring CONFIG.json` or `--authoring CONFIG.json --render`. It serves
bounded JSON lines on stdin/stdout, authenticates every request, and multiplexes
named authors through the existing `inspection::Tools` owner pump. The legacy
`--agent-tools GAME.json [SCHEMA.json]` interface is unchanged.

There is one simulator, checked frontend, task/ticket registry and publication
coordinator. This adapter does not generate Rust, invoke Cargo/rustc, implement
arena rules, or create a second game scheduler. Source preparation is a bounded
synchronous owner operation using existing Rust checked APIs; it is not a hard
wall-clock preemptive service. Playtesting still admits FLX-016 tickets and
advances one FLX-014 fixed tick per owner opportunity.

## Provision and start one host

The standard-library Python example provides a loopback multiplexer and a
persistent client. It launches one host and forwards independently correlated
envelopes from up to 16 local connections. It stores no game state. Both native
stdio embeddings and clients of this optional loopback broker use the same Rust
authentication and world capability checks.

```powershell
python -B examples/authoring/client.py provision C:/external/author-session C:/game/game.json --schema C:/game/state-schema.json
python -B examples/authoring/client.py serve C:/frozen/fluxr-game-host.exe C:/external/author-session/config.json --render
```

Run these commands from `crates/fluxr-game-host`, or pass the example's absolute
path. Provision creates a new task-local directory, four independent secrets for
`movement`, `combat`, `enemies`, `scene_assets`, a private credentials file, a
trusted project allowlist and an empty capture directory. It does not start any
authors. Deliver each secret privately. Keep config/credentials outside source
and retained transcripts. No secret goes in a command-line argument or response.
Only the broker's selected loopback port and host PID are printed on startup.

In each actual author's shell, supply that author's secret through the named
environment variable and start one persistent connection:

```powershell
python -B examples/authoring/client.py client PORT movement --credential-env FLUXR_AUTHOR_SECRET
```

The client prints its connected client ID, accepts one `action` JSON object per
stdin line and prints one response. Keep that process/connection open throughout
the author's work. EOF/disconnect destroys that author's private worlds and drops
its retained proposals/checkpoints; a new connection has fresh authority. Do not
launch a new host for each command. The source exercise's four real authors are
launched separately by the integration owner, not by this example or its tests.

The direct native invocation is also usable without Python:

```powershell
C:/frozen/fluxr-game-host.exe --authoring C:/external/author-session/config.json
```

Config has `authors` (name to 16-256 byte secret encoded as hex), `projects`
(allowlisted project name to manifest, optional embedded checkpoint Schema,
`conformance_checkpoints`), and optional `capture_root`. Relative paths are
relative to the config. Production games must use their qualified production
providers; setting the conformance flag does not qualify native state.

## Wire envelope and client actions

Every direct-host line has this envelope; the credential value below is only a
placeholder. Use the provisioned private value, never retain an envelope log.

```json
{"protocol":"fluxr-game-authoring-v1","request_id":"connect_1","author":"movement","credential_hex":"PRIVATE_HEX","action":{"kind":"connect"}}
```

Every response carries protocol, correlation request ID, `outcome`, `result` or
an error. Correlation IDs are not retry tokens. A timeout/disconnect after a
mutation is an unknown outcome: observe the target before deciding what to do.
The example rewrites external correlation IDs into unique bounded host IDs, so
two clients using the same request ID cannot receive each other's replies.
It caps unknown outstanding outcomes at 16 instead of silently retrying effects.

Actions are `connect`, `disconnect`, `tools` and `author`. `tools` contains an
unchanged FLX-024 request. For example, enter this action into a persistent client:

```json
{"kind":"tools","request":{"protocol":"fluxr-game-agent-tools-v1","request_id":"spawn_1","operation":{"op":"spawn","project":"game","seed":7}}}
```

Copy the returned complete `world` pin verbatim into later `expected` fields.
`observe` recovers the current pin after stale responses. Existing tools provide
input, deterministic step/replay, state/entity/scene/task inspection, assertions,
pause, grants, cancellation/release and capture. The owner grants connected
client IDs read or mutation access through the existing `grant` operation.
Only explicit mutation grants enable shared-world authoring. Private worlds use
their own mutable services, RNG, tasks, native resources and effect routing.

## Authoring operations

Use `{"kind":"author","operation":{...}}` for the following operations:

| `op` | Fields and result |
| --- | --- |
| `capabilities` | Bounds and actual composed provider/capture availability |
| `source` | `expected`, UTF-8 byte `offset`, `limit` 1-32768; bounded current checked source page |
| `fork` | `expected`; owner or mutation grantee gets a new independently owned private world through Manager admission and the existing checkpoint fork |
| `prepare_patch` | `expected`, `edits` of receiver/name/tail, optional `state_revision`; returns retained artifact and original base |
| `prepare_migration` | `expected`, complete replacement `source`, `game` MigrationSpec, `tasks` map, `exact_state`; returns retained StateProposal artifact |
| `publish` | `expected` **original prepared base**, `artifact`; FLX-018 Decision or FLX-019 state transition receipt/current world |
| `checkpoint` | `expected`; owner-only retained checkpoint artifact |
| `rollback` | **current** `expected`, checkpoint `artifact`; owner-only logical rollback through fresh generations |
| `release` | `artifact`; drops that session's retained capability, including after its world is destroyed |
| `asset` | `expected`, nested production semantic asset operation described below |

At most eight patch/state/checkpoint artifacts exist globally, four per author.
IDs are process-local capabilities bound to the exact authenticated Client and
world; serialized bytes and a guessed ID cannot confer authority. Publication
consumes a patch/migration artifact even on conflict/error. A checkpoint remains
usable until release. Native/checked budgets and retention remain the existing
Manager/Coordinator budgets. Replies reserve output before logical mutation.

Example body edit (replace `WORLD` with the full returned object):

```json
{"kind":"author","operation":{"op":"prepare_patch","expected":WORLD,"edits":[{"receiver":null,"name":"gain","tail":"ret 12"}],"state_revision":null}}
```

The prepared artifact retains its original shared-world base. Two authors can
prepare from that base: one publishes; the other receives an explicit conflict.
Recapture the current source/base and recheck before retrying. Testing a private
world is evidence, not authority to replace shared mutable state. To promote its
edit, prepare the same checked change against the shared target's granted base.

MigrationSpec contains `source`, `export`, complete `from`/`to` Schemas and
`limits` (`instructions`, `cells`, `frames`). Task entries contain a MigrationSpec
and the existing task StateSchema. These compile through `Migration::prepare`;
native extensions and impure migration callbacks reject. Existing per-call and
4,000,000 aggregate migration instruction limits apply. `exact_state:false`
transforms actual activation-boundary state, including intervening progress;
`true` rejects that progress. Failure preserves the previously committed root.
Rollback does not undo emitted audio/network/file/device effects or delete
durable captures. It never rewinds task lifetime charges or native incarnations.

## Semantic asset route

Nested `asset.operation` has these variants:

```json
{"op":"request","asset_id":7,"source":{"path":"arena.glb","format":"Glb","clips":[],"anchors":[],"semantic":true}}
{"op":"observe","ticket":"asset_1"}
{"op":"publish","ticket":"asset_1"}
{"op":"cancel","ticket":"asset_1"}
```

The transport calls the provider owner's actual Manager
`semantic_asset_request/status/publish/cancel` methods. Paths remain within the
allowlisted project's asset root; the existing importer owns decoding/quotas.
Preparation is private until safe publication. An opaque transport ticket wraps
the native string ticket, so provider-local ticket labels cannot collide across
worlds. There are at most eight retained requests globally and two per author;
the production profile additionally admits one pending CPU candidate per world.
The request's owner or the world owner may inspect/cancel it. Publication checks
the expected world through the production provider, returning the new world,
semantic asset revision and resource generation. Failed/stale candidates retain
the prior scene. Cancel stale/failed tickets before preparing another candidate.
Disconnect cancels that author's pending candidates, including requests it made
through a grant to another world. CPU readiness is not GPU/device qualification.

## Rendering, cleanup and scope

Normal playable `GAME.json` mode uses these live controls: axis 0 is D minus A,
axis 1 is W minus S, axis 2 is right-arrow minus left-arrow, and axis 3 is Space
minus R. Each axis is -1, 0 or +1; holding both keys cancels that axis. Held bits
0-7 are D, A, W, S, Right, Left, Space, R. Pressed/released bits refer to the last
committed held snapshot, and catch-up delivers edges only on its first tick.
The [Windows gamepad bindings](README.md#live-controls) contribute to the same
bits before overlay filtering. The recorded input format is unchanged.
The pure `live_input::snapshot` helper supplies the exact mapping to the native
collector and snapshot tests without OS key injection. Tools worlds stay
recorded-only even with `--render`; neither display mode nor capture polls live
gameplay keys. Normal gameplay and deterministic Tools input remain separate.

The `trusted-local-authors-v1` host profile reserves 4 MiB of retained CPU
assets per world separately from 80 MiB of private import workspace for its one
native import job. Committed roots also obey provider state-retention limits.
Device projection uses the presentation sink's independent budget; the Manager
profile itself grants zero GPU bytes. Capabilities report these distinct bounds
and each world's conservative reservation. Four separately authenticated worlds
fit under the existing global reservation; no allocator/RSS guarantee is implied.

Headless mode reports capture unavailable. `--render` creates one real native
window and uses the existing capture implementation after actual presentation
boundaries. Device projection may remain pending across owner quanta: poll
reports `awaiting_asset_projection` until admission, with the existing eight-job
bound, fair rotation and 60-second ticket deadline. Cancellation/disconnect keep
working while projection waits. The capture submission marker is set only after
a target exists. Capture and saved scene presentation never replay audio cues.
Configure a dedicated existing capture directory. A normal FLX-024
capture request intentionally selects and renders the committed world, retaining
the artifact for manual inspection. This is a product operation; no automated
image, pixel, metadata, encoding or visual regression tests are introduced.

Four authors share one trusted local executable, not a native-code sandbox.
Every envelope reauthenticates its principal, and each author retains one opaque
session cap. The broker bounds ordinary outstanding requests to 16 and reserves
16 authenticated disconnect slots, so unknown ordinary outcomes cannot exhaust
cleanup admission. A connect with an unknown outcome closes the socket and sends
authenticated cleanup. The broker binds only `127.0.0.1`; there is no remote-TLS
or hostile-network security claim. Private effects remain muted/recorded. Runtime
traps, stale conflicts, disconnect and provider errors remain structured failures.
Native aborts/process failure can still terminate every world.

Disconnect stops pending tool quanta, destroys owned roots, removes grants,
cancels asset candidates and releases retained authoring capabilities. GPU
capture retirement respects the existing next-presentation boundary, even when
authentication has expired. Stdin EOF or output loss cleans up all authors. Source
preparation and migration remain cooperative bounded owner calls, so a client
cannot infer a hard response-time guarantee from logical isolation.

Run the focused Rust `author_transport` and existing `game_inspection` tests only
after the integration owner releases the sustained build slot and composes the
actual production provider branch. `examples/authoring/test_client.py` exercises
correlation, unknown outcomes, byte bounds and socket cleanup using a fake byte
transport; it launches no real authors or game and performs no image tests.

The executable wire fixture uses four independently authenticated loopback sockets
and one prebuilt host. It checks grants, private worlds, stale/conflicting edits,
migration/rollback, semantic assets and socket-loss cleanup. It starts fixture
clients only, and deletes its ephemeral credential config after native shutdown:

```powershell
python -B crates/fluxr-game-host/examples/authoring/qualify.py C:/frozen/fluxr-game-host.exe C:/external/new-wire-fixture C:/external/wire-report.json
```

Its optional `--render` mode checks native capture admission and cancellation
before readback, with no image creation or inspection. On Windows qualification,
launch it on the designated hidden, never-switched desktop. Actual device asset
projection and cue dispatch require the separately composed presentation provider.
