# Development overlay performance method

T24 provides bounded verification workloads, not a universal frame-time budget or
Rust-parity benchmark. Outputs and profiles stay outside the checkout. The runner
never starts Cargo, controls a browser, creates image oracles or changes shipping
runtime behavior.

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
