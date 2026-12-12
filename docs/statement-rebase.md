# Recover a stale statement after a sibling edit

A host captures a function with two assignments, `left = 0` and
`right = 1`. An editor changes the first value to 17. Meanwhile another
editor publishes 41 for the second value. Submitting the original body
again would undo the published change. Ordinary checked admission keeps
rejecting that stale body.

Use an explicit rebase to propose `left = 17` and `right = 41` together.
The host needs the original capture, the original checked edit and an
adjacent capture from the same `VersionedProgram`. Keep the original
author, full edit, declaration pins and behavioral pins. A source digest
alone cannot reconstruct a capture.

## Ask for a match

Call `current.rebase_statement(&original, &change)`. A success produces
a local `RebaseRequest`. Inspect its `original_change_id()`,
`checked_change()`, `original_footprint()` and `rebased_footprint()`.
The effective change replaces only the uniquely identified statement
in the current body and updates the write revision. All explicit reads
retain their original pins. A read pin on the changed target can thus
block recovery even though the two writes appear independent.

The conservative rule covers one top-level assignment or return in a
registered exclusive declaration with at most 128 top-level statements.
A body edit or an implementation edit with unchanged locals can qualify.
A sibling must have changed in the same function. The target must still
be in the same slot. Only straight-line assignments and an optional final
return can precede or occupy the last changed slot. Untouched control flow
can follow those statements. Assignment
destinations, declaration order, signatures, layouts, registration
contracts and the source environment stay fixed. Reconstructing a
snapshot with new registration contracts can prevent recovery.

Repeated or moved statements, overlapping local dependencies, changes
to reachable helpers, recursion through the edited function and unknown
effects can all prevent a match. Both footprints come from checked
admission and include the old and new transitive dependencies. No
client-supplied footprint, similarity score or nearest-source search
can select a replacement. A typed `RebaseConflict` lets the host restore
the relevant context and ask for a new edit.
For a failed example in `Composition`, task 0 identifies the retained list
and task 1 the proposed list. `InstalledPolicy` reports a failure in the
publisher's separate composition policy using that policy's own indices.

## Check the result and publish

1. Choose two nonempty lists of `CompositionObligation` examples. The
   retained list protects the current publication. The proposed list
   describes the original editor's intended behavior. Include examples
   that could fail only when both changes are present.
2. If the publisher requires [composition](composition.md), install a
   fresh host policy covering the effective checked change at this epoch
   and capture again. Its ordinary composition checks still apply.
3. Build `RebasePolicy::new(&current, &request, retained, proposed)`.
   Call `current.prepare_rebase(&request, &policy)` outside the lock.
   Proposed examples must pass on the original edit alone, retained
   examples on the current publication, and both sets on the combination.
   Each example runs in a fresh portable workspace. The union has the
   single-task composition bounds including 64 examples and 100 million
   reserved instructions. A separately installed composition policy has
   its own reservation.
4. Under the host's lock call
   `program.grant_ownership(&candidate, now, lease_until)`. Complete the
   remaining host checks, then call
   `program.activate_owned(&grant, candidate, now, tick)` with a current
   time in the same monotone clock domain. The grant must cover this exact
   candidate and epoch at publication. Publication also rechecks the
   current composition policy. Plain activation refuses
   the rebased candidate. A competing publication fences the old capture.

Keep requests, policies, candidates and grants inside the trusted host.
Only the owned path enforces this protocol. The preview's checked edit
is ordinary data. A host that independently resubmits that data through
a different API is responsible for that API's checks. Example coverage
cannot prove equivalence on unseen inputs or protect external state.
See [ownership rules](semantic-ownership.md) for lease and release behavior.

## Measure recovery

Run `cargo run --locked --release --example bench_statement_rebase -- 8`.
Each fresh publisher receives a checked sibling change before the stale
edit is attempted. The example rotates nine families, both assignment
orders and eight value pairs. It records ordinary stale rejection and
the explicit recovery attempt separately, in nanoseconds. Recovery
includes matching, example construction and validation, fresh ownership,
activation when possible and construction of the result. The competing
case includes another preparation and an overlapping reservation attempt.
The output includes each conflict or activation and its ordinary
rejection for measuring serialized response cost. Only published results
with both independently checked return values count as recoveries.
Successful trials also report a full resubmission control on an independent
publisher with the same current source. It starts with a correct replacement
already written. It measures ordinary host composition, ownership and
publication, excluding authoring and any context reads. Only the rebase
path checks the stale proposal against the original capture.
