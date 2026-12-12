# Current-source edits v1

`structured::authoring::current` adapts current `fluxr 1` source to the existing
AH1 draft, `CheckedChange` composition and `VersionedSnapshot` candidate APIs.
It parses and checks in the already built executable. No edit operation invokes
Cargo/rustc, executes checked/native code or activates a module.

## Supported scope

Select an exact `collaboration::DeclarationKey` (receiver plus name) registered
as an exclusive collaboration target. Replace its complete tail with `ret EXPR`
or `do LOCALS COUNT STMT...`. The common `SourceDocument` parser handles decimal
floats (`1.25f`), `utf8` and arithmetic-update sugar. A body-only replacement
repeats the existing local declarations exactly. The separate implementation
operation can change locals and statements together. The parser supplies
original UTF-8 byte spans. Unchanged bytes, including native
items and whitespace outside replaced tails, survive the source round trip.

Function names, signatures, parameters, inputs, nominal schemas, declaration
order, native bytes and grants stay fixed throughout these operations. New native
service requirements or changed service signatures are unsupported. Removing a
call does not revoke the host's grants. A broader edit returns `unsupported_edit`
with `required_operation=replace_declaration_or_rebuild_host`. Unregistered declarations and reducer
targets are also outside this adapter. Empty/native-only programs have no
editable checked declaration.

## Replace one node

Call `draft.replace_node(&context, "add x y", "mul x y", &cancel)` to change
one complete expression or statement. The selector matches exact UTF-8 text
in the ticket's original function body, including internal whitespace. Omit
leading and trailing whitespace. An absent or ambiguous match returns
`source_conflict`. For repeated operands select a larger unique expression
or use `replace_body`. Synthetic children of arithmetic updates, grouped
calls and byte strings belong to their enclosing source node. Individual
bytes inside a literal cannot be selected.

The host splices only that node and verifies its boundary after reparsing.
Replacement text cannot consume the next expression or introduce a second
statement. Both original and resulting tails must fit 256 KiB. Normal body
checking, grant checks, read pins, cancellation and draft generation rules
apply. A node edit still writes its whole declaration for conflict detection.
Two agents editing different nodes of a single declaration may conflict.

For a small worker request, keep the full context on the host. Call
`draft.brief_context_json(&context, budget, &cancel)` or use the CLI option
`edit-context SOURCE DECLARATION_JSON --brief`. The output contains
`analysis_only`, the source identity (document label and exact revision) and
`declaration` with the original signature and body. It omits dependency and
binding details. The host still checks them during preparation. The view
fails if the whole declaration exceeds the output budget. Use the full
context when the worker needs the surrounding interfaces.

The CLI supports a read-only offline workflow. For example, with PowerShell
7 and a built CLI on PATH, use the digest from the exact inspected source.

```powershell
$file = 'benchmarks/unified-codes-v1/mix.after.fluxr'
$key = '{"receiver":null,"name":"mix"}'
$context = fluxr-cli edit-context $file $key --brief | ConvertFrom-Json
fluxr-cli edit-node $file $key $context.source.revision '["add x y","mul x y"]'
```

`edit-node` accepts a JSON array of two strings. It checks the lowercase
SHA-256 of the entire input before constructing a local draft and emits the
complete checked candidate on stdout. A stale digest fails without output.
The input file stays unchanged. A live host must use its retained context
and recheck authority at publication. Offline output carries no lease.

## Edit a block or change local storage

Use the declaration key and exact SHA-256 from the brief view. The optional
`--blocks` query reports blocks in parser preorder. Each row gives the start
byte, exclusive end byte and number of direct statements. The root is block
zero. An `if` visits its then block and descendants before the else block.
The inventory shows at most 128 blocks and sets `truncated` if more exist.
Rust callers can inspect all admitted `FunctionSource::blocks()` and each
block's `count_span()` and `statements()`.

```powershell
$file = 'tests/fixtures/edit_context_chain.fluxr'
$key = '{"name":"score"}'
$view = fluxr-cli edit-context $file $key --agent | ConvertFrom-Json
$pin = $view.source.revision
fluxr-cli edit-context $file $key --blocks $pin
fluxr-cli edit-structure $file $key $pin '{"insert":[0,1,"next n"]}'
```

Each command checks one operation against the original file and writes the
complete prepared source to stdout. The caller retains the file. The examples
below are independent alternatives on that same source.

| Edit JSON | CurrentDraft method | Meaning |
| --- | --- | --- |
| `{"insert":[0,1,"next n"]}` | `insert_statement` | Insert before statement 1. Use the statement count to append. |
| `{"delete":[0,1]}` | `delete_statement` | Remove the second statement. This example is rejected because the function loses its return. |
| `{"block":[0,["set n call step 1 x","ret n"]]}` | `replace_block` | Replace all direct statements of the root. |
| `{"body":"do @i n 2 set n add x 1 ret n"}` | `replace_body` | Replace the tail with unchanged local declarations. |
| `{"implementation":"ret x"}` | `replace_implementation` | Remove the local and replace the statements atomically. |

Positions are zero-based among direct authored statements. A sugar statement
occupies one position. Each supplied string must parse as one complete
statement without surrounding whitespace. The host writes the selected
block's count. A direct `ret` has a virtual root with one statement and no
count token. Editing that block materializes a `do` tail.

Only `replace_implementation` may change the local layout. For example, the
tail `do 1 sum int 3 set sum 0 while lt 0 x 2 bump sum x prev x ret sum`
introduces an accumulator for a function with one signed parameter `x` and a
signed result. Recheck the new revision after each edit. Every successful
fill invalidates earlier tickets. The checked change uses
`Edit::ReplaceImplementation` when the locals differ. Compiler reuse requires
the exact local layout and body. Conflicts still cover the whole declaration,
including edits that differ only in slot order.

## Expand a brief context

Start an agent with `edit-context SOURCE DECLARATION_JSON --agent`. This
returns the same declaration and exact source identity as `--brief`. The
command without options still emits the full context. Ask for additional
information only when an edit needs it.

```powershell
$file = 'tests/fixtures/edit_context_chain.fluxr'
$key = '{"name":"score"}'
$view = fluxr-cli edit-context $file $key --agent | ConvertFrom-Json
$pin = $view.source.revision
$query = '{"callables":[{"name":"step"}],"local_types":true}'
fluxr-cli edit-context $file $key --agent $pin $query
fluxr-cli edit-context $file $key --agent $pin '{"surrounding":{"name":"step"}}'
```

The selection is a JSON object. Omitted arrays are empty and `local_types`
defaults to false. Use exact names and a separate receiver for methods.

| Field | Requested information |
| --- | --- |
| `callables` | Signatures for declaration keys such as `{"name":"get","receiver":"Point"}` |
| `receivers` | Method signatures for the named receivers |
| `records`, `enums` | Named type definitions |
| `local_types` | Nominal types reachable from the target's bindings, result and inputs |
| `surrounding` | Exact checked source of one declaration identified by its key |

The [AC1 packet](agent-context-v1.md) carries the current scope and requested
signatures. Check `truncated` before relying on completeness. Reduce the
selection if the report exceeds the byte limit. The CLI limits selection JSON
to 16 KiB and uses the default query limits of 16 KiB and 128 items.
Unknown names, duplicate selectors and stale digests fail without a partial
reply. A failed digest check requires reading the updated source.

In a live host, call `draft.expand_context_json(&ticket, &selection, limits, &cancel)`
and keep the returned ticket for the next expansion or edit. It retains the
original reads and adds behavioral revisions covering the selected functions
and their transitive dependencies. Send only the report to the worker.
The host still validates the capture, generation, grants and checked candidate.
An offline CLI invocation reconstructs a read-only draft from the pinned file.
It cannot publish an edit or issue a live ticket.

## Ask for typed expression completions

Select one complete, unambiguous expression in the pinned declaration. The
checker gives its type, and the query looks for replacements of that type.
Use `--suggest` for a short list of checked examples. Use `--complete` to see
their origins, callable and operator shapes, operand types and parser budgets.

```powershell
$file = 'tests/fixtures/typed_holes.fluxr'
$key = '{"name":"scalar"}'
$view = fluxr-cli edit-context $file $key --agent | ConvertFrom-Json
$pin = $view.source.revision
$request = '{"before":"0","prefix":"c","candidates":["call offset 1 count","grid"]}'
fluxr-cli edit-context $file $key --suggest $pin $request
fluxr-cli edit-context $file $key --complete $pin $request
fluxr-cli edit-node $file $key $pin '["0","count"]'
```

The required `before` string uses the same whole-node selector as `edit-node`.
Statements and ambiguous expressions fail. The optional `prefix` filters
complete examples by their exact spelling. The optional `candidates` array
adds client examples to the search. Here `count` and `call offset 1 count`
both return an integer. The nested list `grid` does not fit.

The short response includes the source identity, expected type, `examples`,
`next` and `eos`. The full response gives `suggestions[].text` and
`prefix.next_characters` with `prefix.eos`. Each next character extends the
prefix toward a returned expression. A true `eos` means the current prefix
itself occurs in the examples. These are Unicode characters. Clients must
handle their own tokenizer boundaries. An empty set means the search found
no example. Legal expressions can be absent, even when `truncated` is false.
The result is always incomplete and `hard_mask` is always false.

Shapes describe argument obligations. They can still require operands,
including the receiver of a method. Only complete examples undergo the
ordinary checked replacement path. Type checking cannot establish intended
behavior, termination or freedom from runtime traps. No query executes the
program, expands grants or authorizes publication.

Use `CurrentDraft::complete_context_json` or `suggest_context_json` with
a retained context, a `CompletionRequest`, `QueryLimits` and cancellation.
Retain the returned context for the next edit, including reads of compatible
callees and their dependencies. Submit the chosen expression through
`replace_node`, then finish and prepare the candidate as usual.

The CLI accepts up to 16 KiB of request JSON. The Rust query allows up to
128 client examples, 4 KiB per example or prefix and 64 KiB of client
examples in total. The number of probes also depends on source size.
Check `truncated` before relying on which examples were examined. The full
response reports the remaining node and depth allowances from the parser.
Checker depth and instruction headroom can remain unknown. Admission still
applies all limits to the complete edit.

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
4. `replace_body(ticket, tail, cancel)` or `replace_node(ticket, before, after, cancel)` returns a new immutable draft. Obtain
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
