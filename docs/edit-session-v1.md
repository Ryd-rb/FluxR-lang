# Local checked edit sessions

Start a prebuilt CLI with `fluxr-cli edit-session SOURCE`. It reads one
checked-only `fluxr 1` file, pins the compiler executable and writes a ready
reply on stdout. Send newline-delimited JSON over stdin. The process reuses
the checked source and program between requests.

Publication changes **only this process's memory**. No command saves a file,
executes the program, builds native code or calls Cargo. To keep an edit,
retain its preview and verify the corresponding publication receipt before
using your own storage or review workflow. Closing stdin ends the session.

## Try a complete edit

Run this Python 3 example from the checkout root with the prebuilt
`fluxr-cli` on your path. It inserts a statement, checks and previews the
result, then explicitly publishes that candidate. A failed operation stops
the example and closes the transport.

```python
import json
import subprocess

path = "tests/fixtures/edit_context_chain.fluxr"
with subprocess.Popen(
    ["fluxr-cli", "edit-session", path],
    stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, encoding="utf-8"
) as child:
    ready = json.loads(child.stdout.readline())
    assert ready["ok"] and ready["result"]["status"] == "ready"
    base = ready["base"]

    def request(number, op, **args):
        message = dict(protocol=ready["protocol"], id=str(number), base=base,
                       command=dict(op=op, **args))
        print(json.dumps(message), file=child.stdin, flush=True)
        reply = json.loads(child.stdout.readline())
        if not reply["ok"]:
            raise RuntimeError(reply["error"])
        return reply

    key = {"name": "score"}
    print(request(1, "inspect", declaration=key)["result"]["declaration"])
    draft = request(2, "draft", declaration=key)["result"]
    pin = dict(draft=draft["draft"], generation=draft["generation"])
    edited = request(3, "edit", **pin, edit={"insert": [0, 1, "next n"]})
    pin["generation"] = edited["result"]["generation"]
    request(4, "check", **pin)
    preview = request(5, "preview", **pin)["result"]["source"]
    published = request(6, "publish", **pin)
    base = published["base"]
    print(base, preview)
```

## Requests, replies and ownership

Use protocol `fluxr-edit-session-v1`. Except for [compact handle calls](#short-draft-handles),
each request includes the exact
`base` from the last accepted snapshot. It contains `source_sha256` and
`epoch`. Use canonical unsigned decimal strings for request `id`, epoch
and draft `generation`. IDs start at 1 and must strictly increase per client.
Avoid resending old IDs. A well-formed request can consume its ID even
when the command fails. Standard replies carry the current base, `ok`, `result`
and `error`. The initial ready reply and framing failures use a null ID.

| Operation | Fields in the command in addition to `op` | Effect |
| --- | --- | --- |
| `inspect` | Optional `declaration` and `brief` | Inventory or a declaration view. Brief defaults to true. |
| `behavior` | `query` and optional `cursor`, `limits` and `brief` | [Search checked dependencies](behavior-queries.md) at the active base. |
| `draft` | `declaration` | Open one editable declaration and return the draft pin and brief context. |
| `context` | Pin and optional `brief` | Read the declaration before filling the hole. |
| `expand` | Pin and `selection` | Retrieve chosen signatures or source and retain dependency reads. |
| `complete`, `suggest` | Pin and `request` | Return full or short advisory expression examples. |
| `edit` | Pin and `edit` | Fill the hole once. Use the returned generation for subsequent requests. |
| `check` | Pin | Prepare and retain the checked candidate. |
| `preview` | Pin | Prepare if needed and return the complete proposed source without activating it. |
| `publish` | Pin | Activate a checked or previewed candidate, advance the epoch and release old drafts. |
| `drop` | Pin | Discard the draft and candidate. |

A pin consists of the `draft` and `generation` fields in the command.
Use [the existing selectors and structural edits](current-source-edits-v1.md).
The edit object also accepts `{"node":["before","after"]}`. A failed fill
leaves the previous generation available for repair. After a successful
fill, use check, preview, publish or drop. For a different fill, discard
the draft and open a fresh one. On `stale_base`, inspect the new revision
before reusing any selection.

One CLI transport owns one client. Each process starts independently.
An embedded host can connect up to eight clients to one
`runtime::edit_session::EditSession`. Keep each opaque `EditClient` on
the host and bind it to its authenticated transport. Serialize calls to
`handle_line` and call `disconnect` on transport loss. A draft ID alone
cannot grant authority. The host can keep at most one draft, context
and checked candidate per client. More than 256 requests without touching
a draft can expire it.

The ready reply gives the exact byte and retention limits. Source is capped
at 256 KiB. JSON request and reply byte limits exclude the terminating LF.
The CLI closes on an oversized or unterminated frame. Invalid JSON within
a complete frame returns a bounded error and the connection stays open.
There is no durable request replay or reconnect protocol.

## Short draft handles

Use `draft_handle` in place of `draft` to open a draft and obtain a
short reference in one request. Keep the full draft ID, generation and
base for recovery. A handle selects one declaration in one client's
draft at the exact capture and generation. It cannot grant access,
survive publication or stand in for a stable artifact identifier.

A compact command uses `op: "handle"`, a `handle` string and an `action`.
The action has the same fields as a draft command with the pin omitted.
Omit the top-level base on compact calls. The host checks the saved
binding before dispatch. Compact successes can omit the base. Publication
receipts and errors include the current base.

For example, in the Python example above, replace the lines from
`draft = request(...)` through the final `print` with this block inside
the `with` statement.

```python
    draft = request(2, "draft_handle", declaration=key)["result"]

    def use(number, handle, action, advance=False):
        command = dict(op="handle", handle=handle, action=action)
        if advance:
            command["continue"] = True
        print(json.dumps(dict(protocol=ready["protocol"], id=str(number),
                              command=command)), file=child.stdin, flush=True)
        reply = json.loads(child.stdout.readline())
        if not reply["ok"]:
            raise RuntimeError(reply["error"])
        return reply

    edit = dict(op="edit", edit={"insert": [0, 1, "next n"]})
    filled = use(3, draft["handle"], edit, True)["result"]
    handle = filled["handle"]
    preview = use(4, handle, dict(op="preview"))["result"]["source"]
    published = use(5, handle, dict(op="publish"))
    base = published["base"]
    print(base, preview)
```

A successful edit invalidates every handle for the previous generation.
Set `continue` to true on the edit to get a new handle with the updated
generation. Reads do not extend a handle's lifetime. To revoke one live
handle, send the action `{"op":"revoke"}`.

The session keeps at most 32 mappings and evicts the oldest first. A
handle is valid for the next 32 requests across the session. The
`expires_at` counter is the last eligible session request, which can
differ from your per-client request ID. Use the full base and the
current `draft` and `generation` for these operations.

| Command | When to use it |
| --- | --- |
| `bind_handle` | Bind an open draft, including after eviction or revocation. |
| `refresh_handle` | Include the old `handle` to rotate a retained mapping, even after expiry. |

Refresh fails if the binding changed. After a stale base or closed
draft, inspect the current declaration and start again. A repeated
source digest after a rollback cannot revive a handle. Compact setup and
recovery also cost tokens. For a single operation with a known pin, the
full command can be cheaper than a separate bind.

## Fork a speculative session

A Rust host can prepare edits outside the parent session's serialized
request path. Each branch shares the admitted immutable source, with its
own working draft, context, cancellation and checked candidate. It starts
without a draft, behavior query cache or ownership grants. The existing
JSON commands and transport limits are unchanged.

```rust
use fluxr::collaboration::DeclarationKey;
use fluxr::runtime::edit_session::{EditSession, StructureEdit};

let text = "fluxr 1\npub score 1 x int int ret add x 1\n";
// Supply the actual compiler digest in a host.
let mut host = EditSession::open("example.fluxr", text, [37; 32]).unwrap();
let owner = host.connect().unwrap();
let before = host.pin_source();
let mut work = host.fork(&owner, 10, 40).unwrap();
let key = DeclarationKey { receiver: None, name: "score".into() };
let hole = work.begin(&key).unwrap();
let edit = StructureEdit::Node("add x 1".into(), "mul x 2".into());
let filled = work.edit(hole, &edit).unwrap();
work.check(filled).unwrap();
let proposal = work.preview().unwrap();
assert_eq!(host.pin_source().source(), text);
let next = host.promote(&owner, &mut work, before.base(), 11).unwrap();
assert_eq!(next.epoch.0, 1);
assert_eq!(before.source(), text);
assert_eq!(host.pin_source().source(), proposal);
host.disconnect(&owner);
```

A parent admits eight detached sessions in total, independently of its
eight client slots. The host can move a branch to another thread. Only
the connected owner can promote it, under exclusive access to the parent.
Verify any application-specific obligations before promotion. It rechecks
the exact source digest, epoch and checked candidate. A concurrent winner
makes older branches stale, even if identical source later returns.
Publication replaces the in-memory source and clears the old parent drafts.
A pinned reader retains its original source. Limit reader retention in the
host because an external reader can outlive every branch and the parent.

Use a trusted monotone host tick for `fork`, `promote` and
`speculative_reservations`. The last argument of `fork` is a lifetime
from 1 through 256 ticks. Expiration starts at the exclusive deadline.
The host advances this clock by calling these methods. Neither wire traffic
nor wall time advances it. The parent signals expired work on observation.
The same cooperative cancellation applies when the owner disconnects, the
parent is dropped or the host calls `work.cancellation().cancel()`.

A signal alone retains the reservation. A branch releases its working state
when an operation observes cancellation, on explicit `work.cancel()`,
on successful promotion or on drop. Use `speculative_reservations(now)`
to reap released slots and obtain the count still held. Dispose stale
branches explicitly. No call terminates a thread, forks a process,
persists source or isolates external effects.

### Measure detached editing

Run `cargo run --locked --release --example bench_speculative -- 12`.
The example rotates three local paths for an identical checked edit.
The fresh path opens a full parent. The resident and fork paths start
with an admitted parent. All three include connecting a new owner.
The fresh and resident paths use the JSON protocol in process. The fork
uses the Rust API directly. Timing differences include serialization.
The example verifies the proposed and published source on every path.

The churn comparison opens eight independent parents or forks eight
branches from one connected owner. It alternates cancellation, expiry
and abandonment, and verifies all slots return after disposal. The counting
allocator reports the net requested live heap bytes at each boundary.
It excludes stack storage, preallocated measurement vectors, allocator
metadata and operating system caches. Timings include the counters.
The single-edit measurements report retained bytes after creation
and after preparation, including the host's base and any draft ID.
The eight-way comparison covers empty branches.
