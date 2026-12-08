# Exact-revision evaluation — FLX-015

The runtime supports synchronous exact-revision evaluation through
`Runtime::call_pinned(&PinnedCall)`. `ModulePin::from(&ModuleInfo)` captures the
contract-v1 module identity: name, monotone runtime revision, exact source SHA-256
and nullable native digest. Every component must match. This implements the
module portion of [game runtime contract v1](game-runtime-contract-v1.md);
it does not issue a collaboration program snapshot or any world/task identity.

`Runtime::capture_pinned(&ModulePin)` captures exactly one `ModuleSnapshot` under
the existing registry read lock. The lock is released before comparing pins,
preparing exports or running checked/native code. A successful capture is the
admission linearization point. The returned `PinnedSnapshot` retains that code
and exposes `call` for downstream bounded task steps. Replacing, removing or
recreating the module name after capture cannot redirect dispatch or change the
receipt identity. Capture never retrieves historical revisions. If the requested
code is no longer active at capture, callers receive a rejection even if another
client still retains it. Existing name-based calls retain their unpinned behavior.

Admission order for a structurally valid request is authentication/profile,
pin syntax, module lookup, then exact identity comparison. An absent module is
`not_found`; a different active identity is `conflict` in phase `admission`.
Neither reaches export preparation, checked instructions or host callbacks.
Unknown exports and limits above the runtime ceiling fail in phase `checking`.
Arguments, first traps and execution budgets retain the existing evaluator's
ordering. There is no automatic retry.

`PinnedCallReceipt` always repeats `requested`. `observed` is the single captured
identity, or null when no module was captured. `executed` is null before the
execution-attempt boundary and otherwise identifies the exact snapshot handed
to the checked evaluator, on both success and failure. Argument validation or
fuel exhaustion can fail before the first body instruction; a nonnull `executed`
does not assert that a body or callback actually ran. Exactly one of `result`
and `error` is present. Success returns the existing Value codec and actual
route. Output overflow drops the result and reports `output_limit` while keeping
the executed identity. An execution error never looks up the current name to
label its receipt.

## Remote and CLI profile

Released `CONTROL_VERSION=1`, `ControlRequest`, `Command`, `ControlResponse` and
their strict decoders remain unchanged. The additive synchronous profile is
`fluxr-pinned-control-v1`, selected explicitly by the `protocol` field below.
Selecting an unsupported profile rejects before execution. This is separate
from the future `fluxr-game-control-v1` coordinator; it does not imply task
admission, request deduplication, ABI negotiation or world permissions.

TCP loopback control and inherited `fluxr-cli serve` share `handle_control_line`
and `encode_control_line`. Existing authentication, framing, connection and
2 MiB request/response bounds apply. All maps reject unknown/duplicate fields.
The module revision uses the contract's canonical decimal string, including
u64 overflow checks; digests use 64 lowercase hex characters. `native_digest`
is required even when null. Values and Limits reuse the existing codecs and
bounded evaluator semantics. Authentication secrets are supplied by the caller's
control environment and are omitted from this illustrative request:

```json
{
  "protocol": "fluxr-pinned-control-v1",
  "token": "<control token>",
  "call": {
    "expected": {
      "name": "arena",
      "revision": "7",
      "source_sha256": "<exact source hash from inspect>",
      "native_digest": null
    },
    "export": "step",
    "inputs": [],
    "arguments": [],
    "limits": {"instructions": 100000, "cells": 65536, "frames": 64}
  }
}
```

Obtain a pin using `inspect`, retain all four identity fields, then invoke:

```text
fluxr-cli call-pinned 127.0.0.1:PORT PIN_JSON step ARGUMENTS_JSON INPUTS_JSON
```

`PIN_JSON` is the four-field module pin above, passed as one shell argument;
inspect's numeric revision must be converted to its exact decimal string. The
CLI requires the pinned response profile and matching requested/executed pins.
A legacy peer's rejection is reported as unsupported pinned evaluation. The
client never falls back to `call` and never retries host effects. Malformed JSON
and framing errors retain transport-level responses without invented code
provenance. A lost response leaves effect delivery uncertain.

## Downstream responsibilities and validation

FLX-016/017 should retain `PinnedSnapshot` for admitted work, use its exact pin
on receipts and preserve terminal first traps. FLX-018 must separately compare
the world publication epoch and state/task versions before committing results.
Code pinning provides no state isolation, idempotency, exactly-once effects,
host callback preemption or permission to replay effects. Native callbacks
remain trusted and own their cancellation/deadline policies.

`tests/pinned_runtime.rs` exercises zero-effect identity rejection, the explicit
capture-before-invocation seam with replacement/removal/recreation, publication
during a failing host callback, resource traps, strict decoding, bounded output,
TCP and real CLI stdio/TCP operations. Existing `tests/unified_runtime.rs`
continues to cover legacy readers, publication, retained snapshots and effects.
The CLI unit test rejects unsupported legacy peers and mismatching receipts.
These are module/control tests, not game-host qualification or performance data.
