# Development overlay benchmark inputs

`config.json` pins bounded sample counts, deterministic Scene/component sizes,
history and retention limits, and positive-control delays. `run.cjs` uses the real
admitted Node/WASM module and production JavaScript functions with explicit
platform doubles. Run through `py -B tools/bench_development_overlay.py` as described
in `docs/development-overlay-performance.md`; outputs must remain external.
