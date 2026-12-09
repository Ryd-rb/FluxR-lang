# FLX-029 native floating-point decision

Decision on 2026-12-09: **defer general native f32 lowering**. Consume accepted
FLX-023 (`a8048599b435d9d46ac64ed1e3365204902bb55b`) and FLX-028
(`2b1a9578ab746c08e32853510e7bb9beed33c202`). This decision adds no runtime,
ABI, artifact, numeric-policy or source-reader changes. The existing specialized
float-list scan remains available; it is not general generated f32 execution.

## Benefit gate and observed evidence

Before any implementation, require at least **5% reduction in complete accepted
iteration time**, plus **10% reduction in matched complete host-call median**
with no p95 regression. Cold checking/preparation/JIT may increase by at most
10% and 1 ms (both limits); retained prepared memory by at most 1 MiB per module.
These are proposed acceptance thresholds, not measured improvements or a
preregistered FLX-028 hypothesis. Freeze the same thresholds and measurement
protocol before a future implementation experiment. Separately report cold,
warm, preparation, marshaling, host services, declines and frame tails.

The [accepted full-workflow results](game-agent-benchmark-v1-results.md) cover
four independently accepted Relay Yard suites, 445 state/scene checkpoints,
3,030 sampled ticks and 5,700 controller request samples. The exact issued host
SHA256 is `2624e5aecafb8bcba73d463b7288427c1ce8d006ed7ac133c67738ce8fe393c0`;
the benchmark controller is `603f7a6c6449aa7a5fb1f4471ba3e5728e25a4bb`.

| Trial | Candidate execution interval, seconds | Sampled ticks | Producing-route observations |
| --- | ---: | ---: | --- |
| T1 | 7.3166963 | 758 | Unavailable |
| T2 | 9.0146914 | 762 | Unavailable |
| T3 | 9.0667079 | 760 | Unavailable |
| T4 | 8.2457617 | 750 | Unavailable |

The candidate intervals sum to **33.6438573 s**, against **876.8079411 s** from
first dispatch to final independent grade. Even eliminating all candidate
execution intervals saves at most their sum, **3.8371%** of that fixed campaign,
less than the 43.8403971 s required by the 5% target. This generous arithmetic
bound includes transport, host physics, inspection, publication and teardown;
it is neither eligible float CPU time nor a measured causal critical-path
speedup. Parallel hosted service and reused author context limit generalization.
It does not rule out a benefit to steady-state play or a different workload.

The twelve candidate preparations total 443.4352 ms (median 24.6321 ms,
p95 178.8861 ms), with body checking/linking unresolved. Controller timing is
coarse enough to report zero for many calls. Device frames and physical display
latency were not measured. No matched Rust authoring control exists.

All five producing-route counters and native-attempt counters are zero despite
real ticks. **Attribution is missing; zero native work is not established.**
There is no measured eligible-operation cost, decline rate, cold f32 JIT time,
warm f32 kernel time, frame-tail distribution or preparation-memory delta.
Do not infer any of those from preparation eligibility or static operator counts.

## Source-derived eligibility review

These observations describe the accepted source, not dynamic route witnesses:

- `crates/fluxr-game-host/src/simulation.rs::tick` calls
  `PreparedGame::evaluate_input`; `lib.rs::evaluate_staged` calls the retained
  frame's `PreparedExport::call_with` and consumes only its value.
  This bypasses the explicit `call_observed` producer. FLX-023 adapters are
  opt-in; absent events cannot supply route/fallback distributions.
- `src/runtime.rs::PreparedExport::call_with` routes host-service invocations
  through `PreparedCall::run_with_host`, with a portable result. The attributed
  adapter names this policy `host_effects_forced_portable`.
- `src/structured/vm.rs::Machine::call` pushes checked VM frames for internal
  calls. Pure helpers inside an effectful game invocation do not automatically
  become separately dispatched JIT exports. A scalar f32 entry extension alone
  therefore provides no demonstrated native route for the actual game update.
- `src/structured/native_ir.rs::Shape::for_type` admits i64/u64/bool and records
  of at most four i64 fields. It excludes general f32, lists, enums and nested
  records. Plans cap expanded operations at 512, depth at 8 and lanes at 32.
- `src/structured/typed_jit.rs::Scan` accepts the specialized list-f32 minidx
  shape with a u64 result. Its route is `precompiled_scan`, distinct from
  `typed_jit`. No measured Relay Yard minidx hot path was demonstrated.
- `examples/games/arena/game.fluxr` uses float-list indexing in `distance`,
  nested float records in `camera`, float output in `aim_x`/`aim_z` and host
  physics/render service boundaries in `game_frame`. Their presence proves
  source use, not execution frequency or expensive float computation. The game
  is not the scalar `position + velocity * dt` workload suggested in the brief.

Do not relabel an unclassified preparation or invocation decline as
`unsupported_f32`: existing attribution intentionally preserves uncertainty.
Host physics/render cost and approximate game-host math have separate service
identities and are not candidates for strict checked f32 lowering here.

## Admission decision before coding

| Shape / operation | Current path / reason | FLX-029 admission |
| --- | --- | --- |
| Existing bool/i64/u64 and small signed records | Existing native eligibility, exact tags and budgets | Unchanged |
| Existing list-f32 minidx to u64 | Qualified specialized precompiled scan when available; otherwise checked replay | Unchanged |
| Scalar f32 constants, add/subtract/multiply/comparisons | No general f32 common plan | Deferred; no measured candidate selected |
| `distance(list float, list float)` | List indexing, locals and float arithmetic outside common plan | Deferred; list validation/cost cannot be omitted |
| `camera(State)` / nested float records / draw enums | Unsupported boundary shapes | Deferred; scalar extension alone insufficient |
| Effectful game init/update and nested pure helpers | Host-service entry forces checked portable execution | Preserve exactly-once effects; no effectful JIT |
| Conversions, sqrt, division, vectors/matrices, mixed tags | No admitted new subset | Deferred; no symmetry-driven expansion |

No new tag is accepted, limit relaxed or decline hidden. Existing pure native
declines replay checked evaluation for first-trap and logical-budget ordering.
Effectful host calls are never speculatively replayed.

## Reopening protocol and numerical obligations

1. Attach the existing FLX-023 producer at the representative retained frame
   boundary, including failed calls and exact module/world/revision identities.
   Preserve logical effects and separately measure observer overhead. Obtain
   actual route witnesses, fallback provenance and complete host-call timing;
   do not rebuild or relabel the already-issued benchmark executable.
2. Replay the frozen FLX-028 workloads from
   [the input manifest](../benchmarks/native-f32-decision-v1.json), retaining
   real plans, source patches, resources, seeds and expected semantic outcomes.
   Measure VM/interpreter, marshaling and host physics/render cost separately.
   Inclusive timings must not be added as independent costs. Use suitable native
   profiler evidence before uncertain runtime edits; no stack attribution exists
   in this deferral. No profiler installation, elevation or machine change is
   authorized by this protocol.
3. If profiles show one pure float slice can meet the gates, declare only that
   slice's input/result/record shapes, exact boundary tags, source evaluation
   order, limits and decline reasons before coding. Measure matched kernels and
   complete host calls under identical target/profile/resource settings. Report
   cold checking/JIT, warm execution, actual native routes, decline rates,
   retained preparation bytes and frame tails. Compile-only targets are not
   executed support. Repeat a matched full iteration experiment before claiming
   campaign benefit; do not make first-product acceptance depend on this work.
4. Require bit-exact portable/native outcomes and identical first traps and
   fuel/cell/frame charges over edge and seeded differential corpora. Include
   positive/negative zero, subnormals, infinities, signaling/quiet NaN inputs,
   NaN comparisons and each portable canonicalization point. If admitted,
   include zero division, saturating f32-to-i64 and high-u64 conversion cases.
   Test malformed/mixed tags, budget-minus-one/exact/plus-one and concurrent
   retained revisions after replacement. Preserve released integer/AOT artifact
   identities. No fast-math, FMA contraction, reassociation or approximate
   comparisons in the strict profile.
5. Pin supported rounding mode and FTZ/DAZ assumptions or safely establish and
   restore them. Portable execution itself is not universally qualified under
   arbitrary floating-point environments. This decision adds no environment or
   non-Windows platform qualification. Approximate host services retain separate
   identities and claims. Revert to the portable path if any benefit, semantic,
   admission, memory or preparation gate fails.

## Handoff and acceptance interpretation

The required outcome is the measured deferral and its future trigger. No new
implemented shape exists, so new f32 differential/platform/performance claims
are explicitly deferred. Existing integer/native/AOT, released-reader,
malformed-tag/resource, effect-count and retained-revision behavior is checked
with the existing focused regression suites. Exact commands/results, accepted
dependency receipts, reproduced analysis, source review, every numbered
criterion and the committed diff are retained under
`flx-work/evidence/FLX-029` in the owner project.

FLX-032 should consume this decision and the input manifest when reconciling
shared README/requirements/status: **native f32 extension deferred**, not
implemented or required for the first usable product. The telemetry and game
contracts remain `fluxr-task-observability-v1` and the existing game API/runtime
versions; there is no new runtime API or artifact identity to adopt.
