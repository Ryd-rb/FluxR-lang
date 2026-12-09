# FLX-011 — Cache unchanged checked bodies and prepared exports

Decision on 2026-12-09: **defer cross-candidate caching** for the measured Relay
Yard workflow. This is the evidence-based deferral allowed by FLX-011, rather
than an implemented cache or a cache qualification claim. No compiler, runtime,
host callback, source-map, canonical encoding or publication behavior changes.

## Accepted baseline and dependency contracts

The inspected source is `2b1a9578ab746c08e32853510e7bb9beed33c202`. All four
required dependency commits are ancestors of that checkout:

| Dependency | Accepted commit | Contract consumed |
| --- | --- | --- |
| FLX-010 | `ed94e20fb6ba01381958dd41248b9437d8da23c4` | [Current-source edits](current-source-edits-v1.md), `PreparedEdit::into_parts()`, complete candidate checking and source/dependency conflict reports. |
| FLX-018 | `1b85069327b4c26a006ee7ae95b11b73d2393e9e` | [Safe-point publication](../crates/fluxr-game-host/PUBLICATION.md), immutable generations, exact snapshots, preparation reservations and final authority/state CAS. |
| FLX-023 | `a8048599b435d9d46ac64ed1e3365204902bb55b` | [Task observations](task-observability-v1.md), explicit scope/clock/sample provenance and actual producing routes rather than eligibility. |
| FLX-028 | `2b1a9578ab746c08e32853510e7bb9beed33c202` | [Accepted representative results](game-agent-benchmark-v1-results.md) and [machine-readable results](../benchmarks/game-agent-v1/results.json). |

The retained FLX-028 analyzer was rerun on the original authenticated aggregate,
episode ledger, native accounting supplement and four execution records. Output
was byte-identical to accepted `analysis-final.json`, SHA256
`c44a2c6cb76c78f7e39ddd5480db044f2c9c9671784ad1469d96c9df64ae9c49`.
Exact prepare/publish request rows were checked against that analysis and the
committed public results. All four independently graded suites passed; no new
author episodes or candidate execution were needed for this decision.

## Measured preparation and publication

The twelve author candidate decisions include eight accepted publications and
four explicit conflicts. Four trusted setup bug-injection decisions are retained
separately and excluded from this author denominator. The edited bodies include
the camera, enemy interval, heal and cooldown changes, plus stale conflict/rebase
work. The exact declaration sets and individual timings remain in task evidence.

| Observation | Samples | Median | Nearest-rank p95 | Sum |
| --- | ---: | ---: | ---: | ---: |
| `Decision.preparation_ns` | 12 | 24.6321 ms | 178.8861 ms | 443.4352 ms |
| `Decision.publication_ns` | 12 | 0.22125 ms | 0.3276 ms | 2.8747 ms |

Every preparation sample has
`preparation_scope="structural_and_runtime_candidate"`. In
`Capture::prepare_request`, the monotonic `Instant` interval starts before
opening source, building/checking proposals, composing the checked candidate,
staging its runtime generation and warming its entries. `prepare_reserved` alone
uses the narrower `runtime_candidate` scope, which these samples do not expose.
Publication uses a separate interval in the activation decision; it must not be
added to or relabeled as body checking. These are elapsed nanoseconds, not CPU
samples. With twelve samples, nearest-rank p95 is the maximum; retain the
178.8861 ms outlier without attributing its cause.
The host's later preview evaluation and controller/transport latency are outside
this recorded preparation interval; `prepare_patch` request latency is a distinct
observation and cannot substitute for `Decision.preparation_ns`.

| Suite | Aggregate preparation | Publication decisions | Accepted / conflict |
| --- | ---: | ---: | ---: |
| T1 | 59.7225 ms | 0.5459 ms | 2 / 1 |
| T2 | 222.5035 ms | 0.7328 ms | 2 / 1 |
| T3 | 90.3614 ms | 0.8645 ms | 2 / 1 |
| T4 | 70.8478 ms | 0.7315 ms | 2 / 1 |

Campaign elapsed time was 876.8079411 s. The sum of candidate preparation divided
by campaign wall time is 0.0505738%. The suites ran on parallel nominally matched
CI VMs: this ratio supports priority selection, but is neither a measured
critical-path fraction nor a causal speedup estimate. Each suite's entire
preparation sum is only 0.0597–0.2225 s, compared with hundreds of seconds for
authoring, coordination, submission holding and provisioning. These observations
do not establish what dominates a resident rapid-edit loop.

The exact issued host SHA256 is
`2624e5aecafb8bcba73d463b7288427c1ce8d006ed7ac133c67738ce8fe393c0`.
The workload used Windows Server Core, headless checked gameplay, fixed 60 Hz,
the shipped deterministic physics profile and no candidate Cargo/rustc route.
Cold/warm labels describe benchmark host conditions, not FLX-011 cache hits.
Physical edit-to-display timing and frame disruption remain unmeasured.

## Attribution limits and source findings

Separate body-check, closure-link and JIT-generation durations are unavailable.
So are unchanged-work counters, cache retained bytes and allocation peaks.
FLX-028 sampled private working sets of 77.26–81.11 MiB, which are neither cache
accounting nor true memory peaks. Producing-route counters are zero despite real
steps; actual execution routes are unavailable. No native/JIT bottleneck is
inferred from those zeros. FLX-023's accepted profiling environment records
unavailable non-elevated kernel capture; no new stack attribution is claimed.
Existing structured timings support this narrower priority decision without
uncertain runtime edits, machine configuration changes or a new profiler run.

Source inspection identifies possible duplicate work, not a measured hot path:

* `Module::replace_bodies` already shares unchanged `Arc<Code>` under a fixed
  declaration environment and clears all typed-JIT cells when any body changes.
  This conservatively protects callers that embed changed callees.
* `BodyChecker` retains at most one checked body per declaration within one
  preparation, bounded by `MAX_CODE`; this is not cross-candidate reuse.
* Entry-module compilation collects each root's closure and independently
  compiles it with nominal declarations and exact source provenance.
* `PreparedExport` borrows the exact revision and configuration. Its host tier
  retains resolved services. Relabeling it across revisions or worlds would
  violate the existing ownership/capability contract.

The accepted evidence cannot select between body checking, linking, source
processing, native preparation and scheduling as causes of the aggregate cost.
A new cache is therefore unjustified for these iterations. Existing per-body
reuse remains in place; no additional retained entries or bytes are introduced.

## Concrete re-evaluation trigger and future experiment

Reopen FLX-011 when a representative resident game workload demonstrates either
preparation delaying at least 10% of edit-to-first-affected-tick latency or repeated
preparation overruns of a declared iteration budget. Preserve the current outlier
as a reason to measure tails, not proof that a cache fixes them. Before selecting
an implementation, collect at least 30 accepted edits plus failed/stale candidates
on the same source-bound host/profile, excluding an explicitly labeled warmup.
Separate parse/source-map work, body checking, per-root closure/linking, native
generation, waiting and publication. Record dependency fan-out, unchanged work,
retained snapshots and cache-relevant allocation/retention with suitable profiler
or debugger evidence for any uncertain runtime attribution.

Before writing cache code, preregister the measured workload and these proposed
experiment gates, revising them explicitly if its measured budget requires it:

* Reduce median aggregate preparation by at least 20% and median accepted
  edit-to-first-affected-tick latency by at least 10 ms in matched cold/cache
  comparisons. Do not worsen p95 iteration latency. A synthetic hit rate cannot
  satisfy either requirement.
* Cap evictable retained cache payload at 8 MiB and 64 entries, with at most one
  compiler preparation and two retired cache generations. Account for pinned
  old snapshots separately; propose a further 16 MiB pinned-retention admission
  budget. Never evict active code or bypass a stricter existing host bound;
  decline new admission or prepare cold when ownership/budget cannot be proved.
  Measure opaque executable/allocator overhead separately before accepting this
  budget. These are future targets, not implemented limits or passed results.

Any future key must bind compiler/semantic version, target/ABI/execution profile,
checked body, resolved environment, signature/slot order, nominal schemas, host
requirements and complete inlined dependency closure. Handle recursive SCCs
conservatively; unstable index/order provenance requires cold preparation.
Whitespace/source-location edits require fresh correct source maps even if
semantic code is shareable. Failure/unsupported entries must be profile-specific.
Construct fresh revision wrappers and resolve services in the destination world;
never cache callback closures as transferable authority. Expensive preparation
must remain outside FLX-018's publication CAS.

Future qualification must compare cold and cached canonical bytes, values, first
traps, resource charges, diagnostics and actual routes after unrelated-body,
transitive-helper, signature/schema, symbol-order, source-location, profile and
service-contract edits. Include SCC changes, misses/declines, eviction with old
active calls, repeated failed candidates, concurrent replacement/removal, stale
publication, and cross-world callbacks/permissions. No cache tests or success
claims are manufactured for this deferral.

## Acceptance and integration handoff

| FLX-011 criterion | Outcome for this decision |
| --- | --- |
| 1: bounded improvement or evidence-based deferral | Met by the reproduced representative traces, aggregate attribution limits and concrete re-evaluation trigger above. |
| 2: cold/cached semantic and route equivalence | Deferred with implementation. Existing semantics unchanged; no new equivalence result claimed. |
| 3: dependency invalidation and independent reuse | Deferred with implementation. Existing conservative native invalidation preserved. |
| 4: retained old calls and correct new revision/maps | Deferred with implementation. Exact snapshot and wrapper contracts preserved. |
| 5: cross-world callbacks/permissions | Deferred with implementation. No cross-world preparation sharing introduced. |
| 6: bounded memory/overhead and observable misses | Deferred with implementation. Zero new cache storage; future budgets and measurement obligations specified above. |

Validation for this documentation-only decision reran the 17 existing benchmark
integrity/analysis tests, requirements completion hook and shared contract
fixtures. They validate the evidence/tooling and existing contracts; they are
not new cache, runtime or full-game qualification. Rust builds and cache-specific
acceptance scenarios are unexecuted because no cache path was introduced.

Detailed evidence is retained under `flx-work/evidence/FLX-011`: dependency
receipts/handoffs and ancestry, copied source/brief, `commands.json`, reproduced
analysis, exact prepare/publish rows, `decision-samples.json`,
`measurement-summary.json`, test logs, final committed-diff review, cleanup
inventory and criterion-complete `handoff.json`. FLX-032 consumes this decision
for shared README/requirements/current-status reconciliation. There are no new
APIs, schemas, cache identities or permission contracts for downstream consumers.
