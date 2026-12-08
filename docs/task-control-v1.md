# Task control v1 â€” FLX-016

`fluxr-task-control-v1` is an additive, explicitly selected endpoint over loopback
TCP. It consumes FLX-001 identities, canonical decimal counters and lifecycle
rules and FLX-015/017 owned snapshots and step records. It is an implementation
profile, separate from the FLX-001 **scenario fixture** schema (which has no
status pagination or release operations). It does not reinterpret or modify
`CONTROL_VERSION=1`, pinned evaluation, source notation, artifact readers,
semantic versions, game ABI or task-state codec. Existing `serve` and runtime
TCP v1 remain the synchronous compatibility adapters.

## Host API and transport

`tasks::control::Control::new(Arc<Runtime>, Quotas)` creates the control owner.
A trusted host registers each world's authenticated owner, complete `WorldPin`,
pinned `StateSchema`, and bounded conformance memory objects with
`register_world`. World IDs are never replaced/reused by this API. Clients cannot
choose quota principals. `Server::start` receives a host-owned token-to-principal
map; multiple tokens/agent labels for one principal share its quotas and turns.
Authentication secrets are outside the JSON request. Loopback/inherited process
access is trusted; this is not a hostile-code or network sandbox.

The native binary adds `fluxr-cli serve-tasks CONFIG.json`. Host configuration is
bounded to 8 MiB and contains `listen`, `control_listen` (loopback SocketAddrs),
`credentials` (token to owner), `modules` (`name`, exact current `source`) and
`worlds` (`owner`, `pin`, `schema`, `memory`). Source install is checked, not a
Cargo invocation. Schema configuration has `id`, numeric `tag`, numeric `cells`.
The host prints both bound addresses and the protocol as one JSON line, and
runs until inherited stdin reaches EOF. Keep that pipe open for session lifetime.
Use private host configuration and never put actual tokens in source/evidence.

Each connection sends an authentication token plus LF, then one UTF-8 JSON
request plus LF. The server returns one JSON response plus LF and closes the
connection. The reserved address accepts status/events/cancel/release/wake, and
explicitly refuses submit. A single reactor bounds input, accept/read/write
work and pending sockets. A separate single admission worker and a queue bounded
to the ordinary client count keep module/interface preparation off that reactor.
Reserved control sockets are processed before ordinary sockets each turn. Slow readers/writers own no checked worker. Deadlines
are absolute from accept, so trickle input cannot extend them. Two checked
workers are the default, with one step in flight per world. No arbitrary native
callback enters this lane: FLX-017 rejects host requirements/native digests.

The request shape is:

```json
{"protocol":"fluxr-task-control-v1","request_id":"r1","input":{"world":"<complete WorldPin object>","task":null},"operation":{"kind":"submit","module":"counter","export":"step","state":{"schema_id":"counter@v1","bytes_hex":"0000000000000000"},"input":[1]}}
```

The placeholder above stands for the actual shared WorldPin, never a string on
the wire. All objects deny unknown/duplicate fields. World/task/module counters
are canonical decimal strings checked to u64; StateBlob is the FLX-017 fixed
signed-cell little-endian payload in lowercase hex. IDs use the FLX-001 grammar.
For task operations set `input.task` to its TaskPin and use:

- `{"kind":"status"}` for current bounded state/result/failure, lifecycle,
  `execution_pending`, `native_pending`, wake ticket and current observed context.
- `{"kind":"events","after":"0","limit":32}` for at most 64 lifecycle
  events, with `oldest`/`next` cursors. A cursor before `oldest` reports a gap;
  callers resume from the available window rather than infer lost history.
- `{"kind":"cancel"}` for idempotent cancellation; terminal outcomes win.
- `{"kind":"release"}` for terminal record release. In-flight checked work
  returns `busy`. Native reservations remain independently charged until stopped.
- `{"kind":"wake","ticket":{},"payload":[]}` with the exact returned wake
  ticket object, including session/world/task generation/sequence/condition.
  Duplicate/stale tickets do not consume the next event or run user code.

Responses contain `protocol`, `request_id`, exact requested `input`, captured
`observed` context, `phase`, and `result` or `error`. Undecoded transport failures
have null contexts; admission replays retain the original observed context. Admission returns
`kind=admitted`, authenticated `owner`, exact admitted `context`, and monotone
`acceptance_sequence`. Insertion compares the complete expected WorldPin again and advances the world
state_revision for its task-record transaction. The admitted context reports
that new boundary. Different simultaneous requests at the same old world pin
conflict; recapture and use a new request ID. Exact admitted duplicates retain
the original receipt. No script runs until the
transport has written the entire receipt; embeddings must explicitly call
`acknowledge` **after** delivery. Lost delivery can be resolved by resending the
same accepted request bytes/ID. A disconnected, unacknowledged task consumes
quota until cancellation/release; it never runs speculatively.

`busy`, `unauthorized`, `conflict_world`, `conflict_revision`, `conflict_request`,
`invalid_task`, `invalid_request`, `input_limit`, `invalid_page`, `not_found`, and
`stale_event` are explicit refusals. Failed admission creates no task, consumes
no task ID and drops its candidate pin. Busy/invalid submissions have no admitted
receipt; retry with a new request ID after resolving the refusal. Only admitted
submission IDs have idempotency records. Status/events are fresh queries and
cancel/release have their own idempotent lifecycle semantics; they do not consume
submission tombstone capacity. This distinction keeps status/cancel available
when the accepted-request ledger is full.

## Bounds and fairness

Defaults are host-selected logical resource bounds, not a process RSS promise:

| Resource | Bound |
| --- | ---: |
| Retained task records, including terminal | 128 global / 32 owner / 16 world |
| Checked steps in flight | 2 global / 1 world |
| Request frame | 262,144 bytes; token separately at most 256 bytes |
| Retained logical reservations | 64 MiB global / 16 MiB owner / 8 MiB world |
| Accepted request IDs | 65,536 per session, additionally byte-limited |
| Task state / input | 65,536 bytes each; fixed schema |
| Terminal state/result | bounded by the same state descriptor |
| Lifecycle history | newest 64 per task, pages at most 64 |
| Native tickets | 64 global / 16 owner / 8 world, plus shared byte reservation |
| Socket clients | 16 ordinary + 4 reserved |
| Framing/response timeout | absolute 5 seconds from accept |
| Response | 1 MiB, overflow produces explicit output_limit |
| Terminal retention | 600 logical seconds after observed termination |

Admission reserves a conservative per-task state/result/work/status envelope,
world identity copies, inputs, and the complete event window. Accepted exact
request bytes and admission receipts stay charged after task release/expiry.
Session tombstones **never expire or execute again**; ledger exhaustion requires
another session. Terminal expiry frees task storage only, never request IDs.
Native tickets share the control owner's global/owner/world byte budget. Pending
or completion-unknown tickets do not expire or release their reservations.
Admission also charges each task for the retained source bytes plus sixteen
times its canonical module length; this conservative logical code reservation
is charged even when immutable code owners are shared. World descriptors and
memory roots are charged on registration. The Runtime independently bounds
source admission; this endpoint adds no unbounded source install route. VM workspace/work bounds remain FLX-017.

The configured scheduling policy has equal weight 1 for every authenticated
principal and every ready world, then FIFO ready tasks within that world.
One dispatch invokes one bounded FLX-017 step. All an owner's worlds rotate behind
other owners after its opportunity, then its worlds rotate. More world IDs or
agent labels cannot buy additional owner turns. Waiting tasks own no worker.
This is fairness in dispatch opportunities, not a hard wall-time guarantee.
An in-flight step finishes at its checked boundary. `cancel_requested` invalidates
its result immediately and reports pending execution; `cancelled` appears when
the worker settles. A result committed first stays done/fault. Dropped worker
leases settle by cancellation without retry. Effects are prepared without locks;
publication rechecks captured full context and installs task/memory roots under
one control owner. No registry/world lock spans user execution or serialization.

## Native tickets and downstream handoff

`Control::{start_ticket,poll_ticket,cancel_ticket,complete_ticket,ticket_stopped,
release_ticket}` are the bounded host start/poll/cancel adapter boundary. The
host reserves before launching **once**, supplies a deadline, byte reservation,
input context, cancellation mode and read-only/idempotent/non-idempotent effect
semantics. No method invokes arbitrary callbacks, kills threads, retries an
unknown effect or proves physical termination from cancellation acceptance.
Native deadlines use logical monotone seconds, the same clock as terminal
retention. The server polls deadlines during expiry; embeddings call `expire`
or `poll_ticket` with their clock. `complete_ticket` also requires the completion
clock and atomically checks the deadline, so completion cannot bypass timeout
between periodic polls. Timeout reports `CompletionUnknown`; cooperative cancellation reports
`CancelRequested`, and non-cancellable work remains `CompletionUnknown`. Late
completion settles to `LateDiscarded` if its generation/full context is stale.
Failure/terminal completion is immutable. `ticket_stopped` requires trusted
physical-stop evidence. Only terminal tickets can release reservations. A native
adapter must itself implement bounded nonblocking start/poll/cancel; unqualified
blocking native code stays outside this API. Hard preemption needs an independently
qualified process boundary.

This owner supplies a conformance memory-command root for FLX-017's memory_add.
Event-emission commands currently fault during staging (no partial memory change)
until the production game-host outbox adapter is supplied. FLX-018/020 must bind
this control owner to the host's immutable complete WorldGeneration and service
root, rather than maintain two active coordinators. Host registration grants are
static in this endpoint; dynamic authorization/world publication and durable
recovery are downstream. FLX-023 can add bounded telemetry using `Control::last_attempt` (one typed original attempt/failure) and the Task core, without treating admission as execution. FLX-024 consumes
the separate transport and fresh status/event operations. README/requirements/
current-status consolidation belongs to FLX-032.

`tests/task_control.rs` contains barrier/fake-clock concurrency fixtures,
request/byte/task saturation, owner/world opportunity oracles, pinned ABA,
framing, slow-client reserved-lane checks, output/fuel faults, native terminal
and unknown states, cancellation ordering, dedup and result/tombstone expiry.
The task-local evidence directory records actual commands, profiles and results.
Broader platform, hostile-network, production game-host and latency qualification
are not established by these fixtures.
