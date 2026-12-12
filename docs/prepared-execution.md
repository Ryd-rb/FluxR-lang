# Prepared execution and native tiers

The optional `typed-jit` feature executes checked typed plans on Linux GNU
x86-64 and Windows x86-64. Linux uses the System V ABI; Windows uses its native
ABI and executable-memory owner. Default builds and unsupported targets retain
the portable evaluator. Source semantics and portable artifact bytes are shared
across these routes. Generated machine code is owned by the current process and
is not a portable artifact.

## Prepare once, invoke with checked inputs

```rust
use fluxr::structured::{Limits, SourceDocument, Value, Workspace};

fn prepared_example() -> Result<(), fluxr::Error> {
    let document = SourceDocument::parse(
        "fluxr 1\npub calc 2 x int y int int ret rem add mul x y 17 997"
    )?;
    let module = document.compile()?;
    let call = module.prepare_call("calc")?;
    let mut workspace = Workspace::default();
    let (result, route) = call.run_with_route(
        &[], &[Value::I64(11), Value::I64(7)], Limits::default(), &mut workspace
    );
    assert_eq!(result?, Value::I64(94));
    println!("{route:?}");
    Ok(())
}
```

`PreparedCall` borrows one immutable `Module`, resolves its export and native
cache once, and retains that revision. It cannot be rebound to another module,
a stale export index or a caller-supplied code pointer. `run`, `run_with` and
`run_with_route` preserve input/argument checks and logical limits. The caller
owns the workspace and input/result storage.

Preparation can compile and allocate. A prepared invocation does not start new
compilation, but portable fallback, record construction, error strings and
workspace growth can still allocate. A prepared call is therefore not an
allocation-free or real-time guarantee. The runtime's revision-owning snapshots
provide a separate live-publication interface; see
[the runtime guide](unified-runtime-v1.md).

## Bind a binary unsigned export

For repeated calls without snapshot inputs, use
`let call = module.bind_u64_binary("run", generation)?;` on an export taking
two `u64` arguments and returning one `u64`. A missing export or signature
mismatch fails at bind time. The handle borrows the immutable module and
any eligible compiled body. It shares code across callers. Give each
concurrent or nested call its own workspace.

`call.run_with_route(x, y, limits, current_generation, &cancel, &mut workspace)`
returns a checked result and route. The host serializes revision publication
and supplies the current generation. A stale generation takes precedence
over cancellation. The call checks the `AtomicBool` once at entry with
acquire ordering. Cancellation during evaluation takes effect on the next
entry. Both rejections return `FLX-CHECK` and the convenience route
`Portable` without executing either tier. A native decline, including a
tight budget or trap, replays the original portable call to preserve exact
errors. Use `run_portable_with` with the same arguments for a portable
control. `code_bytes()` counts the borrowed native body only, excluding
mapping slack and unwind data.

Run `cargo run --locked --release --features typed-jit --example bench_bound_scalar -- 50000 18`
to compare prepared, bound, portable and Rust paths for division, remainder
and GCD. Each batch checks routes and checksums, rotating all six arms.
The Rust controls model successful calls and check budget thresholds. They
omit FluxR error construction. The prepared arm receives prepacked values.
First binding includes any lazy compilation for a new module in the same
process. Measurement triples record elapsed nanoseconds, Rust allocator
requests and requested bytes. They exclude direct OS mappings. Divide batch
times by iterations for amortized cost. Separate single-call samples include
timer overhead and can fall below the clock resolution.

## Execute an atomic unsigned batch

Use `module.bind_u64_binary_batch("run", generation)?` for the same binary
unsigned signature. Exports that reach host services are rejected. A batch
binding owns its eligible compiled loop and borrows the module. Binding
prepares no scalar code page. Reuse the binding and a `BatchWorkspace`
across calls, and give concurrent calls separate workspaces.

`run_with_route(x, y, output, limits, current_generation, &cancel, &mut workspace)`
takes two contiguous `&[u64]` inputs and a same-length `&mut [u64]` output.
The inputs may overlap. The exclusive output borrow rules out aliasing either
input. Checks run in this order.

1. Verify the generation and sample cancellation at entry as for a scalar.
2. Verify equal lengths and reserve `len * limits.per_row.instructions`
   with checked arithmetic. This must fit both `BatchLimits::total_instructions`
   and 67,108,864 instructions. Each row has its own instruction, cell and
   frame limits. The row cap is 65,536. With default limits the reservation
   permits 1,342 rows. A smaller per-row budget can admit larger batches.
3. Execute in index order into private staging, up to 512 KiB of row data
   plus separate portable workspace. Copy to output only on complete success.

Inspect `BatchOutcome.result`. A `BatchError` gives the first failed zero-based
row and original error. Rejections before evaluation have no row. Every
failure preserves the caller's entire output. Empty batches succeed after
the entry checks. Cancellation arriving during execution applies on the next
call. Use smaller batches to bound the interval between checks.

Eligible straight-line, call-free scalar plans enter one native loop. The
loop returns the index of the first declined row. Replay starts there with
the original per-row budget to recover exact diagnostics. The speculative
row can therefore cost one extra row of physical work. Unsupported plans and
insufficient native ceilings use the portable evaluator. A completed native
batch reports `TypedJit`. A failed row that required replay reports
`Portable` with `native_crossings == 1`. A skipped native entry reports zero
crossings. Use `run_portable_with` for the same publication contract with
the portable evaluator throughout.

Run `cargo run --locked --release --features typed-jit --example bench_bound_batch -- 20 8192`
for rotated measurements at 0 through 1024 rows, including a middle trap
and short fuel. Times are nanoseconds per measurement. Divide warm totals by
`repeats` for latency per batch. For first-use cost add source compilation,
binding and the first call. The benchmark counts Rust allocator requests and
bytes alongside time. Every arm stages and copies output. The batch packing
arm also splits interleaved pairs into two reusable vectors on every call.
Row loops freeze the cancellation decision at batch entry. The checked Rust
arm reports the same failure index without creating a FluxR diagnostic.
Only the batch API counts physical native crossings. Scalar counts are
successful native completions.

## Vectorize checked unsigned addition

On the same batch binding, use `run_simd_with_route` to opt in to four
checked additions at a time. This requires an exact unsigned `x + y`,
at least four rows, a prepared batch plan with sufficient limits and
runtime AVX2 support. The supported targets are x86-64 Windows and
x86-64 GNU/Linux with `typed-jit`. The inputs can overlap and need no
alignment beyond that of `u64`. A final one to three rows execute
individually.

```rust
use fluxr::structured::{BatchLimits, BatchWorkspace, Module};
use std::sync::atomic::AtomicBool;

let module = Module::compile_compact("v2 (pub add (x:u64 y:u64) u64 = (+ x y))").unwrap();
let add = module.bind_u64_binary_batch("add", 17).unwrap();
let mut ws = BatchWorkspace::default();
let mut output = [0; 5];
let call = add.run_simd_with_route(
    &[1, 2, 3, 4, 5], &[7; 5], &mut output, BatchLimits::default(),
    17, &AtomicBool::new(false), &mut ws,
);
call.batch.result.unwrap();
assert_eq!(output, [8, 9, 10, 11, 12]);
```

The same entry checks, per-row limits and total reservation apply.
Within a group, up to three later additions may be computed privately
before the earliest overflow is selected. Only that row needs portable
replay for its checked diagnostic. Every failure leaves output unchanged.

Inspect `simd_crossings` for precompiled vector entries and `simd_refusal`
for the reason a call declined or replayed. A vector success reports
`batch.route == ExecutionRoute::PrecompiledScan`. Only generated code
counts toward `batch.native_crossings`. If vector execution is unavailable,
the ordinary scalar batch route remains available. Use `run_with_route`
to skip vector dispatch or `run_portable_with` to skip both native paths.

Run `cargo run --locked --release --features typed-jit --example bench_batch_simd -- 24 16384`.
The example rotates scalar and vector batches and checked Rust equivalents
at 17 lengths, including short inputs and tails. Both packed arms split
pairs into reusable input buffers on each invocation. Only the two
`rust_kernel` controls omit admission and final publication. Divide warm
nanoseconds by `repeat` for time per batch. For first use add compilation,
binding and first invocation. Binding retains the same scalar code page
regardless of dispatch. The AVX2 routine is compiled into the binary.
The development checks ran on Windows x86-64 on an AMD Ryzen AI Z2
Extreme with AVX2 detected. The portable build exercised the disabled
path. Other CPUs and operating systems need separate qualification.
Measure with the intended lengths and input layout before opting in.

## Fuse two batch stages

Use `Module::bind_u64_binary_pipeline(first, second, generation)` when
the only observable result is the complete array of
`second(first(x[i], y[i]), z[i])`. Both exports must be pure unsigned
binary functions with no host inputs. The pipeline samples cancellation
once for the whole operation. Keep separate calls when a host needs to
observe the intermediate, check cancellation between stages, stop early
or invoke an effectful callback.

```rust
use fluxr::structured::{BatchLimits, Module, PipelineWorkspace};
use std::sync::atomic::AtomicBool;

let module = Module::compile_compact(
    "v2 (pub first (x:u64 y:u64) u64 = (+ x y)) (pub second (x:u64 y:u64) u64 = (+ x y))"
).unwrap();
let pipeline = module.bind_u64_binary_pipeline("first", "second", 17).unwrap();
let mut workspace = PipelineWorkspace::default();
let cancel = AtomicBool::new(false);
let mut output = [0; 3];
let result = pipeline.run_with_route(
    &[1, 2, 3], &[4, 5, 6], &[7, 8, 9], &mut output,
    [BatchLimits::default(); 2], 17, &cancel, &mut workspace,
);
result.result.unwrap();
assert_eq!(output, [12, 15, 18]);
```

The two inputs of each stage follow the same forward row order. All
three input slices can overlap one another. The exclusive output slice
must be disjoint. All lengths must match. Before executing, the host
checks generation, entry cancellation, the 65,536-row ceiling, each
stage's reservation and the combined ceiling of 67,108,864 instructions.
Each stage keeps its own instruction, cell and frame budgets per row.
Empty input needs no native entry.

Only two exact checked additions qualify for the fused loop. On success
it crosses into native code once, stages final values privately and
copies them into the output. This saves one intermediate `u64` array
and its write and read, or 16 bytes of logical traffic per row. Actual
memory traffic also depends on the processor and cache. Inspect
`scratch_capacity()` and `intermediate_capacity()` in elements. An
unfused call can leave a retained intermediate in a reused workspace.

A native overflow triggers portable replay from the beginning. All rows
of stage zero have priority over every row of stage one. For example, a
stage-zero overflow at row 5 outranks a stage-one overflow at row 0.
Speculation plus replay can therefore use up to twice the combined
instruction reservation. `PipelineError` carries a zero-based stage and
row for evaluation failures. No failure publishes partial output.

Use `preparation_refusal()` to inspect static eligibility. Other pure
binary exports use the portable path. `fusion_refusal` on a call also
distinguishes insufficient native limits, native failure, admission
rejection and the explicit portable control `run_unfused_with`. Inspect
`native_crossings` separately from the route that produced the result.

Run `cargo run --locked --release --features typed-jit --example bench_batch_fusion -- 24 16384`
on a supported host. The benchmark rotates checked Rust, two existing
native batches, portable evaluation, the fused loop and a version
that packs interleaved triples into reusable arrays. Each measurement
contains nanoseconds, Rust allocation count and requested bytes.
Binding includes validation and code preparation. Divide warm totals
by the recorded repeat count for the time per batch. The separate
batch control has two entry checks with cancellation held false.

## Choose preparation by expected reuse

`fluxr::structured::tiering::TieredCall` is an opt-in, serialized owner for
one export. It keeps a portable evaluator and can privately prepare one
typed candidate. Existing module and prepared-call defaults are unchanged.
The host controls when to spend time compiling and when to invoke. The
[wordcode process prototype](wordcode-tiering.md) has a separate lifecycle.

1. Construct `TieredCall::new(module, export, pin, mode, max_code_bytes)`
   with an `Arc<Module>`. Supply a trusted `TierPin { generation, revision }`
   and serialize publication with calls. Each successful `replace` requires
   a strictly greater pair, ordered by generation first. This also applies
   if the source is unchanged. An invalid replacement preserves the target.
2. Call `consider(&costs, expected_remaining)` with measurements for this
   pin, export, machine and workload. Use nanoseconds per call for portable
   and warm execution, plus frequency-weighted fallback and contention costs.
   Include fallback once. Set the extra fallback estimate to zero if the
   warm measurement already includes representative declines.
3. If the decision is `Queued`, call `prepare_pending(&cancel)` when the host
   can afford synchronous compilation. No background task is started.
   Cancellation is checked before and after compilation. A compiler already
   running finishes before its resources can be released. A failed or
   unsupported candidate leaves portable evaluation available.
4. Call `run_with(inputs, arguments, limits, current_pin, &cancel, &mut workspace)`.
   A matching ready candidate becomes active at an invocation boundary after
   pin, cancellation and arity checks. A stale completion cannot enter a
   replacement. Inspect the result and attribution, including any portable
   replay. Use `discard_pending()` to explicitly retire a pending slot.

| Mode | Admission |
| --- | --- |
| Portable | Skip preparation, including previously cached native entries. |
| Eager | Request preparation regardless of predicted savings, subject to pin, slot and budget checks. |
| Adaptive | Prepare only when per-call savings are positive and total projected savings strictly exceed preparation cost. |

For positive net savings `s`, the first profitable call count is
`floor(preparation_ns / s) + 1`. The host supplies the forecast. A busy
slot cannot queue another revision. An attempt consumes the opportunity
for this target until a replacement or explicit mode change. Superseded
pending code stays charged until retirement. The configurable cap applies
to emitted body bytes held by this owner, up to 16 MiB. Zero disables
preparation. Compiler scratch, mapping slack, unwind data and any unrelated
module caches lie outside this cap. Use `resources()` for current reservations
and `stats()` for preparations, activations and discarded work.

Run `cargo run --locked --release --features typed-jit --example bench_tiering -- 18`
on a supported x86-64 target. It reports offline calibration separately
from six rotated traces. Each replay includes fresh source compilation,
publication decisions, calls, error replay and retirement. Eager preparation
precedes the first result. Adaptive mode returns one portable result before
considering the remaining calls. The rapid replacement trace deliberately
overestimates reuse. Times include work that becomes stale. The Rust controls
measure checked arithmetic and value adaptation separately from the policy.
Their triples contain elapsed nanoseconds, Rust allocator requests and
requested bytes.

## Specialize a recurring divisor

`Module::bind_guarded_u64_division` accepts only an exact unsigned
`x / y` export with two arguments and no host inputs. The host chooses
a policy and explicitly requests a variant after successful observations.
For a power of two, the typed JIT can emit an unsigned right shift with
a constant shift count. Measure the complete checked call before enabling
this optimization. A short run or frequent misses can cost more than a
generic binding.

```rust
use fluxr::structured::{
    Limits, Module, Workspace,
    guarded::{GuardPolicy, GuardPrepareStatus, GuardRoute},
    tiering::TierPin,
};
use std::sync::atomic::AtomicBool;

let module = Module::compile_compact("v2 (pub run (x:u64 y:u64) u64 = (/ x y))").unwrap();
let pin = TierPin { generation: 1, revision: 3 };
let policy = GuardPolicy {
    min_observations: 8, max_variants: 2,
    max_preparations: 8, max_code_bytes: 4096,
};
let mut bound = module.bind_guarded_u64_division("run", pin, policy).unwrap();
let cancel = AtomicBool::new(false);
let mut ws = Workspace::default();
for x in 41..49 {
    let (value, _) = bound.run_with_route(x, 8, Limits::default(), pin, &cancel, &mut ws);
    assert_eq!(value.unwrap(), x / 8);
}
let built = bound.prepare_divisor(8, pin, &cancel);
let (value, route) = bound.run_with_route(99, 8, Limits::default(), pin, &cancel, &mut ws);
assert_eq!(value.unwrap(), 12);
assert_eq!(route == GuardRoute::GuardHit, built.status == GuardPrepareStatus::Ready);
```

Serialize calls and replacement with the host's authoritative generation
and revision. A stale pin or cancellation rejects entry. The divisor
and resource checks precede specialized execution. Misses take the
ordinary bound path once. It preserves portable diagnostics for zero,
insufficient budgets and other declines. Use the returned `GuardRoute`
to distinguish a hit, generic JIT completion, portable execution and
entry rejection. Calls never trigger variant compilation.

A binding owns a FIFO of at most 16 active variants. Each divisor can
consume one preparation attempt per revision, with at most 64 total.
`prepare_divisor` runs synchronously. Cancellation is checked before
and after compilation. A failed or cancelled build cannot evict an active
variant. One unpublished candidate can temporarily coexist with the
active variants. All emitted variant bodies must fit under the configured
cap of at most 16 MiB. Leave spare capacity or use `evict_divisor`
before compiling. An evicted divisor cannot be prepared again on that
revision. Use `replace` with a strictly increasing generation/revision
pair to validate a new export and retire all previous variants.

`resources()` separates specialized body bytes from the generic code
borrowed from the module. Those figures exclude mapping granularity,
unwind data and compiler scratch space. `stats()` tracks hits, misses,
rejections, preparation time and discarded code. Without a supported
typed JIT the same checked binding uses the portable path and cannot
produce a variant.

Run the [division benchmark](../examples/bench_guarded_division.rs)
on a supported typed-JIT host.

```sh
cargo run --locked --release --features typed-jit --example bench_guarded_division -- 28 32768
```

The two arguments select rounds and calls per trace. Each round observes
eight examples before preparation, then rotates seven controls over five
held-out traces. Each cost triple gives total nanoseconds, Rust allocation
requests and requested bytes. Timed loops include input selection, result
folding and FluxR route checks. Rust controls use the same shift guard and
model failures with `None`. FluxR also constructs diagnostic details on
errors, which matters on the zero-divisor trace. There is no input packing.

## Route attribution and fallback

Attribution belongs to each invocation, without global mutable counters.
`TypedJit` identifies a successful generated-machine-code result;
`PrecompiledScan` identifies a borrowed binary32 or signed integer list scan.
`NativeScalar` identifies the Windows scalar tier. A declined native invocation
replays the portable evaluator and reports `Portable`, including its precise
error. Feature enablement, successful preparation or `prepare_native` alone
cannot establish that a call executed natively.

The native path reads an isolated snapshot and publishes only a successful
result. It may conservatively decline after partial computation; portable replay
then applies the original charges and determines the first error. Speculation
is restricted to code without externally visible effects. Effectful host calls
stay on the checked host-service VM path so that fallback cannot duplicate a
callback's effects.

Successful native calls can return before portable scratch cleanup. Portable
calls and declines clear retained scratch values on success and failure. Reuse a
workspace across both kinds of outcome when checking changes to these paths.

## Admitted plans and resource semantics

The general typed JIT and Rust AOT emitter admit checked signed `i64`, booleans,
scalar `u64` addition, subtraction, multiplication, division, remainder and
equality/ordering comparisons, Boolean negation,
small flat signed records, supported branches/loops and bounded acyclic calls.
Unsigned bitwise operations and records with unsigned
fields remain outside this native subset. Binary32 arithmetic, nested collections,
recursive calls, tensors, ML and DSP are not implied. A float-list scan is a
separate specialization.

Unsigned constants, inputs, arguments, locals, calls and results preserve all
64 bits in the existing raw `i64` lane ABI, with exact `Value::U64` boundary tags.
An internal unsigned operation distinguishes carry, borrow and full-product
overflow from signed overflow. Unsigned comparisons use the full `u64` order,
including values at and above `2^63`; Boolean results retain their own tag.
Generated Rust uses the corresponding `u64::checked_*` operation before
returning raw result bits. The JIT checks the divisor before unsigned
division and remainder. Zero declines to the portable evaluator for exact
first-error ordering. The signed minimum divided by minus one has no unsigned
counterpart. Boolean `not` lowers to equality with false and keeps the original
unary charge. This allows the unchanged [GCD loop](../examples/cookbook/gcd.fluxr)
to use the typed JIT. The canonical module/artifact encodings and AOT
identity derivation are unchanged. Previously admitted signed/Boolean programs
retain their exact emitted Rust bytes.

The dedicated `tests/jit_unsigned.rs` suite compares edge cases with independent
Rust operations, requires actual `TypedJit` results on supported feature/target
combinations, and executes checked-in generated Rust fixtures with per-call
`AheadOfTime` witnesses. It covers exact and insufficient fuel/cell/frame limits,
first-error competition, malformed tags, branches/calls/loops and preserved
fallbacks. A preparation success or a portable result cannot satisfy a native
success assertion. These scalar checks do not complete R10; strict-f32, scalar
collections, broader backend selection and full target qualification stay open.
The Windows scalar leaf emitter retains precedence where its subset applies.

To measure these two arithmetic operations, run the matched release probe.

```sh
cargo run --release --locked --features typed-jit --example bench_unsigned_jit -- --division --iterations 300000 --samples 9
```

Each sample compiles a fresh module, times preparation separately, validates
and warms every successful row, then rotates the checked Rust kernel, checked
Rust host and prepared FluxR lanes. The probe checks every timed invocation's
route and the batch checksum. The default probe keeps its six-operation v1
report. The division probe uses `fluxr-unsigned-division-probe-v1`. Copy the
same probe into a pre-extension checkout and use `--division-baseline` there
to require prepared portable execution and record portable timing keys.
Compare identical inputs, checksums, profiles and hardware. Report the median
of batch means separately from preparation and individual-call percentiles.

Checked VM instructions lower to typed blocks with explicit local reads/writes,
calls, branches and resource charges. Current bounds include 512 expanded
operations, eight native call-depth levels, 32 boundary lanes and four fields in
an admitted flat record. Operand stacks crossing unsupported block boundaries
cause a decline. Must-initialization analysis intersects predecessor facts,
includes loop entry edges and observes statement order; uncertain loads and
record updates retain guards. It does not change dynamic uninitialized-read
behavior or introduce an independent semantic IR.

### Short-circuit expressions

The typed JIT can carry scalar operands across a branch. For example, the
[guarded division](../examples/cookbook/guarded_division.fluxr) evaluates
the quotient only for nonzero denominators. Each incoming edge must supply
the same number and types of operands in the same order. The verifier
distinguishes Boolean, signed and unsigned lanes before lowering them to
machine registers. A join can carry at most 32 scalar lanes. Record
operands carried across a join retain portable evaluation because a field
count alone cannot prove the declared record type. Eligible record locals
and return values remain supported. AOT and batch admission stay unchanged.

A plan with such joins uses dynamic metering. Only the selected path
consumes fuel and cells. A conservative frame check can still send the call
to the portable evaluator. A live arithmetic trap replays there for the
original error and source location. Host-service calls use the portable host
interface. `PreparedCall::code_bytes()` reports emitted typed JIT body bytes,
excluding unwind data and mapping slack. Other tiers report zero.

Run `cargo run --release --locked --features typed-jit --example bench_cookbook_routes -- 16 64`
to inspect each cookbook row's route, fallback reason and native attempts.
The benchmark validates all rows, then times complete sweeps of successes
separately from expected errors. It alternates portable and prepared arms,
checks each prepared route and rechecks results after each pair. Divide
elapsed nanoseconds and allocator totals by `calls_per_sample` for per-call
cost. Use `bench_cookbook` for the matched Rust controls and repeated cold
preparation costs.

### Resource admission

The planner checks boundary shape and maximum frame depth before entry.
Straight-line plans can use a static resource bound. The typed JIT also computes
a conservative ceiling for eligible acyclic graphs without carried operands during
preparation. It adds each block's charges and every call occurrence, memoizes
shared successors, and takes the maximum fuel and cell totals independently
across alternatives. Checked addition, cycle detection and the existing Plan
size/depth limits bound this analysis. Frame setup is charged once per call;
each record update still reserves the full flat-record copy.

When that ceiling fits the invocation's limits, the generated JIT kernel omits
per-block resource debits. A limit below either ceiling declines before native
entry, even if the selected path would be cheaper; portable replay can still
succeed at that path's exact budget. Cycles, looping callees and unrepresentable
ceilings keep dynamic metering. Arithmetic and uncertain-initialization guards
remain in place. This admission change is confined to the JIT's owned plan;
shared AOT lowering, emitted Rust fixtures and the released AOT binding identity
retain their original metering contract.

For dynamically metered plans, the emitter combines charges along exact
straight-line regions. Function entry and every conditional successor start a
region. Any cycle consisting only of unconditional jumps retains a metered
entry. Following unconditional edges stops at the next region entry or a
conditional/return exit; checked addition computes the exact fuel/cell sum.
An unconditional suffix shared by two predecessors can belong to both regions,
but each executed path reserves that suffix once. Each callee retains its own
charges. No maximum over untaken branch arms is introduced, so exact-budget
loop calls retain their native eligibility.

Every executed prefix is funded before it runs, and a completed path pays the
same total as the original block schedule. An arithmetic trap, uninitialized
read or failed region reservation declines to the original portable evaluator,
which preserves the exact first error. This is safe only for the existing
effect-free native subset; host callbacks are still excluded. Overflow or an
unsupported graph retains the old per-block schedule. The analysis stays within
the existing 512-operation Plan bound and changes only JIT emission, leaving
shared Plan data, AOT output and portable artifacts unchanged.

The region tests independently compare every enumerated path prefix and
complete path against the original block charges, including shared suffixes,
nested and irreducible loops, and unconditional cycles. Public-API tests cover
exact-budget native success, nested/called/early-return loops, competing traps,
record ownership and copy costs, frame limits and extreme iteration counts.
The expanded fragment corpus measures five loop success-path shapes: nested
loops, branches, acyclic helpers inside loops, looping callees and record
updates. Budget and trap stress tests remain separate.

This design uses the general observation that repeated fuel instrumentation
has execution cost, documented by [Wasmtime's fuel configuration](https://docs.wasmtime.dev/api/wasmtime/struct.Config.html#method.consume_fuel).
FluxR retains its own exact first-trap and resource contract through bounded,
effect-free speculation and portable replay. It does not adopt epoch timing or
relaxed trap accounting. Benchmark interpretation follows the repeated-build
and repeated-process guidance in [Kalibera and Jones, *Rigorous Benchmarking in
Reasonable Time*](https://kar.kent.ac.uk/33611/); local empirical percentiles
remain observations rather than population-tail guarantees.

Signed division/remainder hazards, checked overflow, short-circuiting and the
first observable trap remain authoritative. Native admission can reserve more
than a path actually needs: an early-return path may succeed with one frame in
the portable evaluator even when native entry requires the call graph's larger
maximum. Such a native decline must preserve the successful portable result.

Fixed-bound signed-only exports with at most four combined host-input and
argument lanes use a scalar JIT entry. Checked values travel as four `i64`
arguments, with unused lanes set to zero, followed by one result pointer and a
status return. This removes the generated kernel's input-buffer loads and the
larger output scratch buffer. The entry is selected only after the full fuel,
cell and maximum-frame ceiling is known; every invocation still checks exact
input/argument counts, all signed tags and those limits before entering code.
Arithmetic guards and portable replay retain the first-error contract.

Fixed-bound boundaries containing Boolean or unsigned inputs, arguments or
results use a separate tagged scalar owner when all boundary values are `i64`,
`u64` or `bool` and the combined input/argument count is at most four. Its
admission checks each declared tag before packing: Boolean lanes receive only
canonical `0` or `1`, signed lanes accept only `Value::I64`, and unsigned lanes
accept only `Value::U64`. The checked result type selects the returned value
tag. Boolean identity/equality, signed and unsigned predicates, unsigned checked
arithmetic and mixed scalar branches use this entry when their Plan is eligible.
Short-circuit joins use the metered entry. Signed-only calls keep their
original owner and packing path.

Both scalar entries use the platform's System V or Win64 calling convention,
including Win64's stack placement of the fifth argument. They are process-owned
JIT code, not public callable pointers or serialized ABIs. Records, larger
boundaries and dynamically metered loops retain the existing lane-buffer entry.
The register-entry optimization preserves AOT output for previously admitted
programs and the released AOT binding identity contract. The scalar-entry
regression suite covers zero through four lanes,
every host-input/argument partition, the five-lane generic boundary, malformed
values, exact/short resource limits and retained portable error order. Tagged
scalar regressions additionally cover every Boolean/signed lane mask and
input/argument partition, both result tags, both Boolean values, wrong-tag
replay, conservative branch ceilings and skipped or competing traps. The
dedicated unsigned suite adds mixed signed/unsigned/Boolean tags, full-width
unsigned results and the generated AOT controls described above.

Signed scalar, tagged scalar, small-buffer and wide-buffer code have distinct
owned variants chosen during preparation. A scalar owner retains its admission
record and registered page; a generic owner retains the full boundary and
registered page. The small
and wide dispatch arms select their fixed buffer capacity directly. Scalar
argument/result scratch remains in the scalar call, so a generic call does not
reserve it or test an optional scalar admission. These internal ownership choices
do not change the generated signatures, the registered page lifetime, boundary
validation, portable replay, or the public route names.

Generated Rust AOT uses the same checked blocks. `emit-native-structured` emits
an eligible export, and preparation binds its kernel to canonical module bytes,
export and ABI version. The unified application builder additionally binds the
checked source and installed revision. Body edits rebuild native caches even
when a caller's checked body is reused. Unsupported AOT shapes retain an
explicit VM route in a compiled application.

## Boundary lanes and ownership

The signed/record ABI uses fixed lane offsets in checked Rust buffers, bounded
input and result arrays, fuel/cell arguments and a status result. Host inputs and
arguments are packed from separate slices while retaining contiguous lane order.
A one-based origin lane identifies an original host record; a different marker
identifies a newly written record. Returning an unchanged admitted record clones
its existing `Arc` and preserves allocation identity. A write constructs an
independently owned result.

The specialized packer for an export with no host inputs and two arguments—a
one-field signed record and a signed integer—checks exact tags and field count,
then writes origin, field and scalar into three lanes. Other shapes use the
general packer. Arity, malformed tags, unused lanes, exact/short limits and
returned ownership remain part of the boundary contract.

A prepared binary32 scan is limited to a checked body that directly loads one
`[f32]` argument or input, applies `minidx` and returns its `u64` result. It borrows
the admitted list and uses the portable strict-comparison loop. For length `n`
and `s` export slots, success requires one frame, `n + s + 3` cells and `n + 3`
fuel. Admission reserves wrapper, element, frame, slot and result cells plus all
scan fuel before comparison. One fallible strict-comparison pass checks each
element's tag while computing a candidate minimum. A malformed tag discards
that candidate and replays the portable path to retain its exact failure order;
no partial result escapes. The portable evaluator uses the same comparison loop
after its ordinary value admission. Selection uses integer ordering of IEEE
binary32 encodings, with unordered NaNs and equal signed zeros handled
explicitly. Pairs retain source-order selection; NaN/zero checks are needed only
when a raw ordering key could replace the current minimum. Every element tag is
still checked. It executes no floating comparison on a signaling NaN and does not
depend on the host's denormal/flush-to-zero modes. See
[the semantic guide](current-semantics.md) for NaN, signed-zero and tie rules.

### Borrowed integer list scans

Preparation recognizes the exact checked loops in
[list sum](../examples/cookbook/list_sum.fluxr) and
[membership](../examples/cookbook/list_contains.fluxr). Both visit the
last element first. The scan borrows the list for one invocation and keeps
no element pointers. A hit stops the search. Every list element still needs
a valid signed integer tag, including elements beyond a hit. Sum uses
checked addition in that same reverse order. A decline replays the original
evaluator to locate the first failure. Other loop layouts retain their
ordinary evaluation paths.

The following exact costs include boundary checks, one frame and the result.
For a list of length `n`, let `k` be the misses before the first hit in reverse
order. The logical copy charge for the first pop remains part of the limit
even when the borrowed scan avoids allocating a copy.

| Successful scan | Instructions | Cells |
| --- | --- | --- |
| Sum | `11*n + 8` | `2*n + 5` |
| No match | `11*n + 6` | `2*n + 6` |
| Immediate match | 11 | `n + 6` |
| Match after one or more misses | `11*(k+1)` | `2*n + 6` |

Use `prepared.run_with_cancel_at_entry(inputs, arguments, limits, &cancel, &mut workspace)`
for cooperative cancellation. An already set flag rejects the call before
evaluation, with no route and zero native attempts. Cancellation after this
check has no effect on work already running. Existing invocations keep their
original behavior.

Run `cargo run --locked --release --features typed-jit --example bench_list_scans -- 20`
for limits, hit positions, preparation time, allocator traffic and a separate
cost for packing signed integers into FluxR values. Each timed arm uses
the reported call count. The Rust kernel works on unboxed integers. The
checked Rust adapter validates values and successful budget boundaries.
Precompiled scans reuse Rust code and report zero generated JIT body bytes.

## Executable-memory ownership

On Linux, the publisher accepts only internally emitted, verified,
relocation-free code. It rejects unavailable or unsafe personality queries and
`READ_IMPLIES_EXEC`. It allocates a private read/write mapping, constructs code
and call-frame information, and changes the mapping to read/execute before
publication. Code and unwind bytes share a bounded 16 KiB allocation; a writable
executable mapping is not published. Gimli emits System V `.eh_frame` at the
actual address. Libgcc registers it after publication and deregisters it before
the owner releases the mapping. Borrowed calls cannot outlive the owner.

Windows uses owned read/execute memory and registered Win64 unwind information.
External relocations and unexpected trap metadata are rejected. These are
bounded native backends with a trusted checker, code generator and operating
system. Memory-permission and FDE tests do not establish hostile-candidate
isolation, all profiler/signal stack-walking behavior, universal unwind safety
or a hard process-memory quota.

## Verification and measurement

Use an external Cargo target directory and the pinned toolchain. The focused
checks and matched benchmark are:

```sh
cargo test --locked --release --features typed-jit --test jit_independent -- --nocapture
cargo test --locked --release --features typed-jit --test jit_acyclic
cargo test --locked --release --features typed-jit --test jit_scalar_abi
cargo test --locked --release --features typed-jit --test jit_scan
cargo test --locked --release --features typed-jit --example bench_typed
cargo run --locked --release --features typed-jit --example bench_jit
python3 -B tools/bench_tokens.py --manifest benchmarks/jit-v12.toml
```

Set `CARGO_TARGET_DIR` as described in [integration](integration.md). Sustained
qualification should use the [resource coordinator](resource-safety-v1.md).
A successful cross-target build is separate from actual execution on that target.

The JIT benchmark checks 2,048 fixed generated rows per workload against checked
Rust and the portable VM, verifies routes, and records 31 rotating-order rounds
of 8,192 consumed-result calls. The four workloads cover arithmetic, a branch
tree, inlined calls and a bounded loop. Report compilation, cold preparation,
cached preparation, first call, destruction and warm execution separately.

Raw Rust kernels exclude host admission. The Rust host control matches the timed
success domain under a sufficient checked ceiling; low-budget error behavior is
checked independently. Warm execution p0 through p100 and p99.9 values describe
batch-average call times, not individual-call tail latency. Lifecycle
distributions measure one phase operation per observation. All raw samples,
sample counts and observation units are retained. The 31 batch observations and
eleven lifecycle observations make p99.9 equal to the observed maximum; they do
not provide a precise population-tail estimate. Process RSS includes host and compiler
storage. Paired diagnostic controls can overlap in setup and result handling;
their differences must not be summed into a purported instruction-level cost.

`benchmarks/jit-v12.toml` is a compatibility-named measurement catalog. Its token
counting does not change executable admission through the frozen
`benchmarks/cases.toml` corpus. Count whitespace, punctuation, wire quoting,
bindings and context explicitly. The Rust-performance and 10%-source-token
objectives require qualified results; no fixed speed ratio is guaranteed.

### Validate a benchmark report

The retained report validator checks the exact Linux x86-64 checked-integer
benchmark contract against source fixtures in this repository:

```sh
cargo run --locked --release --features typed-jit --example bench_jit > ../fluxr-jit-report.json
python3 -B tools/jit_performance_contract.py ../fluxr-jit-report.json
```

An optional `--repository /absolute/source/root` selects another fixture root.
The CLI returns the derived JSON summary with exit code zero when consistent;
invalid input returns a JSON error on standard error and a nonzero exit code.
Input is bounded to 1 MiB. The released `fluxr-jit-performance-v12` label is the
report schema and remains unchanged. Current reports carry the additive
`nearest-rank-all-percentiles-v1` distribution contract, with complete integer
percentiles, p99.9, sample counts and phase-specific observation units. Legacy
reports without that marker remain supported: the validator derives the same
complete distributions directly from their retained raw samples. Existing
`p50_ns` retains its upper-middle definition if an even number of rounds is
requested; the new complete percentile array always uses nearest rank. The
required 31-round contract has no median-definition difference.

Admission requires all four workload/source pairs, the five exact routes
`rust_checked_kernel`, `rust_checked_host`, `portable`, `named_native` and
`prepared_native`, and 2,048 validation calls attributed exclusively to
`TypedJit` for each workload. Warm observations must contain 31 rounds of 8,192
calls with the declared five-route rotating order. Each of `source_compile`,
`cold_prepare`, `first_call`, `cached_prepare` and `module_drop` must have eleven
observations. The validator rejects duplicate JSON fields, wrong source hashes,
missing routes/phases, nonfinite or nonpositive observations and summaries that
do not match the raw samples. It also rejects nonfinite or underflowed derived
ratios. The numerical profile must be strict checked signed `i64`, with telemetry
off and the typed-JIT feature enabled.

The derived summary retains complete warm/lifecycle distributions and compares
every empirical rank and reported percentile of prepared execution against the
portable route, named native entry and matched sufficient-budget Rust host
control. A median improvement cannot hide a worse maximum or an intermediate
rank. The isolated Rust kernel distribution remains separately labeled because
it excludes host admission; it is not treated as an equivalent host API. Supplied
complete-distribution fields are recomputed and checked, including their exact
phase units. An unknown, partial or inconsistent distribution contract fails.

This validates report consistency and fixture binding. A passing summary is not
proof that the reported execution occurred, a new performance measurement, a
timing-target pass, an arbitrary-code sandbox or a result for another platform.
The synthetic validator tests exercise admission only.

### Matched-comparison protocol

Compare the portable route, ordinary named native entry, prepared native entry,
an equivalent checked Rust kernel and a Rust host boundary where implemented.
Bind source identity and paths, toolchain and dependency-lock hashes, OS/CPU and
architecture, features, optimization/codegen settings, instrumentation, workload
seeds and the actual execution route. Use the same machine, release settings,
input distribution and functionality. Every integer arm must use checked
arithmetic; match argument validation, resource obligations and strict float
policy, or label the precise non-equivalence.

Attest the native route before timing. Consume `black_box` inputs and outputs,
exclude logging from hot loops, and exclude warmup while recording it separately.
Retain failed and declined attempts. Repeat with the same source/configuration
and a fixed resource queue. Separate source parsing/checking, code generation,
permission/unwind publication, first call, warm calls, decline/replay, reload
and retained-old-owner costs.

Preserve raw samples and order, iterations/checksums, p50/p95 with minimum and
maximum, CPU and elapsed time, peak RSS, target/dependency size and generated
code/mapping bytes when available. Report per-workload Rust ratios. Estimate
break-even call counts from measured additional cold cost and per-call savings
only when the warm saving is positive. Preparing an immutable call is not
dynamic profile-guided optimization or on-stack replacement; total application
cost includes compilation as well as invocation.

Include .NET only when a matched candidate was actually acquired and executed.
Record `dotnet --info`, executable hash, `TargetFramework`, SDK pin, GC mode and
the values of `DOTNET_TieredCompilation`, `DOTNET_TieredPGO`,
`DOTNET_TC_QuickJit`, `DOTNET_TC_QuickJitForLoops` and `DOTNET_ReadyToRun`.
Require evidence of optimized-tier warmup, checked C# arithmetic and equivalent
first-failure/resource semantics, or state the differences explicitly. Missing
comparisons and measurements remain incomplete; they are not zero or passed.

Further tiering/feedback work requires a demonstrated dispatch or code-quality
cost, bounded instrumentation/code retention and validated state transfer,
cancellation, retry and rollback. Effect-aware transforms require an explicit
pure/effect distinction and rule-specific differential or formal validation of
first traps and logical charges; an unknown result cannot qualify a transform.
Boundary specialization must retain type checks, caps, original record identity
and copy-on-write behavior and be measured across the full matched host path.

To force portable behavior, disable `typed-jit` or call `run_portable_with`.
Retire borrowed prepared handles before releasing their modules. Wider native
subsets, adaptive tiering, cancellation of compilation, persistent code caches,
cache eviction, other platforms and live-agent qualification retain their
explicit implementation and acceptance gates in [requirements](requirements.json)
and [current status](current-status.md).
