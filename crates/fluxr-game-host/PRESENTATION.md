# Checked catalog and presentation

This native host capability connects ordinary checked `GAME.json` programs to
the existing CPU asset provider and renderer. It contains no game rules. Build
the host once before freezing a game authoring exercise. Subsequent checked
source and asset changes use the existing executable.

## Catalog admission

The original `fluxr-game-primitives-v1` catalog remains supported. Imported rigid
and audio resources use this bounded catalog in the existing asset root:

```json
{
  "schema": "fluxr-game-assets-v1",
  "resources": ["unit-box"],
  "imports": {
    "1": {"path": "prop.glb", "format": "Glb", "semantic": true},
    "2": {"path": "cue.wav", "format": "Audio", "semantic": true}
  }
}
```

Declare `assets.catalog` in `required_capabilities`. Declare
`game_asset_lookup` and `game_audio_play` when the source calls those services.
Import at most 64 unique nonzero IDs. Rigid model IDs must be below 512 and are
the indices used by the existing Draw.Mesh placement command. Placement retains
the canvas units: position and yaw scale by 0.001, and scale by 0.000001. Resource zero
remains the built-in primitive. Existing rigid GLB dependencies are embedded;
this catalog does not add a format parser or change draw encodings. Independent
image admission follows the separately qualified provider profile.

The normal loader checks the source, capabilities and schema before importing
on the existing capped CPU worker. It completes and drains startup imports
before initialization. The immutable snapshot binds actual content/import
identity to the world's asset revision. Corrupt or oversized startup imports
reject admission. Live changes use the existing authenticated semantic asset
publication boundary, preserving prior accepted roots on rejection.

Startup respects separate retained-data and transient import-workspace limits.
`Host::load_seeded_with_asset_workspace` is the internal experiment admission
hook; it must receive the manager's reserved asset and import byte allowances.
The older bounded loader provides no import workspace and rejects imported
catalogs. Standalone loading uses an explicit bounded profile. Imports are
sequential during startup, have a finite admission deadline and do not spawn
another scheduler or invoke Cargo/rustc.

## Checked rules and commit

`game_asset_lookup(asset_id: uint) -> Asset` is an additive generated Snapshot
service. It returns the actual committed handle in this captured world, or a
typed failure. Lookup does not launch a job, read a file or create a device.
Each world generation retains immutable handle/format metadata; historical
evaluation keeps that catalog after live replacement, rollback or fork.
The existing generated `game_audio_play(asset: Asset, gain: float) -> Ticket`
stages a short cue. Gain must be finite and in [0,1]. Handle validation rejects
absent, stale, foreign and wrong-format resources. Initializers cannot emit
audio. All callbacks share the existing 256-call native transaction budget.

Each evaluated frame can stage at most 16 cues. The returned Ticket acknowledges
staging; it does not assert that a device emitted sound. This cue-only profile
expires staging acknowledgements at the next evaluation. Do not retain them as
game state or treat them as import jobs. Existing asynchronous asset operations
remain in the authenticated owner lane.

The CandidateFrame owns reversible cue data. A trap, invalid render command,
preview, abandoned candidate or stale commit emits nothing. Successful commit
publishes a one-use batch pinned to the exact committed WorldPin. The normal
simulation consumes that batch after render admission and commit. Receipts
contain logical asset IDs and gain bits, independent of fresh native handles.
Rendered tick/frame receipts also report the renderer's actual `mesh_draws`
count; headless validation reports no device count.
Device failures after commit are marked committed and never retry the tick.

Headless/experiment stepping consumes batches as `muted_recorded` intents.
Authenticated tool tick summaries retain the same bounded cue receipts, so
clients can inspect logical cue IDs without requesting external playback.
`Effects::rendered_muted` and explicit replay remain muted. Re-presenting saved
draws, selecting an experiment later and capture are draw-only operations;
none can turn an old receipt into audio output. A preview never publishes a
cue batch.

## Device ownership and retention

Each Effects instance owns its presentation context and a separate
`PresentationBudget` (128 MiB total, 32 MiB per asset). The CPU checkpoint/fork
provider keeps its zero-device allowance. A device projection retains the
original immutable CPU reservation and separately charges device data through
the provider's projection API. Audio buffers/playback state are independent per
context/world. They are never inserted into checkpoint state.

Call `Simulation::prepare_presentation` at a frame boundary until it returns
true. Normal interactive and replay entry points do this automatically. A call
prepares at most one complete device asset; a tick cannot commit against a
partial device catalog. The previous renderer remains pinned until every
replacement is ready. Headless admission uses the same CPU model data and
never creates a device. Native uploads are polled only for immediate completion;
unexpected suspension rejects rather than introducing an unbounded async job.
Upload/copy cost is separate from import and from FluxR/Rust compilation.

Only a newly committed interactive batch can call Pin::play_audio. Different
cue assets can overlap; re-triggering one asset stops that asset's previous
tracked use. The per-context catalog and per-tick counts bound retained uses.
Changing context/generation releases the old device pins through the existing
flush and AudioUse lifetime rules. Presentation uses the existing renderer and
capture adapter.

The coordinator shares the presentation EffectLedger with its existing
irreversible-effect watermark. Admission checks bounded ledger capacity before
commit; dispatch reserves IDs before the first audio operation. This ledger is
not serialized or rewound on rollback. Fresh fork worlds get fresh ledgers.
Each world's ledger retains at most 1,024 effect IDs. Capacity refusal happens
before the next interactive tick commits; prior effects remain recorded.
Already emitted effects remain excluded from logical rollback, and reversible
rollback requests must reject when the shared ledger requires it. Do not relax
checkpoint capability exclusions until the composed quiescent CPU-provider and
cue fixtures have passed.

## Qualification

`tests/presentation_assets.rs` covers the real checked loader and tick route,
muted replay, traps, invalid draws/gains/handles, previews and stale candidates.
Its opt-in native tests use the actual renderer/audio path and the regular
host executable with a GAME.json argument. Run native windows only on a private,
never-switched desktop. Assertions are bounded state, resource and render
contracts; there are no image, pixel, encoding or visual-fixture tests.
The composed cue/provider fixture also authenticates transport requests, projects
both committed generations around a live mesh replacement, renders actual
offscreen targets, and cancels before readback. A separate native audio fixture
checks strict rollback rejection and monotonic emitted IDs after logical rollback.

Qualification commands and outcomes belong in the task's retained evidence.
This document describes the interface; it does not claim unexecuted tests,
manual visual review, physical memory bounds or universal frame-time results.
