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

## Component snapshots and inspector migration

`components()` accepts the existing array or a collection
`{components: [...], more_components: boolean}`. Every retained row has an ID,
kind, client bounds and bounded additive metadata:

```json
{"stability":"stable","parent":null,"bounds_method":"client_rect","source":null}
```

An explicit unique ID is the custom hook's existing stable-identity assertion.
The built-in DOM adapter uses actual `data-fluxr-id`/DOM IDs and labels them stable.
Absent, duplicated or explicitly `frame_local` IDs become observation/frame-
qualified IDs. Generated IDs avoid every scanned explicit ID, including IDs
that already resemble a fallback name. Reordering an identified row preserves
its ID; positional fallback IDs must never be treated as enduring entities or
inherit history from a reused position. Parent IDs may be null; ambiguous
duplicate parent references are removed rather than guessed.

The bounds method is `client_rect`, `projected_line`, `conservative_volume`,
`mesh_estimate` or `scene_wide`. The DOM adapter uses the browser's actual client
rectangles. Custom graphics adapters must label their own corrected projected
or estimated bounds honestly; these labels do not imply exact mesh picking or
occlusion. Invalid rectangles/methods are omitted with `more_components: true`.

Known source metadata may contain `{module, source_sha256, declaration,
start_byte, end_byte}`. It survives only when the hash agrees with the admitted
capture, the module agrees when the capture names one, identifiers fit 256 UTF-8
bytes, and the supplied byte span is ordered and within 8 MiB. No declaration or
span is inferred from a DOM ID or geometry. Stale/unavailable provenance is null.
The built-in scene DOM has no compiler declaration mapping and supplies null.

For v2, `snapshot()` may include its own `components`, `more_components`,
`viewport`, `tick`, `clock` and `frame`. A provided component set is authoritative:
capture it with the admitted code and presentation before asynchronous work.
Otherwise the adapter freezes the synchronous `components()` result before
awaiting the host's source hashing. The included DOM adapter captures source,
presentation, DOM rectangles, clock and viewport together; an accepted but not
yet drawn manual edit is observed before those rectangles are captured.

The adapter preserves the selected snapshot while its note stays open. Later
preview/inspection cannot replace those parts underneath the older code pin.
Close and reopen to refresh source, components, presentation, viewport and event
range together; closing retains the draft. T14 still rejects candidates against
an older report after a newer manual edit.

For generation-scoped browser event history, provide synchronous
`eventGeneration()` returning the admitted code generation. The built-in clock
uses the editor's actual revision. History rows clear before recording an event
after a generation change, while sequence numbers remain monotonic. The shared
WASM `capture_history()` supplies frozen rows and their inclusive range at pause;
`report_v2` filters those rows by selected IDs and that captured high-water mark.
Custom v2 hooks without generation observation explicitly report
`history_available: false` and an empty captured event set. Legacy component
`event` descriptors retain v1 behavior; v2 does not invent new interactions at
Send time to fill a previously captured event range.

Normalization scans at most 4096 rows and retains at most 4 MiB of normalized
component input, in deterministic UTF-8 ID order. Shared WASM selects at most
512 intersections. Upstream omissions, dropped invalid rows and adapter budget
truncation propagate through `capture.more_components` into the report. V1 also
retains omission and available metadata additively, without claiming source pins.
The inspector must read `more_components`, stability and bounds method, render
null provenance/parents as unavailable, and avoid stitching frame-local IDs into
stable history. It must not infer completeness from a short selected list.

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

## Browser component inspector (T20)

Pause with F12, then Tab to **Search components** and the native multiple-selection
list. Use the platform's list selection keys (arrows, Space and Ctrl/Shift as
appropriate), then Tab to the note and Send. Selecting a list row keeps focus
in the list. Parent IDs appear as breadcrumbs; search matches ID, kind and parent.
This list can select overlapping, tiny, occluded or estimated components without
claiming exact geometric picking. Pointer region selection remains available.
**Request an empty region** starts a note with an explicitly empty ID subset.

The list displays at most 512 matches from T19's bounded frozen capture. Refine
search to reach later rows; hidden selections persist across searches. At most
512 components can be explicitly selected. Reports contain exactly those frozen
IDs, filtered before the shared geometry/report selection, rather than all objects
under their enclosing rectangle. Capture omissions and list/detail truncation are
shown explicitly. Details show stability, bounds method, module/source identity,
snapshot frame/presentation and runtime versus report revisions. Source-less and
legacy unpinned reports are labelled rather than assigned invented provenance.

**Refresh snapshot** releases and reacquires the pause observation, preserving
the note while requiring reselection. Code changes do not silently relabel the
selected capture. A report awaiting delivery retry locks its original selection
and revision until acknowledgement; reopening does not replace that capture.

Recent events are excluded by default. Enable **Include selected recent events**
to inspect up to 32 frozen rows and include the shared host-bounded event history
for the selected IDs. State inspection is explicitly unsupported by this browser
adapter, even if an embedding host can observe its own state. No source body,
state object or file is automatically dumped into a report.

An embedding host may supply `openSource({code,module,source})`, enabled only when
`source_inspection` is advertised and one selected row has normalized admitted
source provenance. The binding is copied from the frozen capture, never UI text.
The callback must resolve that admitted module through its own buffer binding and
verify the complete host-issued code identity/source hash before opening a byte
span; stale or mismatched bindings must reject, preserving the note. The built-in
scene playback has no such source binding and displays navigation as unavailable.

The last 64 actual preview receipts remain available in **Retained preview history**
after close/reopen and through `controller.status().history`. V2 records the actual
phase, error and warnings before delivery acknowledgement; legacy success is
labelled activated with presentation unknown. Prepared/presented are never inferred
from activation. Records live for the attachment lifetime; disposal/reload does not
claim durable recovery. Unsupported/loading/empty/error states remain usable via
refresh or the empty route without discarding the draft.

With matching T19 WASM bindings, run `node --test tools/tests/overlay_inspector.cjs`.
It drives actual attachment handlers, native-control contracts and real compiled
WASM with DOM/timer/network doubles. This is not live keyboard, focus, touch or IME
qualification; the T20 platform gate remains pending owner/manual validation.

## Browser interaction transitions (T22)

The live browser handlers consume the pure `interactionTransition` function in
`overlay.js`. Its logical phases are `running`, `selecting`, `editing` and
`sending`, matching `tests/fixtures/overlay-interactions.json`. These describe
annotation visibility/work, independently of a host's existing pause lease and
preview transport. `controller.status().phase` exposes the current phase.
Closing or disposal returns to `running`; late completions cannot reopen the
dialog. Repeated pause keys are no-ops, while modified OS shortcuts and IME
composition retain their native handling. Enter submits a selected note,
Shift+Enter inserts a newline, and native clipboard/selection editing remains
with the textarea. Enter in component search does not accidentally submit a note.

Pointer cancel, lost capture, window blur and hidden-document transitions cancel
only an active drag and retain the draft/pause. A pointer lease is cleared before
releasing browser capture, so the resulting capture-loss event cannot release it
twice. Focus restores once to a still-connected origin only while the document
has focus; native dialog restoration is respected. A queued close event from an
earlier dialog cycle cannot close a new cycle. Failed delivery reopens with its
original report area, note and retry button visible, retaining exact retry identity.

Custom hosts with held keys/buttons, gamepad or kinetic input should supply
`resetInput(reason)`, where reason is `open`, `close`, `dispose` or `lost`.
Every pause boundary, including the native dialog close event, buttons, hotkeys
and controller methods, uses that same reset path. The adapter owns pointer and
focus cleanup; the embedding host owns resetting its gameplay input. A callback
failure is surfaced as `inputResetWarning` and does not strand a pause lease.
The included scene editor does not maintain a separate held gameplay-input map.

The dialog follows `visualViewport` size/offset changes (with window resize as
fallback), retaining source identity, frozen selection and draft. A bounded
scrolling form, narrow-screen action wrapping, sticky Resume/Send controls and
visible keyboard-focus outlines support short windows and virtual keyboards.
Status announcements are polite and send progress exposes `aria-busy`. These
are implemented layout/accessibility contracts, not assistive-technology or
physical device qualification.

Run `node --test tools/tests/overlay_interactions.cjs` with matching development
WASM bindings. An isolated worker can set `FLUXR_OVERLAY_INTERACTION_FIXTURES` to
the integration owner's authoritative fixture path; a normal checkout uses the
committed shared fixture. Tests cover its five sequences and live handlers with
DOM/timer/viewport doubles, including focus/capture loss and asynchronous retries.
Actual browser keyboard, screen reader, physical IME, touch and virtual-keyboard
reachability remain manual platform checks under the UI automation restriction.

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

`node --test tools/tests/overlay_inspection.cjs` consumes T19's matching WASM
bindings and checks identity/provenance, frozen snapshots, generation-filtered
events, late selected rows, omission flags and a bounded metadata selection pass.
The pass's JSON byte count and elapsed time are diagnostic observations, not
broad performance qualification; T24 owns that qualification.

That suite runs real protocol and Scene WASM with Node/DOM/network doubles. It
checks T12 fixtures, stale manual edits, release initialization without crypto,
observation warnings, delivery response loss, report retries, expiry and serial
application. The Python suite checks actual serialized HTTP, publication recovery,
replay/conflict, origins, bounds and restart semantics. Neither suite qualifies
a complete real-browser/development-WASM UI scenario, physical display behavior
or physical IME. Those remain explicitly unqualified; no automated image tests
or browser UI automation are required or claimed here.
