# Native normal transform contract v1 (FLX-005)

Each rigid model part prepares a `DrawTransform` containing the composed world
matrix (`placement root * bind/animated node world`) and its normal matrix.
`PreparedModel.parts` follows model-part order. A downstream draw queue must carry
the paired matrices intact; sorting a draw must not recompute or borrow another
part's normal matrix. Positions continue to use the renderer's model stack.
The native canvas owns an identity base stack, and every pushed matrix is popped.
No draw ordering, vertices, source/schema versions, or material model changed.

The GLSL 100 vertex shader multiplies `(normal.xyz, 0)` by a custom mat4 uniform,
`NormalMatrix`. The CPU matrix is a positive scalar multiple of the inverse
transpose of the world matrix's upper-left 3x3. Double-precision cofactors and
normalizing their largest absolute coefficient keep the uniform finite and
bounded without changing normalized shading direction. Translation is excluded.
Both opaque and blended materials bind this uniform on every draw. Terrain,
grids and world-space shadows explicitly use identity; spheres prepare their
actual orientation/radius matrix. `normal.w` retains its ground-detail meaning.

`DrawTransform::prepare` returns typed `TransformError::{NonFinite, NonAffine,
Singular}` errors. Zero scale fails. A finite affine matrix fails as near singular
when `abs(det(A / max(abs(A)))) <= 1e-6`, where A is its linear 3x3. This is a
declared conditioning policy, not an absolute scale cutoff: uniformly tiny/large
finite scales remain valid. Reflection is valid; the determinant sign is retained
in the inverse transpose. Triangle winding is unchanged and the existing shared
material keeps `CullFace::Nothing`. A transformed-edge oracle must multiply the
edge-cross normal by `sign(det(A))` when comparing reflected shading normals.

All part matrices and any coverage-reveal uniform are prepared before any part
or its placement shadow is drawn. Part failures retain a typed `PartTransformError`
with node index and typed source error; errors propagate through the canvas Result
path. This is atomic for the affected placement, not rollback of earlier canvas
commands. Zero interpolated normals use a finite up-vector fallback. Nonzero
normals are rescaled before normalization, avoiding zero normalization or squared
length overflow. Existing GLB vertex normal loading also supplies its prior safe
fallback for absent/invalid input normals.

## CPU qualification

On Windows x86_64, Cargo's test profile (unoptimized + debuginfo), with
`CARGO_BUILD_JOBS=2`, and an external `CARGO_TARGET_DIR` (outside the checkout):

```powershell
cargo test --locked --features native-runtime --lib native_runtime -- --skip manual_normal_lighting_reference
```

11 tests passed, including seven new tests. The baseline example is retained:
normal `(1,1,0)/sqrt(2)` under scale `(2,1,1)` now gives
`(0.4472136,0.8944272,0)` within 1e-6, while the old forward transform gives
`(0.8944272,0.4472136,0)`. Independent edge oracles use 2e-6 tolerance for hierarchy,
vertical placement and mirrored scale. Additional checks cover animation sampling,
zero-crossing animation rejection, composition overflow, translation invariance,
extreme uniform scales, exact world/normal pairing and rejection of a later invalid
part before any graphics call.

## Real-device fixture and manual observation

`mesh_normal_tests.rs::manual_normal_lighting_reference` is an opt-in real-window
fixture. It alternates transformed planes, spheres, heightfields, grids and shadows.
The right planes bake positions and independently recalculate edge normals;
the left planes use the production world/normal binding. Plane rows use x scale 2
and vertical scale 0.35. This is a mathematical reference fixture, not a renderer
replacement or a production world-space baking workaround.

```powershell
$env:FLUXR_NORMAL_FRAMES='180'
cargo test --locked --features native-runtime --lib native_runtime::mesh::normal_tests::manual_normal_lighting_reference -- --exact --ignored --nocapture --test-threads=1
```

Actual configuration: Windows, miniquad OpenGl backend, GL `3.2.0 Core Profile
Context 26.6.1.260513`, GLSL 100 supported, 1000x700 requested window, one sample,
high DPI disabled. Fixture capacities are 10,000 vertices / 60,000 indices to
accommodate the existing sphere mesh. Corrected and baseline runs each passed
180 frames / 3,600 semantic draw calls with finite prepared matrices. Automated
checks cover these non-image contracts only. There are no automated image,
screenshot, pixel, metadata, hash, golden or parity assertions.

The implementer and integrating reviewer manually inspected both actual renderer
stills on 2026-12-08. Corrected near/far plane pairs appear evenly lit, matching
their independent edge-normal references. With old forward normals, left planes
are visibly darker than their references, particularly the near vertical-scale
pair. Spheres and terrain appear unchanged. This is qualitative visual evidence;
no numeric image tolerance or cross-backend visual equivalence is claimed.

The integrating task retains exact commands, paths and logs outside the source
checkout. Evidence filenames:
`flx-005-cpu.log`, `flx-005-lib.log`, `flx-005-render.log`,
`flx-005-render-baseline.log`, `flx-005-render-final.log`,
`flx-005-manual-review.png` (corrected), and
`flx-005-manual-baseline.png` (old forward-normal reproduction). A fixture-only compile error (Arc collection type, corrected)
is retained in `flx-005-fixture-compile-failure.log`; the initial draw-capacity
warning run is retained in `flx-005-render-capacity-warning.log`. An initial
post-swap capture was black and is retained as `flx-005-manual-review-after-swap.png`;
the one-time manual capture was corrected to occur before the buffer swap.
The temporary manual capture/output and old-shader reproduction switches were
removed before commit; the retained fixture contains no image readback or export.
None of the stills is used as an automated image test.

Remaining limits: other graphics backends and numerical image tolerances are
unqualified. CPU animation tests exercise sampled transforms; the manual scene
uses rigid/vertical scaled instances, not an authored animated GLB. This task adds
no skinning, normal maps, sorting changes or performance claim.

The final full-library command `cargo test --locked --features native-runtime --lib`
passed 45 tests with the opt-in manual scene ignored. The final source also reran
that scene separately with bounded non-image contracts only.
