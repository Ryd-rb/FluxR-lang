# Integrated game and agent workflow v1

The December 2026 FLX pack delivers Relay Yard on the issued Windows x64
precompiled host. Four authenticated fixture clients can run isolated worlds,
perform bounded work, prepare checked gameplay edits, resolve stale proposals,
publish at a safe boundary, explicitly migrate state and recover without changing
the executable. FLX-028 separately observed four independently graded real-author
suites completing successfully. Fixture clients are not real author episodes.

This is a scoped product acceptance, separate from the broader 124-task roadmap
and its 12 release scopes. [The integration inventory](game-integration-v1.json)
maps every prerequisite to an accepted commit and retained evidence. Conditional
FLX-011/029/030/031 are deliberately deferred. No silent mandatory gap is treated
as a completed feature.

## Acquire the exact product

Use the trusted FLX-026 delivery, preserving its producer record and licenses.
The public CI headless ZIP and private desktop ZIP contain the same executable
bytes; only the desktop package includes the separately verified rendered gate.
These are retained issued artifacts, not a claim that a public release or a
currently downloadable Actions artifact exists.

| Artifact | SHA-256 |
| --- | --- |
| `FluxR-windows-x64-headless.zip` | `f9d29db8443ed8db30e246eca3d1c4cd7af70ddb12d8f883586011158eb23f0a` |
| `FluxR-Relay-Yard-windows-x64-desktop.zip` | `c00c7ffe09161c90135908c4137ca861e5aa5121e475f395b3d282742cc57b49` |
| `runtime/fluxr-game-host.exe` | `2624e5aecafb8bcba73d463b7288427c1ce8d006ed7ac133c67738ce8fe393c0` |
| `fluxr-game-pack.exe` | `90d2ae23d3f8c6b6e094c06bf44abd9068eef87ea50842b8dcd967ffaf7fdeea` |

The native identity is
`c87591514f7b3aa58711f9f4b63d76f0e468f51c6b87acb766751341c1cdd9ac`.
The issued host's qualification source is `57137ff80d12b6382ac0eb589ad9258fae80a355`.
Later integration documentation and tooling do not relabel this native build.
Hashes bind integrity and identity, not publisher authentication or native-build
reproducibility. See [distribution v1](game-distribution-v1.md) for admission,
native libraries, licensing, standard ZIP extraction and offline operation.

## Installed agent workflow

Extract the ZIP using Windows, then read `OFFLINE-USE.md`. No checkout, Python,
Cargo or rustc is needed for installed play, checking, packaging or the included
PowerShell development client. Keep installation, writable workspace and cache
in separate directories. For example:

```powershell
Expand-Archive -LiteralPath 'C:/Downloads/FluxR-Relay-Yard-windows-x64-desktop.zip' `
  -DestinationPath 'C:/Games/Relay Yard'
$bundle = 'C:/Games/Relay Yard'
$tool = "$bundle/fluxr-game-pack.exe"
$cache = 'C:/Games/Relay-cache'
New-Item -ItemType Directory $cache | Out-Null
& $tool validate $bundle
& $tool launch $bundle $cache headless win
& $tool workspace $bundle 'C:/Games/Relay-work'
# Edit player_speed in Relay-work/game.fluxr, retaining its checked signature.
& $tool pack $bundle 'C:/Games/Relay-work' 'C:/Games/Relay-edit.fxpack'
& $tool unpack 'C:/Games/Relay-edit.fxpack' 'C:/Games/Relay-edited'
& $tool launch 'C:/Games/Relay-edited' $cache play
```

The `play` commands require the desktop package and working graphics/audio.
Original sealed traces bind original source/assets; use them on the original
bundle. Editing their expected outcomes does not qualify a changed game.
The installed `development/test_offline_game.ps1` gives executable examples of
live prepare/publish, asset replacement, diagnostics, cancellation and clean EOF.
It accepts `-Bundle` and a new external `-Evidence` directory.

For live authoring, provision a fresh local secret as described in distribution
v1 and start `launch BUNDLE CACHE authoring`. Discover `capabilities`, the shipped
`contracts/` schemas and [generated API catalog](game-api-v1/generated.md) before
editing. The ABI has 26 generated services, including `game_asset_lookup`.
Retain the complete returned world pin and the exact admitted ticket/artifact.
Never synthesize identities from a name or retry an unacknowledged mutation.

1. Connect an authenticated client, spawn a paused world and inspect its source,
   state, provenance and diagnostics. Fork is owner-only and yields a new
   `(session_id, world_id)` identity; numeric world counters alone are not unique.
2. Queue inputs and bounded 1–128-tick jobs. Poll their exact tickets. Cancellation
   settles a committed prefix; completion may win the race. Release terminal
   tickets before destroying worlds. Control remains available during other
   worlds' bounded jobs.
3. Prepare unchanged-signature bodies off the simulation path. A proposal captures
   code/dependencies and optional state revision. Publish with its original full
   base. One shared CAS winner advances the code generation at a safe boundary.
   Stale proposals return an explicit conflict; observe the current pin, inspect
   the winner, then deliberately prepare a new candidate.
4. On parse/type rejection, preserve the last good world. On checked trap, fuel or
   frame validation failure, inspect the exact fault/ticket/world and committed
   prefix; do not treat fuel exhaustion as a resumable yield. Fix the source or
   restore a retained checkpoint, then verify new ticks under the accepted code.
5. For a state shape change, supply an explicit checked migration with old/new
   schemas and bounded limits. A failed migration preserves code, logical/native
   state and the pin. Successful migration advances the schema; rollback restores
   logical state with fresh handles/generations. Previously emitted effects remain
   emitted. Failed assets retain the last valid resource.
6. Disconnect clients and close owner stdin. Require normal zero exit, release
   tickets/checkpoints and verify no active owned process. Persist accepted edits
   in the workspace and repack; live worlds do not rewrite the installation.

New Rust services, dependencies, native declarations or capability expansion
require a separate host build, qualification and explicit distribution-policy
upgrade. Ordinary body/content edits never call Cargo/rustc. The authoring JSON
surface exposes bounded simulation tickets; general script task submission and
cross-module dependency tests are Rust embedding contracts, verified by their
focused suites. Persistent scripts use explicit FLX-017 state machines; active
VM-stack rewriting and the proposed FLX-031 syntax are unavailable.

## Reproduce the final integration

Development-side verification uses Python 3.11+ and this checkout only as an
external controller; its host and game input come from an extracted issued ZIP:

```powershell
python -B tools/verify_integrated_game.py `
  --bundle 'C:/Games/Relay Yard' --output 'C:/qualification/final-desktop'
```

The 12 scenario groups reuse FLX-025/027's independent Relay Yard assertions and
all three complete sealed replays. They include simultaneous private edits,
shared CAS, unauthorized access, quota rejection, 128-tick work, fork isolation,
state-dependent and stale-code rejection, cancellation, parse/type/fuel/trap/
frame failures, explicit failing/successful migration, rollback and asset failure/
replacement. Four live authenticated socket clients share one host PID. The
Windows Job admits one process before host execution; empty PATH and the Job
prevent successful child/native compiler launches. Executable digests, creation
identity, every scenario, exact faults and EOF retirement are retained.
The new fork check compares the entire identity pair.

Also run the full [FLX-025 product profile](game-qualification-v1.md) on the
integrated revision with the exact issued host and source-bound retained
fixtures. This supplies general script lifecycle, dependency conflicts, strict
trap/resource behavior and actual non-image rendering contracts. The final
acceptance report under `flx-work/evidence/FLX-032` retains every command/result,
failed attempts, compatibility checks, criterion mapping and committed review.
Do not substitute a compile-only check or old product.json for a final run.

## Capability matrix and limits

| Target / execution tier | Evidence and claim | Remaining qualification |
| --- | --- | --- |
| Windows x64, checked simulation and authoring | Final four-client packaged scenario; full headless product profile, persistent tasks, isolated worlds, safe-point patch/migration and failure recovery | Trusted local boundary; native callbacks are not a hostile-code sandbox or hard-preemptible |
| Windows x64, native rendering/audio | Full rendered product profile and packaged eight-frame play with device cue; actual render calls and semantic layout/depth/lifecycle contracts | No fresh human keyboard play, visual comparison, assistive-technology or broad device qualification |
| Server Core LTSC2025 x64, offline checked-only | Reused FLX-026 source-bound clean and compiler-sentinel runs of the identical issued ZIP: no tools/checkout/network, read-only install, 36 commands and 16 live requests per mode | Headless only; final new four-client driver executed locally, not represented as a new clean-guest run |
| Eligible prepared/JIT/AOT paths | Existing source-bound admission and fallback contracts; final scoped compatibility tests | No claim that all game calls use a native tier, no new f32 lowering or measured route attribution |
| Linux, macOS, other architectures/devices | No complete game qualification claimed | Full packaged scenario, native services, distribution and rendering remain unexecuted |

The inherited human visual review is scoped to the original FLX-027 frozen
artifact/game. Semantic render passes do not extend it to another binary or
device. No automated image tests, captures, hashes of raster data or UI automation
are used. Normal owner EOF is accepted; forced cleanup is a failure.

## Measurement and conditional decisions

[FLX-028's report](game-agent-benchmark-v1-results.md) compares matched reference
and candidate gameplay at 445 state/scene checkpoints and 3,030 sampled ticks.
All four suites completed independent grading; 5,700 controller requests and
12 preparation/publication decisions are retained. Author wall seconds for
T1–T4 were 237.239, 176.239, 168.160 and 96.160; submission-to-first-observed-tick
seconds were 472.092, 617.244, 349.748 and 428.637. First-tick observations are
not physical display latency. Reused authors/context, nominal VM matching and
parallel hosted service prevent a causal single/multi-agent speedup claim.
No matched Rust authoring control or universal token-ratio claim is established.

| Conditional task | Accepted disposition | Future trigger |
| --- | --- | --- |
| FLX-011 | [Defer a new preparation cache](preparation-cache-decision-v1.md): 443.4352 ms preparation total over 12 decisions, median 24.6321 ms, p95 178.8861 ms versus 876.8079411 s campaign | Resident preparation consumes ≥10% edit-to-tick delay or repeatedly overruns a declared budget; separate phases and measure ≥30 accepted edits before selecting a cache |
| FLX-029 | [Defer general native f32 extension](native-f32-decision.md): actual producing routes and eligible operation cost are unavailable; zero telemetry is not confirmed zero work | Obtain retained-call route/fallback and profiler attribution, select a bounded pure slice, then require matched end-to-end benefit and exact semantics/resource equivalence |
| FLX-030 | [Defer math/collection helpers](gameplay-authoring-decision.md): accepted edits demonstrate no repeated operation-specific failure; three metadata validation errors and documentation friction are separate | At least two independently accepted episodes demonstrate the same missing operation, then freeze semantics and a matched author/cost comparison |
| FLX-031 | [Defer script syntax](persistent-script-syntax.md): zero new explicit-state authoring episodes in the benchmark | Eight new graded programs across four authors; representation errors in ≥2 episodes or ≥20% representation correction time in ≥2; compare templates first |

These are explicit deferrals, not implemented optional features or release
prerequisites. All detailed design, semantic and future numerical/performance
gates remain in the exact task decision documents.

The accepted public FLX-026 CI is green. Eleven private job logs attribute their
only failures to artifact-storage quota at upload; execution evidence is retained
separately. No quota, billing, permission or machine setting was changed. Paired
public/private publication and shared-file parity are verified by the existing
integration gate and its acceptance/publication receipts, not inferred from a
source snapshot. Raw machine and author evidence remains private and task-local.
