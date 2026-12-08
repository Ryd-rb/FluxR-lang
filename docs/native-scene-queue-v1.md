# Native scene submission contract v1 (FLX-006)

The native canvas prepares one frame-owned CPU `render_queue::Plan` while it
validates decoded commands. The real renderer and CPU recorder consume this
same plan. Source/semantic/artifact versions and draw variant encodings do not
change. This is a native capability change requiring a native host build.

## Pass and ordering

A perspective camera starts a sortable scene segment. Camera replacement,
clear, overlay, and every 2D rectangle/border/text/stroke command end the current
segment before that command executes. A clear flushes the backend before
clearing; an overlay cannot inherit pending scene items. Outside a perspective
camera, each 3D source command is its own segment, preserving original ordering.

Within a segment, all depth-writing opaque/alpha-masked model parts precede all
blended items across every model instance. Opaque order is source command/part
order. Blended items sort by descending camera-forward depth, computed in f64
from world proxy minus eye dotted with normalized camera forward. Equal depths
retain source command order, then model part order (the monotonically assigned
submission sequence). There is no permutation guarantee for equal-depth,
intersecting, self-overlapping or cyclically occluding transparent geometry.
This is approximate object/part sorting, not order-independent transparency.

| Renderable | Phase | World-space proxy |
| --- | --- | --- |
| GLB opaque / alpha mask | Depth writing, source order | Transformed part bounds center (unused for order) |
| GLB blend | Blended, no depth write | Transformed part bounds center |
| Field | Blended if opacity < 1 or edge > 0; otherwise depth writing | Bounds center of the complete prepared surface |
| Grid | Blended if opacity < 1 or any vertex is translucent; otherwise depth writing | Bounds center of the complete prepared surface |
| Soft contact shadow | Blended, no depth write | Placement contact origin |
| Swarm | Blended, no depth write | Midpoint of transformed source/product model bounds centers |
| Built-in box / line / sphere | Existing depth-writing pipeline, source order | Box/sphere center or line midpoint (unused for order) |

Built-in primitives retain their existing alpha/depth behavior. This task does
not introduce a new material system for them. Field/grid batches stay grouped;
shadow stamps stay grouped; swarm clouds/particles retain their internal order.
These proxies cannot solve mutual overlap between those effects and other
transparent geometry. A swarm's direct miniquad pass is called only at its
sorted queue position, flushing prior macroquad submissions. It does not create
a source-order escape around the opaque phase. Placement, animation, contact,
and anchor evaluation complete before building dependent swarm submissions.

## State and ownership

A model queue item snapshots geometry indices, paired world/normal matrices,
light, eye, surface, emission, coverage and reveal values. Full coverage
explicitly carries zero reveal; each material submission resets reveal and binds
its own normal, light, eye, surface, emission, coverage, opacity and vertex-alpha
values. Surface/sphere commands retain their immutable decoded parameters and
prepared transforms in the same frame; their geometry indices address the
exclusively borrowed catalog. Normal matrices are never recomputed during sort.
The model stack is pushed/popped per part. Material selection follows phase.

`Prepared` exclusively borrows the exact catalog until consuming dispatch ends.
Candidate geometry is validated against that same candidate, then published
before dispatch. Unknown model/clip/floor/grid/texture/swarm-placement references
fail during preparation. Queue indices are private, constructed from checked
resources, and cannot be supplied by a source command. Model-part count mismatch
and nonfinite depth proxies reject preparation. No GPU submission occurs on
these failures. Queue construction cannot replace resources or mutate uniforms.

Frames admit at most 32,768 source commands and 65,536 prepared queue items.
Admission conservatively reserves one shadow slot for every posed model even
when it ultimately emits no shadow, before allocating per-part transform arrays.
The count applies across all segments, not separately to each segment. Queue
vectors use fallible growth; sorting uses no scratch allocation. The plan holds
only values and indices, no texture/model handles, and drops with its frame.
This bounds queue storage, not total catalog/driver memory or draw time.

FLX-022 must keep the exclusive-catalog contract or replace indices with pinned
asset generations covering the entire frame. Do not publish/reload model parts,
meshes, textures or geometry between validation and dispatch. A future renderer
must classify each added draw and define a proxy or effect barrier explicitly.
The queue is internal, not a released serialization format or general graph.

## Qualification

`canvas_queue_tests.rs` records the actual production builder: six source
permutations of two distinct-depth panes and a wall, a mixed opaque/blended
model, translucent grid, clear/camera/overlay/2D boundaries, equal-depth ties,
independent normal/reveal state, shadows, terrain, swarm anchors/references,
invalid references, queue admission, and repeated frame release. Geometry lives
in `mesh_queue_fixture.rs`; it contains no external asset or image fixture.

Run with an external root-graph Cargo target and at most two Cargo jobs:

```text
cargo test --locked --features native-runtime --lib native_runtime::
cargo test --locked --features native-runtime --lib native_runtime::canvas::queue_tests::scene_queue_real_graphics -- --exact --ignored --nocapture --test-threads=1
python -B tools/verify_checkout.py --repository . --output <external-evidence> --profile native-runtime-render --jobs 1
```

The opt-in native test calls the real renderer and presents bounded frames for
all six permutations plus explicit boundaries and terrain/shadow/swarm effects.
Its assertions concern submission order, pass boundaries, transforms and
completion, never image acquisition/comparison. It prints the actual backend
label. Exact executed commands/results and platform limits belong to the task
receipt; this document does not claim another platform's qualification. No
manual visual review or pixel equivalence follows from these non-image checks.
No performance improvement is claimed or measured. Shared README, requirements
and status reconciliation, release repository parity and publication belong to
the pack integrator/FLX-032.
