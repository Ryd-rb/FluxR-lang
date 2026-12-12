# Replaying task schedules locally

Use `fluxr::tasks::replay` to reproduce a coordinator decision on the
same checked program and fixture. A trace describes **logical order**.
It cannot recover operating system thread timing or demonstrate that all
possible interleavings work.

1. Prepare a fresh `LocalAdapter` with a pinned runtime, one owner, quotas,
   limits, world pins and initial memory, requests, ticket specifications
   and an optional independent checkpoint task. Keep the fixture local
   and the runtime fixed. Requests use the adapter's canonical serialization.
2. Create a `Recorder` with a nonsecret seed, starting clock and the adapter.
   Supply every choice explicitly through `apply(clock, action, &mut adapter)`.
   Clocks may repeat and must never decrease. The seed identifies the
   schedule that the caller generated. Replay consumes the actual choices.
3. Save `recorder.finish().encode()?`. The stored trace omits the fixture.
   Load it with `Trace::decode` and call `replay(&trace, &mut fresh_adapter)`.
   Use the same build and an independently initialized fixture. Discard
   the replay adapter on any error.

A control refusal such as exhausted capacity is a recordable outcome.
An invalid slot number, reused adapter or invalid trace is a harness
error. `Error::InitialIdentity` rejects a different fixture commitment.
`Error::Divergence` gives the first differing zero-based event and its
expected and observed digests. Check the fixture and preceding actions
before investigating the failing decision.

## Scheduling a failure

Assign short integer slots to requests, tasks, dispatch leases, tickets
and saved checkpoints. Submit an identical request twice to exercise
duplicate delivery. Split a dispatch into `Execute` and `Complete` to
cancel between them. `WorkerLost` drops the dispatch and its outstanding
proposal. An explicit `Expire` advances retention. A separate local task
can save, execute and restore checkpoint state across an interrupted
publication. A successful replay means the recorded outcomes matched,
including any failures.

Ticket actions use the existing reservation and cancellation rules.
They can record an unknown completion and a late discard. They never
start native work. Only private in-memory changes can be published by
the adapter. No external effect is executed, retried or undone.

## Size and trust

Version 1 uses little-endian fields, a 62-byte header, 53 bytes per
event and a 32-byte SHA-256 integrity footer. Decoding validates exact
length, version, slots, canonical fields, checksums and ordering.
The limits are 16,384 events (868,446 bytes), 64 slots per kind and
8 MiB of serialized initial fixture data. Control quotas and task limits
also apply.

Clocks, action codes, slots and seed are visible. Digests of identities
and outcomes can reveal equality or be guessed for low-entropy inputs.
Keep traces access-controlled. The checksum cannot authenticate a sender.
A trace confers no authority over a live coordinator.

## Measuring the cost

Run `cargo run --locked --release --example bench_task_replay -- 512`.
The example rotates an eight-event schedule across direct control,
observed adapter, recording and replay. It checks completion and
duplicate handling, trace equality and redaction. JSON columns give
per-schedule nanoseconds. Recording and replay include fresh adapter
construction. Encoding and decoding have separate columns. Direct
control uses a pre-encoded request. All arms reuse the installed module.
