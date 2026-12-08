# Native frame preparation and commit

This contract covers the current optional `native-runtime` application loop.
It introduces no source, artifact, semantic, protocol or state-schema version.
Ordinary checked gameplay still uses the existing executable. Native capability
changes require a host build. FLX-012 and FLX-022 should reuse this boundary.

| Outcome | Logical frame | Effects | Error context |
| --- | --- | --- | --- |
| Preparation rejection | Previous state, geometry and geometry key retained; tick unchanged | No frame order, cue or draw dispatched; admission tokens dropped | `committed=false`, attempted `tick`, previous `committed_tick` when known |
| Commit success | Candidate state and geometry published once; tick incremented once | Each admitted intent dispatched once | Subsequent inspection sees the committed state |
| Effect failure after commit | Committed state, geometry and tick retained | Earlier effects remain emitted; later effects may be absent | `committed=true`, exact `committed_tick`, failing dispatch stage; terminal result, no automatic replay |

## Entry boundary and phases

Input sampling, window resize, service pumping, peer snapshots and
`app_peer_view`/`app_peer_failed` updates precede frame evaluation. They are
independently committed host events, including any service/network effects.
They are not undone if the later frame is rejected. Startup loop sounds and
resource preparation likewise precede this transaction.

The transaction starts at `app_frame`. It receives a clone of the recoverable
state value (shared checked collections remain reference counted). Evaluation
and decoding produce a candidate only. `app_geometry` builds candidate geometry
without replacing the live selection. `app_peer_order` evaluates against the
candidate state without publishing either its new state or order.

Preparation validates draw decoding, text, mesh indices, posed clips and floors,
field/grid indices, geometry textures, rigid/posed/sphere transforms, camera
parameters, and camera/earlier-placement dependencies for swarms. References are
checked against candidate geometry when replacing it. Device resource admission
reserves placement/contact vectors and loads materials, sphere/swarm resources and glyphs before any draw is queued.
Audio validates shape, levels, catalog membership and cue limits without playing
sounds. The peer intent reserves its one-slot queue last.

`frame_plan::PreparedFrame<R,A,P>::prepare` owns the candidate state, geometry key
and prepared render/audio/peer tokens. Dropping it cancels admission. Its
consuming `commit` publishes candidate geometry and state synchronously,
increments the tick, marks the error context committed, then dispatches peer,
audio and render in that order. No checked evaluation or async suspension occurs
inside publication. Dispatch closures are one-use; a returned error is terminal.
Preparation stages are `geometry_prepare`, `render_prepare`, `audio_prepare`, `peer_prepare`,
`peer_admission` and `vm` (with the failed export). Publication is `frame_commit`;
dispatch stages are `peer_dispatch`, `audio_dispatch`, `render_dispatch`.
Inspection/capture faults following dispatch retain the same commit information.

## Ownership and admission limits

`canvas::Prepared` owns decoded draws, validated transforms, resolved swarm
placement indices, glyph measurements, a pinned font and candidate geometry. It exclusively
borrows the exact mesh/texture catalog until dispatch consumes it. Replacing a
resource through that catalog during this interval is excluded by Rust borrowing.
`audio::PreparedMix` exclusively borrows its mixer. New asset publication must
occur before preparation or after plan consumption, or supply an owned immutable
resource generation with the same lifetime guarantee. Rechecking an index against
an independently mutable catalog at dispatch is insufficient.

Frames admit at most 32,768 draw commands and 1,024 audio cues, plus the existing
checked VM, geometry, GLB and swarm limits. An absent/disabled mixer has an empty
catalog: nonempty audio intents reject. Preparation may retain bounded warmed
resource caches after rejection; it does not change logical geometry or effect
queues. This is not a process memory quota or a recoverable out-of-memory promise.
Backend draw buffers are prepared by the existing host; native device allocation
and driver failures are outside the structural admission guarantee.

`Peer::reserve` holds the shared queue mutex through the short synchronous
remaining preparation/publication interval. The worker cannot invalidate the
accepting state or occupy the queue while reserved. Dropping the token leaves
the order untouched; consuming `OrderReservation::publish` publishes one order
and releases the lock. A busy, nonaccepting or failed peer rejects the entire
frame before commit. This replaces the earlier state-committing
`app_peer_rejected` fallback for an unavailable slot. Reserving queue space
guarantees local admission, not network delivery or peer processing. Subsequent
worker results remain independently committed peer events.

## Remaining effect guarantees and checks

The contract does not undo played audio, submitted graphics or network traffic.
Macroquad's sound/draw APIs expose no recoverable delivery result; the host does
not invent device acknowledgements. Returned native errors carry FLX-003's
`ApplicationError` context; panics, process abort and arbitrary driver failure
recovery are not promised. A failure after a first effect must never rerun the
whole frame. Async import should stage a resource generation and admit it here,
not add a second publication transaction.

`frame_plan_tests.rs` runs the actual canvas/audio validation and real peer
reservation decisions with counting external sinks. It covers successful and
rejected frames, each preparation and dispatch failure stage, cancellation and
512 alternating valid/invalid frames. The native opt-in test calls preparation,
commit and rendering for 12 alternating frames and checks bounded camera/contact,
state/key and tick contracts. The application executable regression checks the
new error phase and commit fields. No test requests or inspects an image.

```text
cargo test --locked --features native-runtime --lib native_runtime::
cargo test --locked --features native-runtime --test native_application_failures
cargo test --locked --features native-runtime --lib native_prepared_frames_render_and_reject_without_publishing -- --ignored --test-threads=1
cargo test --locked --features native-runtime --test native_application_failures -- --ignored --test-threads=1
```

Platform-specific execution receipts and the reviewed commit are retained by the
task integrator. Shared README/requirements/current-status reconciliation belongs
to FLX-032; this document specifies the implemented interface, not full product
qualification or another platform's validation.
