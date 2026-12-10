# Live interfaces in FluxR

`fluxr::ui` is part of the main Rust crate. A checked FluxR module describes the
initial tree and handles events. Stable node IDs let agents and application code
address the same running interface. The browser host is a feature of the existing
CLI. It uses a process-local component registry inspired by the searchable,
composable items in the [shadcn registry](https://ui.shadcn.com/docs/registry)
and its [MCP tools](https://ui.shadcn.com/docs/mcp).

## Run an application

From the repository root, set `CARGO_TARGET_DIR` to an external build directory.
Start one of the checked samples on a known loopback port:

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

The native example paints text and buttons over a Macroquad scene, uses the same
clip rectangles and hit testing as the web host, and caches the last frame
while an editor holds the model lock. Hosts can implement additional native
controls from the public layout, node properties and semantic events.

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
| `ui_event`, `ui_rebind`, `ui_theme` | Dispatch a semantic event, install replacement logic and state at a stable ID, or set browser presentation. |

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
mono. Application-wide browser settings include title, mode, accent, density
and radius. Bind a component's semantic events or opt into focus, blur, key
and pointer hooks.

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
cargo test --locked --release --features ui-server --lib --test ui_retained --test ui_live
cargo build --locked --release --features ui-server --bin fluxr-cli --example depth-feed
python tests/ui/live_transport.py "$CARGO_TARGET_DIR/release/fluxr-cli"
node --test tests/ui/client.test.cjs
cargo bench --locked --bench ui_retained --bench ui_checked_event
python benchmarks/ui/live_feed.py "$CARGO_TARGET_DIR/release/examples/depth-feed"
```

On Windows append `.exe` to each executable argument. The host checks exercise
real HTTP requests, the client checks run against an inert DOM, and the geometry
checks inspect layout and state. Manual visual quality, assistive-technology
behavior, GPU frame time and production market workloads require separate
qualification. See [measurements](live-ui-measurements.md) for the scope of the
release timings.
