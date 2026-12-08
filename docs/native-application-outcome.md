# Native application terminal outcome

This contract applies to `native_runtime::Application` and the `structured app`
CLI using the optional `native-runtime` feature. It does not describe the separate
`fluxr-app-host` package.

`Application::run` and `run_with_peer` return their terminal outcome after the
native event loop returns. Successful `app_close` and native window closure
remain successful. Parse, manifest, initialization and inspector startup failures
retain their prewindow error behavior. The public embedding method
`WindowRequest::open(Future<Output = ()>)` is unchanged; applications use a private
result adapter. Neither library path terminates the process.

After window startup, the first failed operation produces a boxed
`native_runtime::ApplicationError`. Its `source()` is the original boxed error.
Its stage identifies font, audio, texture or geometry preparation; VM execution;
frame validation/input; service work; audio application; rendering; capture; or
inspection transport. `tick` is the attempted frame number, starting at one,
when a frame has begun. `export` is present when a checked invocation failed.
`request_id` retains the active inspection call identity, including after an
ambiguous write. No source positions or source identity are inferred. No
arbitrary device recovery is promised here. The frame preparation/commit boundary
is specified in [native frame transactions](native-frame-transactions.md).

Stage values are `font_prepare`, `audio_prepare`, `texture_prepare`,
`geometry_prepare`, `vm`, `frame_evaluate`, `frame_validation`, `frame_input`, `service`,
`render_prepare`, `peer_prepare`, `peer_admission`, `frame_commit`, `peer_dispatch`,
`audio_dispatch`, `render_dispatch`, `capture`, `inspection_read`, `inspection_prepare`, and
`inspection_reply`.

The existing CLI propagates this result to its executable boundary and returns
failure for an application fault. A normal backend return while the future is
suspended denotes native window closure. This is qualified separately on each
backend; compilation alone cannot establish that its loop returns to the caller.

An accepted pending inspection request receives one terminal reply attempt. On
application failure it is a JSON-RPC `-32603` error with data
`{"kind":"application_fault","stage":...,"committed":...}` and known
`tick`/`export` fields. `committed_tick` is the last logical frame committed by
this application loop, when known. A rejected attempted frame reports
`committed=false` with the previous committed tick; a dispatch or later
inspection failure reports `committed=true` with the just-committed tick.
The JSON-RPC envelope carries the request ID. The reply message contains the
primary application cause and context. Active request ownership is consumed
before writing, so a failed or partial write cannot cause a second reply.

Terminalization freezes admission before draining the four-slot request queue.
Later calls see the retained terminal outcome. Full queues reject excess calls
with the existing invalid-request error channel rather than blocking admission.
The terminal wire message is snapshotted before delivery errors are recorded.
The first delivery/transport failure is retained as secondary context (up to
1024 characters); it never replaces the primary cause or enters subsequent
terminal wire replies. Transport reader errors are observed by the frame loop.
Clean stdin EOF alone does not close or fail an application.

Native closure while a frame awaits a resize or another frame cancels its live
and queued inspection calls with `{"kind":"application_closed"}`. This does
not turn successful closure into an application fault when replies are delivered.
A failure to write a closure reply remains an inspection transport error.

The CPU regressions cover completion plumbing, original VM cause/export,
renderer rejection of absent meshes and invalid draws before GPU work, absent
audio catalogs, prewindow rejection, one-use reply ownership and bounded terminal
queue draining. The opt-in window regressions check executable status and
structured replies for first-frame and later failures, successful `app_close`,
and backend closure while a future has a live pending request. They request no
capture and contain no image assertions.

```powershell
$env:CARGO_BUILD_JOBS = '2'
$env:CARGO_TARGET_DIR = Join-Path $env:TEMP "fluxr-native-outcome-$PID"
cargo test --locked --features native-runtime --lib native_runtime::
cargo test --locked --features native-runtime --test native_application_failures
cargo test --locked --features native-runtime --test native_application_failures -- --ignored --test-threads=1
cargo test --locked --features native-runtime --lib native_backend_close_while_future_is_pending_returns_success -- --ignored --test-threads=1
```

Validated on 2026-12-08 with rustc 1.99.1, `x86_64-pc-windows-msvc`, debug/test
profile: 10 CPU native-runtime unit tests passed; two CPU fixture/prewindow tests
passed; the explicit real-window process regression passed all its failure and
normal-close cases; and the real-backend pending-future shutdown regression
passed. The final integration run included all three integration tests, with no
ignored tests remaining in that run. Per-case CLI status, stderr and protocol
replies were retained outside the checkout.

The native shutdown regression orders a backend quit while the future is
suspended and then consumes its still-live request once. It does not automate an
external window-close gesture. Linux/macOS, other graphics backends, process
abort and device-loss behavior were not qualified by these checks. Unavailable
native-window checks must be reported as unexecuted.
