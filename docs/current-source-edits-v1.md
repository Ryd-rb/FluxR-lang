# Current-source body edits v1 — FLX-010

`structured::authoring::current` adapts current `fluxr 1` source to the existing
AH1 draft, `CheckedChange` composition and `VersionedSnapshot` candidate APIs.
It parses and checks in the already built executable. No edit operation invokes
Cargo/rustc, executes checked/native code or activates a module.

## Supported scope

Select an exact `collaboration::DeclarationKey` (receiver plus name) registered
as an exclusive collaboration target. Replace its complete tail with `ret EXPR`
or `do LOCALS COUNT STMT...`. The common `SourceDocument` parser handles decimal
floats (`1.25f`), `utf8` and arithmetic-update sugar. A `do` replacement repeats
the existing local declarations exactly. The parser supplies original UTF-8 byte
spans; callers never calculate edit offsets. Unchanged bytes, including native
items and whitespace outside replaced tails, survive the source round trip.

Names, signatures, parameters, locals, inputs, nominal schemas, declaration
order, native bytes and grants cannot change through this operation. New native
service requirements or changed service signatures are unsupported. Removing a
call does not revoke the host's grants. A broader edit returns `unsupported_edit`
with `required_operation=replace_declaration_or_rebuild_host`; this release does
not implement that broader operation. Unregistered declarations and reducer
targets are also outside this adapter. Empty/native-only programs have no
editable checked declaration.

## Host and agent sequence

1. The host captures its `VersionedProgram` under its publication lock and
   retains its admitted source and native/compiler pins. Build `SourcePins`
   from that admitted `SourceDocument`, actual compiler producer digest and
   buffer version. Never derive expected pins from the incoming edit request.
2. Outside the lock, call `CurrentSource::open(capture, text, pins, cancel)`.
   It checks exact source/native pins and canonical checked identity against
   the capture. `inspect` returns a bounded declaration inventory.
3. Call `begin(keys)` to create an ordinary AH1 draft with selected holes.
   `context(binding, key, additional_reads, limits, cancel)` returns a retained
   ticket. The JSON report repeats source identity, target/body revision,
   compiler/draft binding, snapshot, epoch and complete behavioral read pins.
   AH1 packet truncation, omitted original body and inventory truncation are
   explicit. Omitted context is never evidence that a dependency is unchanged.
4. `replace_body(ticket, tail, cancel)` returns a new immutable draft. Obtain
   fresh contexts after every fill because the AH1 generation changes.
   `finish(author)` refuses unresolved holes, performs full-module admission,
   and produces one atomic, deterministically identified `CheckedChange`.
5. `CurrentSource::prepare(proposals, cancel)` uses
   `VersionedSnapshot::prepare_checked` for same-base composition. It returns a
   `PreparedEdit`: opaque `VersionedCandidate`, checked source and bounded
   `PreparationReport`. Check accepted and rejected proposal IDs; preparation
   does not imply publication, game correctness or successful tests.

Read protection includes the original target's transitive call closure, explicit
additional reads and compiler-resolved newly introduced calls (including paths
through unregistered helpers). These pins are retained independently of the
display budget. Independent bodies may compose; overlapping different semantic
writes reject all competing proposals. Identical semantic writes follow legacy
composition rules and use the lexicographically smallest accepted tail spelling
for a deterministic source round trip. A protected dependency writer rejects
the reader's entire proposal. A multi-target proposal may update its own mutually
dependent bodies atomically. All composed source is reparsed, fully checked and
compared to the candidate's canonical checked bytes and unchanged native digest.

## Reports, bounds and recovery

Reports use `fluxr-current-edits-v1`, existing collaboration revisions in hex,
FLX-009 `SourceIdentity`/`Diagnostic`, and FLX-001 canonical decimal strings for
wire epochs, buffer versions and draft generations. AH1/FSM/FA1 encodings and
their serializers are unchanged. This is a local preparation/report profile,
not an extension to runtime control v1 or a new world/version registry.

Failures distinguish `syntax`, `type`, `stale_identity`, `source_conflict`,
`dependency_conflict`, `unsupported_edit`, `publication_conflict`, `unresolved`,
`cancelled`, `output_limit`, `resource_limit` and `invalid_request`. Checked
rejections retain original-source FLX-009 locations; conflicts have no fabricated
source location. `EditFailure::publication` translates a failed host activation
to the report category without retrying it.

Current document input remains bounded by the frontend's 8 MiB limit; an edit
tail is at most 256 KiB. Drafts select 1–512 bodies, additional read roots at most
512, batches 1–1024 proposals with at most 8 MiB aggregate tail bytes, and AH1
and collaboration enforce their existing node/instruction/serialization limits.
JSON output is bounded before append to 64 KiB. A complete report that cannot fit
fails explicitly; it never silently drops pins or conflict decisions.
Cancellation is cooperative at preparation phase boundaries. It does not
preempt a parser/checker invocation or revoke an already returned candidate;
the host must recheck cancellation at its publication boundary.

On source/dependency conflict, retain the reasons, refresh from the current host
source/capture, inspect new contexts and submit a new checked proposal. On stale
buffer/draft/compiler/source/epoch or publication conflict, recapture and prepare
again. Do not copy invented revision numbers into a ticket or automatically
rebase a proposal.

## FLX-018 handoff and executable example

`PreparedEdit::into_parts()` transfers the **existing opaque**
`VersionedCandidate`, exact source and report together to the trusted coordinator.
Retain them together in its bounded candidate store; JSON is not an activation
capability. FLX-018 supplies host-issued candidate IDs and world `CodeRevision`
context, cancellation/test policy, safe points, state coupling and final native
binding checks. It must use `VersionedProgram::activate` on that candidate and
publish source/state coherently only after success. Authority, stale epochs and
ABA remain checked by VersionedProgram. Preparation never refreshes its capture.

The source edit API has no activation method. No complete game host or world
publication claim follows from these local checks. Standalone release-repository
parity and publication remain with the pack integrator.

One-time build (external target, at most two Cargo jobs):

```powershell
$env:CARGO_BUILD_JOBS='2'
$env:CARGO_TARGET_DIR='C:\external\fluxr-root-target'
cargo build --locked --example current_source_edit --bin fluxr-cli
```

Then run the prebuilt programs directly, without Cargo/rustc:

```powershell
& "$env:CARGO_TARGET_DIR\debug\fluxr-cli.exe" edit-context examples/current_source_edit.fluxr '{"receiver":null,"name":"score"}'
& "$env:CARGO_TARGET_DIR\debug\examples\current_source_edit.exe"
```

`edit-context` is bounded offline inspection of one file in a fresh local program.
Its JSON is analysis-only and cannot be submitted as a live host's retained
ticket. Persistent agents use the library API in that host. The example is an
executable JSON-lines client/host sequence: inspect, acquire contexts, submit
competing body edits, handle source conflict, explicitly publish one chosen
proposal in a stateless demonstration host, observe a stale-epoch publication
conflict, refresh from host-issued context and prepare again. The last candidate
remains unactivated. No offsets or declaration revision values are invented.

`tests/current_source_edits.rs` covers these contracts, legacy equivalence,
deterministic concurrency, atomicity, identity failures, capability protection,
no native callbacks during preparation, source round trips and output limits.
Tests are semantic/state assertions and contain no image automation.
