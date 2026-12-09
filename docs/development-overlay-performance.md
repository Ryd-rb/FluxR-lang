# Measure the development overlay

The [Node workloads](../benchmarks/development-overlay/run.cjs) use a development WASM build and the overlay’s JavaScript functions. The Python runner also exercises the loopback server. A separate native runner measures the instrumented Rust test profile. Keep the build, measurements and profiler output outside the checkout.

## Run the workloads

Build the development bindings as described in [web verification](../web/verify.md). Point `--wasm` at the resulting Node binding. Use a fresh output directory for each command.

```sh
python -B tools/bench_development_overlay.py --wasm ../bindings/fluxr.js --out ../overlay-smoke --smoke
python -B tools/bench_development_overlay.py --wasm ../bindings/fluxr.js --out ../overlay-timing
python -B tools/bench_development_overlay.py --wasm ../bindings/fluxr.js --out ../overlay-profile --profile
```

For native owner timing, set an external `CARGO_TARGET_DIR` as described in the [build guide](integration.md) and run the [native runner](../tools/bench_overlay_native.py).

```sh
python -B tools/bench_overlay_native.py --samples 9 --output ../overlay-native.json
```

## Read the results

The [configuration](../benchmarks/development-overlay/config.json) fixes workload sizes, sample counts, history limits and positive-control delays. Smoke mode reduces warmup and timing samples while still checking capacity and disposal. Keep timed runs separate from profiled runs.

| Workload | What the measurement covers |
| --- | --- |
| Startup and execution | Fresh Node process startup, WASM loading and a repeated Scene kernel with the overlay disabled, closed or open. |
| Inspection and preview | Component capture, report encoding, candidate preparation and host acknowledgement. Large inputs exercise the selection cap and omitted-row flag. |
| Loopback server | Session admission, report and receipt publication, replay, capacity refusal and expiry after close. |
| Lifetime and memory | Retained event counts, disposal, handler/timer accounting and allocation samples alongside process memory. |

Report the source revision, binding hashes, hardware, software versions and actual sample counts with results. Node callbacks measure host acknowledgement. Physical display latency, keyboard interaction and graphics/audio device behavior require separate observations.
