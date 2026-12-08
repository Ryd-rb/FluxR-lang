# Composed CPU production provider profile

This profile composes the pinned Rapier FLX-021 backend and FLX-022 CPU semantic
assets through the actual Coordinator and authenticated experiment Manager.
`production_provider_fixture.rs` is the reusable FLX-027/025 fixture. Its GLB
contains geometry only; its WAV contains CPU PCM. No image tests are involved.

The profile retains complete physics payloads and exact immutable CPU asset
bindings, independently charged in each fork/restore provider. Handles, resource
generations, task generations and native request serials are fresh. Retained
old generations remain readable until their last pin drops. Exported asset pins
keep the world's global reservation alive even after world teardown. Private
asset preparation reserves a separate bounded worker/candidate allowance; the
committed and retained roots also charge their asset leases to state retention.
All charges are conservative logical limits, not allocator/RSS measurements.
The default private import allowance is 80 MiB (16 MiB source, 64 MiB aggregate
CPU, 48 MiB CPU per import). It reserves decoder scratch before decoding; audio
scratch is released after the normalized PCM is produced. These reservations
remain inside the unchanged 3 GiB global and 768 MiB per-owner ceilings. Exported
Manager pins retain their publication roots, so pinned history consumes the
reachable-state bound; `provider_retention` exposes its bytes/generations/limit.

The supported service closure is an explicit allowlist in
`services::checkpoint_supported`: input/RNG and the production entity, camera,
counter, collision, controller, query and contact procedures. A new runtime
procedure does not automatically qualify for checkpoint composition. The next
composition candidate explicitly adds `game_asset_lookup` and `game_audio_play`
for quiescent CPU worlds, with a staged fresh cue transaction/catalog and one
shared irreversible-effect ledger across same-world restore. Its real muted-cue
fixture is `tests/composed_cue_providers.rs`; this candidate requires the next
authorized composed build and must not inherit the 805f265 qualification claim.

Semantic asset control methods are `semantic_asset_request(client, world,
expected, asset_id, Source)`, `semantic_asset_status(client, world, ticket)`,
`semantic_asset_publish(client, world, expected, ticket)` and
`semantic_asset_cancel(client, world, ticket)`. The returned ticket is a monotonic
host control ID. Status never changes the committed world. Publication returns
the new complete WorldPin, including asset revision and resource generation.
Sources must be semantic GLB or audio, use a manifest-root relative path and
obey the existing path/import budgets; logical ID zero is the built-in primitive.
One private candidate and one import worker per world are admitted. A second
request must wait for cancellation/completion acknowledgement. After intervening
progress or rollback, an old candidate cannot publish. Rejected publications
preserve the prior world, provider handles, eligible checked work and draw cache.
Accepted asset publication, rollback and migration clear the cached draw intents
at the same boundary, so an old scene cannot be associated with the new pin.

Entity references require both schema markers and fixed explicit manifest
`state_entities` paths. Record/list/variant asset markers are recursively
remapped; signed task cells retain the original token bits. Ordinary numeric
fields are never inferred to be handles. Variant entity paths are unsupported
until the manifest offers a precise representation for them.

Presentation is separate: `RetainedBindings::presentation_bindings()` returns
logical IDs/current handles/CPU pins. On an initialized native device owner,
`Pin::prepare_presentation(&PresentationBudget)` asynchronously uploads with an
independent bounded device lease, at most one upload in flight per budget. The
budget must be explicitly supplied by the interactive sink; Manager's CPU-world
budget grants zero device uploads. Device pins retain the CPU reservation and
cannot be substituted into the committed CPU snapshot. The presentation owner
must discard/rebind these pins on scene selection/publication. No automatic
device registration or external playback qualification is claimed here.

Excluded: textures, external asset registries, device/GPU state, audible voices,
external network/file effects, pending opaque native work, foreign/unknown
provider payloads, native stacks and process crash recovery. Logical rollback
preserves already emitted irreversible effects and their monotonic ledger; it
cannot undo presentation or sound. `RequireReversible` refuses such histories.
An independent service double cannot qualify a production provider.
