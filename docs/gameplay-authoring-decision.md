# Gameplay math and collection authoring decision (FLX-030)

**Decision, 2026-12-09: defer language and helper expansion.** The accepted
FLX-028 workload demonstrates no failed checked math or collection edit. It
does not test new inventory updates, targeting or procedural placement. Adding
list length, indexed assignment, ranges, Vec3 or Quat on this evidence would
select an operation before demonstrating its benefit. This conditional task
does not gate the first usable product.

## Evidence and scope

Reviewed base: `2b1a9578ab746c08e32853510e7bb9beed33c202`. Consumed the accepted
FLX-008 (`444eadb9d0453e444247e509bce0759d342fd6e5`), FLX-009
(`abeb146196ce1b2ba84dce3fb6453e5b20ab88b4`), FLX-013
(`d085f5844f6822e87a36c9c75985177b1e0aa84f`) and FLX-028 (the base)
handoffs and verified each commit is an ancestor. The
[benchmark results](game-agent-benchmark-v1-results.md) and
[machine-readable aggregate](../benchmarks/game-agent-v1/results.json) describe
four independently accepted suites on the issued Windows headless host.

This review also read all six registered author turns, their complete native
visible records, eight immutable role files, original attempt receipts and
execution records. Native record hashes match their retention manifest; no
visible item IDs were missing. The task-local evidence directory
`flx-work/evidence/FLX-030` retains `review_authoring.py` and
`authoring-review.json`: exact input paths/hashes, event IDs, commands and
outputs, accepted edit bodies, byte accounting and dependency checks. Prior
authenticated grades remain authoritative; this review does not regrade them.

| Category | Observed evidence | Decision implication |
| --- | --- | --- |
| Missing math/collection operation | Zero demonstrated failures across eight first-attempt role files; no source retry | No operation selected |
| API/file discoverability | T1/P2 requested absent `contracts/AUTHORING.md`, then read shipped `game-authoring-v1.json` and API entries | A path lookup failure does not establish a language gap |
| Tool validation | Three failed `update_running_summary` calls: T1/P1 twice, T3/P4 once | Metadata errors do not establish checked parser/VM failures |
| Bounded retrieval/notation | T4/P2 reread a bounded game-source slice after truncation; no rejected notation | Measure retrieval separately from source correctness |
| Diagnostics/recovery | Trusted setup injected `heal_amount = -4`; authors submitted `ret 3` successfully | A supplied gameplay bug is not a failed author edit or missing arithmetic |
| Conflict/retry | Each suite intentionally published A, rejected stale B, then rebased B | Four protocol conflicts are expected protection, not four failed source submissions |
| Data transfer | Nine additional API-context lookup commands; no isolated transfer-cost attribution | No per-element/native-overhead claim can be made |

The original FLX-028 narrative counted two metadata validation errors from
author self-reports. Complete records show three. Its narrow correction records
this distinction without altering grades, raw episodes or usage receipts.

The 24 accepted declaration-body edits total **1,088 UTF-8 bytes**, within
**3,164 bytes** of submitted JSON. They change camera construction and scalar
constants (`enemy_attack`, `heal_amount`, `player_speed`, `cooldown`), with four
audio-path selections. A camera body already expresses half-follow using
`mul`, `add`, `at` and record construction. Movement speed and attack interval
changes do not constitute authoring new movement or targeting algorithms.

Supplied files were 3,146 bytes of generated bindings, 19,289 bytes of game API,
17,934 bytes of authoring protocol, 26,069 bytes of tools protocol, 13,811 bytes
of game source and 2,187 bytes of state schema. These are file inventories,
not tokens read or independently additive model usage. Exact read commands,
including repeated/truncated output, remain in the episodes. FLX-028's native
usage is 10,278,259 tokens including history, cached input and compaction;
its tokenizer, provider billing and complete coordinator cost are unknown.
Source bytes alone establish no authoring speedup or token ratio.

Author wall times were 237.239, 176.239, 168.160 and 96.160 seconds for T1–T4;
candidate execution was 7.317, 9.015, 9.067 and 8.246 seconds. Twelve measured
candidate preparation decisions totalled 443.4352 ms against 876.8079411 seconds
campaign time. These inherited observations include different tasks/contexts,
queueing and provisioning. They are neither a matched helper comparison nor
a VM-kernel benchmark. No new episode, profiler run or execution-cost experiment
was performed by FLX-030; no runtime edit or speedup is claimed.

## Alternatives considered

| Candidate | Smallest compatible route if measured | Why deferred now |
| --- | --- | --- |
| Camera/Vec3 arithmetic | A checked helper built from existing scalar/list/record operations, through the common Rust frontend | Accepted camera edits already work; no repeated vector-authoring error or matched benefit |
| Bulk targeting/placement math | Extend the existing generated typed game API only if coarse work amortizes boundary cost | New algorithms and transfer cost were not measured; a native capability requires its own host build |
| List length/indexed update or range | First try existing traversal/library lowering; admit a checked primitive only if existing semantics cannot satisfy the measured need | No new inventory/list-update task was attempted; new charging/COW and version obligations are unjustified |

No operation, opcode, artifact representation, binding, parser, service or
semantic version is added. There is consequently no new numeric policy,
evaluation order, allocation/COW rule, resource charge or failure precedence
to specify. Existing checked behavior stays authoritative: do not infer a
finite-input or zero-normalization policy for an unimplemented vector helper.
The current host ABI's finite-binary32 policy does not redefine checked scalar
arithmetic. Unsupported capability requests must retain explicit failures.

## Reopening and success gate

Reopen when at least two independently accepted author episodes demonstrate
the same missing math/collection operation causing rejected edits, semantic
corrections or unsuccessful completion. Retain all attempts, diagnostics and
API context; separate metadata tools, missing files, truncation, expected
conflicts and compiler-installation failures. This threshold is a proposed
future admission rule, not a result of these four suites.

Before implementation, freeze a baseline and preregister a matched comparison
covering at least movement, inventory update, targeting or procedural placement
as relevant. Use identical context/time budgets, executable, task predicates,
resource limits and counterbalanced task order. Count authored source, helper
library, generated/native bindings, supplied/read context, retries, diagnostics,
human interventions and accepted elapsed time separately. An unknown cost
remains unknown. A justified choice should reduce attributable failed edits
and reduce median accepted completion time by at least 20%, with no lower
completion fraction; small samples remain descriptive. Do not select solely
for shorter source.

Compare a checked helper, generated coarse host service and primitive against
the same straightforward reference. Require execution median and p95 within
5% of that reference under matched repeated measurements, or explicitly
justify a larger bounded cost before admitting the change. Separate native
build, source checking, preparation, boundary transfer and VM/host execution;
do not hide per-element overhead. These are future targets, not measured wins.

For a selected operation, freeze types, operand/effect order, initialization,
exact fuel/cell charges, sharing/COW and failure precedence before editing.
Check aliases, empty/last/out-of-range indices, malformed tags, overflow and
each exact budget threshold against an independent reference. For math,
explicitly define zero-vector normalization, signed zero, nonfinite operands
and strict versus approximate arithmetic. Preserve released readers and
source-bound native identity; version genuinely new semantic/artifact admission
instead of reinterpreting an opcode. Reject invalid handles/tags before mutation.

## Validation and downstream contracts

All six brief criteria are retained in the task-local numbered handoff. The
implement/defer criterion is satisfied by this evidence review. New-operation
semantics, a new matched improvement and its runtime-cost gate are deferred
explicitly. Existing boundary/compatibility suites are regression evidence,
not tests of hypothetical helpers. No new tests mirror a documentation change.

The initial generator suite exposed a stale service-count assertion (25 versus
26). Accepted commit `f45733780818af1a9ef37c8bb4a5644718d2bf03` had already
added `game_asset_lookup` and regenerated all catalog artifacts. This task
corrects that assertion and the API overview's count to 26, and checks the
lookup's asset-ID argument, Asset-handle result, snapshot effect and permission.
The schema, generated bytes and service semantics are unchanged. This maintenance fix is
distinct from the deferred helper work.

Use the existing generated [signatures and examples](game-api-v1/generated.md),
[checked example](game-api-v1/example.fluxr) and
[catalog](game-api-v1/catalog.json). They remain generated from
`schemas/game-api-v1.json`; do not maintain a second catalog or grammar. Ordinary
checked edits use the installed executable through
[frontend v1](frontend-v1.md), with [diagnostics v1](checked-diagnostics-v1.md).
The frontend protocol/compiler contract, diagnostic schema, FluxR notation,
semantic version, game ABI and service snapshot schema remain separate.

FLX-032 should record the optional deferral and its evidence in shared status
documentation. No extra helper/API is required by downstream tasks; new
inventory, targeting and procedural-placement authoring remains unmeasured.
