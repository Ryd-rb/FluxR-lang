# Persistent-script syntax decision (FLX-031)

Decision on 2026-12-09: **defer optional syntax lowering**. The measured
workload does not establish that authoring explicit bounded step/state machines
causes substantial errors or iteration cost. Explicit persistent tasks remain
available through [FLX-017](task-steps-v1.md); this decision adds no source
syntax, compiler pass, schema, runtime or scheduler prerequisite.

## Evidence and scope

The accepted FLX-028 source is
`2b1a9578ab746c08e32853510e7bb9beed33c202`. Its
[results](game-agent-benchmark-v1-results.md),
[machine-readable results](../benchmarks/game-agent-v1/results.json) and
[sealed workload](../benchmarks/game-agent-v1.toml) report four independently
accepted suites, six author turns and eight immutable first-attempt role files.
All four suites completed, with zero rejected checked source submissions and
zero author source retries. The induced stale publication/rebase in each suite
was an intended conflict check, not a failed state-machine authoring attempt.

The authored changes were camera behavior, enemy interval, a healing repair,
cooldown, a licensed audio selection and overlapping speed edits. In particular,
`stateful_reload` changed cooldown to 14 while preserving already initialized
player handles, health, score, inventory, scene and tick. It did **not** ask an
author to design a new persistent step export, suspension labels, live-state
layout, event wait, cancellation path or migration. Successful reload of
existing `State` tests continuity, not the cost of writing a persistent program.

Observed friction was two metadata-tool validation errors, a documentation-path
lookup corrected by reading the shipped JSON API, and a repeated bounded read
after truncation. None establishes a failure caused by the explicit step/state
representation. There are **zero measured new state-machine authoring episodes**,
not a measured zero error rate for that workload.

The six turns used 10,278,259 native author tokens, including history,
compaction and cached input. The campaign took 876.8079411 seconds including
coordination, provisioning, transfer and grading. Neither total isolates
state-machine authoring. They cannot establish a token ratio, lowering speedup,
or an implementation budget. No alternative-syntax author trial, causal
comparison, lowering implementation cost or benefit has been measured. Writing
a syntax prototype now would precede the task's positive measurement gate.

## Contracts consumed without alteration

| Accepted dependency | Interface retained for any future implementation |
| --- | --- |
| FLX-008, `444eadb9d0453e444247e509bce0759d342fd6e5` | [Authoritative frontend v1](frontend-v1.md): Rust `SourceDocument::parse_named(...).compile()`; `frontend-json` protocol 1 and `fluxr-checked-frontend-v1`. No parallel Python checked grammar. |
| FLX-009, `abeb146196ce1b2ba84dce3fb6453e5b20ab88b4` | [Checked diagnostics v1](checked-diagnostics-v1.md): original UTF-8 byte spans, exact source revision, first error and bounded sidecars. Existing unavailable-provenance cases remain explicit. |
| FLX-017, `e979b9a592ce51c2281eb604584bea5c9532c607` | [Task steps v1](task-steps-v1.md): `fluxr-task-step-v1`, ordinary `(state,input)` calls, signed state cells, `Continue`/`Waiting`/`Done`, private preparation and full-context publication checks. |
| FLX-019, `8d06def71a4b639ee61c86cd40711851a0c5af92` | [State publication and rollback](../crates/fluxr-game-host/STATE.md): explicit schemas/migrations, current-state safe boundary, retained-code checkpoint capabilities and fresh generations on restore. |
| FLX-028, `2b1a9578ab746c08e32853510e7bb9beed33c202` | The measured scope and negative finding above; raw author episodes, immutable submissions and independent grades remain in its retained evidence. |

The FLX-001 shared identity/ownership contract is inherited through these
dependencies, not a newly added acceptance dependency. FLX-017 retains execution
ownership, FLX-019 retains checkpoint/migration ownership, and FLX-032 owns common
README, requirements and current-status reconciliation. There are no new APIs
or version changes for downstream consumers in this task.

## Prospective authoring measurement

This is a future protocol and reopening trigger, **not an executed experiment
or permission to launch more authors**. Keep the existing executable and task
contracts fixed. First collect at least eight completed, independently graded
new persistent-program episodes across at least four authors. Include multiple
steps with carried state, conditional event/timer waits, loop break/continue,
cancellation, a trap before commit, checkpoint/restore, compatible replacement,
changed live-local layout and a removed logical label. These cases may be
combined into programs, but must all be observed. Reload-only edits do not count.

Preserve each first submission, failed attempt, diagnostic, correction, prompt,
API context, bounded retrieval and acceptance result. Classify state label,
live-local, status, wait-ticket, command replay and migration mistakes separately
from tooling/path/conflict errors. Report complete author wall time, accepted
completion rate, retries and actual native input/output/context token counts;
identify cached/history subsets without double counting. Keep compilation,
preparation, execution, coordination and grading times separate. An unavailable
tokenizer, usage record or timing stays unavailable.

Reopen design only if at least two of the eight episodes have independently
confirmed explicit-state representation errors, or representation-specific
corrections consume at least 20% of measured author time in at least two
episodes. These are prospective screening thresholds, not findings. Compare
existing diagnostics and a library/template first on matched task variants;
retain failures and stop if that resolves the measured problem.

Only after that gate, compare the smallest syntax prototype with explicit
state plus the best template. Counterbalance order and author experience;
hold behavior, API context, host, model/effort and grading obligations fixed.
Target at least 25% lower median full author time and 20% fewer full author
tokens across matched pairs, no reduction in completion rate, and fewer
representation-related corrections. Report every pair, dispersion, retries and
small-sample/order limitations; shorter source alone is insufficient. Charge
prototype design, compiler/source-map work, tests and ongoing maintenance
separately. If the measured benefit does not justify that cost, keep deferral.

## Candidate lowering boundary if the gate later passes

There is **no admitted persistent-script grammar** in this change. A future
proposal must version its source contract separately from semantic, artifact,
frontend, task codec and state-schema versions. The following is a constrained
design envelope for review, not accepted notation or implemented behavior:

- First-order step programs with explicit named suspension points and typed
  live values representable by the admitted fixed signed-cell task descriptor.
  Reject unsupported types, reference ownership, recursion, indirect calls and
  suspension through ordinary calls; ordinary non-suspending checked helpers
  retain their existing bounds.
- Conditionals and loops may contain explicit suspension points. Break,
  continue, loop exits and code after a wait must have defined control flow and
  original-source mappings. No implicit suspension on fuel exhaustion and no
  promise of a wall-clock bound.
- Each suspension returns the existing status, next logical label and live
  values as explicit host-owned state. A later normal export invocation selects
  that label. Event/deadline admission, cancellation and completion continue
  through the FLX-017 host lifecycle. No compiler-owned scheduling or retained
  VM stack, workspace, native pointer or VM program counter.
- Logical labels and ordered live-state layouts bind exact source/compiler and
  schema identities. Byte offsets are never durable labels. Body changes do
  not silently adopt new code; label meaning/layout changes or removed labels
  require explicit FLX-019 migration or structured resume rejection.
- Commands remain returned intents. A trap, resource failure, stale generation
  or failed reservation publishes no partial continuation, event consumption
  or effects. Checkpoint/restore uses the existing quiescent committed image;
  already emitted external effects remain irreversible.
- Generated branches and state fields map back to original statements, with
  bounded first-error diagnostics and inspectable expansion. Preserve released
  readers, canonical encodings, native-source identity and first-trap metering.

## Acceptance disposition and future tests

| Brief criterion | Current disposition |
| --- | --- |
| 1. Evidence-based implementation or deferral | Met by the accepted workload review and explicit deferral; optional syntax does not gate the existing task system. |
| 2. Bounded calls and host-owned state | No new admitted scripts or lowering. Existing FLX-017 contracts retained; future lowering proof deferred. |
| 3. Generated/hand-written equivalence | Deferred because no generator exists; no differential pass is claimed. |
| 4. Traps preserve committed state | Existing task behavior retained. Future generated-path trap/commit tests deferred. |
| 5. Incompatible code/schema/label and stale results | Existing migration/generation contracts retained. Generated-label compatibility tests deferred. |
| 6. Original-source diagnostics and full iteration cost | Existing diagnostics retained; future generated source maps and matched full-context/retry improvement measurement deferred. |

Before a future lowering can be accepted, run differential programs against
hand-written FLX-017 machines for every scenario above. Compare each step's
status, state, outputs, commands, cancellation, first error and replay effects;
verify no previously committed command is duplicated. Include fuel and resource
traps, checkpoint/restore, code replacement at a label, changed live-local
layout, removed labels, stale work and exact original-source diagnostics after
waits and loop exits. Inspect expanded code. These tests are future gates, not
tests run by this documentation-only decision. No generated-path correctness,
authoring speedup or performance qualification is claimed.

Exact commands, results, dependency receipts, per-criterion disposition and
committed-diff review for this decision are retained under
`flx-work/evidence/FLX-031`. The absence of a syntax implementation is deliberate;
the next action is a separately authorized matched authoring measurement when
new persistent-program work supplies the missing evidence.
