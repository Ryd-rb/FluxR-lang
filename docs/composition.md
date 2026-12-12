# Check a group of edits before publication

Suppose two functions both return zero, and an exported guard multiplies
their results. One author changes the first function to return three.
Another changes the second to return five. Each edit preserves the required
zero product when tested alone. The edits affect separate declarations
and compile together, but the combined result is fifteen.

Use `fluxr::collaboration` to make the publisher require executable
examples for a specific group of checked changes. This policy is opt-in
and belongs to the trusted host. The host chooses the examples, their
budgets and their expected results independently of the authors.

## Install the policy

1. Capture the `VersionedProgram` and prepare each `CheckedChange` against
   that capture. Retain all declaration and behavioral pins. Use
   `Snapshot::behavior_read_set` for assumptions about a helper's behavior.
2. Build one `CompositionTask` per change using its exact `id()?`, its
   author and a nonempty list of `CompositionObligation` values. Include
   the export, input snapshot, arguments, execution limits and the exact
   expected value or portable trap text. Trap expectations cover arithmetic,
   bounds, initialization and resource exhaustion. They cannot waive an
   unknown export or a rejected argument shape. Inputs and outputs can model a
   host state transition. No persistent host state is committed here.
3. Call `CompositionPolicy::new(&capture, tasks)`, then
   `program.require_composition(policy)` under the publisher lock.
   Only install a policy from that same publisher and current epoch.
4. Take a fresh capture that includes the installed policy. Prepare outside
   the lock with `capture.prepare_composition(&changes)`. A failure
   returns a bounded `CompositionWitness`. Use its phase, policy indices
   and reason to find the failing requirement. A digest can identify the
   observed outcome without returning its full contents.
5. On success, inspect `candidate.composition_report()` and complete the
   host's remaining checks. Under the lock, pass the retained candidate
   to `activate` or to [owned activation](semantic-ownership.md) if the
   host requires reservations. JSON evidence alone confers no authority.

Enabling the policy permanently restricts this publisher to the checked
composition path. A replacement policy fences earlier receipts. Successful
publication consumes the installed policy. For another group install a
fresh policy at the new epoch. Arbitrary snapshot replacement and schema
migration are outside this policy. Choose the publisher's scope accordingly.

## What the checks establish

Each edit must meet its own obligations in isolation. For each pair, the
validator examines both orders with the original pins. An order that needs
a changed pin is blocked. Every permitted order must meet both authors'
obligations and agree with the pair's combined program. Finally, the
whole batch must admit every change and meet every obligation. This last
check can find interactions that require three or more edits.

Only checked portable examples run, each with a fresh workspace.
Unknown service effects prevent admission. The validator supplies no host
callbacks. Failed preparation leaves the publisher and external state
untouched. Publication still checks the exact policy, authority and epoch.

The host can supply up to 16 checked changes and 64 examples in total. Each example
is limited to one million instructions, 4,096 cells, 64 frames, 256 inputs
and 256 arguments. Arguments, inputs and expected values together can
contain up to 65,536 value nodes, with a maximum nesting depth of 32.
It reserves up to 100 million instructions for the full check, counting
each example up to twice the number of tasks.

The results cover the supplied inputs, limits, permitted pair orders and
whole group. They cannot establish equivalence for every possible input
or every intermediate ordering of a larger group. A missing requirement
can still allow an incorrect program. State outside the supplied values,
external effects and application-specific integration checks remain the
host's responsibility.

## Reproduce the comparison

Run `cargo run --locked --release --example bench_composition -- 8`.
The example varies two edits across twelve values and both submission
orders. It compares ordinary checked preparation with policy installation
and composition validation, reporting nanoseconds separately. The six
families cover independent results, a preserved invariant, a broken
product, overflow, a changed behavioral dependency and a service that
the supplied guard does not call. The control checks whether both edits
were admitted. It has no application obligations. Every accepted
composition is activated locally. Every rejection checks the original
program is still active.
