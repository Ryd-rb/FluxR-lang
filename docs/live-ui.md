# Live interfaces in FluxR

`fluxr::ui` is part of the main Rust crate. A checked FluxR module describes the
initial tree and handles events. Stable node IDs let agents and application code
address the same running interface. Browser and native window hosts are features
of the existing CLI and main crate. They use a process-local component registry inspired by the searchable,
composable items in the [shadcn registry](https://ui.shadcn.com/docs/registry)
and its [MCP tools](https://ui.shadcn.com/docs/mcp).

Northstar includes [nine live chart modes](live-charts.md). The [checked 2D host](checked-2d.md) combines a FluxR world with the retained HUD in one process.

## Run an application

From the repository root, set `CARGO_TARGET_DIR` to an external build directory.
Open a checked sample in a native window:

```sh
cargo run --release --locked --features ui-native --bin fluxr-cli -- ui-native examples/ui/website.fluxr
cargo run --release --locked --features ui-native --bin fluxr-cli -- ui-native examples/ui/game-hud.fluxr
cargo run --release --locked --features ui-native --bin fluxr-cli -- ui-native examples/ui/trading.fluxr
```

The host prints its loopback browser and MCP URLs. Both views share the same
retained document and checked handlers. Select a theme in the native toolbar or
press F6 to cycle palettes while retaining application state. Root
`props.windowTitle` declares the window title; the host uses the source filename
when it is absent. These commands compile the existing crate with an optional
feature; no separate UI crate or application generator is needed.

For a browser-only host on a known loopback port:

```sh
cargo run --release --locked --features ui-server --bin fluxr-cli -- ui examples/ui/website.fluxr 7310
```

Open `http://127.0.0.1:7310/`. Register
`http://127.0.0.1:7310/mcp` as a Streamable HTTP server in an MCP client.
An omitted port or port zero selects an available port and prints both URLs.
The server accepts the exact listener authority and matching browser origin.
Local processes with access to the listener can inspect and edit the application.
Start it on a machine whose local processes you trust.

| Example | What to try |
| --- | --- |
| [Website](../examples/ui/website.fluxr) | Open Documentation, edit the local signup field, and navigate while an agent changes a card. |
| [Game HUD](../examples/ui/game-hud.fluxr) | Fire, reload, take damage and pause. The checked handler owns health, ammunition and score. |
| [Trading desk](../examples/ui/trading.fluxr) | Advance the synthetic quote and submit a local paper fill. The handler checks cash and position and maintains bounded history. |
| [Reusable counter](../examples/ui/reusable-widget.fluxr) | Register the source with `ui_define` and mount it with two different context IDs. Each instance has its own counter. |
| [Market depth feed](../examples/ui/depth-feed.rs) | Run `cargo run --release --locked --features ui-server --example depth-feed`. The printed URL shows a 50-million-level synthetic source. Scroll or seek to a level while quotes update five times per second. |
| [Native HUD](../examples/ui/native-hud.rs) | Run `cargo run --release --locked --features ui-native-demo --example native-hud`. Click the beacon controls or edit the tree via MCP. Escape closes the sample. |

The native window host supports the controls and displays used by the website,
HUD and trading samples. Its Macroquad renderer consumes the same layout,
node properties and semantic events as the browser. The browser catalog also
contains controls beyond this native sample scope; catalog membership alone
does not promise a complete native widget implementation. The older `native-hud`
example remains a smaller scene-embedding demonstration.

## Author, inspect and edit

[The authoring guide](../src/ui/authoring.md) contains a complete FluxR component,
the edit wire format and event contract. Agents can fetch that same guide and
the linked FluxR helpers through `ui_guide`. The server exposes the following
tools on the live application:

| Tool | Purpose |
| --- | --- |
| `ui_catalog`, `ui_inspect`, `ui_view` | Find kinds and templates, inspect a node and its children, or lay out a viewport. Catalog entries describe their props, supported events and an example tree. |
| `ui_source`, `ui_define`, `ui_inject` | Read the owning source, register a checked template, or mount a new instance and its handlers at a child index. |
| `ui_apply` | Apply an ordered batch of insert, subtree insert, move, update, remove, sparse row write, resize and touch operations. |
| `ui_event`, `ui_rebind`, `ui_theme` | Dispatch a semantic event, install replacement logic and state at a stable ID, or set shared browser/native presentation. |

Mutations require the observed revision. A stale revision, invalid tree, cycle,
bad row index or rejected checked event leaves the previous UI active. A
successful edit advances the revision and wakes connected views. When multiple
updates arrive, a view reads the latest revision. Moving an ordinary child
changes its inherited handler to the nearest mounted ancestor. Moving a mount
keeps its checked program and state with it.

The FluxR program exports `render(context uint) uint` and optionally
`event(context uint) uint`. These integers reference JSON values in a bounded
invocation-local arena. The runtime validates imports against pure UI services,
runs checked bytecode, and commits the handler's state after the edit batch
succeeds. The state and bounded VM work apply to this adapter. Native Rust
callbacks execute as trusted application code.

## Presentation and interaction

The registry includes input, textarea, select, checkbox, slider, dialog, tabs,
menus, chart, data table, virtual list and composition primitives for navigation,
forms, HUDs and trading desks. Check the `implementation` field to distinguish
a control, a display and a composition. The contract is specific to FluxR.
The DOM client uses native elements, stable keyed nodes, keyboard and pointer
events, focus management and text insertion through DOM APIs.

Use node `style` for row, column or overlay layout, explicit dimensions,
padding, gaps, hiding and scrolling. Automatic measurement, narrow-width row
stacking, ancestor clips and clamped scroll offsets apply on resize and edits.
Use `props.appearance` for subtree colors (`surface`, `foreground`, `border`,
`accent`), `radius`, `font_family`, `font_size`, `font_weight`, `text_align`
and `opacity`. Colors accept hex values and font families are system, serif or
mono. Application settings include title, named preset, custom mode/accent,
density and radius. Bind a component's semantic events or opt into focus, blur, key
and pointer hooks.

The native sample host uses subtree colors and radius, application density,
and a system font. Font family, size, weight, text alignment and
opacity overrides are available in the browser client. On Windows the native
window sleeps at idle and wakes for input, resize, and shared revisions.

The shared palettes define background, surface, raised surface, text, muted
text, border, accent, accent text, positive and negative tokens. Chart series
use the accent, positive and negative tokens. Per-node appearance overrides
remain in effect when the application palette changes.

| Preset | Presentation | Declared sample |
| --- | --- | --- |
| `paper` | Warm ivory, ink and cobalt | Website |
| `nebula` | Midnight violet and orchid | Game HUD |
| `ember` | Charcoal and copper amber | Trading desk |
| `graphite` | Neutral charcoal and silver | Default for an undeclared application |

Declare the initial preset as `props.theme` on the root node returned by
`render`, for example `"props":{"theme":"paper"}`. Selection comes from the
source declaration, so renaming or moving the source does not change it.
Switch a running application's full palette with the observed revision:

```json
{"expected_revision":3,"config":{"title":"FluxR Studio | Website","theme":{"preset":"paper"}}}
```

Pass this object as the arguments to `ui_theme`. The mutation replaces the
presentation configuration and advances the revision without reconstructing the
document. Preserve the current title, radius and density when desired. For an
explicit custom accent, omit `preset` or set it to null and supply `mode` and
`accent`. `ui_view` exposes derived `config.palette` tokens for inspection;
send only `title` and `theme` back in the configuration.

## Large data sources

Declare `virtual_rows` with a logical row count, row height and overscan.
`set_rows` updates individual cached rows. A Rust host can install a synchronous
`LiveUi::set_row_provider` callback to supply missing visible rows on demand.
The public model supports a 64-bit row index. Browser row coordinates use
decimal strings to preserve exact indices. The frame bounds virtual output
per range and in aggregate. The document defaults to a 16,384-row sparse cache
and a 64 MiB retained-data budget. The model exposes the other ceilings as
constants. Supply data beyond the working cache from the host provider.

A feed can publish `Edit::Touch` to signal changed provider values. Browser
views reuse geometry at the same viewport across data-only revisions and
refresh visible values. Geometry changes invalidate the last layout. General
tree measurement depends on the number of retained controls. Virtual row
measurement depends on the viewport, independently of logical source length.

Embed the UI in an existing native process with `LiveUi::from_source`,
`Arc<Mutex<LiveUi>>` and `server::serve_shared`. The server feature supplies
the loopback listener. A headless host can use `Document`, `layout`,
`Layout::hit_test` and the checked program API directly.

## Reproduce the checks

```sh
cargo test --locked --release --features ui-native --lib --test ui_retained --test ui_live
cargo build --locked --release --features ui-native-demo --bin fluxr-cli --example native-hud --example depth-feed
python tests/ui/live_transport.py "$CARGO_TARGET_DIR/release/fluxr-cli"
node --test tests/ui/client.test.cjs
cargo bench --locked --bench ui_retained --bench ui_checked_event
python benchmarks/ui/live_feed.py "$CARGO_TARGET_DIR/release/examples/depth-feed"
```

On Windows append `.exe` to each executable argument. The host checks exercise
real HTTP requests, the client checks run against an inert DOM, and the geometry
checks inspect layout and state. Native checks exercise bounded non-image
contracts without desktop automation. Manual visual quality, assistive-technology
behavior, GPU frame time and production market workloads require separate
qualification. See [measurements](live-ui-measurements.md) for the scope of the
release timings.
