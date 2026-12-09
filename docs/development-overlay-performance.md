# Development overlay performance method

T24 provides bounded verification workloads, not a universal frame-time budget or
Rust-parity benchmark. Outputs and profiles stay outside the checkout. The runner
never starts Cargo, controls a browser, creates image oracles or changes shipping
runtime behavior.

## Measured host and results

Measurements apply to these fixtures on an AMD Ryzen AI Z2 Extreme (16 logical
CPUs, 16,770,772,992 bytes RAM), Windows 10.0.26300 x64, Node 24.22.3/V8
13.6.233.17-node.63 and Python 3.14.7. The clean benchmark commit is `de6bc376`;
its browser/server implementation base is `9f1aaa92875480effdf32d7eebcc84b35357641f`.
All comparisons use the existing T19 development WASM with SHA-256
`9bfe1f8fdbff437551be34aba8a4dbad3f72a360efb901b916c91a574def63f5`.

The [runner](../tools/bench_development_overlay.py),
[Node workloads](../benchmarks/development-overlay/run.cjs) and
[pinned configuration](../benchmarks/development-overlay/config.json) reproduce
the commands below. External `T24/timing/{node-results,results}.json` retain raw
unprofiled samples; `T24/profile` retains the separate profiler run. Timings are
milliseconds, with independent process startup cases identified separately.

| Fixture/phase | n | p50 ms | p95 ms |
| --- | ---: | ---: | ---: |
| Fresh Node process startup | 5 | 65.839 | 71.282 |
| Synchronous WASM require inside fresh process | 5 | 5.999 | 6.934 |
| 8,192 Scene samples, disabled | 25 | 0.963 | 0.968 |
| Same kernel, closed attachment | 25 | 0.923 | 0.933 |
| Same manual kernel, open attachment | 25 | 0.914 | 0.952 |
| Compile 128 Scene tracks | 25 | 0.648 | 0.969 |
| Normalize 32 components | 25 | 0.234 | 0.556 |
| Normalize 4,096 components | 25 | 28.183 | 30.526 |
| WASM report for 32 components | 25 | 1.297 | 1.475 |
| WASM report for 4,096 components | 25 | 39.444 | 41.398 |
| Preview Scene preparation | 25 | 0.021 | 0.023 |
| Checked benchmark JS activation callback | 26 | 0.016 | 0.026 |
| Node observation callback | 26 | 0.0015 | 0.0026 |
| Successful protocol preview, in-memory transport | 25 | 0.443 | 0.531 |
| Config HTTP request, zero idle clients | 25 | 1.615 | 15.668 |
| Config HTTP request, four idle clients | 25 | 11.002 | 15.893 |
| HTTP admission plus receipt cycles | 63 | 25.783 | 44.230 |
| Explicit session close | 64 | 2.078 | 25.947 |
| Attachment open/close/dispose, platform doubles | 25 | 2.514 | 3.725 |
| Delayed-capture cancellation/disposal | 25 | 2.606 | 3.626 |

The identical kernel result was `-1816546` in all three modes. Their small timing
differences characterize these isolated processes; they do not establish that
opening the overlay speeds application execution. Large component capture/report
work is the prominent measured interactive cost: 4,096 input rows selected 512,
marked omissions, and produced a 92,060-byte report. V8's separate profile contains
2,621 samples with `componentSnapshot`, UTF-8 encoding and WASM serde frames;
startup child waits are visible separately. Its stacks support locating this
cost, while native/system scheduling and complete WASM source attribution remain
outside that sampler's coverage. No runtime optimization was included in T24.

History limits 0/64/512 retained exactly 0/64/512 events (51/3,959/31,287 serialized
bytes). The 2,048-event stress batch's p50 was 1.384/2.714/2.687 ms, respectively.
The two-millisecond preparation positive control measured 2.103 ms; a ten-
millisecond injected HTTP publication delay measured 15.501 ms. Four versus 16
deliberately retained attachment owners increased observed JS heap from 7,523,224
to 10,318,560 bytes; releasing the latter returned it to 6,983,592 bytes. Those
figures include the fixture's DOM/network bookkeeping. Every created WASM owner
was freed and listener/timer counters cleared. WASM linear bytes were unavailable
through the admitted Node glue, rather than reported as zero.

The bridge retained 64 reports and 64 receipts, refused report 65, admitted 64
sessions and refused session 65. Explicit close returned the registry to zero;
closed-session activity returned HTTP 410 while 193 evidence files remained.
Python traced allocations were 639,420 bytes at the full registry and 287,639
after closing it; working set stayed near 37 MB, reflecting allocator retention.
A different session progressed in 2.304 ms while publication was deliberately
blocked. Shutdown with four admitted idle sockets took 4,004.586 ms once:
13.075 ms in shutdown and 3,991.528 ms joining handlers. The separate target thread
dump shows four buffered receives and the owner joining them until the request
deadline. cProfile recorded little active work in that wait; it does not account
for the four seconds of wall time. This is a bounded shutdown-responsiveness
finding, not a retained-handler leak: the final active-handler count was zero.

The integration owner reserved the campaign lane with no Cargo, Node or browser
qualification running. Cached system CPU snapshots were 38% before and 1% after;
available RAM was about 6.4 GB. Background work, clock frequency and thermals were
not controlled. These snapshots describe noise context rather than attributing
the measured tail latency. No accepted latency budget is introduced from this
single-machine run.

### Native owner measurements

Native timing is retained separately with its executable and source identities.
The earlier T15 `headless-live.log` records one structural/runtime preparation at
2.5821 ms and opaque publication at 0.0371 ms for executable SHA-256
`95a5b2a36dca4eb9a9573239d5d09181ecb84054ab513e7df5eb9f53af63da36`.
This is an n=1 source-bound observation, not a current-host distribution. T16/T21
behavioral logs establish cancellation, actual owner presentation and checkpoint
semantics.

The integration owner's `T24/native-measurements.json` contains nine sequential
fresh-process measurements per fixture at separate source head
`7ccdbb7d167c6b0b0bc7f56a1e6c5ce96040d5e5`, Rust/Cargo 1.99.1, Windows x64 test
profile, debug info zero, incremental disabled and two build jobs. Reproduce
through the [native owner runner](../tools/bench_overlay_native.py):

```powershell
# Use the existing admitted external CARGO_TARGET_DIR and native build lane.
py -B tools/bench_overlay_native.py --samples 9 --output C:\absolute\external\T24\native-new.json
```

| Native owner fixture/phase | n | p50 ms | p95 ms |
| --- | ---: | ---: | ---: |
| SQL cancel request to owner unwind | 9 | 0.1220 | 0.2481 |
| Checked game preparation | 9 | 2.7860 | 2.9888 |
| Opaque code publication | 9 | 0.0604 | 0.1205 |
| Renderer submission call | 9 | 0.0376 | 0.0609 |
| Submitted draw to next application frame | 9 | 12.8023 | 15.9801 |
| Entire live-patch process, including executable hashing | 9 | 585.0368 | 1038.3191 |

The exact app/game/live-patch executable hashes are, respectively,
`3e3ebb412f7fa878eb1bacd76601a22f1ed1960fc834ae759467767005cd2d18`,
`55c12596136ae23d61c60fcda07fd912a08936bbd3f9cfad1c9b606e68c7925c`
and `2ea970a6445027b628df9ff00e70d60db25effa130d97cee6a72d033812e4761`.
SQL cancellation is synchronized at the finite aggregate's first row and timed
through its cooperative owner unwind. Its cumulative trial SQL VM-work budget
is a separate resource bound, not a latency guarantee. Renderer submission and
the following application-frame boundary are distinct from display/photon time.
The live-patch fixture preserves the expected state and rejects a stale frame;
its whole-process cost includes startup/hashing rather than just publication.
These native results describe their own source/configuration, separately from
the Node/WASM and Python distributions above.

Use the existing source-bound development Node/WASM bindings from the admitted
build lane. Record their location and provenance; do not compare a debug overlay
to an optimized release executable and attribute that difference to the overlay.

```powershell
py -B tools/bench_development_overlay.py --out C:\absolute\external\T24\smoke --wasm C:\absolute\bindings\fluxr.js --smoke
py -B tools/bench_development_overlay.py --out C:\absolute\external\T24\timing --wasm C:\absolute\bindings\fluxr.js
py -B tools/bench_development_overlay.py --out C:\absolute\external\T24\profile --wasm C:\absolute\bindings\fluxr.js --profile
```

Use a new output directory for each run. Coordinate one quiet CPU lane for final
samples. The final timing run excludes profiler collection. Profiling is a separate
bounded run with the same workloads; it uses Node's built-in V8 CPU sampler and
Python cProfile/faulthandler, requiring no elevation, external process attach or
UI. `--smoke` lowers sample/warmup counts while retaining the actual capacity,
expiry and positive-control checks. `config.json` pins all workload dimensions.
Node subprocesses have a 40-second outer limit, individual startup/kernel children
10 seconds, HTTP requests four seconds, the HTTP campaign 30 seconds, and all
barriers/join readiness waits explicit short limits. A server handler join may
still consume its admitted request deadline; its timing is reported separately.

## Workloads and phase labels

| Workload | Scope and comparison |
| --- | --- |
| Fresh process | Node process startup and synchronous WASM require/compile/instantiate; OS disk caches are warm/unspecified, not artificially flushed |
| Scene execution | Same admitted WASM, source and 8,192-sample kernel in independent disabled/closed/open-attachment processes, each with 64 excluded warmup batches; open is an explicit manual kernel call while the host is paused |
| Small/large Scene | Compile and execute one versus 128 timeline tracks separately; these are logical channel samples, not native draw/device timings |
| History | Same Scene batch plus 2,048 synthetic event calls with history limits 0/64/512; deliberately a high-rate stress case, not typical human input |
| Components/report | Normalize 32/4,096 deterministic components separately from WASM report parse/selection/serialization, checking the actual 512-selected-row cap and omission flag |
| Preview | Real Scene compile/bind preparation, checked benchmark-owner JS publication and Node observation callback separated from protocol/report time; successful, invalid and stale candidates use the actual shared codec/session |
| Lifecycle | Actual attachment handlers with DOM/timer/transport doubles, bounded disposal/cancellation and real WASM free counters; no physical browser lifecycle claim |
| HTTP | Production loopback server admission, report/receipt publication, replay, stale rejection, 64 reports/receipts, 64 sessions, explicit close/410 expiry, four idle clients and an unrelated session during blocked publication |

The Node benchmark-host code pin hashes its actual admitted source, WASM and
benchmark binding source. It is not the shipped browser editor's identity. Python
wire-only cases use structural public protocol fixtures and never claim that a
receipt sent to the server activated an application. Likewise Node's observation
callback is not a GPU/display acknowledgement. Actual native game/SQL phases and
retained checkpoint evidence belong to separately identified native-owner runs.

Twenty-five timed samples and five excluded warmups are the default, with nearest
rank `ceil(p*n)-1` p50/p95. Stateful unique HTTP mutations report their actual
counts (including n=1 where only one admissible first mutation exists), not a
fabricated steady-state distribution. Startup uses five fresh processes. Raw
samples are retained. Interpreting n=1 as a percentile distribution or adding
nested phase times is invalid. No automatic 16-ms or other latency budget is
accepted by this method.

## Retention and controls

Node records RSS, JS heap/external/ArrayBuffer bytes and available WASM linear
memory separately from logical event, report, receipt and live/free ownership
counts. Forced GC occurs only at labelled memory boundaries, not in timed loops.
Linear memory and allocators retain high-water capacity; a nonshrinking RSS is not
proof of a leak. Some bounded JS report history intentionally stays referenced
until the benchmark process exits. Python records traced current/peak allocations
and current Windows working/private bytes separately from registry counts and
preserved evidence files. Tracemalloc is enabled consistently across compared
HTTP cases, so those timings include its overhead.

Positive controls inject a two-millisecond Node preparation delay and a ten-
millisecond publication delay, and deliberately retain 4 then 16 attachment
owners. They assert that the relevant elapsed/count metrics detect the change;
these are instrumentation checks, not accepted latency budgets. History limits
0/64/512, report/receipt/session capacity refusal, disposed handler/free counts,
closed registry zero and explicit 410 verify bounded ownership independently of
process-memory measurements. Native checkpoint/resource-generation bounds remain
covered by the source-bound T21 tests rather than a second synthetic game world.

## Evidence and interpretation

Each bundle includes exact source commit/dirty status, JS/source/WASM hashes,
Node/V8/Python/toolchain versions, hardware/OS, configuration, commands,
instrumentation, raw samples, memory and semantic checks. The matching profile
run retains `overlay.cpuprofile`, a top-sample summary, Python validation stats,
shutdown/join stats and target-process thread stacks. V8's native/system wait and
WASM source attribution are partial; a function number is not a resolved source
line. Profiled samples must not be mixed into baseline latency distributions.

T24 is pinned to browser/server implementation base `9f1aaa9`. Its explicit
session-close/expiry observations do not qualify real page reload/unload. T23's
later terminal-fetch keepalive correction and real-browser session-expiration
checks are separate owner evidence. No physical device/browser, display latency,
IME, assistive-technology, optimized release, broad cross-platform or universal
performance conclusion follows from this Node/loopback campaign.

Measured results and native-owner evidence will be retained in the task's external
T24 result bundle, with any concrete bottleneck reported before considering a
separate scoped runtime change.
