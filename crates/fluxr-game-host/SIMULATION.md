# Fixed simulation and replay v1

This host has one fixed 60 Hz simulation path for primitive checked games, with
headless validation or real rendering. [PHYSICS.md](PHYSICS.md) defines native
physics; [PUBLICATION.md](PUBLICATION.md) defines safe-point code changes.
Checkpoint migration, experiment isolation and an agent transport remain
separate downstream work. Windows x64 debug and release execution are qualification
targets for FLX-014; task evidence states which commands actually ran. No visual,
cross-platform, graphics determinism or physics determinism claim follows.

## In-process ownership and boundaries

Use `Host::load_seeded(path, nonzero_u64)`, then
`Simulation::new(&mut game, Configuration)`. `load` preserves default seed 1.
Initialization also uses that staged seed. A simulation exclusively borrows the
existing `Game` root and retained `PreparedGame`; no module lookup, recompilation,
window or device creation occurs inside the tick core. `Effects::headless()`
calls primitive structural validation only. `Effects::rendered()` requires an
already existing main-thread graphics context and reserves renderer admission
before committing, then dispatches the one-use token after commit.

`step(&[InputSnapshot], &mut Effects)` is synchronous and commits individual ticks.
When it returns, no tick is in flight: `world().pin()`, `world().state()`, `clock()`,
`input()`, `rng()`, `event_cursor()`, `is_closed()` and `provenance()` describe one
committed boundary. FLX-018/019/020 can drop the simulation borrow at that boundary,
operate on the existing `Game` generation through their own full-pin root-swap
interfaces, then construct a simulation from the retained/current generation.
Resumption preserves world tick, RNG, inputs, event cursor and close state;
presentation cache and real-time debt are disposable. Configuration is bound to
the world on first attachment (advancing freshness revision) and cannot silently
change on resumption. This exposes a boundary, not an implementation of those
downstream publication, migration, snapshot or physics features.

`pause(true)` clears presentation debt. Real-time advancement while paused does
no simulation work. Explicit `step` and `replay` remain available while paused.
`reset()` reruns the retained initializer with the original seed and zero input,
then atomically resets gameplay, logical tick, RNG, input, event cursor and close
state. It preserves the pause flag and advances state revision, so old candidates
stay stale. Session/world IDs, resource handles and incarnations are never rewound.
It is a fresh deterministic start, not rollback of emitted external effects.

## Clock, input and ordering

The exact clock is `(committed_tick, 60)`; tick N receives time N/60 and delta
1/60. No presentation delta or wall clock enters gameplay. Optional checked
clock bindings round this rational time once to binary32; `Tick` likewise rounds
to binary32 and is not an exact large-counter API. Use the integer clock for
exact counters.

`InputSnapshot` supplies four binary32 axis bit patterns, complete 64-bit held,
pressed and released masks, absolute pointer and relative motion bit patterns,
up to 64 named integer actions, and up to 64 sequenced boundary events. All
input floats must be finite. Names are 1..64 ASCII alphanumeric/underscore/hyphen.
Actions use sorted unique names. Events retain supplied order and require
strictly increasing nonzero sequence IDs across committed ticks. Their cursor
advances only at commit. Readiness that affects future simulation must be
recorded as CPU-semantic boundary input; GPU readiness is never simulation input.
This primitive profile has no asynchronous producer or readiness-dependent service.

Every replay snapshot declares exactly one tick. Edges must equal transitions
from the previous committed held mask. Replay never samples or merges physical
input; the lazy `input::authoritative` collector boundary is covered by mutation
checks. Live mode samples held state at tick boundaries, recomputes edges from
committed state, and delivers edges/motion/events on only the first catch-up tick.
Sub-tick press/release activity between native samples is not an event queue.

The generated FLX-013 `game_input_snapshot` ABI remains four floats. Pinned
`Configuration.bindings` selects four channels from axes, held/pressed/released
bits, pointer/motion, named actions, tick, seconds or fixed delta. Default live
bindings are `[D-A, W-S, 0, 0]`. This permits complete recorded input without
changing the released generated ABI; it does not expose an unlimited checked
input record. Boundary events are retained for downstream service consumption;
this profile does not advertise `game_events_take` or invent another checked ABI.

There is one explicit gameplay RNG stream, `fluxr-game-xorshift64-13-7-17-v1`,
exposed through the existing generated `game_random_next` service. Starting from
nonzero u64 seed, apply `x ^= x << 13`, `x ^= x >> 7`, `x ^= x << 17` with u64
wrapping, returning the new state. Input and RNG share the 256-native-call tick
budget. Each attempt starts a private service proposal from committed RNG state;
only a successful world commit consumes randomness. Presentation owns no
simulation RNG. Physics and future independent streams require pinned descriptors
and inclusion in the complete staged root and semantic projection.

## Admission, overload and partial failures

A step admits at most 256 ticks and at most 16,000,000 reserved instructions and
16,000,000 reserved cells in aggregate, using manifest per-tick ceilings; native
work is at most 256 calls per tick. The entire input sequence and aggregate
reservation are checked before the first tick. Admission refusal runs no tick.
Each tick then evaluates the retained export with manifest VM budgets, validates
all draw intents, checks the complete captured `WorldPin`, and commits gameplay,
clock, input/event cursor, RNG and close state in one root update.

`StepReceipt` contains requested/completed tick counts, last committed tick,
per-commit pins, semantic hashes, validated draw intents/counts and close observations, plus
the first fault. A failed precommit tick retains all its prior semantic state;
earlier successful ticks remain committed. A postcommit device dispatch failure
counts its tick as completed and sets `fault.committed=true`; never replay that
tick to retry delivery. Rendered receipts record the actual camera observation;
headless receipts use null. Draw intents retain the already bounded frame Value
graph through shared ownership. Future control endpoints must additionally reserve
their negotiated response byte budget before serializing these diagnostic receipts.
Closing before all explicitly requested ticks returns
`closed` with exact partial progress rather than silently truncating replay.

Real-time catch-up is separate: elapsed presentation time is clamped to 250 ms,
at most eight ticks run per presentation, and whole excess debt is discarded and
reported as `discarded_tick_units` (one nanosecond times 60). Fractional debt is
retained. A live game close ends catch-up normally, with the completed count and
close flag. Real-time faults remain terminal to the native loop. Exact replay
does not use this accumulator or discard requested ticks. `present()` redraws
only the last committed scene and cannot advance time, input or RNG.

## Trace, provenance and semantic identity

`replay::Trace` is strict JSON schema `fluxr-tick-trace-v1`: `schema`,
`provenance`, `inputs`. `Trace::read` bounds files to 2 MiB, rejects duplicate or
unknown fields/actions, and validates all snapshots. Traces have the same
256-tick and aggregate work bounds as a step. `Simulation::replay` validates all
provenance and requires an initial or explicitly reset state before executing.
`validate_replay` supports a presenter that streams individual ticks only after
whole-trace admission. Receipt origins always keep their actual world/session.

Provenance pins runtime build-input identity, target, checked numeric descriptor,
the pinned Rapier physics profile, host/game ABI/native identity, complete source revision, exact
asset catalog digest, reachable state descriptor/schema and explicit entity-reference paths, configuration, per-tick
budgets, seed, RNG descriptor and semantic hash version. Runtime identity covers
root/entry/host Rust source, manifests, locks, generated API descriptor, build
script, rustc identity, target, profile, optimization/debug and Rust flags. It is
a build-input identity, not an executable-byte digest or hostile attestation.
Retain an executable digest separately for delivery qualification. Changed source,
assets, budgets or unsupported provenance reject explicitly before replay ticks;
the CLI validates before opening a replay window. The bundle loader's admitted
initializer precedes this comparison and uses only bounded staged services.

`fluxr-semantic-state-v2` hashes domain/length-framed fields with SHA-256:
provenance, integer tick, RNG, event cursor, close flag, authored Value with declared entity cells projected to logical IDs,
complete native physics semantic state, complete last input, and the `unit-box` logical binding/catalog identity. Values encode
distinct tags for unit/bool/i64/u64/f32/record/variant/list; lengths and integers
are little-endian u64 (i64 signed bytes), f32 is its exact four-byte encoding,
record/list order is declared order and variants include tag/payload-presence.
Signed zero and checked NaN encodings are preserved. Provenance/input use fixed
struct-field JSON order and sorted action names, with integer float bit patterns.
This is a new domain codec; released FluxR artifact readers/encodings are untouched.

Presentation draws, device/audio timing and handles, wall/session/world identity,
freshness revisions and pause/debt are excluded from semantic hashes. The explicit logical-ID remapping is `replay::logical_resources(game)`:
`unit-box -> fresh arena handle` and `entity-N -> current entity handle`.
Manifests list the entity-bearing state cells with `state_entities`; only those
paths are projected to logical IDs. Zero denotes an empty reference. Repeated
worlds and restored/forked native resources may have different safe tokens and
equal semantic hashes. Ordinary authored uints are never guessed to be handles.
`replay::remap_state` applies the explicit snapshot/fork translation to these
same paths atomically. See PHYSICS.md for full solver snapshot coverage and
trusted process-local payload limits.

## Reproducible entry points

Build using this crate's lock graph and an external Cargo target. Obtain a trace
through `Provenance::for_game`/`Simulation::provenance` plus recorded snapshots;
the integration fixtures retain concrete manifests, sources, traces and logs
under external `FLUXR_GAME_TEST_ROOT`.

```text
fluxr-game-host --headless GAME.json TRACE.json
fluxr-game-host --replay GAME.json TRACE.json --render-every 1
fluxr-game-host --replay GAME.json TRACE.json --render-every 3
fluxr-game-host --replay GAME.json TRACE.json --render-every 8
```

`--headless` branches before `Window::from_config` and never initializes a window,
GPU or audio context. It records validated effect intent counts and semantic
receipts, including the actual validated commands. Rendering uses the same ticks
with presentation at declared cadence.
The existing positional-manifest CLI now drives fixed ticks via bounded live
catch-up, while the separate legacy native application loop is unchanged.

```text
cargo test --locked --manifest-path crates/fluxr-game-host/Cargo.toml -- --nocapture --test-threads=1
cargo test --locked --manifest-path crates/fluxr-game-host/Cargo.toml --test fixed_step prebuilt_rendered_trace_matches_headless_at_multiple_rates -- --ignored --exact --nocapture --test-threads=1
cargo test --locked --release --manifest-path crates/fluxr-game-host/Cargo.toml --test fixed_step matched_release_host_step_baseline -- --ignored --exact --nocapture --test-threads=1
```

The last check compares the accepted direct prepared/validated host loop and
fixed simulation on the same source, inputs, seed, target and profile, checking
equal authored state. It separates load/build from execution and reports receipt
overhead with the fixed path. It is a reproducible host baseline, not a Rust
gameplay control or broad performance claim. Tests use independent held/edge/time
assertions and a literal RNG witness. Task-local mutation evidence substitutes a
wall-clock channel and physical-input merge and requires executed assertion
failures, then restores source. No automated images or visual metadata are used.
