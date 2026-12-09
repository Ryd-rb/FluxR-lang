# Browser verification harness

`node web/verify.cjs NATIVE_PROGRAM BROWSER_EXE` checks native program byte
identity, nine replay assertions, both live editing routes, telemetry and
retention of the accepted scene after rejection. It reports page exceptions,
failed requests and HTTP errors immediately, including missing JavaScript modules.
This is a browser integration check; HTTP transport tests alone do not verify WASM.

Prerequisites are Node.js, a compatible `playwright-core` module, an existing
Chromium executable supported by that Playwright version, the pinned Rust
toolchain in `rust-toolchain.toml`, its `wasm32-unknown-unknown` target and
`wasm-bindgen-cli` 0.2.130 matching Cargo.lock. Use already provisioned pinned
tools; this harness does not install browsers or dependencies. Set
`PLAYWRIGHT_MODULE` to an absolute installed module path when it cannot be
resolved as `playwright-core`.

Produce the native program from this checkout's `web/well.fluxr` with
`cargo run --locked -- encode web/well.fluxr <external-native-program-path>`.
Build the same checkout with
`cargo build --locked --release --lib --target wasm32-unknown-unknown`, using an
external `CARGO_TARGET_DIR` and the repository resource coordinator for builds.
Run `wasm-bindgen --target web --out-dir <external-public-root>/pkg
<external-target>/wasm32-unknown-unknown/release/fluxr.wasm`. The public root must
contain matching copies of `index.html`, `editor.js`, `playback.js`, `well.fluxr`,
`well.replay.json` and `verify.cjs` from `web/`; invoke its `verify.cjs` with the
real native program and browser executable paths. This keeps generated WASM
outside the source checkout. Native bytes and WASM must come from the same
source revision. Do not mix release artifacts from another checkout.

For lightweight checks without a browser or generated WASM, run from the root:

```text
node --test web/verify.test.cjs
python -B -m tools.run_python_suite tools/tests test_overlay_web.py
python -B -m tools.run_python_suite tests test_verify_checkout.py
python -B -m tools.run_python_suite tests test_ci_coverage.py
```

The Node checks run the exact HTTP handler with transport fixtures and exercise
error events using a page event double. They do not execute a browser. The named
debug, python and full plans require the overlay HTTP suite through the existing
Python suite runner; missing or empty suites cannot pass.
