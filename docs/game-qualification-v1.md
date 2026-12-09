# Complete game qualification v1

`tools/qualify_game_product.py` qualifies the actual Relay Yard game, its three
sealed input streams and the accepted authoring endpoint. It consumes the
FLX-007 distinction between compilation, display-free tests and actual device
execution. Existing CI profiles and compatibility gates remain independent.

The frozen inventory is `tests/game_product/scenarios.json`. Its endpoint,
provider/task and rendered arrays are required sets, not optional suggestions.
The coverage map names the owning contracts. Gameplay rules and the original
independent scenario assertions are imported unchanged. Four authenticated socket
clients are deterministic fixtures; this profile does not invent real agent work.
The four real author episodes remain FLX-027 evidence.

## Execute a prebuilt artifact

On Windows x64, with external release host and test executable directories:

```powershell
python -B tools/qualify_game_product.py run `
  --host C:/qualification/fluxr-game-host.exe `
  --host-sha256 EXACT_EXECUTABLE_SHA256 `
  --native-source-commit EXACT_NATIVE_BUILD_COMMIT `
  --fixtures C:/qualification/host/release/deps `
  --task-fixtures C:/qualification/root/release/deps `
  --profile rendered `
  --target-contract C:/qualification/host/release/examples/target_render_contract.exe `
  --output C:/qualification/evidence/NEW_ATTEMPT
python -B tools/qualify_game_product.py verify C:/qualification/evidence/NEW_ATTEMPT/product.json `
  --host C:/qualification/fluxr-game-host.exe `
  --expected-source-commit EXACT_QUALIFICATION_COMMIT `
  --expected-target x86_64-pc-windows-msvc --expected-profile rendered `
  --expected-manifest-sha256 EXACT_SCENARIO_MANIFEST_SHA256 `
  --scenario-manifest C:/qualification/evidence/NEW_ATTEMPT/scenario-manifest.json
```

Output must be new and outside the checkout. The driver never invokes Cargo or
rustc. It checks the declared native source/lock graph against the checkout and
retains an inventory of actual bytes, source commit, invocation and executable
identity. A different executable receives its own record. The original sealed
provenance is compared in full; a changed runtime/platform/configuration needs
explicitly reviewed new seals, never silently rewritten expectations.

The endpoint runs all live edits, game scenarios and sealed replays in one host.
It uses the accepted broker/client directly. On Windows the host starts suspended,
joins an owned one-process Job, then resumes with empty PATH. Child launches,
including absolute compiler paths and hidden restarts, are denied. Exact process
handle creation time, before/after executable digests, Job accounting and terminal
exit are retained. The successful path disconnects clients and closes stdin;
normal owner EOF must terminate with code zero within the existing ten-second
cleanup bound. Forced cleanup is never acceptance. FLX-027's interrupted broker
does not supply this gate; this profile supplies its own trace.

Evidence components are checked with `lstat` for links and Windows reparse
attributes before resolution or opening. The verification command requires the
consumer's actual executable and expected source, target, profile and sealed
scenario manifest identity. A copied record cannot qualify a different binary
or silently substitute a headless result for a rendered package. Separately
built root test fixtures may name `--task-source-commit`; old test executables
must not be relabelled after their test source changes.
Each run retains the exact sealed manifest bytes. Consumers can verify an older
record with its retained seal independently of a later checkout's inventory.
The reference host digest in the inventory identifies the accepted FLX-027
artifact; a newly built executable binds its own digest and requires its own run.

Display-free provider tests reuse the production physics/asset composition and
rollback fixtures. Root `task_control` and `task_steps` exercise actual bounded
task scheduling, barrier-blocked workers, fair dispatch, native ticket quotas,
unknown completion, cancellation and late generation rejection. These conformance
ticket adapters are distinguished from real production asset workers. No claim
of arbitrary native callback preemption or hostile native isolation is made.
The exclusion map names native-device and optional benchmark tests omitted from
display-free inventory. An unexpected ignored or missing test fails the profile.
The rendered regular entry and explicit target contract supply the required
device gates; excluded legacy device tests remain visibly unexecuted by name.

The rendered profile executes the regular interactive GAME.json entry, real
input polling, mesh rendering and device audio. Its checked fixture changes only
`should_close` to close after eight ticks. Checked trap and fuel failures after
window startup must yield process code 1. The existing target contract actually
renders and checks camera/pass/depth/layout restoration, state/RNG preservation
and cancellation/retirement before readback. It creates no captures. No automated
image, pixel, screenshot, encoding, metadata or visual fixture tests are used.
Normal-transform/transparency geometry contracts and the exact FLX-027 human
visual review remain supporting renderer evidence. Physical keyboard play by a
human and a selected hardware adapter name are unavailable from the frozen CLI;
they must not be inferred from a semantic render pass.

The profile also selects the existing root normal-transform and scene-queue
geometry tests. Rendered execution runs the FLX-005 finite-transform/mixed-draw
scene (three frames, sixty draws), FLX-006 global opaque/transparent ordering
(six permutations, eight frames) and FLX-007 renderer smoke (three frames).
The last fixture reports the actual diagnostic context's OpenGL vendor/renderer.
It does not infer a shipping CLI adapter from system device enumeration. The
normal reference's visual match remains explicitly unrecorded; retained FLX-027
human review applies to the exact original shipping artifact/game.

## Evidence and failure contract

`product.json` uses `fluxr-game-product-v1`. Identity binds a random attempt ID,
source inventory digest, Git commit, executable digest and target. Every required
scenario appears exactly once, with a unique retained evidence filename and
content digest. Each scenario repeats its attempt identity. The endpoint result
requires one process start, exact creation identity, unchanged executable, zero
children, zero active processes and exit zero. `completion` is written only after
all required results. Missing identities, results or completion; stale/duplicate
results; tampered evidence/logs; nonzero exits; crashes; timeouts; output overflow;
and missing device execution in the rendered profile all make the CLI exit 1.

The normal command bound is 600 seconds and retained stdout cap 32 MiB, from
the existing resource contract. Native fixture processes use 60 seconds; these
are lifecycle guards, not latency/performance acceptance thresholds. No measured
performance claim or new performance threshold is registered. Failed directories
remain retained. Source/executable mutation during a run invalidates its record.
Harness tests use real false-success, nonzero, timeout and output-overflow children
and test the downstream CLI exit. They test missing/duplicate outcomes and
corruption independently of the product's own assertions.

For a real integration negative, use the same `run` command and add
`--inject-failure checkpoint-assertion`. It reaches the actual combat checkpoint,
submits an intentionally false state assertion to the product endpoint, and
must exit 1 with `status=failed` and no passing completion. Successful owner EOF
cleanup does not erase the primary scenario failure. This diagnostic is never
enabled in normal push checks and does not manufacture a failing main commit.

## CI and downstream packaging

`.github/workflows/game-product.yml` runs on scoped source, dependency, lock,
schema, game, test and harness changes, including root/shared edits. The normal
Windows hosted job builds once with Rust 1.99.1, lockfiles, two jobs and separate
host/root manifest targets (root tests use `native-runtime`), then runs the complete headless profile. No build
occurs between source edits. An explicit workflow dispatch with `render=true`
requires actual device execution; missing graphics/audio fails and retains the
attempt. It is not converted into a passing skip. Every workflow command
preserves the process status across PowerShell log pipes. Artifact upload runs
even after failure. Hosted execution is not established by this workflow's text;
retain its exact run/job outcome separately.

FLX-026 consumes the exact qualified executable and full game tree, source/build
identities and `product.json`, plus explicit unresolved target/device gates.
A headless passed record is only headless qualification; it explicitly marks the
render gate unexecuted. Windows x64 is the declared target. Linux, macOS, remote
devices, human keyboard play and clean offline deployment are unexecuted here.

A fresh CI job provides an isolated workspace for qualification and can download
the exact retained artifact for a downstream clean-target probe. A hosted Windows
runner is not proof of a clean machine without Rust/Python: those tools may be
preinstalled. No local Sandbox, container engine, WSL or VM runner is assumed.
FLX-026 must obtain an available isolated guest/container with its own supported
device execution, or explicitly leave that gate blocked. This task changes no
runner configuration, permissions, quotas, billing or global settings.
