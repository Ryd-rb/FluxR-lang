# Game runtime v1 contract fixtures

These schema and scenario fixtures exercise the [game runtime contract](../game-runtime-contract-v1.md).
For the executable host and sealed game replays, see [game qualification](../game-qualification-v1.md).

- `protocol.schema.json`: JSON Schema draft 2020-12; strict versioned envelopes,
  world/task pins, step outcomes, candidate guards and service snapshots.
- `scenario.json`: one session, one live world, two independent experiments,
  bounded task continuations, competing promotion proposals and a stale result.
- `races.json`: required linearization/failure decisions, with retry guidance.
- `rejections.json`: fixture mutations that must fail structure or model checks.
- `validate_fixtures.py`: small standard-library **fixture** validator, not a
  runtime, frontend, host implementation or general JSON Schema implementation.

Consumers reference `protocol.schema.json#/$defs/WorldPin`, `Context`,
`CodeRevision`, `TaskPin`, `StepResult`, `ResourceHandle`, `ResourceTranslation`
and `ServiceSnapshot`. The `Request`/`Response` definitions describe the covered
operations; additional RFC operations require strict additive variant definitions
before use. The scenario's fork translations preserve logical IDs while issuing
fresh world-scoped handles.

Run from the checkout root with no generated outputs:

```sh
python -B docs/game-runtime-v1/validate_fixtures.py
```

The validator checks every schema keyword used by this local schema, then checks
cross-record request association, exact contexts, task sequence progression,
distinct world IDs and target CAS behavior using an independent bounded contract
model. It fails on unsupported schema keywords rather than silently ignoring
them. It checks negative mutations, duplicate JSON keys, u64 counter ceilings,
sorted unique module pins, step shape and all required race cases. This confirms
fixture consistency and race coverage, not implementation correctness. General
draft 2020-12 validators may also validate `scenario.json`; semantic assertions
still require this fixture check. Hashes are illustrative, not execution evidence.

Fixtures deliberately contain only the new game profile; existing synchronous
runtime control v1 requests remain unchanged. Production capability auth,
source parsing, checked Value/command validation, native lifecycle, real task
execution, image review and host/platform qualification are downstream work.

`origin=host_worker` records describe trusted internal compiler, coordinator or
scheduler proposals, not public client operations. `source_prepare` records the
host-owned checked candidate and its host-issued ID after source submission;
`fork` records the host-assigned new world ID and translated service snapshot.
Public source submission uses existing authoring guards; public fork submission
requests a profile/label and quotas, without choosing an identity or service root.
In particular `task_step.returned` is the output of a host-owned checked invocation
against the recorded pins; clients cannot submit an invented returned value or
impersonate a worker. Client ingress rejects these internal operations regardless
of a caller-supplied origin string. Fork candidates are
prepared before the experiments run, so each experiment executes the candidate
revision it later proposes. Candidate IDs resolve to host-owned authority and
checked snapshots, never to caller-selected code by identifier alone.
