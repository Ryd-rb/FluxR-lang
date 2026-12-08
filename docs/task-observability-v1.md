# Task observability v1

`fluxr::tasks::telemetry` is an opt-in, owner-local observation API. It does
not change task admission, scheduling, publication authority, VM budgets, or
canonical module bytes. The older `fluxr::telemetry` schema/readers remain intact.

## Producer and retrieval contracts

- `Recorder::new(clock, build_identity, capacity, sample_every)` admits at most
  1024 retained events. Zero capacity aggregates without retaining events;
  zero sampling disables tracing and clock reads. Other sampling intervals keep
  every Nth candidate event (starting at sequence 1).
- `Identity::bounded()` checks a 64 KiB encoded identity limit. Identity reuses
  FLX-015 `ModulePin` and FLX-017 `Context`, including world, task generation,
  step sequence, program snapshot, module/source revision, publication/state/
  asset/resource generations. Task observations include the existing conservative
  interface digest. Runtime-only calls have null context/interface. Before
  admission, a source digest may exist while module revision remains null.
- `PreparedCall::run_with_attribution` returns checked result plus attribution
  without clocks; `run_with_observation` samples native attempt intervals.
  The existing `run_with_route` compatibility adapter retains its signature.
- `Runtime::install_observed` separates checked admission from module publication,
  retaining FLX-009 parse/check diagnostics before legacy error conversion. Module
  phases have an empty export label; execution phases name the actual export.
- `ModuleSnapshot::call_observed` separates preparation from execution on that
  exact retained snapshot. `PreparedExport::call_observed` observes a warm call
  and captures the diagnostic before conversion into the released RuntimeError.
- `Task::begin_observed`, `StepWork::execute_observed`, and
  `Task::publish_observed` observe admission, preparation/execution and logical
  publication. They return the existing work/proposal/receipt, including faults.
  These are explicit opt-in adapters: legacy control workers continue to use
  their released entry points until their owner supplies a recorder.
- `Recorder::stamp` creates an opaque owner-bound stamp; `finish` subtracts only
  stamps belonging to that recorder. A foreign stamp reports `cross_clock`.
  `record` accepts already qualified measurements for downstream lifecycle hooks.
- `recent(after, limit)` returns up to four events, schema/build/clock identity,
  next cursor, cursor-gap flag and lifetime aggregate summary. `inspect_json`
  enforces a 512 KiB response ceiling. Envelope cursors, timestamps and duration
  values are canonical decimal strings. Native attempt nanoseconds and summary
  counts are JSON integers (Rust u64; consumers must preserve integer precision).
  Cursors are owner-local and cannot be used across sessions or clocks.

Events retain at most 64 KiB + 2048 encoded bytes. The bounded serializer stops
before overflow. Events retain no checked result, arguments, state cells, host
payloads, credentials or arbitrary error text. Diagnostic references contain the
FLX-009 code and optional exact source location; full diagnostics remain with the
original error. No source location is guessed for an unmapped native trap.
Runtime configuration/ceiling errors do not invent a structured checked
diagnostic reference. A null reference means unavailable, never success.

Memory ownership is bounded by the configured event count and per-event payload
limit; identities use immutable Arcs backed by compact payload copies. The
recorder also compacts diagnostic source identities, so oversized caller spare
capacity cannot escape the retained payload bound. Eviction releases ownership.
Each retained event may own a different bounded identity. There is no global
hot-path lock and no unbounded history/map. Encoding, identity/context clones and
bounded event allocations are real overhead; this API is not allocation-free.

`dropped` counts evicted, zero-capacity and rejected oversized events; `oversize`
counts the last category. Sequence advances for attempted observations, including
sampled-out/oversized events, so retrieval exposes gaps. `sampled_out` is separate
from loss. Summary counts include retained and evicted sampled observations,
exclude sampled-out/oversized payloads, and saturate rather than wrap. Sequence
exhaustion stops event insertion and increments loss instead of reusing cursors.
Aggregates are observed sample distributions, not estimates of unsampled calls.

## Attribution/reason schema

The schema is `fluxr-task-observability-v1`. Route values are `portable`,
`ahead_of_time`, `native_scalar`, `typed_jit`, `precompiled_scan`. A route records
the final evaluator entered, including traps; a null route is pre-entry rejection.
Only execution events have attribution, so preparation and publication cannot
inflate completed invocation counts. Preparation success alone is never a native
execution witness. Precompiled scan remains distinct from generated JIT code.

Reason values are:

| Reason | Proven observation |
| --- | --- |
| `feature_disabled` | This binary was built without native-jit. |
| `platform_unsupported` | Enabled features have no native tier for this platform. |
| `preparation_unavailable_unclassified` | Eligible build/platform, but no prepared backend; backend Option does not distinguish unsupported feature/shape from compilation failure. |
| `invocation_declined_unclassified` | At least one present native tier did not return a producing value. Could include budget, type, shape, or speculative arithmetic decline; cause is unknown. |
| `host_effects_forced_portable` | Existing host-effect path prevents speculative replay. |
| `invocation_rejected` | Invocation shape or runtime ceilings rejected before evaluation. |

A successful later native tier may retain the prior tier's decline reason.
`native_attempts` counts backend entries, not completed calls. Failed scalar
speculation still replays the checked oracle in the original order; it never
replays host effects. `native_attempt_ns` is aggregate time inside native attempts,
nested within execution duration. Do not add it to total execution duration.
`native_attempt_timing` distinguishes `absent`, `not_sampled`, `unsupported` and
`measured`, including measured zero. AOT's existing route adapter exposes its
attempt count/producing route but not a separable attempt clock, hence
`unsupported`. Timings never determine decline reasons.

## Clock, samples and phase interpretation

Route and fallback counter orders are included in each report.

Page timestamps/durations use nanoseconds relative to one owner-supplied
monotonic origin; they are not wall time. The native attempt clock is Rust
`Instant::elapsed`, independent of an injected event clock. Only durations are
reported for native attempts; they must never be subtracted from event timestamps.
`Measurement` distinguishes measured values (including zero) from `absent`,
`unsupported`, `clock_regression` and `cross_clock`. The default native recorder
uses `Instant`; wasm reports unsupported until a host injects a clock. Clock
resolution, OS scheduling and short-interval observer effects limit precision.
Event durations exclude identity construction before the start stamp and event
encoding/buffer insertion after the end stamp. Worker input hashing also precedes
the preparation stamp. The separate batch overhead measurement includes those
observer costs; a per-event duration is not a measurement of total API overhead.

Phase summary order is included in each report. Histograms use inclusive upper
boundaries `[1000, 5000, 20000, 100000, 500000, 2000000, 10000000, 50000000]` ns
plus an unbounded last bucket. `duration_samples` is the actual sample size;
missing phases have zero events/samples, not a measured zero latency. Per-event
observations remain distinct from batch elapsed/call arithmetic. No percentile
or platform performance guarantee is inferred from these counts.

## FLX-024/028 integration

Give each session/worker its own recorder and explicit binary/build identity.
Keep it outside world-state serialization and deterministic RNG. Use the existing
host/transport authorization before inspection: possession of a cursor or an
identity grants no world access. Serialize `inspect_json` as a bounded operation
payload in the caller's existing authenticated protocol. Drain with `next_cursor`;
retain loss/sample counters and reject cross-session cursor reuse. No new socket,
background worker, scheduler or publication protocol is introduced here.

Use the explicit task/runtime adapters above for real execution. The lifecycle
owners call `stamp`/`finish` with the same bounded identity and phase:

| Phase | Integration boundary |
| --- | --- |
| admission | Existing Task begin adapter; control admission before queueing is a separate owner hook. |
| queue_wait | Enqueue/dequeue in FLX-016's control owner. |
| parse_check | Source/compiler boundary; example CLI below observes Runtime install. |
| preparation | Retained export resolution/native preparation, before execution. |
| step_execution | One bounded checked invocation, success or failure. |
| native_service_wait | Ticket/host-service owner, outside execution if asynchronous. Synchronous host work remains included in execution. |
| publication | Existing task logical-publication adapter; world publisher supplies its own safe-point hook. |
| first_simulation_frame | First committed affected tick, supplied by simulation owner. |
| first_render_frame | First rendered affected revision, supplied by renderer owner after a real render. |

Queue/service/visible-frame observations are absent until those owners attach
hooks. Do not label their absence as zero or claim full edit-to-visible latency.
Do not sum overlapping execution, synchronous host work, attempt, or frame spans.
Separate process startup, cold install/check/preparation, warm invocation, queue,
async service and affected-frame phases in FLX-028 reports. A task telemetry
publication event is logical task publication, not evidence that a render occurred.

## CLI and example report

`fluxr-cli observe-json SOURCE EXPORT JSON_ARGUMENTS [JSON_LIMITS]` prints a
bounded recent-event page and summary on success or checked failure. Failure
retains a nonzero process exit. The CLI hashes the actual executable for build
identity. It runs one context-free call with empty module inputs. Startup/file I/O,
binary hashing and Runtime initialization happen outside recorded phase times.
Observed install retains FLX-009 diagnostics on parse/check failure; no user code
is run. Module publication is a separate phase from parsing/checking.

An injected-clock fixture with one admitted task step yields this illustrative
phase report (durations are deterministic fixture values, not real latency):

| Sequence | Phase | Outcome | Duration ns | Route |
| --- | --- | --- | --- | --- |
| 1 | admission | success | 10 | absent |
| 2 | preparation | success | 10 | absent |
| 3 | step_execution | success | 10 | portable for this record-valued task |
| 4 | publication | success | 10 | absent |

Each row carries the same exact input Context, executed ModulePin and interface
digest. There is one producing-route witness and one duration sample per phase.
Missing queue/service/frame phases have zero samples. See `tests/task_telemetry.rs`
for the independent assertions. The ignored `measured_overhead` release fixture
compares a warm identical scalar workload at prepared-export and snapshot entry
points in direct, disabled and enabled modes,
with 1000 excluded warmup calls, five alternating-order rounds and 20000 calls per
mode per round. It prints raw batch times separately from per-call event samples;
there is no timing pass/fail threshold. Retain actual command/output and profiler
availability with qualification evidence. This document makes no unexecuted
platform or representative-game performance claim.

The snapshot direct compatibility API returns a route String; its observed API
returns an enum. Compare enabled versus disabled observation on the same API for
instrumentation overhead; direct-API numbers are a separately labeled reference.
Each overhead batch also counts actual returned route witnesses in every mode.

Qualification measurements are retained in the FLX-023 evidence with exact
binary identity, sample counts, raw batches and clock/profiler limitations.

Final Windows x64 release qualification (`typed-jit,host-transport`) observed
600000 scalar-native workload calls. Medians of five batch elapsed/call averages
(20000 calls each) were 25.415 ns disabled versus 1762.615 ns enabled at prepared
entry and 47.110 ns disabled versus 2818.180 ns enabled at snapshot entry. The
enabled-minus-disabled differences were 1.737 and 2.771 us per call respectively.
These are batch averages, not individual-call percentiles. Enabled tracing
includes bounded encoding, compact payload copies and clock reads. This tiny
scalar workload does not establish representative game or end-to-visible latency.
The retained final overhead report includes all batches and actual route counts.
