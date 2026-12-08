# Deterministic game agent tools v1 â€” FLX-024

The deterministic/control layer and explicit offscreen capture path are
implemented. Capture routes the existing Renderer into a bounded retained
color/depth target; it does not read the default window framebuffer. Manual
native qualification covers the isolated perspective box across fresh processes
and the scripted agent workflow. Automated validation uses bounded non-image
contracts only. Visual correctness is reviewed manually from original product
artifacts, without image/metadata assertions or cross-GPU parity claims. If a
preview appears ambiguous, reopen the original independently or use a labeled,
unscaled contact sheet before attributing missing geometry to the renderer.

`fluxr-game-host --agent-tools GAME.json [STATE_SCHEMA.json]` exposes bounded
JSON lines from the existing executable. It allowlists that manifest as `game`.
Checked gameplay or asset edits use the accepted authoring/publication services;
running these tools never invokes Cargo/rustc. The stdin peer inherits local
process authority. Network embeddings authenticate with FLX-020 and retain its
opaque `Client` out of band; principal names and serialized world IDs confer no
authority. Legacy application MCP `app_frame` stays unchanged and observes the
next presentation frame; this separately versioned protocol observes committed
fixed ticks.

The machine-readable request catalog is
[`schemas/game-agent-tools-v1.json`](../schemas/game-agent-tools-v1.json), also
returned by `capabilities`. All object fields and operations are strict, including
duplicates and unknown fields. Requests/responses are bounded to 262,144 bytes.
The host rejects before effects with `not_found`, `stale`, `unauthorized`,
`invalid_argument`, `capacity`, or `unsupported`. Checked execution failures
retain the original fault code and exact committed progress. Request IDs are
correlation IDs; clients must poll submitted tickets and must not automatically
retry non-idempotent spawn/fork/capture requests after losing their acknowledgement.

```json
{"protocol":"fluxr-game-agent-tools-v1","request_id":"start","operation":{"op":"spawn","project":"game","seed":7}}
```

Every world operation carries the complete returned `world` as `expected`.
This includes session/world IDs, exact code/module revisions, publication epoch,
state revision, committed tick, state schema, asset revision, resource generation
and ABI. Counters inside this pin are canonical decimal strings. Copy it verbatim.
`observe` takes a prior `world`, authenticates its identity and returns the current
pin for recovery after a conflict. Paginated inspection/assertions require an
exact pin, so combining pages from different snapshots fails explicitly.

| Operation | Contract |
| --- | --- |
| `capabilities` | Protocol, schema, bounds, allowlisted projects, explicit capture capability |
| `spawn(project,seed)` | Manager-owned private world, initially paused; seed must be nonzero |
| `fork(expected)` | Owner-only FLX-019 checkpoint/fork with inherited qualification gates |
| `pause(expected,paused)` | Acknowledges this committed tick; advances freshness revision |
| `input(expected,tick,input)` | One complete recorded snapshot for one of the next 128 ticks; duplicate tick rejects; acknowledgement advances freshness revision |
| `step(expected,ticks)` | Submit 1â€“128 ticks, including while paused; default input retains prior held/absolute/action state, clears edges/motion/events |
| `replay(expected,trace)` | Submit an exact FLX-014 trace on an initial world with no queued input; validate the entire provenance/trace before first tick |
| `observe(world)` | Authenticated current identity and paused status |
| `inspect(expected,query)` | State components, scene draw intents, entity components, tasks, provenance, diagnostics, metrics or logs |
| `assert(expected,checks)` | 1â€“16 exact Value checks at positional component paths; returns per-check booleans and combined `passed` |
| `capture(expected,name,width,height)` | Submit a committed render request; headless returns `unsupported` |
| `grant(expected,grantee,mutation)` | Owner grants a connected opaque client ID read access, optionally control access; replace to downgrade |
| `poll(ticket)`, `cancel(ticket)`, `release(ticket)` | Private issuing-session ticket status, exact committed prefix, cooperative stop, explicit terminal storage release |
| `destroy(expected)` | Owner-only cleanup after pending work stops; retained terminal receipts remain until release |

Pause/resume is a boundary flag. In this deterministic profile, resuming permits
explicit recorded operations; it does not start wall-clock/device-driven ticks.
Only `Simulation::step` changes gameplay. One owner pump quantum calls it for one
recorded tick. No keyboard/mouse collector or elapsed-time accumulator is called.
Each completed tick reports its exact pin and FLX-014 semantic hash, scoped to the
pinned runtime/target/numeric/physics/code/assets/seed/configuration. World IDs and
freshness revisions do not imply cross-platform determinism.

`Tools` is a native owner-lane adapter over `experiments::Manager`. It owns no
alternate simulation state, frontend or checked task scheduler. `adopt` accepts
an existing authenticated `World` and transfers lifecycle ownership to the adapter.
`connect` maps an actual authenticated Client to a bounded grantee ID. Grants
are session capabilities; another login as the same principal has no access.
Fork/destroy/grant stay owner-only. Read grants cannot queue controls or capture.

`step`, `replay` and `capture` return a pending FLX-016 native ticket immediately.
The embedding native host calls `Tools::advance(monotonic_ns, effects)` between
ingress operations; each call handles at most one fixed tick/capture and rotates
the bounded native queue. Conflicting controls on one world reject while pending;
independent worlds rotate with distinct input/RNG/service roots. The ticket
registry uses complete session/world identities for world quotas. Global, owner
and world ticket byte/count bounds reuse FLX-016; execution also reserves FLX-020
work/output before the tick. There are at most eight retained tool tickets and
one per world. Release terminal tickets before submitting more work there.
Inspection/control replies reserve a bounded result before mutation and charge
their actual bytes against the existing world output budget. Bounded identity
recovery, retained ticket polling/cancellation/release, and physical destruction
remain available after data-output exhaustion so cleanup cannot be stranded.
Native extensions remain trusted process code and cooperative execution is not
a preemptive/native crash sandbox.

Cancellation occurs between fixed ticks. A cancelled 128-tick replay after seven
owner quanta reports `completed_ticks:7`, `start_tick_exclusive:"0"`,
`last_committed_tick:"7"`, seven actual tick receipts and `status:"cancelled"`.
It never claims zero execution. Deadline expiry and transport disconnection stop
future quanta; terminal progress remains queryable with the same Client cap.
The stdio owner cleans up all owned worlds on EOF or output disconnection.

Queries use `kind`, a positional `path` (at most 24 indices, state only), `offset`
and `limit` (1â€“64). State records/lists return their immediate children; scalar
paths return one value. Scene results are the committed renderer draw Values.
Entity rows read immutable FLX-021 components (logical ID, fresh handle, counter,
position, velocity, character/grounded flags and collision groups). Every page
returns `world`, `items`, `total`, `next_offset`, and `truncated`. A single oversized
component returns `capacity`; select a deeper path to inspect its children.
Accepted native code promotion invalidates the previous scene cache. Scene pages
remain empty and capture reports unavailable until a new committed tick produces
render intents for that code pin; rejected promotion preserves the current scene.
`assert` compares the released structured Value encoding, including float bits.
Diagnostics read retained tool ticket faults with their exact committed contexts
and progress. They preserve the host's first fault code/stage/message; checked
source mapping remains the accepted diagnostic service's responsibility. Releasing
a ticket also releases its diagnostic record.

Logs reuse FLX-023's bounded Recorder: 64 retained events per world, cursor gaps,
dropped counts, exact per-event contexts and bounded pages. Here `offset` means
the last event sequence; the accepted Recorder returns at most four events per
page even when a larger query limit is supplied. Tick phase events report owner-clock timestamps;
duration and producing route are explicitly unavailable without an evaluator
measurement. Metrics include logical reservations/work/output counters, not
RSS/VRAM or a new profiler. Historical log contexts keep their own committed tick;
the outer page pin identifies the snapshot in which they were read.

Rendered embeddings supply `Effects::rendered()` on the native graphics thread
and a dedicated `CaptureStore`. After the first completed real presentation, the
trusted native owner calls `acknowledge_render_boundary`; the wire cannot enable
this capability. An unready surface returns `unsupported` and
`capture_available:false`. The bounded capture queue has two phases. First it
checks the exact pin under the generation guard and renders that scene through
Manager and the existing Renderer into one owned color/depth target. All cameras,
clears and overlays use that target; the surrounding camera, render pass, depth
mode and effective viewport are restored. Application rendering without a target
keeps its existing path. The request reserves 1 MiB plus 20 bytes per requested
pixel before allocation, covering retained attachments, CPU readback and encoder
workspace; existing native world/owner/global ticket quotas still apply.

The queue waits for the native owner's next `acknowledge_render_boundary` after
`next_frame().await`; repeated tool pumps cannot substitute for acknowledgement.
Phase two checks the same pin again and reads the retained target texture,
without re-rendering the scene or reading the default framebuffer. It writes an
exclusive bounded PNG artifact with that pin. Capture requires a committed scene
(step first), a simple non-reserved filename stem, offscreen dimensions no larger
than 1920 by 1080 that also fit the native byte quota, and retained storage (four
files, 64 MiB total, 16 MiB per file). It never overwrites collisions. Failures
remove only the newly created partial artifact. Artifacts survive ticket release
and shutdown; a restarted store charges existing files. External retention is
owned by the embedding host. Headless tools return structured scene/state data
and an explicit screenshot-unavailable fault.

Poll reports `awaiting_presentation_boundary` during the wait and
`gpu_retirement_pending` until the native owner acknowledges retirement. Even a
cancelled render ticket retains its target and charge until that boundary;
release returns `capacity` while retirement is pending. A code, asset or state
publication before phase two returns `stale` instead of attributing a newer scene
to the old request. Presentation performs no gameplay/RNG step. Automated target
checks exercise real camera/clear/overlay/pass/depth transitions and cancelled
capture lifecycle without readback, image objects or encoding. They do not prove
visual correctness. Manual native checks must run hidden from the owner's desktop.

Fork inherits FLX-019/020's production physics/assets qualification gate. Configure
explicit checkpoint schemas through the trusted Project/Manager; conformance
fixtures opt in explicitly. The tools do not assert that a full production native
provider is qualified. FLX-027 must consume the actual accepted provider contracts
and report `unsupported` if they remain gated.

`examples/agent_tools_scenario.rs` runs the real JSON adapter through spawn/fork,
pause/input/step, pagination/assertions/logs/metrics, exact replay, explicit headless
capture failure, read grants and cleanup, using an injected clock and no sleeps.
`tests/game_inspection.rs` adds two-world rotation, cancellation, stale-generation
execution races, quotas, disconnected sessions, trace admission, telemetry loss
and entity component fixtures. `examples/agent_capture.rs` is a manual product
demonstration that first runs the shared headless agent scenario, then pauses,
injects input, steps, inspects/asserts state, captures a real committed scene and
cleans up through the native adapter. Its artifact is reviewed manually; it has
no automated image or screenshot metadata assertions. Existing real-render trace
checks exercise actual render calls and gameplay/RNG preservation only.

For FLX-027, build the native host once, launch `--agent-tools`, spawn the checked
game, copy its returned pin, queue tick-addressed input, submit steps, poll to a
terminal state, release, inspect/assert the returned pin, and use the accepted
authoring/publication API for checked edits. Re-observe after each publication.
Use the typed adapter in an existing native window for capture. No Rust edit or
toolchain invocation belongs in this ordinary game-testing path.

A real headless response from the scripted session (ephemeral session ID; source and
code identities are copied from the actual response). Acceptance evidence retains
the complete request/response transcript. This is state pagination, not visual
qualification:

```json
{
  "error": null,
  "outcome": "ok",
  "protocol": "fluxr-game-agent-tools-v1",
  "request_id": "request_21",
  "result": {
    "items": [
      {
        "i64": 8
      }
    ],
    "next_offset": 1,
    "total": 2,
    "truncated": true,
    "world": {
      "abi_version": "fluxr-game-abi-v1",
      "asset_revision": "a27c923505039099e37f906d1449e43cc36732fad6b4bde2fd629791aebcd24e",
      "code_revision": {
        "modules": [
          {
            "name": "game",
            "native_digest": null,
            "revision": "1",
            "source_sha256": "2a9987fdc73ac8ff9b49feddbed105e6489bfcaacf7ca99269d089ee6c754c0c"
          }
        ],
        "program_snapshot": "30c412fc6f906448e4e26fd2239a74cb46d8bc2cd99a705440ce70ebd52049f5"
      },
      "publication_epoch": "0",
      "resource_generation": "1",
      "session_id": "s_2c14_18ef648cade9f074_1",
      "state_revision": "7",
      "state_schema_id": "counter@v1",
      "tick": "4",
      "world_id": "w_1"
    }
  }
}
```
