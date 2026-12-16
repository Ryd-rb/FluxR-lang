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

## One-shot commands and data services

Pipe one UTF-8 JSON value to `fluxr-app-host BUNDLE DATA --call COMMAND`.
This mode invokes a public command once without opening a socket. For example
in PowerShell, with a separate state directory, run
`'{}' | fluxr-app-host crates/fluxr-app-host/examples/minimal ../state --call increment`.
Input is limited to 1 MiB, 48 nested levels and numbers below 2^53 in magnitude.
Duplicate keys fail. Use decimal strings for exact numbers.

The following host calls take and return JSON handles except where indicated.

| Call | Behavior |
|---|---|
| `host strict_json @uu text` | Parse with the same bounds as one-shot input |
| `host jcs @uu data` | Canonical JSON text, RFC 8785, same number and depth limits |
| `host check_asset @uuu path data` | Validate against a trusted bundled JSON schema, with network and filesystem resolvers disabled. Use declared assets and local fragment references. Returns null or traps |
| `host exact @uuuu op a b` | Decimal integer or numerator/positive-denominator strings, 256 bits per component. Returns reduced text for add, sub, mul, div, Euclidean mod (integers, positive modulus), JSON Boolean for eq, lt, le, gt, ge |
| `host runtime_sha256 @u` | Hash of the current executable, cached on first use |
| `host clock_us @i` | Monotonic microseconds since first call as a checked integer |
| `host memory @u` | Windows available and total physical memory and current process peak working set in MiB |
| `host tool_config @uu name` | Read a public, credential-free tool definition from the trusted manifest |
| `host locked_tool @uuui name text timeout_ms` | Run an explicitly configured Windows console tool with bounded UTF-8 input and a checked integer deadline |

The optional [CPU BERT service](bert-service.md) uses this same supervised
interface for pinned local sentence vectors or ordered label scores.

Set `runtime.tools.NAME` to an object containing a normal relative `path` to
an EXE under the host executable's directory, lowercase `sha256`, fixed string
array `args` and `memory_mib` (64–1536). Keep that installation and DLLs trusted.
Tool stdin is bounded at 64 KiB, stdout and stderr at 256 KiB each, and timeout
at 1–300000 ms. The child starts suspended, joins a one-process job and runs
in a private temporary directory with only SystemRoot, TEMP and TMP. A pin
failure traps. Inspect status (ok, timeout or error), exit_code, elapsed_ms,
peak_memory_mib and both streams. Startup errors can lack counters. The job
limits resource use. It grants no isolation from files, credentials or network
accessible to the user. Do not execute untrusted binaries or scripts.

Optional trusted-tool file closure

Add `files` to pin dependencies and data in addition to the EXE. Each entry is
`"alias":{"path":"tools/data.bin","bytes":123,"sha256":"<64 lowercase hex>"}`.
Paths are relative to the host directory, use normal Windows components and
contain no reparse points. At most 64 files, 3 GiB per file and 4 GiB total are
accepted; the EXE has its separate 256 MiB limit. Optional mode limits every
path to 32 components. Verification streams 64 KiB chunks and checks exact
length and SHA-256. Read handles deny write/delete until invocation finishes;
retained directory handles deny ancestor rename/delete. With 64 entries and
the EXE, at most 2,145 pin handles are retained, plus the private directory and
one generated input handle.
This explicitly declared closure does not discover or authenticate every DLL
the Windows loader might resolve. Keep the installation trusted.

In this mode, an entire fixed argument `"{file:alias}"` expands to the pinned
absolute path. Set `"input_file":true` and use exactly one entire `"{input}"`
argument to pass a private `input.txt` containing the exact input UTF-8 bytes,
without a BOM or added newline. The private directory is pinned against rename;
the input is reopened without following reparse points, checked as a regular
file and compared byte-for-byte under its read-only pin before launch.
Stdin is then empty. Input remains bounded at
64 KiB. No caller-supplied argv or substring expansion is available. Without
these optional fields, fixed arguments and stdin retain their existing meaning.

For `memory_mib` above 1536, up to 6144, explicitly configure
`"memory_guard":{"admit_free_mib":3600,"min_free_mib":2290}` (example floors).
Both integer floors must be positive, ongoing no greater than admission, and
admission no greater than 1,048,576 MiB. The guard checks Windows physical
availability before pinning, during each streamed hash chunk, before creation,
before resume, at each 5 ms process wait, and at completion. Missing/invalid
counters or a floor breach fail closed. Admission is checked again immediately
before process creation. Polling observes samples; it cannot guarantee a reserve
between samples or constrain other processes. One optional supervised tool can
run at a time per host; a concurrent supervised call fails instead of queuing.
Supervised calls also acquire the nonblocking named mutex
`Local\FluxRLockedToolSupervisor-v1` before hashing and hold it through job exit
and pin release. Its scope is the same Windows session across host processes,
installations and state directories; other sessions remain outside this lock.
Contention, an inaccessible mutex or an abandoned owner fails the call. Existing
configs without the optional fields retain concurrent invocation and do not
acquire either supervision mutex.

Presence of `files`, `input_file` (including false), or `memory_guard` selects
the optional supervised result contract. Both output streams must be UTF-8;
invalid bytes produce `error`, rather than lossy text. Results additionally
contain `input_sha256` (exact input bytes), `config_sha256` (RFC 8785/JCS bytes
of the exact `runtime.tools.NAME` object, same encoding as `host jcs`), and
`min_available_memory_mib` (minimum sampled MiB, null without a memory guard).
Digests are lowercase SHA-256. Tool name, outer manifest and deadline are not
part of the config digest. By default, initial configuration, pin and admission
failures trap. Subsequent supervised startup/execution failures return `error`. Status remains
`ok`, `timeout` or `error`. In optional supervised mode the aggregate deadline includes executable and file
hashing, private input preparation, startup, execution and stream collection;
pinning deadline failures trap. Blocking OS file calls are checked before/after
chunks, not preempted by a separate thread. These services supervise trusted
native tools and do not qualify arbitrary-code isolation. Existing configs
retain the execution deadline starting after executable verification.

## Optional unavailability reporting

A supervised tool can set `"report_unavailable":true`. On Windows, after valid
configuration, a failure before any child is created returns exactly
`{"status":"unavailable"}`. This includes missing or invalid pins, admission
failure, supervision contention and startup preparation failure. No diagnostics,
streams, counters or digests accompany this status. It means no child was
created; it does not identify the cause or grant permission to retry.

The field must be Boolean; true requires supervision selected by `files`,
`input_file` or `memory_guard`. Omission or false preserves existing behavior.
Invalid configuration, invalid input/deadline and unsupported platforms still
trap. A successfully created suspended child already counts as launched. All
subsequent errors, timeouts, cleanup and successful results retain the existing
contract. The exact opt-in field is included in the config digest for ordinary
supervised results. Callers must handle `unavailable` explicitly.
