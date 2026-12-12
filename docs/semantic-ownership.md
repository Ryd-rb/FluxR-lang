# Semantic ownership

`fluxr::collaboration::VersionedProgram` can reserve the resources needed
by a prepared candidate. Independent changes in one source file may hold
grants together. A successful activation still publishes exactly one
candidate and advances the whole program's epoch. A sibling prepared against
the old epoch cannot publish without preparing and validating fresh work.

## What the host checks

`before.ownership_footprint(&after)` compares admitted snapshots. The
`fluxr-semantic-ownership-v1` report lists stable resource names separately
from their versions. For example, a body is keyed by its declaration name and
optional receiver. Editing a body changes the version while preserving that
key. Removing and adding declarations records both identities. No heuristic
rename match can transfer authority.

The host checks declarations, bodies, signatures, target contracts, inputs,
record and enum definitions and the language environment. Ordered layout
changes matter even when individual field or input names stay the same.
Read versions pin the old snapshot, including absence for newly introduced
resources. Both the old and proposed dependency graphs contribute transitive
reads. A prepared proposal can also name explicit read dependencies.
Use the grant's `footprint()` for the report including those reads.

Readers can share a resource. A writer excludes other readers and writers of
that resource. The publisher orders conflicts by key and lease for reproducible
diagnostics. Unknown external effects preclude a grant. A service name alone
cannot establish the host state read or written by a call. The source schema
does not describe runtime values, file absence, packages or host side effects.
The host remains responsible for those dependencies and for validation gates.

## Local publication

1. Capture the publisher with `capture()`. Prepare a candidate against that
   capture. Inspect accepted and rejected edits and run all required checks.
2. Under the host's publication lock, call
   `grant_ownership(&candidate, now, lease_until)`. The host derives the
   footprint from the candidate and live snapshot. Use a trusted monotone
   clock. The deadline is exclusive.
3. Retain the opaque grant with that candidate. The JSON report is suitable
   for planning. It cannot authorize publication. To preflight a commit,
   use `validate_ownership(&grant, &candidate, now)`.
4. Call `activate_owned(&grant, candidate, now, tick)` at the publication
   boundary. The publisher rechecks local authority, epoch, candidate,
   lease, footprint and read versions. The activation tick is receipt data.
   On abandonment use `release_ownership(grant)` or drop the handle.

A publisher admits up to 1,024 concurrent grants. Each footprint is limited
to 16,384 combined read and write entries. An expired grant cannot publish.
The reservation can remain charged while a live holder still owns it.
Dropping the handle allows reclamation on subsequent admission. Expiry never
terminates a process or frees resources owned by an executing host operation.

Use one admission policy consistently. Hosts using ownership must keep the
unrestricted legacy `activate` operation private to trusted code. Its epoch
advance invalidates outstanding grants. Grants are local to the publisher
and cannot be restored from a report after restart.

## Reproduce the comparison

Run `cargo run --locked --release --example bench_ownership -- 5`.
Each generated file contains four-declaration dependency chains and one
common read-only helper. Two different edits of the same declaration
conflict, as do edits of a caller and any callee in its chain. Separate
chains can share the helper. The benchmark exercises all ordered pairs at
8 and 32 editable declarations, varying their order across rounds.

The whole-file exclusion comparison is a scheduling proxy. It measures
file identity equality and serializes the path. The original publisher
control actually attempts two same-epoch publications. For the ownership
path the report separates pair admission, validation and one commit.
Times exclude fixture creation, which is recorded separately. Footprint
bytes count compact JSON metadata. These local operations measure admission
and validation costs. They do not measure throughput of live agents.
