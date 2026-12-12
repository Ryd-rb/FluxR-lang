# Checked 2D applications

Run a single FluxR source file as a native Windows game with a retained HUD and a loopback MCP endpoint. The game example, including all simulation, procedural geometry, economy, controls, and HUD content, lives in [game.fluxr](../examples/games/asteroids/game.fluxr). See the [flight controls and upgrade costs](../examples/games/asteroids/README.md).

```sh
cargo run --release --locked --features ui-native --bin fluxr-cli -- check-play2d examples/games/asteroids/game.fluxr
cargo run --release --locked --features ui-native --bin fluxr-cli -- play2d examples/games/asteroids/game.fluxr
```

The generic host prints the window title, companion HUD URL and MCP URL. An optional final port argument picks a loopback port. The native window presents the world and retained controls. The browser companion and MCP operate on the same live HUD and authoritative application state.

## Application contract

The initial application source may contain up to 128 KiB. Live MCP templates, injected sources and replacement handlers retain their 64 KiB limit. Both paths use the same checked compiler and allowed imports.

The host compiles the ordinary checked module with the UI standard library. The source declares its own `State` record. The VM owns type checking. The host retains the returned state between calls. No application-specific Rust callback or native import is required.

| Export | Purpose |
| --- | --- |
| `render(ctx: uint) -> uint` | Initial retained HUD tree. Optional root properties `windowTitle`, `theme`, `overlay_mode`, `overlay_width` and `overlay_height` set presentation. |
| `game_init() -> State` | Initial simulation state. |
| `game_step(s: State, controls: Input) -> State` | Advance one fixed step. The host supplies 1/60 s and caps catch-up at four steps. |
| `game_draw(s: State, controls: Input) -> list Draw` | Return ordered generic 2D drawing commands. |
| `game_draw_smooth(s: State, controls: Input, remainder: float) -> list Draw` | Optional presentation between fixed ticks. The third argument is elapsed seconds since the latest simulation step, in the range 0 to 1/60. |
| `game_ui(s: State) -> uint` | Return a JSON array of retained UI edits. Each batch commits atomically. |
| `game_action(s: State, ctx: uint) -> State` | Process a root-owned semantic HUD event. The JSON context includes its ID, event name, registered hook and value. |
| `game_ui_key(s: State) -> int` | Optional. Change this value when any visible projection changes to avoid recomputing unchanged HUD edits. |
| `game_test() -> bool` or `game_test_NAME() -> bool` | Optional executable tests. `check-play2d` runs up to 64 exported tests in name order. Each receives its own VM budget. The runner reports the name of a failed test. |

Set the root property `overlay_mode` to `"floating"` to keep the full native
playfield and anchor the retained tree at bottom center. The overlay dimensions
are logical pixels and clamp to the window. Only live controls capture primary
pointer input in floating mode. The default mode reserves a right sidebar.
A `strip` layout keeps its items in one horizontal row at narrow widths.

A button can supply `props.icon_lines` with up to 32 line segments in a
24 by 24 coordinate space. Each segment has four numbers in start/end XY order.
The button text supplies the accessible name and its hover hint. A visible
button can declare a lowercase `shortcut` such as `"e"`, and a native
`gamepad_shortcut` of `"start"`. Both activate the checked click hook.

Declare `Input` in the following field order. The viewport describes the playing area in logical pixels. Axis values are normalized, with positive Y pointing down. On Windows the host reads an XInput controller. The HUD accepts pointer clicks, controller D-pad navigation and A, or keyboard Tab and Enter. Input and simulation pause when the Windows game window loses focus.

```text
rec Input 21 dt float width float height float mouse_x float mouse_y float left_x float left_y float right_x float right_y float up bool down bool left bool right bool mouse_down bool space bool shift bool pad_a bool pad_b bool right_trigger bool left_trigger bool mouse_active bool
```

Declare the six variants of `Draw` in this order. The underlying shape record names are application-defined. Coordinates and widths are floats. RGB colors are integers from 0 to 16777215.

| Variant | Ordered payload |
| --- | --- |
| Clear | RGB |
| Line | x1, y1, x2, y2, width, RGB |
| Circle | x, y, radius, RGB (outline) |
| Disc | x, y, radius, RGB (filled) |
| Triangle | x1, y1, x2, y2, x3, y3, RGB |
| Text | x, y, font size, UTF-8 byte list, RGB |

The host validates the ABI, draws at most 8,192 commands per frame, and meters each simulation export at one million VM instructions and cells. HUD actions run against current typed state while holding the same application lock as the simulation. Independent injected HUD subtrees retain their own checked event handlers. Restarting the process initializes a new typed world.

## Measure simulation CPU time

Set `FLUXR_2D_SAMPLE` to an application source path and run `cargo bench --locked --bench ui_simulation`. It starts two fresh sessions. One receives idle input and one receives alternating movement and continuous pointer fire. Each discards 60 warmups and measures 600 steps and draw-program calls. Set `FLUXR_2D_STEPS` to change the number of measured steps. Draws sample halfway between two ticks and exercise the smooth hook when available. Results include checked execution and HUD projection. They exclude window presentation and GPU rendering.

On Windows x64, the same release host ran the previous and denser Drifter fields three times with 3,600 measured steps per input sequence. The table gives the median of each run's reported statistic for movement with continuous fire.

| CPU work | Previous median | Denser field median | Previous p95 | Denser field p95 |
| --- | ---: | ---: | ---: | ---: |
| Simulation and HUD projection | 0.38 ms | 0.55 ms | 0.81 ms | 1.18 ms |
| Producing the draw list | 0.50 ms | 0.64 ms | 0.96 ms | 1.38 ms |

Separate no-fire flights ran for 60 simulated seconds at 60 steps per second, with a 900 × 670 play area. A diagnostic counter recorded rock-to-rock impacts whose midpoint was in the camera view while the ship was outside its starting sector. Contacts came from the ordinary collision routine. Different impacts on the ship can also change the distance it travels under the same controls.

| Flight input | Previous visible contacts | Denser field visible contacts |
| --- | ---: | ---: |
| East | 9 | 55 |
| North | 18 | 49 |
| Southeast | 5 | 43 |
| Circling with a 16-second turn | 17 | 38 |

On those flights the median visible rock count rose from 5–7 to 10–12. The checked sample tests also exercise a full fragment pool, dense simultaneous contacts, spawn clearance and rotation across a full turn.

## Stationary mining and native frame timing

A four-minute checked flight used a 1400 × 900 viewport, brake held and no
thrust. The pilot fired at the nearest rock within 240 world units. In Survey
the ship stayed at the origin, mined 137 terminal fragments and saw 33
rock-to-rock impacts. There were 73 incoming groups. At five-second samples
over the final minute the median visible count was six. The previous field
had zero live rocks at the end of the same run.

On one Windows x64 desktop, an instrumented release window ran alternating
thrust with continuous fire. Each version ran twice for 1,000 presentations.
The first 60 were discarded. Values below are medians of the two runs'
95th percentiles. Frame work measures time in the application before presentation.
Frame interval also includes time waiting for the next presentation.

| Native measurement | Previous flight | Continuous mining |
| --- | ---: | ---: |
| Frame work, p95 | 2.26 ms | 1.79 ms |
| Frame interval, p95 | 9.10 ms | 9.35 ms |

At roughly 120 presentations per second, the previous game repeated positions
between its 60 simulation ticks. The checked smooth-draw hook now projects ship,
asteroid, cargo, projectile and camera motion for those intervening presentations.
