# Continuous runtime publication

`fluxr::runtime::ContinuousRuntime` is an optional Rust owner for a local
core runtime. Use it when old calls must finish while a host replaces
code and an associated immutable byte payload. It preserves the checked
interface. The existing `Runtime`, control protocol, task executor and
game-host publisher retain their own policies.

## Publish and roll back

```rust
use fluxr::runtime::{ContinuousRuntime, HandoffConfig, RuntimeConfig, Value};

let host = ContinuousRuntime::with_config(
    RuntimeConfig::default(), HandoffConfig::default()
).unwrap();
let v1 = "fluxr 1\npub score 0 int ret 7";
let v2 = "fluxr 1\npub score 0 int ret 8";
let initial = host.prepare("app", None, v1, vec![7]).unwrap();
let first = host.publish(initial).unwrap();
let old = host.capture(&first).unwrap();
let update = host.prepare("app", Some(first.clone()), v2, vec![8]).unwrap();
let second = host.publish(update).unwrap();
let active = host.capture(&second).unwrap();
let receipt = active.call("score", &[], &[], Default::default());
assert_eq!(receipt.executed.as_ref(), Some(&second));
assert_eq!(receipt.result.unwrap().value, Value::I64(8));
assert_eq!(active.state(), &[8]);

let restored = host.rollback(&second, &old).unwrap();
assert!(restored.revision > second.revision);
assert_eq!(restored.source_sha256, first.source_sha256);
assert_eq!(host.capture(&restored).unwrap().state(), &[7]);
drop((active, old));
assert_eq!(host.collect().unwrap().retained_generations, 1);
```

Clone the owner to share it across threads. Register trusted host services
through `register_host`. The owner retains its private runtime. Call
`current(name)` and `capture(&pin)` to admit work against an exact active
revision. If a replacement wins between those calls, capture fails. Only
retry a new lookup when the application permits execution on newer code.

The host validates its own state format, migrations and application
requirements before publication. For example, enforce any applicable
[composition obligations](composition.md) in the authoring publisher.
The state payload is opaque. Pass any required VM inputs and arguments
explicitly. A pin pairs the immutable bytes with that exact revision.
No automatic mapping, side effect transaction or state migration is
implied.

## Resource ownership

Preparation reserves one staging slot and compiles outside the publication
lock. Dropping the candidate releases the slot. The owner accepts at most
256 exports per module and prepares pure export entry points before
admission. Host-service calls use the portable host route. Publication
rechecks the owner, full expected pin and runtime interface and service
requirements. A failed stage or publication leaves the current generation
active. Rollback revalidates the target under the same owner and module
and issues a fresh revision. A rollback can invalidate a staged candidate.
It cannot undo externally visible effects.

Use `HandoffConfig` to choose these bounds.

| Setting | Meaning |
| --- | --- |
| `max_generations` | Active and retired generations plus the staged candidate across the owner. Reserve space for both an old and a new generation during replacement. |
| `max_code_bytes` | Source bytes, canonical encoded module bytes and emitted native body bytes. |
| `max_state_bytes` | Immutable state payload bytes across generations and staging. |
| `max_calls` | Synchronous calls that have entered and have yet to return. |
| `drain_timeout` | Time after retirement when a retained pin stops admitting new calls. Zero denies them immediately. |

The accounting is conservative for rollback. Shared payloads are charged
again for the new generation. `collect()` reports native bytes as a subset
of accounted code. Initial staging reserves source and state. Full admission
checks the compiled sizes before the candidate can publish. Compiler work
in progress, mapping slack, unwind data, allocator overhead, scratch
workspaces, host allocations and caller-owned results are outside these
logical byte budgets. Process memory needs its own headroom.

Drop old pins promptly and call `collect()` to release retired generations.
On backpressure, release unnecessary pins and finish outstanding calls
before retrying. Expiration does not revoke a rollback handle or interrupt
a callback. Keep physical work charged until the call returns. Host
services need their own deadlines. A service that starts asynchronous
work must track that work independently.

## Reproduce the local measurements

Run `cargo run --locked --release --features typed-jit --example bench_handoff -- 32`.
The example alternates four blocks each of existing `stage_generation`
and continuous replacement. Both exercise the same changing code,
a 4 KiB state payload and a stable reader. The control keeps state in
the caller. Each writer starts a wave with one independent reader call.
The benchmark verifies every revision, value and route. Simultaneous
starts do not guarantee lock contention.

Samples report elapsed nanoseconds for preparation or staging,
publication, first calls and the complete update through those calls.
Existing staging performs its own publication. Zero in its separate
publication column means that interval is included in staging. The
continuous publication column measures the full synchronous publish
operation. It is an upper bound on time spent holding its lock.
Net heap deltas use a counting allocator. They exclude the preallocated
sample vectors and include instrumentation overhead.

A separate trial holds a local callback across two publications, failed
staging, rollback and an immediate drain deadline. It checks refusal at
capacity, a late result on the original revision, a single service entry
and stale publication after a competing rollback. Drain time starts when
the gate opens and ends after the worker joins and retired code is
collected. These measurements do not establish hard real-time guarantees.
