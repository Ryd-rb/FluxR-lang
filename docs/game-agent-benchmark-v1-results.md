# FLX-028 measured results

All four preregistered real-author suites passed independent grading on
2026-12-09. Six new author turns from four existing Relay Yard authors produced
eight immutable first-attempt role files. None of the four scheduled suites was
excluded. These are scoped feasibility observations, not a causal speedup or a
universal token-ratio result.

The protocol seal is
`974e60b48c2924f0cf336be7cd2b02c6296a800aef35786a5a4e9b60b40a4a04`.
The independent evaluator held the committed seed and expectations outside
candidate execution, verified all original HMAC grades, and authenticated the
aggregate with SHA256
`7d2776f50ca471d99887ee723238b60703dfd952eccd948dfb00200c8b5186bc`.
The executed controller source is
`603f7a6c6449aa7a5fb1f4471ba3e5728e25a4bb`, descended from the sealed benchmark
implementation `4761fbdb92b63140beefa577c973b96114f99795`; all five sealed files
are byte-identical. [Actual trial run](https://github.com/Ryd-rb/FluxR-lang/actions/runs/48220145606).

## Real outcomes and elapsed time

| Trial | Authors / host condition | Author wall seconds | Submission to first observed tick seconds | Candidate execution seconds | State/scene samples | Sampled gameplay ticks |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| T1 | two / cold | 237.239 | 472.092 | 7.317 | 111 | 758 |
| T2 | one / cold | 176.239 | 617.244 | 9.015 | 111 | 762 |
| T3 | one / warm | 168.160 | 349.748 | 9.067 | 111 | 760 |
| T4 | two / warm | 96.160 | 428.637 | 8.246 | 112 | 750 |

Author wall time runs from dispatch through the last registered author chat
completion. Submission timing uses native chat completion, with whole-second
precision. Author-reported edit timestamps, filesystem-reported times, lock
times and observed starts remain separately identified in the raw episodes;
they do not establish one exact common-clock edit-completion timestamp.

The first observed tick is a real committed simulation tick under the new
revision, returned by the host. The last asset-publication response to this
observation took 1.6113, 1.7096, 2.9654 and 2.3278 ms respectively. These are
controller-observed intervals, not a graphics-present or physical-display
measurement. Device frame disruption and exact edit-to-render latency remain
unmeasured.

The complete campaign ran 876.8079411 seconds from first dispatch through final
independent grading: 4/4 completion, or 16.4232 accepted complete suites per
campaign hour. This includes authoring, coordination, submission holding, CI
provisioning/queueing, transfer and grading; it is not steady-state engine
throughput. All CI jobs started at 03:20:38 UTC on separate nominally matched
VMs. Pretrial benchmark development and runner qualification are separate setup
evidence, excluded from these four author episodes and their token totals.
Their jobs lasted 290, 375, 345 and 351 seconds, including image acquisition
and both reference/candidate runs. Counterbalanced author dispatch followed the
sealed two-wave order; actual hosted service was parallel, not an enforced
serial T1/T2/T3/T4 order. Exact job/step timestamps are retained.

The independent comparison covered 445 state/scene checkpoints and 3,030
sampled gameplay ticks. All six workload obligations were positively observed:
camera half-follow/FOV, 24-tick enemy interval, uncapped three-health repair,
14-tick cooldown with reload state preservation, logical audio asset 7
replacement, and disjoint edits with an explicit stale conflict and rebase.
Each suite retained its induced conflict; no candidate source submission needed
a retry, no scheduled execution failed or timed out, and no human intervention
was observed. Coordinator provisioning, relay, locking and grading actions are
retained and included in elapsed time.

## Preparation, publication and resources

There are 5,700 raw controller request samples. Per-operation request
distributions remain in `analysis-final.json`; batch means are not relabeled
as individual calls. Twelve candidate publication decisions, excluding four
trusted bug-injection preparations, expose real aggregate
`structural_and_runtime_candidate` preparation timing:

| Measurement | n | Median ms | p95 ms | Total ms |
| --- | ---: | ---: | ---: | ---: |
| Candidate preparation | 12 | 24.6321 | 178.8861 | 443.4352 |
| Candidate publication decision | 12 | 0.22125 | 0.3276 | 2.8747 |

The twelve decisions include eight accepted publications and four explicit
conflicts. Raw scope, outcome, edited declarations and every sample are retained,
including the 178.8861 ms outlier. Separate body-check/link timings are absent.
Four ready audio receipts report snapshot 278.6–571.8 microseconds, decode
100.2–238.8 microseconds and importer publication 1.4–3.3 microseconds. Headless
upload receipts are 0–200 ns with `device_ready=false`; these are not GPU upload
measurements.

The exact shipped host is SHA256
`2624e5aecafb8bcba73d463b7288427c1ce8d006ed7ac133c67738ce8fe393c0`,
from issued ZIP SHA256
`f9d29db8443ed8db30e246eca3d1c4cd7af70ddb12d8f883586011158eb23f0a`.
Every candidate executes only allowlisted checked bodies and a fixed shipped
audio selection. Its Server Core container uses ContainerUser, network none,
read-only package/config mounts, 2 GiB and Windows CpuCount=2 allocation, bounded
stdio/operations and a 180-second execution deadline. The guest reports four
visible processors; no affinity claim is made. Actual host PIDs are 8852, 496,
10072 and 4624. Sampled maximum private working sets are 81.11, 77.61, 77.26
and 77.53 MiB, from 4/6/6/6 observations; true peaks remain unknown.

The VMs report Windows Server 2025 build 26100, image `20261129.326.1`, AMD64
Family 25 Model 17 Stepping 1, Python controller 3.12.10 and Docker 29.7.2.
Actual world/revision/resource pins, native/runtime identities, fixed 60 Hz,
Rapier deterministic profile and memory/IO/process observations are retained.
The legacy arbitrary native Rust candidate execution guard remains disabled.
No Cargo/rustc route is exposed to candidates; exhaustive OS-level attempted
compiler-launch counts are unavailable rather than asserted zero.

## Complete visible episodes and native token accounting

The evaluator recovered all six exact registered native turns from task start
through task completion: all visible completed item IDs match the API captures,
with zero missing or extra items. Full public tool arguments/outputs and exact
trigger prompts are retained; private reasoning content and other turns are
excluded. All six native turn contexts confirm `gpt-6.1-sol` with high effort.

Thirty-eight unique native response-usage records sum exactly to final turn
totals: **10,278,259 author tokens = 10,237,510 input + 40,749 output**.
Input includes 9,678,464 cached tokens; output includes 18,756 reasoning tokens.
These subsets are not added again. Counts include compaction and reused long
chat context during the registered turns. Actual provider billing, tokenizer,
and total project/coordinator usage remain unknown. The original signed grading
audit correctly recorded `usage_unknown`; this later native receipt supplements
accounting without altering gameplay grades.

Author self-reports identified two metadata-tool validation errors; FLX-030's full native-record review found three (T1/P1 twice and T3/P4 once). Other observed friction was one incorrect
documentation path followed by reading the shipped JSON API, and one repeated
bounded read after truncation. These are retained tooling/discoverability
events, not evidence of failed checked math or collection operations.

## Conditional downstream decisions

| Task | Finding and next decision |
| --- | --- |
| FLX-011 preparation cache | Defer optimization for this workload: all candidate preparation totals 0.4434352 s against 876.8079411 s campaign elapsed, and per-suite preparation totals 0.0597–0.2225 s. Authoring/coordination/provisioning dominate observed completion. Retain the outlier and aggregate scope; obtain separated body-check/link evidence before targeting cache internals or generalizing to rapid repeated edits. |
| FLX-029 native f32 | No extension is justified here. Producing-route/fallback counters are zero despite real steps, so actual native/interpreter attribution is unavailable. Instrument the representative path before selecting a native subset; eligibility is not execution. |
| FLX-030 math/collection authoring | No new primitive is justified by these suites. There were no rejected checked source submissions; observed friction concerns tooling, documentation and bounded retrieval. New inventory/list updates, targeting and procedural-placement algorithms were not authored. Review the retained failures and API context before designing a focused authoring comparison. |
| FLX-031 persistent syntax lowering | Hypothesis untested. Authors reloaded existing State; they did not author new explicit bounded task step/state machines. Defer syntax lowering until matched explicit-state authoring errors/cost are measured. |

The cold pair took longer than the cold solo author, while the warm pair took
less time than the warm solo author. Prior exposure, repeated multi authors,
different role familiarity, reused context, tiny samples and parallel CI VMs
prevent a causal speedup conclusion. No equivalent qualified native Rust Relay
Yard authoring control exists; Rust edit/build/run and universal source-token
ratios remain unavailable comparisons.

| Decision category | Retained observation |
| --- | --- |
| Measured outcome | Four complete suites, all six obligations, accepted on the issued executable; first affected logical ticks are revision-bound. |
| Descriptive negative | Cold pair author wall time exceeded cold solo time (237.239 vs 176.239 s); the warm ordering reversed. Neither is a causal regression/win estimate. |
| Uncertainty | Two suites per mode, reused authors/context, nominal VM matching and parallel service; actual billing and tokenizer unknown. |
| Unexecuted gates | Physical rendering/frame disruption, matched Rust authoring, new math/collection algorithms and explicit task-state-machine authoring. |
| Evidence-based priority | Reduce/measure coordination and provisioning overhead first for this workflow; obtain actual route attribution and targeted authoring evidence before optional runtime/language expansion. |

## Reproduction and retained evidence

`benchmarks/game-agent-v1/results.json` gives the public machine-readable
summary, artifact IDs/hashes and source identities. The retained task evidence
root is `flx-work/evidence/FLX-028`: public seal, independent qualification,
complete native visible episodes, eight locked role files, official raw
candidate/reference archives with deterministic plans and assertions, signed
grades, evaluator attestation, exact CI timings, reproducible analysis and
commands/results. Failed pretrial fixtures remain labeled separately.

Run the analysis documented in `docs/game-agent-benchmark-v1.md` with the
authenticated aggregate, episode ledger, native accounting supplement and all
four retained execution records. The analyzer does not grant acceptance.
Seventeen integrity/analysis tests and the repository requirements/shared
contract completion hooks validate the tooling; fixture tests are not live
episodes. No automated image tests, captures or image metadata tests were used.
