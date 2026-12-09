# Offline game distribution v1

FLX-026 supplies a separate prebuilt `fluxr-game-pack.exe`. It calls the FluxR
Rust checked frontend in process and the actual frozen game host for capability
and complete game admission. It never invokes a compiler, installer, Python,
network client or package manager. Native engine and capability changes require
a separately built and qualified host. This utility accepts pinned FLX-025
Windows x64 release artifacts. The original host is:
`30382f99689bf633307850878d17e00365268cf6cf23315de4be06e27ce74344`.
Its product source is `b2a931c822e744309d3984a20ccfb415ba247800`; the accepted
integration SHA `57137ff80d12b6382ac0eb589ad9258fae80a355` includes only an
unrelated test change. No native executable is relabelled.

Public Windows product run `48207534825`, attempt 1, artifact `16240585656`
supplies host `2624e5aecafb8bcba73d463b7288427c1ce8d006ed7ac133c67738ce8fe393c0`
with its own 28-outcome headless record at source `57137ff`. The utility pins the
exact host/source/profile/product tuple separately. FLX-025 also executed 33
local rendered outcomes on these same bytes: producer assembly can include that
strictly verified, separately pinned supplementary record using
`--rendered-product`. Headless bundles without that record reject rendered play.
Container acceptance is headless only; local rendered evidence never proves
container graphics/audio availability.

## Install and use

First installation uses a normal Windows ZIP containing the executable, app-local
CRT, licenses and instructions. Windows Extract All or PowerShell `Expand-Archive`
requires no pre-existing FluxR utility. The CI download
`FluxR-windows-x64-headless.zip` is explicitly **headless-only**: it supports offline
development, inspection and sealed simulation, and rejects `play`. The separately
named, locally delivered `FluxR-Relay-Yard-windows-x64-desktop.zip` includes the
exact hosted executable's independently verified rendered record and supports
`play` on the tested Windows x64 native target. Its raw machine-specific evidence
stays local; it is not uploaded to the public CI artifact.

```powershell
Expand-Archive -LiteralPath 'C:/Downloads/FluxR-Relay-Yard-windows-x64-desktop.zip' `
  -DestinationPath 'D:/FluxR Games/Relay Yard'
```

After this first extraction, `.fxpack` is the included native utility's ordinary
game exchange format. Open PowerShell in any working directory. Paths
with spaces and Unicode are supported. Create an external writable cache and
workspace on a different directory tree from the read-only installation:

```powershell
$tool = 'D:/FluxR Games/Relay Yard/fluxr-game-pack.exe'
$bundle = 'D:/FluxR Games/Relay Yard'
$cache = "$env:LOCALAPPDATA/FluxR/session-cache"
New-Item -ItemType Directory -Force $cache | Out-Null
& $tool validate $bundle
& $tool launch $bundle $cache play # desktop ZIP only
& $tool launch $bundle $cache headless win
& $tool workspace $bundle 'D:/My Games/Relay édité'
# Edit game.fluxr and supported assets in that workspace using any text/data editor.
& $tool pack $bundle 'D:/My Games/Relay édité' 'D:/My Games/edited.fxpack'
& $tool unpack 'D:/My Games/edited.fxpack' 'D:/My Games/edited-bundle'
& $tool launch 'D:/My Games/edited-bundle' $cache play
```

New output paths must not exist. `pack` admits the complete candidate with the
authoritative frontend and frozen runtime before publishing an archive. Ordinary
editing preserves the generated API and state schema contracts. Compatible body
and asset edits work without rebuilding Rust. A changed native declaration,
native identity or required capability reports `host_rebuild_required`; build
and qualify a matching host on a development machine, then explicitly upgrade
the utility's supported host contract. Updating a manifest hash alone does not
qualify a new executable. Sealed traces bind exact source/assets and correctly
reject edited games; keep the original three sealed cases with the original game.

For inspection and bounded simulation use `launch BUNDLE CACHE tools`. Its stdin
and stdout are the existing `fluxr-game-agent-tools-v1` JSON-lines protocol.
For live safe-point edits and asset reload use `launch BUNDLE CACHE authoring`
(optional fifth argument `render` requires a device). Set `FLUXR_AUTHOR_KEY_HEX`
to a fresh local secret, at least 32 even-numbered hex digits. Requests use author
`owner` and the existing `fluxr-game-authoring-v1` envelope. Full schemas are in
`contracts/`. For example, a tools request is wrapped as
`action:{kind:"tools",request:{protocol:"fluxr-game-agent-tools-v1",request_id:"r1",operation:{op:"spawn",project:"game",seed:7}}}`.
Connect first using `action:{kind:"connect"}`. Every outer envelope includes
`protocol`, `request_id`, `author` and `credential_hex`. Keep the secret out of
logs. Close stdin for normal owner-EOF shutdown; explicit ticket cancel/poll/
release and world destruction use the unchanged runtime contracts.

The host runs a verified ordinary-file snapshot in the external cache. Live
authoring mutations affect that process's worlds; they do not silently rewrite
the installed game or workspace. Export accepted bodies/assets to the editable
workspace and use `pack` to persist a new bundle. Failed imports retain the last
published resource. The generated private config exists only in the session
cache and is removed after normal EOF. An abruptly killed process can leave its
unique `.fluxr-pack-*` directory: retain it until owned processes are confirmed
gone, then remove that exact known session directory. Do not sweep other caches.

## Data and admission contracts

`distribution.json` is `fluxr-game-distribution-v1`. It records target OS/arch,
source notation 1, semantic version 2, checked-source artifact version, generated
game ABI, state schema, required capabilities, host/native identity, utility
digest, qualification record digest, library/license inventory and entry paths.
Sorted file entries record relative path, byte count and SHA-256. All files,
including tools, libraries, source, assets, license texts and original seals, are
covered. Unexpected/missing files, unknown manifest fields, invalid versions,
digest differences, path traversal/absolute/device/alternate-stream names,
case collisions, symlinks/junctions and regular hard links are rejected. Hashes
bind identity and integrity; they are not signatures or authenticity claims.
Keep the accepted producer record through a trusted delivery channel.

Bounds are 2,048 filesystem entries, depth 16, 128 MiB per file, 512 MiB total,
1 MiB manifest and 240 UTF-8 bytes per relative path. Game/asset manifests and
source retain the host's tighter limits. Validation covers the whole inventory
and frontend before gameplay. The host then validates its complete state/API/
asset initialization in a disposable admission process; no rendered game starts
from a partially accepted package. Admission runs initialization but no game
ticks. Trusted local files and checked source are not a hostile-code OS sandbox.

`.fxpack` is uncompressed and deterministic: ASCII `FLUXR-GAME-PACK-1\n`, a
little-endian u64 header length, the exact manifest JSON bytes, then each sorted
file's raw bytes. There are no independent archive filenames, timestamps, modes,
compression algorithms or expansion ratios. Header shape/count/sizes are checked
before allocation/extraction. Truncation, digest mismatch and trailing bytes
reject into a unique sibling staging directory; successful full validation
precedes atomic publication. Archive determinism says nothing about reproducible
native compilation. `FLUXR_PACK_CANCEL_FILE` names a cooperative cancellation
file, checked at bounded file boundaries; cancellation never publishes partial
output. Normal failures remove only owned staging data after link checks.

## Producer and platform obligations

Build the utility once with its own locked Cargo graph, release profile and
external target. Copy the executable out of Cargo's hard-linked output before
using it. `tools/package_game_host.py` is producer tooling only. It invokes the
original FLX-025 verification command, collects licenses for both complete lock
graphs, inspects actual PE dependencies using `dumpbin /dependents`, retains
exact commands/hashes and invokes the prebuilt tool's `bootstrap`. No Cargo
operation occurs during assembly. Pass existing local Microsoft license texts
and an unmodified x64 `vcruntime140.dll` from the licensed VS redist directory.
The Microsoft redistribution terms and the installed product license govern
distribution; retain those texts with the bundle. Windows OS/api-set/UCRT
libraries remain OS prerequisites and are never copied from System32. See
[Microsoft's redistribution list](https://learn.microsoft.com/en-us/visualstudio/releases/2022/redistribution)
and [runtime redistribution documentation](https://learn.microsoft.com/en-us/cpp/windows/redistributing-visual-cpp-files).

The license inventory retains original registry-package license texts. Eleven
packages publish an MIT declaration but omit a standalone license file; for them
the bundle retains exact upstream Cargo metadata/authors and the standard MIT
terms for that declared option, explicitly labelled as a generated rendering.
It does not pretend an original upstream license file was supplied.
The pinned Rust toolchain's standard-runtime copyright inventory and license
texts are included separately because statically linked Rust runtime components
do not appear in the project's Cargo lockfile.

`native-libraries.json` lists actual host, utility and CRT imports plus runtime
origins and digests. OpenGL and platform audio need a working device. A missing
device or native library fails with the underlying host/loader diagnostic and a
nonzero status. Windows x64 headless, desktop rendering and a particular container
are separate qualification claims. Linux/macOS, other architectures, unavailable
devices and unexecuted clean targets remain unqualified.

Packaging creates manifests, library/license indexes, archive headers and cache
snapshots. The host, pack executable and CRT DLL are built beforehand and copied
unchanged. Checked-source compilation and supported asset decode/preparation
occur through the existing frontend/runtime without creating native code.

`development/test_offline_game.ps1` exercises the shipped tool, three original
sealed cases, editable gameplay/audio data, live patch and asset publication,
inspection, cancellation, corrupt/incompatible/unsafe/native cases and archive
determinism. It retains commands/results, PIDs/digests, sizes and EOF cleanup.
It requires no checkout or Python/Rust. Environment qualification is additional:
execute it in a separately disposable target with offline networking, genuinely
absent development tools/checkout, a read-only installation and external cache.
Run a separate compiler-sentinel audit. PATH filtering on a developer host or a
workflow definition alone cannot establish clean-target acceptance.

CI uploads one shipping archive and a bounded explicit evidence set, excluding
Cargo/deps and redundant working/negative bundles. It retains the exact original
upstream ZIP, API run/artifact identities and digest. If the upstream Actions
artifact expires, restore that retained ZIP and verify its pinned digest before
assembly; never substitute another run or a native rebuild. Ordinary installed
use remains entirely offline and does not consult the upstream service.

PowerShell 5.1 clients must write BOM-free UTF-8 JSON lines. Its .NET Framework
`Process` creates and auto-flushes the stdin writer at process creation, so a
console-dependent encoding can emit a preamble before the first request. The
shipped client selects BOM-free UTF-8 for that process creation, immediately
restores its caller's encoding, and writes exact bytes. The host protocol remains
strict. CI retains a fixed public-message byte probe, never credentials, before
the real authoring workflow; it distinguishes the default writer from the
explicit UTF-8 path on the actual clean target.
