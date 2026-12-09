# Browser development adapter

The ordinary `web/playback.js` calls the normal WASM `init()` and drives frames.
It has no development transport or crypto dependency. The local overlay server
substitutes this directory's `playback.js` for the demo only. That development
module explicitly opts into v2; custom applications continue using v1 unless
they explicitly pass `protocol: 2` to `attachOverlay`.

The v2 wire contract and fixtures are
[`docs/development-overlay-protocol-v2.md`](../../docs/development-overlay-protocol-v2.md)
and [`schemas/development-overlay-v2.json`](../../schemas/development-overlay-v2.json).
Use development WASM from the same checkout. Its `DevelopmentOverlay` methods
validate and encode v2 through the shared Rust codec; old WASM without those
methods cannot enable v2 and is not silently downgraded.

## Custom applications

The existing options `setPaused`, `apply`, `components` and `instructions` retain
their v1 behavior. Omit `protocol` or specify `1` for the legacy `.fluxr` inbox
and minimal receipt path. The UI and report metadata label it
`legacy_unpinned`: v1 has no report-time expected base revision.

For v2, retain those options and provide:

- `protocol: 2` as explicit opt-in.
- `capabilities`, a complete `fluxr-development-capabilities-v2` message. Advertise
  only implemented features and payload formats. The report/receipt limits are
  64 each, and decoded payloads are at most 1 MiB.
- `snapshot()`, returning or resolving a capture with `code`, `module`,
  `state_revision`, `presentation`, `clock` and `frame`. Nullable identities are
  explicitly null. Capture the source/generation/observation fields together
  before asynchronous hashing so they identify one admitted program. The
  adapter supplies viewport dimensions and device scale at pause time.
- `apply(payload, request)`, returning or resolving `{code: resultingCodePin}`
  **only after checked publication**. The second argument is the validated T12
  request, including `expected_code`, module, state policy and payload format.
  After any asynchronous preparation, compare the expected pins and state again
  at the actual publication boundary. The transport's earlier snapshot comparison
  is advisory and does not replace this host-owned compare-and-apply operation.
  Throw/reject before publication on rejection and retain the prior program.
- Optional `present(activation)`, returning/resolving a host-observed presentation
  ID or null. It must not publish code. Exceptions become observation warnings
  on the already activated receipt.

`components()` still supplies bounded client rectangles and stable IDs. Its
post-activation refresh is independent of application success. A refresh failure
retains `accepted: true`, with a structured observation warning. Failed report
delivery keeps the original capture for retry; newer note drafts remain intact.
Do not derive admitted pins from the request's `expected_code` or its digest.
The client treats a successful callback without valid resulting code evidence as
`unknown`, retains that outcome and does not attempt another application.

The internal `BrowserPreviewSession` transport is not a second public overlay
controller. `await attachOverlay(options)` returns the lifecycle controller
below; callers that only await attachment and ignore its value remain compatible.

## Attachment ownership and lifecycle

One attachment, including pending initialization or disposal, owns a document at
a time. Another attachment rejects until that owner has completely quiesced.
This prevents hot reload/remounts from overlapping old application callbacks
with a new host. The returned controller exposes:

| Operation | Behavior |
| --- | --- |
| `open()` | Open annotation and acquire its pause ownership; returns false if already open, sending, or disposed |
| `close()` | Close annotation, release pointer capture and its pause lease, and restore still-connected focus; keeps the session and polling alive |
| `status()` | Return a detached status snapshot with state, protocol, session, transport activity, pending outcome and resource counts; does not access freed WASM |
| `dispose()` | Idempotently stop attachment ownership; return the same promise on repeated calls, resolving to terminal status and any pending outcome |

Pass an optional `signal: AbortSignal` to cancel configuration/session loading
before the attachment promise resolves. A rejected initialization includes its
terminal cleanup result as `error.disposal`. Late startup session responses are
not adopted as a new attachment; their issued session is closed best-effort.

For host pause ownership, supply synchronous `getPaused()` to capture the host
baseline at each open. A host already paused is left paused after close or
cleanup. The legacy `setPaused`-only contract delegates exclusive clock control
to the overlay and assumes an unpaused baseline; hosts with independent pause
reasons must provide `getPaused` or a token-aware `acquirePause()` callback.
`acquirePause()` returns a synchronous release function for exactly its own token
and takes precedence over `setPaused`/`getPaused`. The included development clock
provides its actual baseline getter. Do not model independent pause owners as
one last-writer-wins boolean.

Disposal immediately disables entry points, removes its document listeners and
dialog, cancels its scheduled poll, aborts in-flight fetches, releases pointer
capture and its pause lease, and restores focus only when the old target is still
connected. Application/report/poll continuations retain the old owner's lease
until they settle; they cannot reopen UI, start another apply, schedule another
poll or attach a replacement host. WASM is freed exactly once after those users
have quiesced. A callback that ignores cancellation and never settles can keep
disposal pending; freeing memory underneath it would be unsafe.

`apply` receives a third `{signal}` argument. Asynchronous custom adapters must
check it before their final compare-and-publish operation after preparation.
The included scene adapter does so. Disposal cannot undo an application already
committed or forcibly stop arbitrary noncooperative JavaScript. If an in-flight
callback returns valid activation evidence after disposal began, cleanup retains
that activation, skips new presentation/inspection work and never reapplies it.

After quiescence, disposal attempts delivery of an existing terminal receipt
once, then closes each known owned bridge session. Every terminal network attempt
has a timeout, default 250 ms, configured by `disposeTimeoutMs` within 1–1000.
It uses the v1/v2 `POST <session>/close` endpoint when available; the T18 bridge
preserves report/receipt files while releasing registry slots. Receipt delivery
remains idempotent under T14.

If acknowledgement fails or times out, `dispose()` returns the original
`pendingReceipt` unchanged, with the session, draft and delivery result. An
accepted receipt stays accepted. The owner can retain this evidence and complete
delivery explicitly; cleanup never relabels it as rejection or opens another
session to replay it. HTTP 409 on close is surfaced in `sessions` when the server
still has a pending outcome, including an aborted preview retrieval whose body
was never adopted by the client. HTTP 410 means that old server session is no
longer live; it does not prove that the candidate never activated. Missing legacy
close endpoints are also surfaced rather than preventing local cleanup.

The development playback retains and returns the same controller, stops its own
animation scheduling when that controller is disposed, and aborts attachment on
`pagehide`. Ordinary release playback remains free of lifecycle/protocol code.

## Included scene adapter and identity mapping

Only development playback fetches the WASM bytes and passes those exact bytes
to the generated initializer. Its compiler pin is SHA-256 of that actual
self-contained WASM compiler/runtime implementation, not a hash of a URL, a
version label or an untrusted request. This identifies the embedded implementation;
it is not a claim of external compiler-producer attestation.

The scene native binding pin is SHA-256 of the UTF-8 JSON object
`{wasm: compilerDigest, bindings: [editSource, applySource, renderSource]}`.
The binding strings come from `Function.prototype.toString` on the actual
admitted editor callbacks, in that order. This pin describes this adapter's
JavaScript bindings plus the instantiated WASM implementation; the scene has
no additional native callback registry. Custom adapters must use their own
actual admitted binding/compiler identity mechanism rather than copying these
example digests.

The source pin hashes the admitted scene's canonical `text()` bytes. Generation
is the existing editor revision, including manual text/typed edits. Development
playback captures those fields synchronously before hashing, then checks the
generation and complete code pin again immediately before the synchronous
checked `edit` call. There is no await between the final fence and publication.
Rendering happens afterward. A presentation ID identifies the corresponding
scene revision and observed frame; it does not prove a physical display showed
the frame.

The editor passes optional internal source/edit/inspection/binding callbacks to
the substituted clock. Its ordinary global `sceneEditor` surface remains
`edit`, `inspect`, `encode`, `replay` and `telemetry`; no v2 preview or identity
methods are added to release playback. The scene adapter supports scene source
and code-independent edits with admitted source identity. It does not advertise
a source-inspection endpoint, exact state observation, stepping, replay control,
checkpoints, restore or cancellation.

## Bridge routes and files

All routes remain loopback-only with exact Host and POST Origin checks. V1
routes, `.fluxr` payloads and their 1 MiB bound remain intact. V2 uses:

| Route | Request / response |
| --- | --- |
| `POST /__fluxr/v2/session` | Complete capabilities message; returns a newly issued session and next report/attempt/candidate identities |
| `POST /__fluxr/v2/<session>/report` | Complete v2 report; returns activity/next counters. Identical report retries reuse the retained capture |
| `GET /__fluxr/v2/<session>/preview` | Next validated request envelope, or 204 |
| `POST /__fluxr/v2/<session>/preview` | Alternative envelope admission; an identical completed request returns its original receipt marked duplicate |
| `POST /__fluxr/v2/<session>/receipt` | Final v2 receipt; identical acknowledgement retries return the retained outcome marked duplicate |
| `GET /__fluxr/v2/<session>/activity` | Live counters, pending state, counts and `revision_pinned` guarantee |

The report's additive annotation metadata names `preview-N.json`, the JSON
envelope format, its issued attempt and candidate, and accepted payload formats.
Write a complete T12 request envelope to a temporary file then rename it to that
filename. It must echo the report/session/module and the report-time code pin;
the bridge never replaces that pin with an arrival-time revision. Obtain the
next attempt and candidate from `activity` after `receipt-N.json` is available.
Do not submit raw source or a game edit object in place of the envelope.

V2 HTTP and file envelopes are at most 8 MiB including JSON overhead. The shared
schema-backed Python boundary additionally checks exact integer/boolean types,
UTF-8 lengths, hashes, phase invariants and finite geometry. V2 file publication
uses the bounded wire representation and the same operation-owned atomic
replacement as v1. Counters commit after replacement succeeds. The bridge
retains at most 64 reports and completed outcomes, refusing further admission
at capacity rather than deleting user evidence or reusing an old identity.
It also bounds live v2 sessions to 64 per process. Explicitly reconnect with a
fresh session when capacity permits; process restart expires all old authority.

Requests bind a session-wide attempt, including the report, candidate and full
envelope. A conflicting request for that attempt rejects. The client retains
the original application outcome until acknowledgement and serializes its poll
chain, so response loss or a duplicate delivery cannot invoke apply again.
Unknown/restarted sessions return HTTP 410. The client retains any pending
outcome, stops polling, reports expiry and does not create an unrelated session
or replay the code. A page reload explicitly starts a fresh handshake; it does
not recover durable exactly-once activation across a crash.

## Executable checks and qualification limits

From the repository root, lightweight checks are:

```text
python -B -m tools.run_python_suite tools/tests test_overlay_web.py
node --test tools/tests/overlay_receipts.cjs tools/tests/overlay_notes.cjs
node --test web/verify.test.cjs
```

The v2 Node contract suite requires matching development Node/WASM bindings
generated from this checkout with the pinned Rust/wasm-bindgen toolchain. Build
only through the repository's admitted external target lane. Generate bindings
outside the checkout with `wasm-bindgen --target nodejs --out-dir <external-dir>
<external-target>/wasm32-unknown-unknown/debug/fluxr.wasm`, then set
`FLUXR_OVERLAY_WASM_MODULE` to that directory's absolute `fluxr.js` path and run
`node --test tools/tests/overlay_v2.cjs`.

With the same bindings/environment, run
`node --test tools/tests/overlay_lifecycle.cjs` for actual attachment lifecycle
checks with fake timers, DOM doubles and delayed promises. They inspect listener,
timer, node, pointer, application and actual WASM-free contracts, including
noncooperative late responses; they do not guess lifecycle correctness from heap
size. Manual real-browser mount/focus/pointer/delayed-request validation remains
with T23 under the owner's UI automation restriction.

That suite runs real protocol and Scene WASM with Node/DOM/network doubles. It
checks T12 fixtures, stale manual edits, release initialization without crypto,
observation warnings, delivery response loss, report retries, expiry and serial
application. The Python suite checks actual serialized HTTP, publication recovery,
replay/conflict, origins, bounds and restart semantics. Neither suite qualifies
a complete real-browser/development-WASM UI scenario, physical display behavior
or physical IME. Those remain explicitly unqualified; no automated image tests
or browser UI automation are required or claimed here.
