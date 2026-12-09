# Development overlay protocol v2

This contract defines development-only request, report, receipt and capability
messages. Native file sessions and the loopback browser bridge use the shared
contract. Each host advertises the payloads and controls it supports.
[Native delivery](development-overlay-native-v2.md) · [Browser adapter](../tools/dev-overlay/README.md)

The structural schema is
[`schemas/development-overlay-v2.json`](../schemas/development-overlay-v2.json).
Valid examples and deliberately invalid structural fixtures are under
[`schemas/fixtures/development-overlay-v2`](../schemas/fixtures/development-overlay-v2).

## Version selection and compatibility

V1 remains the default. A caller must explicitly select v2 through a host's
supported negotiation path before submitting a v2 envelope. A v2 schema tag on
the legacy inbox must never silently select v2, nor be treated as v1 source.
Hosts must reject unsupported versions explicitly. A capabilities response lists
`versions: [1, 2]` for this contract; advertising it is not itself opt-in.

Existing v1 report JSON and `accepted`/`error`/`next_file` receipts retain their
released reader/writer contract. Legacy previews remain **unpinned**: there is
no invented expected generation or implicit state fence for a v1 request. V2's
revision and retry guarantees apply only to negotiated v2 sessions. Hosts serving
both versions must distinguish the selected protocol before interpreting input.

This development transport version is separate from FluxR source notation,
checked semantics, canonical artifacts and runtime publication versions. Existing
source readers and artifact encodings remain unchanged.

## Envelope and identities

Each message is one JSON object. Its required `schema` is exactly one of:

- `fluxr-development-request-v2`
- `fluxr-development-report-v2`
- `fluxr-development-receipt-v2`
- `fluxr-development-capabilities-v2`

Every declared field is required, including nullable fields. V2 envelopes,
`CodePin`, state-policy objects and `Problem` reject unknown fields. The nested
v1 annotation, its region, components and events remain extensible for existing
v1 metadata. Extension metadata is still subject to the total message byte bound.

`session`, `candidate`, `module`, `host`, `state_revision` and `presentation`
identities are nonempty strings of at most 256 UTF-8 bytes when nonnull. A host
issues these identities from its admitted running state. The agent echoes them;
inventing a string, digest or generation does not establish authority.

`report`, `attempt` and code `generation` are JSON integers from 1 through
9,007,199,254,740,991 inclusive. Zero, fractions and values outside the exact
JavaScript integer range reject. Counters do not wrap or saturate into a reusable
identity. Exhaustion requires an explicit failure and a fresh host-issued session.
Attempts are monotonic across the entire session, including different reports.

`CodePin` contains exactly `generation`, `source_sha256`, `native_digest` and
`compiler_sha256`. Each digest is 64 lowercase hexadecimal characters. Hosts map
these fields to their actual admitted source snapshot, native binding, compiler
producer and code generation. These transport fields describe retained pins;
they do not replace the existing canonical source identity or compiler checks.

JSON is never an opaque activation capability. Hosts retain the actual checked
candidate and use their existing publication boundary, including the applicable
export, signature, capability, cancellation, state and frame checks. See
[`current-source-edits-v1.md`](current-source-edits-v1.md) for the existing
source/candidate handoff and publication authority.

## Requests and state policy

A request has `schema`, `session`, `report`, `attempt`, `candidate`, `module`,
`expected_code`, `state`, `payload_format`, `payload` and `payload_sha256`.
`expected_code` is the complete host-issued `CodePin` from the admitted base.
The host must recheck it at publication, under its existing synchronization.

The payload format is one of:

| Format | Module | Payload |
| --- | --- | --- |
| `module_source` | A host-issued module ID, or null for a complete program without a named bundle module | Complete source for the module/program identified by the host report |
| `game_edit` | Null | The existing checked game edit request serialized as text |
| `scene_source` | Null | Complete scene source accepted by that host's checked editor |

A Win32 bundle adapter must require its actual module ID and compare it to its
own report. Allowing null for a complete canvas program does not relax that
host-specific admission rule. A format unsupported by the host returns
`unsupported`; the host must not reinterpret it as another payload format.

`payload` contains 1–1,048,576 UTF-8 bytes. `payload_sha256` is SHA-256 over those
exact bytes after JSON string decoding. Do not trim source, remove a BOM,
normalize newlines or reserialize an embedded game-edit JSON string before
checking this digest. Such transformations would describe a different payload.
The payload parser and checker still validate the decoded instructions.

The two closed state-policy shapes are:

```json
{"policy":"code_independent"}
```

```json
{"policy":"exact_state","state_revision":"host-issued-state-id"}
```

`code_independent` makes no exact state revision assertion. It does not grant
state mutation or bypass host safety checks. `exact_state` requires the actual
host-issued state read revision to remain current at admission/publication.
Stale code and stale state reject separately as `stale_code` and `stale_state`.
No automatic rebase or substitution of the latest revision is permitted.

## Reports and annotation compatibility

A report has `schema`, `session`, `report`, `host`, `module`, `code`,
`state_revision`, `presentation` and `annotation`. The code pin and any nonnull
state/presentation IDs describe a host capture. Null means no corresponding
observation is supplied; it must not be interpreted as a known state revision,
successful presentation or support for the associated capability.

`annotation` is the v1 report object with required v1 `schema`, `area`, `request`,
`target`, `components` and `events`. It can retain additive metadata such as
`more_components`, agent instructions, app identity and preview delivery hints.
Wrapping a v1 annotation in a v2 report does not select the legacy transport.

The area and component bounds have finite client coordinates and positive width
and height, with finite edge arithmetic. There are at most 512 components and
512 events. Component `id` and `kind` are nonempty and each at most 256 UTF-8
bytes. Event sequence numbers use the positive exact-integer counter range;
event `id` is at most 256 UTF-8 bytes and `action` is nonempty and at most 2048
UTF-8 bytes. Component and event metadata remain extensible.

The annotation request is nonempty after Unicode whitespace trimming and at
most 16,384 UTF-8 bytes. Adapters continue the shared note rule: normalize CRLF
to LF, trim Unicode `White_Space` at the edges, and validate the canonical
submission. This includes U+0085 whitespace and retains U+FEFF as content.
The configured adapter note limit may be smaller. No editor may truncate a
draft to make it fit; rejected drafts and selections must survive validation.

## Receipts and publication phases

A receipt has `schema`, `session`, `report`, `attempt`, `candidate`,
`payload_sha256`, `phase`, `accepted`, `code`, `presentation`, `error`, `warnings`
and `duplicate`. Every field is present even when its value is null or empty.

| Phase | `accepted` | `code` | `presentation` | `error` |
| --- | --- | --- | --- | --- |
| `prepared` | false | Nullable | Null | Null |
| `activated` | true | Required `CodePin` | Null | Null |
| `presented` | true | Required `CodePin` | Required presentation ID | Null |
| `rejected` | false | Nullable | Null | Required `Problem` |
| `cancelled` | false | Nullable | Null | Required `Problem` |
| `expired` | false | Nullable | Null | Required `Problem` |
| `unknown` | false | Nullable | Null | Required `Problem` |

`accepted` is precisely the compatibility projection of `activated` or
`presented`. Preparation alone is not activation. A nonnull code pin in another
phase is context and does not prove that the requested candidate activated.
Only `presented` carries a presentation ID. It means the host observed its own
presentation milestone, not that every external display or remote client did.

Record successful activation before optional inspection or presentation work.
An observation failure after activation retains `phase: activated` and
`accepted: true`, with a warning such as `observation`. It must not be rewritten
as rejection or imply that the previous program remains active. This protocol
does not prescribe an implicit rollback. Cancellation or expiry cannot revoke
an already committed activation.

Each `Problem` contains exactly `code` and `message`. The nonempty message is
at most 2048 UTF-8 bytes and must be actionable without dumping arbitrary app
state, source files, private paths or credentials. The closed taxonomy is:

| Code | Meaning |
| --- | --- |
| `invalid_request` | Malformed envelope, unsupported shape, missing identity or invalid bound/hash |
| `validation` | Source, graph, signature, capability or frame admission failed |
| `stale_code` | Expected admitted code pins no longer match |
| `stale_state` | Exact state revision no longer matches |
| `conflict` | A session attempt is already bound to another envelope |
| `resource_limit` | A work, payload, output, counter or retention bound prevents admission |
| `cancelled` | The host completed cancellation before activation |
| `expired` | The session/report/attempt is no longer retained or valid |
| `unsupported` | The selected version, format or requested feature is unavailable |
| `observation` | Optional inspection or presentation observation failed |
| `delivery` | Outcome/report delivery failed; this does not undo activation |
| `unknown` | No reliable retained publication outcome can be supplied |

Receipts carry zero to eight warnings. Warnings are separate `Problem` objects
and do not change the acceptance projection or replace the required primary
error in a failure phase. Diagnostic details remain bounded even on rejection.

## Retry, retention and restart

The full correlation identity is `(session, report, attempt, candidate)`.
The conflict slot is stronger: **`(session, attempt)`**, because attempts are
session-wide. Changing the report or candidate for an already bound attempt
conflicts just as changing its payload, digest, code pin, module or state policy
does. A matching payload digest alone is insufficient to identify a retry.

An identical decoded request envelope for a retained attempt returns its
original retained receipt with `duplicate: true`, without preparing or applying
again. Object member ordering outside the payload string is not meaningful;
the payload text and all envelope values must still match exactly. A duplicate
does not refresh old pins, manufacture a new presentation or rerun inspection.
Retry a failed receipt delivery using the retained outcome rather than applying
the request again.

Retain at most 64 reports and 64 completed receipts per session. A report or
attempt evicted from retention returns `expired` and is never executed again.
Admission must distinguish expiry from a new attempt; dropping a receipt must
not make an old attempt reusable. These limits are part of the advertised
contract and do not authorize an unbounded candidate or diagnostic store.

A restarted host creates a new session and expires old candidates and opaque
capabilities. This contract does not establish durable exactly-once activation
across process crashes. After ambiguous delivery or restart, request a fresh
host capture and a reliable retained receipt when available. An `unknown`
outcome is not evidence that the old program is active or that replay is safe.

## Capabilities and bounds

Capabilities contain `schema`, `host`, `versions`, `payload_formats`,
`source_inspection`, `state_observation`, `stepping`, `replay`, `checkpoints`,
`restore_code`, `restore_state`, `cancellation`, `max_payload_bytes`,
`max_reports` and `max_receipts`. The formats are a unique list drawn from the
three payload formats above. An empty list advertises no payload acceptance.
All booleans are explicit; clients must not infer one capability from another.

Hosts advertise only implemented behavior. `replay` refers to an actual host
replay feature, independently of identical-envelope transport deduplication.
Code restoration does not imply state restoration, and source inspection does
not imply state observation. An unavailable operation returns `unsupported`
rather than a fabricated success. Physical IME behavior and a full real-browser
run remain separate qualifications; these protocol fixtures do not establish
either one.

| Bound | Value |
| --- | --- |
| Complete encoded wire message | At most 8,388,608 bytes (8 MiB), including JSON overhead and extension metadata |
| Decoded payload | 1–1,048,576 UTF-8 bytes |
| Identity string | 1–256 UTF-8 bytes when nonnull |
| Problem message | 1–2048 UTF-8 bytes |
| Annotation note | Nonempty canonical note, at most 16,384 UTF-8 bytes |
| Components / events | At most 512 each |
| Warnings per receipt | At most 8 |
| Retained reports / completed receipts | At most 64 each per session |
| Counters | 1–9,007,199,254,740,991; checked, no reuse on exhaustion |

`max_payload_bytes`, `max_reports` and `max_receipts` are exactly 1,048,576,
64 and 64 in this contract. Hosts must bound encoding before publishing output;
an object that cannot fit rejects explicitly rather than silently truncating
pins, outcomes or diagnostics. Session-wide lifecycle/admission and actual
opaque candidate retention remain adapter responsibilities.

JSON Schema supplies structural, enum, required-field, collection and
character-count checks. Standard `maxLength` counts Unicode characters, not
UTF-8 bytes. The schema's `x-max-utf8-bytes`, `x-max-wire-bytes` and geometry
annotations therefore identify additional authoritative Rust checks. Schema
validation alone cannot prove UTF-8 limits, payload digest equality, canonical
nonempty notes, finite f32 edge arithmetic, host-issued identity, stale-pin
admission, retry history or total encoded wire size. Consumers must use the
shared validator as well as schema validation.

## Examples and validation

The fixtures include all payload formats, both state policies, a v2 report,
capabilities and all seven receipt phases. Specific examples demonstrate
activation, validation rejection, an inspection warning after activation,
stale code, duplicate receipt and expired session. They use illustrative
host-issued values, not live activation authority, and do not certify that
their payloads fit an arbitrary host's exports.

All top-level `*.json` fixtures are structurally valid. Files under `invalid/`
must reject. PowerShell validation from the repository root:

```powershell
$schema = (Resolve-Path 'schemas/development-overlay-v2.json').Path
$fixtures = 'schemas/fixtures/development-overlay-v2'
foreach ($file in Get-ChildItem $fixtures -File -Filter '*.json') {
    if (!(Test-Json -Json (Get-Content $file.FullName -Raw) -SchemaFile $schema -ErrorAction Stop)) {
        throw "Invalid example: $($file.Name)"
    }
}
foreach ($file in Get-ChildItem "$fixtures/invalid" -File -Filter '*.json') {
    $rejected = $false
    try {
        $rejected = !(Test-Json -Json (Get-Content $file.FullName -Raw) -SchemaFile $schema -ErrorAction Stop)
    } catch {
        if ($_.Exception.Message -like 'Cannot parse*') { throw }
        $rejected = $true
    }
    if (!$rejected) { throw "Unexpected acceptance: $($file.Name)" }
}
```

The valid pass must complete first so a malformed schema cannot masquerade as
negative-fixture rejection. Rust codec tests must additionally decode and
round-trip valid fixtures and reject semantic byte/hash/revision violations.
