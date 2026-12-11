# FluxR UI release measurements

Windows x64, Rust 1.99.1, optimized build, December 2026. These workloads
measure separate stages. Browser painting, GPU work, network transit beyond
loopback and production trading workloads are outside the measurements.

## Visible data at the HTTP boundary

See also the [native scroll measurements](#northstar-native-scroll) below for the trading sample.

The synthetic depth example publishes feed revisions at 5 Hz. A Python client
reuses a loopback connection, seeks near the end of each data source and reads
the same 1280 × 720 view. Timing includes layout or layout reuse, fetching
visible rows, JSON serialization, HTTP transport and client-side JSON decoding.
Each case discards 10 warmups and measures 200 requests.

| Logical rows | Rows returned | Rows cached in model | Largest response | Median | p95 |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 1,000 | 21 | 0 | 3,985 B | 0.41 ms | 0.93 ms |
| 50,000,000 | 21 | 0 | 4,254 B | 0.33 ms | 0.65 ms |

Both cases return the viewport and overscan. Variation between these short
runs is larger than the difference attributable to the extra index digits.
The [workload](../benchmarks/ui/live_feed.py) checks returned indices and
values on every request. It can be run with a different sample count.

A separate native debugger probe added 2,500 ordinary controls in 25 groups
and requested the same 30-visible-node viewport across six feed-only
revisions. CDB observed six layout entries before geometry reuse and one
afterward. The view still read the current revision and visible row values on
each request. Changes to geometry or viewport dimensions require fresh layout.

## Checked FluxR and Rust

[The checked event benchmark](../benchmarks/ui/checked_event.rs) compares
complete JSON results for the same reusable counter. The steady measurement
excludes compilation, initial rendering, layout and transport. Both handlers
build the event context and allocate the result. It discards 1,000 warmups and
measures 20,000 events.

| Operation | Checked FluxR | Matched Rust |
| --- | ---: | ---: |
| Compile, check and admit pure imports | 0.73 ms/module | — |
| Construct the initial tree | 34.32 µs | 3.19 µs |
| Handle a steady counter event | 8.04 µs | 1.89 µs |

For this fixture the authored FluxR source is 340 tokens and the marked Rust
functions are 330 tokens with tiktoken `o200k_base`. The shared FluxR UI helpers
add 1,187 tokens, counted separately. The comparison excludes the benchmark
harness, task context, retries and diagnostics. This example does not achieve
the project's 10% source-token target.

[The retained-model benchmark](../benchmarks/ui/retained.rs) measures 100,000
iterations per operation. A single virtual list with one million logical rows
produced one layout item and a 32-row range in 0.43 µs per layout. A sparse
transaction against a 1,024-row cache took 0.45 µs per row update. Bare range
arithmetic and a direct Rust map update took 0.0023 µs and 0.019 µs respectively.
These last two baselines measure primitives and omit the API's validation,
allocation, revision and change-report work.

To reproduce the release measurements, run the benchmark commands in the
[live UI guide](live-ui.md). Timing depends on compiler configuration, machine
load, payload sizes and component topology.

## Northstar native scroll

On Windows x64, two release builds ran the same Northstar source and the same sequence of 32-pixel scroll events on loopback. The clock starts when the client sends the event and stops when the native host acknowledges layout for that revision. Each run discards 16 warmups and measures 128 events. These timings exclude display scanout and do not measure physical input latency.

| Native host and sample | Median | p95 |
| --- | ---: | ---: |
| Previous host, original Northstar | 8.35 ms | 9.18 ms |
| Updated host, original Northstar | 0.52 ms | 0.86 ms |
| Updated host, nine-chart Northstar | 0.62 ms | 1.01 ms |

The host retains sibling measurements across scrolls, skips offscreen siblings and wakes the renderer when a view changes. In a separate in-process run with the original fixture, a scroll event plus layout took 2.2 µs median with measurements retained and 9.3 µs when remeasured, across 1,920 samples.

Run `python benchmarks/ui/native_scroll.py PATH_TO_RELEASE_CLI examples/ui/trading.fluxr` with a desktop available. To measure layout without the window or transport, run `cargo bench --locked --bench ui_scroll`. The latter accepts an alternate fixture through `FLUXR_SCROLL_SAMPLE`.
