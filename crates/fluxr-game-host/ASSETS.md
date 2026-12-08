# Staged assets (FLX-022)

`assets::Assets::for_game` binds one pipeline to the existing `Game` owner and
liveness token. `Source` is a trusted project-relative catalog entry, never a
caller-selected world. The native coordinator calls `request`, `collect`,
`publish_boundary`, `resolve` and `pin`; ordinary edits require no native rebuild.
`invoke` implements the generated FLX-013 request/poll/cancel/resolve signatures
and validators for a coordinator-owned job lane. Submit native job effects only
after checked frame acceptance; do not register this mutable pipeline as a
speculative VM callback. This task does not add another loop or patch coordinator.

## Stages and policy

Two native workers (configurable to one) snapshot canonical contained files,
inspect counts/headers, reserve decoded charges, and decode immutable GLB, PNG,
JPEG, Ogg Vorbis or WAV content. GLB must use embedded dependencies and the
existing rigid-node/clip/anchor profile. Each receipt records source, owner,
asset ID, binding generation, exact source SHA-256, importer/backend versions,
CPU/device readiness, terminal status/error and stage times in nanoseconds from
`Instant`. Source access, header inspection and digesting are included in
`snapshot_ns`; `decode_ns` covers CPU import. Upload includes device registration
and copies; publication timing covers the owner-thread alias swap. These are
single-workload observations, not universal frame bounds or CPU profiler stacks.

A frame boundary drains at most queue capacity plus worker count completions,
then uploads at most one complete asset / 32 MiB by default. All embedded GLB
images, materials and geometry finish CPU import before any alias changes. Native
device operations and final device drops remain on the owning thread (`Rc`
generations are deliberately not Send). Upload can have driver or PCM copy cost;
shader preparation keeps the existing bounded preparation boundary. No zero-cost
upload or shader compilation claim is made.

First use explicitly waits: no active handle exists until complete publication;
draw admission of a missing model returns `asset pending`. A failed, cancelled
or superseded request cannot alter the prior alias. Latest admitted request wins
per owner/asset ID/binding generation. Rejected queue admissions do not supersede
an admitted request. Poll values preserve the generated uint ABI: 0 loading,
1 ready, 2 failed, 3 cancelled, 4 superseded. Polling does not read files or decode.
A terminal ticket can be explicitly released; thereafter its handle is stale.

The legacy application preloads its declared models before the frame loop and
uses sequential startup workers for textures/audio. It now rejects invalid unused
catalog entries at startup, rather than discovering them on a first draw. Its
catalog remains fixed for the session; live replacement uses the persistent host
pipeline. Procedural geometry generated from checked frame values remains part
of existing frame admission, not external asset import.

## Accounting and lifetime

Default aggregate reservations are 64 MiB source, 512 MiB CPU and 128 MiB device;
per asset maxima are 32/128/32 MiB. Requests reserve all three maxima before queue
admission. Workers shrink to inspected charges before decoded allocation, then
release compressed reservations after decode. Cancelled or superseded running
jobs remain charged until worker acknowledgement; queued completions also retain
charges. Failure/panic unwinding releases the reservation. Queues (8 jobs plus
2 workers), tickets (256), aliases (512), arena slots (1536), and retirement
(64 unpinned generations per boundary) are bounded. Admission returns busy rather
than evicting a live owner. Release terminal tickets to keep a long session live.

Decoded image dimensions are capped at 4096 each and charged for codec scratch,
RGBA conversion and device bytes, independently of compressed size. Geometry
preflight counts every node instance, expanded index batches and animation
accessors before vertex/key allocation. Audio has a ten-second, mono/stereo
profile with bounded samples and normalization to stereo 44100 Hz PCM on workers.
Vorbis setup/comment headers are checked before decoder construction (64 books,
4096 entries per book, 16384 total entries, 262144 value components and 128 KiB
per header; single Ogg stream). Source-rate sample Vec growth and normalized
output/copy scratch are charged separately. Registration on the audio owner copies normalized PCM; compressed decoding and
resampling never run in draw submission. Conservative logical charges cover
codec/output scratch and payloads, not allocator bookkeeping, OS/driver caches,
process RSS or physical VRAM measurement. Backend internals are trusted native
code, not a hostile-code or hard OS-memory sandbox.

`Pin` is the required owner for borrowed CPU/device data, queued rendering and
audio use. Keep the pin for the complete playback interval, including loops;
`Pin::play_audio` returns an `AudioUse` guard that retains the generation until
stop/drop (one tracked playback per generation); cloning a backend handle alone
does not carry the pipeline reservation.
`Pin::bind_model` and `Effects::bind_asset` retain pins in the renderer; replacement
flushes queued backend draws before releasing the old pin. Headless binding uses
the identical CPU geometry/transforms without a device. Native integrations use
one Effects/renderer per world. Unbounded duplication of native renderers is
outside that contract.

`retain_bindings(Checkpoint|PreparedPatch|Fork)` uses quiesce-and-drain and returns
an in-memory owner of immutable complete generations. Pending/cancelled native
jobs must acknowledge before capture. It is not a serialized checkpoint format.
`import_fork` stages reservations into an empty fresh-world pipeline, returns
fresh handles, shares immutable content and keeps aliases independent. Target
quotas conservatively charge the full shared payload. Audio buffers can be shared
headlessly; a device fork containing audio explicitly rejects, because the current
backend stop API is scoped to a Sound rather than an independent playback. Request
an independent device generation for each audio world. Parent reloads cannot
modify child aliases, or vice versa. Dropping the retained bindings releases
ownership. Retirement never removes a pinned old generation. `close` is
idempotent and expires handles, with late jobs drained/released independently.
`for_game` also rejects operations once the real host world stops.

## Fixed ticks and replay

Declare gameplay/collider inputs `semantic: true`. Complete and drain imports,
then call `Game::admit_assets` before `Simulation::new`. It retains semantic
resources in the world, advances state/resource generation and binds the sorted
content/import-options manifest digest to FLX-014's existing asset provenance.
The pipeline freezes semantic aliases: pending or failed newest semantic versions
reject admission, and live semantic reload is rejected until a new coordinated
world/patch is prepared. This is the explicit replay-precondition policy, not an
unrecorded readiness race. Presentation-only aliases remain outside semantic
hashes. Collision service data must consume the retained CPU generation through
FLX-021/018; no new collider format or collision publication protocol is added.

## Replacement fixture

Build once with `cargo build --manifest-path crates/fluxr-game-host/Cargo.toml
--example asset_replacement` (shell command on one line). Then run the resulting
`asset_replacement` executable directly with an absolute external
`FLUXR_GAME_TEST_ROOT`. It loads ordinary checked gameplay into `Host`, imports a
textured GLB, PNG and Ogg, binds imported meshes into real fixed-step Effects,
replaces the mesh six times, retains old draw pins, plays audio, and rejects
corrupt replacements for all three kinds. It emits JSON receipts and checks only
bounded resource/draw/state contracts. It does not capture images or certify a
manual visual review. The triangle and texture are embedded fixture data in
`tests/support`; the audio sample is audrey 0.3.0's sine-wave sample under the
retained MIT license in `examples/asset-fixture`.

FLX-027 consumes `Assets`, `Source`, `Receipt`, `Pin`, `RetainedBindings`,
`Game::admit_assets`, and `Effects::bind_asset`. FLX-018/019/020 own subsequent
atomic live semantic publication, durable checkpoint/restore and world promotion.
These are distinct from supported in-memory pin/fork retention here. This task
changes native capabilities and requires one host rebuild; subsequent asset edits
use that unchanged executable. Windows x64 debug execution is qualified in the
retained FLX-022 evidence. Other platforms and physical-device memory bounds
remain unqualified.
