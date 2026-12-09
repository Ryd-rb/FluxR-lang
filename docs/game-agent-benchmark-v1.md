# Game-agent benchmark v1

FLX-028 measures real authors editing the issued FLX-026 Relay Yard package.
FLX-023 tracing, FLX-025 qualification and FLX-027's four previous authors are
calibration evidence. None counts as a newly scheduled benchmark outcome.

The immutable public inputs are `benchmarks/game-agent-v1.toml` and the two
contracts in `benchmarks/game-agent-v1/`. The public seal hashes those inputs and
both collection/grading implementations. Four complete suites cover camera,
enemy timing, intentionally broken healing, state-preserving cooldown reload,
audio replacement, and disjoint/conflicting publication. Throughput counts
complete suites, never each small constant edit as a separate task.

## Execution and evaluator boundary

Only `DockerHost` is the candidate execution adapter. Trusted Python/Docker
control and independent grading run outside the Windows Server Core guest.
The exact issued host runs as existing `ContainerUser`, network none, 2 logical
CPUs (`--cpu-count 2`), 2 GiB memory, 180-second wall deadline. Its only mounts
are the issued package and a public fixed host config, both read-only. There
is no checkout, grader, hidden expected data, provider credential or seed mount.
The guest-local zero-byte author credential is public and grants no external
authority. The candidate selects neither the executable nor container options.

Candidates submit at most 32 KiB of JSON containing complete checked bodies for
the exact role allowlist and one fixed-root shipped audio selection. No native
program, shell, callback, script, arbitrary asset path or new capability can be
submitted. Source checks remain the authoritative shipped frontend. This is a
bounded checked-only path; it does not qualify arbitrary native Rust execution.
`tools/eval/isolation.py` remains disabled and unchanged.

Independent qualification must retain actual Docker inspect, user/network/
mount probes, harmless absent controller-only canary, host PID/binary identity,
IO/process/resource observations and deadline enforcement before live use.
Availability or a container startup alone is insufficient. Windows Docker does
not provide a portable PID limit here: candidate operations have no process
creation API; observed process trees and the fixed trusted executable scope
must be reported rather than claiming an unmeasured OS PID quota. Checked fuel,
cell/API quotas and request/output bounds supplement the OS memory/CPU caps.
There is no guest output mount; bounded raw replies return over stdio. Native
graphics frames and device disruption are unmeasured on this headless target.

## Collection contract

The coordinator retains actual author chat/tool transcripts, supplied context,
source edits, failures, timestamps, model/effort, exposed usage and interventions
outside the guest. Candidate files are copied exclusively before execution and
identified by SHA256. A corrected submission has a new attempt filename. No
mutation is silently retried after an unknown result. Both roles reach the
same-base barrier before A publishes and B conflicts/rebases. The single-author
condition supplies both objects and uses the same barrier and operation count.

Examples, run from the isolated checkout with the installed trusted Python:

```text
python -B tools/bench_game_agents.py seal EXTERNAL_NEW_SEAL_DIR
python -B tools/bench_game_agents.py submit AUTHOR_FILE IMMUTABLE_NEW_FILE T1 A
python -B tools/bench_game_agents.py run --seal SEAL_JSON --qualification INDEPENDENT_RECEIPT_JSON --archive ISSUED_ZIP --bundle ISSUED_BUNDLE --a IMMUTABLE_A --b IMMUTABLE_B --trial T1 --plan PROTECTED_PLAN_JSON --output EXTERNAL_NEW_RUN_DIR
python -B -m unittest discover -s tests -p test_game_agent_bench.py -v
```

`run` keeps every failed/incomplete execution in `execution.json`, requests and
responses with monotonic per-request elapsed nanoseconds and actual UTC times,
Docker start/finish inspections, process lists and sampled resource counters.
`connect` reports the actual host PID. Pins identify world, session, source/code,
state/assets and observer tick. `first_tick` is an actual committed simulation
observation, not a graphics-present timestamp. Native route/fallback/phase
observations come from retained host telemetry; unsupported timing fields stay
unknown. Docker sampling is not a proven peak-memory measurement.

The independent evaluator controls hidden input derivation and reference
observations under the frozen evaluator contract. Candidate responses never
provide expected values. `grade_game_execution` compares state, scene commands
and native entity observations, normalizes fresh handles only, requires six
explicit coverage entries, checks first/latest observer pins, and authenticates
the result using an evaluator-only key. `verify_grade` checks that binding.
No image tests, captures, pixels, visual fixtures or image metadata are used.

The external attempt ledger is a JSON list. Each entry carries `trial`,
`attempt` (1 or 2), `seal_sha256`, immutable `submission_hashes`,
`execution_sha256`, `exit_code`, `timed_out`, `provider_usage` (null if unknown),
and optional `claimed_success`. Complete episode retention additionally records
dispatch/edit/submission/queue/service/finish UTC timestamps, provisioning
intervals, participant identities, prompt/context hashes, transcript references,
manual interventions and actual provider cost/tokenizer only when available.
`audit(seal, attempts, trusted_grades, key=...)` includes every scheduled suite
and detects missing/duplicate identities, exits, deadlines, unknown usage,
altered seals and false success. The command-line report deliberately receives
no evaluator key and cannot certify a candidate-supplied grade.

## Interpretation and downstream decisions

Two CPU/2 GiB caps apply equally; aggregate author budget is 1200 seconds for
one author or two authors at 600 seconds each. Within-wave overlap, CI queue,
human coordination and setup are retained. The warm condition means eight
previous baseline ticks in the same process, not a controlled OS cold cache.
The four participants have prior FLX-027 exposure, repeated multi roles and
unequal familiarity. Four feasibility suites support scoped completion and
elapsed observations, not causal speedup or a universal token ratio. No matched
native Relay Yard implementation is qualified, so Rust edit/build/run is absent.

| Consumer | Evidence required for an optimization decision |
| --- | --- |
| FLX-011 | Repeated checking/linking/preparation phases materially dominate accepted edit episodes, with exact unchanged/reused body scope. |
| FLX-029 | Actual integer/float native/interpreter routes and fallback causes dominate representative accepted gameplay; a source eligibility count is insufficient. |
| FLX-030 | Recurring real-author math/collection failures, missing operations, API discoverability or confusing notation/diagnostics, including total context, edits, retries and accepted-task cost. These tuning suites do not cover new inventory/list or targeting algorithms. |
| FLX-031 | Measured errors/cost of authoring explicit bounded step/state machines against a matched syntax/template alternative. Reloading existing state is not such an authoring comparison; this hypothesis remains untested. |

When a required phase or profiler sample is unavailable, the decision is
unresolved/defer measurement, never an inferred optimization win. This task
does not edit runtime performance. Its final task-local report must separate
fixture results, measured live outcomes, regressions, unknowns, unexecuted gates
and proposed targets, with exact sample/artifact counts and all four suites in
the denominator. `distribution()` computes per-sample n/median/p95 only for
actual retained scalar observations, without treating batch means as calls.

Structured publication decisions separately expose measured `preparation_ns`,
`publication_ns` and `preparation_scope`; ready asset receipts expose snapshot,
decode, upload and importer-publication nanoseconds. Keep these real samples
even when the telemetry summary has zero duration samples. Separate the trusted
bug injection from candidate preparation. An aggregate structural/runtime
candidate time does not identify individual body-check/link costs, and headless
asset staging does not measure a GPU upload or graphics-present latency.

`tools/game_agent_analysis.py` summarizes the independently authenticated audit,
external episode timestamps and all retained execution records. It never grants
acceptance. Its output includes per-operation request sample counts/quantiles,
first-observer timestamps, actual process IDs, raw route/phase availability,
sampled memory, full campaign elapsed throughput and explicit unknown usage.
Run it after the evaluator verifies the audit:

```text
python -B tools/game_agent_analysis.py --audit INDEPENDENT_AUDIT_JSON --episodes EPISODES_JSON --accounting NATIVE_ACCOUNTING_JSON --output NEW_ANALYSIS_JSON EXECUTION_JSONS...
```

Each episode row names `trial` and actual UTC nanosecond fields
`dispatch_utc_ns`, `graded_utc_ns`, and optional `edit_complete_utc_ns` and
`submitted_utc_ns`. Additional queue, intervention and transcript references are
preserved. Missing timestamps remain unknown; a file modification time is not
silently treated as an author edit-completion timestamp. Artifact identity and
the independent audit's authentication are reviewed separately from analysis.
Optional native accounting records six unique real author turns, checks their
counter totals, and retains model/effort and visible-episode completeness.
Cached input is included in input; reasoning output is included in output.
Never add those subsets twice. Native request counters do not establish actual
provider billing or tokenizer identity. The original signed grading audit's
usage gap remains historically accurate when a later supplement recovers usage.
