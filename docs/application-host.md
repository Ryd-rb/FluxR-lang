# Checked application host

The Windows x64 `fluxr-app-host` runs application bundles using the portable VM. Download the executable from the FluxR application host release or build the upstream `crates/fluxr-app-host` package. Its independent lockfile pins the native libraries.

```text
fluxr-app-host BUNDLE DATA
fluxr-app-host BUNDLE DATA --view VIEW
fluxr-app-host BUNDLE DATA --headless 0
fluxr-app-host test BUNDLE SUITE
```

A bundle directory contains `app.json`, checked source modules and declared assets. List `"libraries":["std/app"]` to import the checked bindings shipped with the executable. Every application export accepts one unsigned JSON value handle and returns a handle. Handle zero represents JSON null. Handles belong to one invocation. The host links the reachable functions for each export and invokes `init` on opening private state. Each entry executes in one SQLite transaction. Bundles can declare recovery and continuation exports. See the [minimal counter](../crates/fluxr-app-host/examples/minimal) and [standard-library bindings](../crates/fluxr-app-host/stdlib/app.fluxr).

| Service | Operations |
| --- | --- |
| Values and text | JSON, templates, validation, Unicode matching, hashes, byte ranges, base64 |
| Storage | Parameterized SQLite queries, verified files, watchers, bounded cache, atomic file operations on supported Windows volumes |
| Version control | Object and history reads, selected stage/commit operations, managed worktrees, registered HTTPS transfers |
| Documents | CSV, structured text, ZIP, DOCX, XLSX, PDF and notebooks |
| Interface | Native Win32 frames, actions, graph views, touch controls and XInput |
| Transport | Authenticated loopback API, registered HTTP destinations and local WebSocket JSON-RPC |

Application bundles select public API commands, transport destinations, credential prefixes, scheduler callbacks, permitted continuations and the desktop exports in their manifest. Treat a full application bundle as trusted native-capability code. Separately evaluated guest tools run with their own limits and no native imports. Persistent mutation receipts include format versions so previously prepared operations can be reconciled.

A manifest may declare a `companion` service with a program, argument array, health path and environment variable names for the URL and credential file. The `--with-service` prefix starts the companion on loopback, waits for readiness, launches the requested host command and terminates the companion afterwards. Argument placeholders `{url}` and `{token_sha256}` receive the fresh WebSocket URL and credential digest.

## Checked integration tests

Write a public, zero-argument Boolean export named `test_…` for each case. The runner links the immediate `.fluxr` files in the suite directory, its optional sibling `../common.fluxr`, and the application's checked functions. It creates a new temporary project, state database and application instance per case. True passes. False and traps fail the case. The command prints each outcome, runs the remaining cases, and returns a failure exit status if any case fails.

Fixture services expose the temporary project path, local file reads/writes, application invocation, expected errors, restart, fixture Git commands, a disposable Git HTTPS server, HTTP endpoints and a loopback daemon. The driver can query the application's SQLite state between calls. External provider exchanges require the explicit `--live` suffix. The reference Git HTTPS fixture uses Git and Python 3.

```text
fluxr-app-host test crates/fluxr-app-host/examples/minimal crates/fluxr-app-host/tests/checked
fluxr-app-host test crates/fluxr-app-host/tests/fixtures/filesystem crates/fluxr-app-host/tests/filesystem
```

Host-free suites can run directly through `fluxr-cli test-suite`. [Portable test framework](testing.md)
