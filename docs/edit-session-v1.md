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

Use protocol `fluxr-edit-session-v1`. Every request includes the exact
`base` from the last accepted snapshot. It contains `source_sha256` and
`epoch`. Use canonical unsigned decimal strings for request `id`, epoch
and draft `generation`. IDs start at 1 and must strictly increase per client.
Avoid resending old IDs. A well-formed request can consume its ID even
when the command fails. Every reply carries the current base, `ok`, `result`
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
