# Current native-runtime CI coverage

This gate qualifies the current runtime only. FLX-025 must qualify the complete
game, persistent tasks, world isolation, reload, migration and packaging path.
No image tests or captures are part of this gate.

## Commands and evidence

Run from a clean trusted checkout with the pinned `rust-toolchain.toml`, Python
3.11 or newer, `CARGO_BUILD_JOBS=2`, and an external `CARGO_TARGET_DIR`. Evidence
directories must be new and outside the checkout. Use the resource coordinator
on Linux for sustained local qualification (`docs/resource-safety-v1.md`). On
other hosts, obtain serialized admission from the integration owner first.

```text
python tools/verify_checkout.py --profile native-runtime --output /external/native-evidence
python tools/verify_checkout.py --profile native-runtime-render --timeout-seconds 180 --output /external/render-evidence
python tools/verify_checkout.py --profile all-features --output /external/compile-evidence
python -B tools/run_python_suite.py tests test_ci_coverage.py
python -B tools/run_python_suite.py tests test_verify_checkout.py
```

| Profile | Selection and evidence | Display |
| --- | --- | --- |
| `debug` | Existing portable tests plus required Python CI coverage regression suite | None |
| `release` | Existing release tests with `typed-jit,host-transport` | None |
| `native-runtime` | `cargo test --locked --features native-runtime --lib --tests`, inventory first; records selected native test names and successful native test names | None |
| `native-runtime-render` | Same display-free checks, then exact ignored `native_runtime::render_smoke::renders_bounded_scene`, inventory first | Required |
| `all-features` | `cargo check --locked --all-targets --all-features`, labeled `compile_check_only` | None |
| `full` | Existing full checks plus display-free native-runtime checks; render profile remains explicit | None |

The render fixture calls the current `canvas::render` three times with a known
camera, box and overlay, asserting bounded window dimensions, camera presence,
mesh count and contact state. It presents each frame and emits
`FLUXR_NATIVE_RENDER_COMPLETE frames=3` after the window callback completes.
The external process timeout bounds setup/window/backend failures. A nonzero
exit, no selected native tests, no completed smoke test, missing marker, timeout,
launch error, output overflow or incomplete output drain fails the gate.
Inventories include ignored tests; these are not counted as executed tests.
`selected_tests` in execution receipts lists successful native tests only;
the complete Cargo logs retain other package/integration results and failures.

CI declares Ubuntu and Windows runners for these profiles. Ubuntu installs
`xvfb`, `xauth`, Mesa GL/GLX, ALSA, Xi and Xcursor development prerequisites;
`xvfb-run -a` supplies a display and `LIBGL_ALWAYS_SOFTWARE=1` requests software
OpenGL. The hosted Windows runner lacks the WGL pixel-format extension used
by miniquad. Its render step uses the x64 MSVC Mesa software libraries next
to the Cargo test executable and selects llvmpipe. CI verifies the SHA-256
of the 26.3.1 archive and records the digest and library names in
`fluxr-native-setup/windows-mesa.json`. This gate covers software rendering
on the hosted runner. [Windows Mesa release](https://github.com/pal1000/mesa-dist-win/releases/tag/26.3.1).
Macroquad's Linux audio initialization uses a retained job-local ALSA null-sink
configuration (`ALSA_CONFIG_PATH`); this silent smoke does not qualify audio output.
Missing graphics support fails required render qualification. macOS, GPU-specific and
other targets remain unexecuted by this gate; portable CI or compilation cannot
establish their native rendering support.

Each verifier directory retains `run.json`, source identities, exact toolchain
probes, commands, results, inventories and bounded logs, including failures.
The render log records actual backend/context and OpenGL vendor/renderer data.
CI uploads `fluxr-native-setup`, `fluxr-native-evidence`, and
`fluxr-render-evidence` even on failure. Setup retains the planned test inventory
(explicitly unexecuted until discovery), prerequisite commands and receipts.
GitHub job logs also retain failure before repository/Python setup is available.

## Application-host input closure

The Windows app-host is a separate Cargo graph with its own lockfile. Its path
dependency closure is `fluxr-app-host -> fluxr -> fluxr-entry`, and on Windows
`fluxr-app-host -> fluxr-win32`. The standalone win32 tests use another lockfile
and a separate Cargo target directory. The PR filter covers both package trees,
root `src/**`, root Cargo manifest/lockfile, the pinned toolchain, `.cargo/**`,
and the complete entry crate tree. Each package tree includes its source,
lockfile and fixtures; app-host embeds `stdlib/app.fluxr` and runs checked
standard-library/filesystem fixtures from that tree. New path dependencies must
update this inventory and its regression test. Unrelated documentation does not
select the Windows app-host path.

Shared README, requirements and current-status reconciliation is handed to
FLX-032. This task adds current-runtime CI checks, not a new product acceptance
claim or a change to released source/artifact readers.
