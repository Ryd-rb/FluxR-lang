# Checked 2D applications

Run a single FluxR source file as a native Windows game with a retained HUD and a loopback MCP endpoint. The game example, including all simulation, procedural geometry, economy, controls, and HUD content, lives in [game.fluxr](../examples/games/asteroids/game.fluxr). See the [flight controls and upgrade costs](../examples/games/asteroids/README.md).

```sh
cargo run --release --locked --features ui-native --bin fluxr-cli -- check-play2d examples/games/asteroids/game.fluxr
cargo run --release --locked --features ui-native --bin fluxr-cli -- play2d examples/games/asteroids/game.fluxr
```

The generic host prints the window title, companion HUD URL and MCP URL. An optional final port argument picks a loopback port. The native window presents the world and sidebar. The browser companion and MCP operate on the same live HUD and authoritative application state.

## Application contract

The initial application source may contain up to 128 KiB. Live MCP templates, injected sources and replacement handlers retain their 64 KiB limit. Both paths use the same checked compiler and allowed imports.

The host compiles the ordinary checked module with the UI standard library. The source declares its own `State` record. The VM owns type checking. The host retains the returned state between calls. No application-specific Rust callback or native import is required.

| Export | Purpose |
| --- | --- |
| `render(ctx: uint) -> uint` | Initial retained HUD tree. Optional root properties `windowTitle`, `theme`, and `overlay_width` set presentation. |
| `game_init() -> State` | Initial simulation state. |
| `game_step(s: State, controls: Input) -> State` | Advance one fixed step. The host supplies 1/60 s and caps catch-up at four steps. |
| `game_draw(s: State, controls: Input) -> list Draw` | Return ordered generic 2D drawing commands. |
| `game_ui(s: State) -> uint` | Return a JSON array of retained UI edits. Each batch commits atomically. |
| `game_action(s: State, ctx: uint) -> State` | Process a root-owned semantic HUD event. The JSON context includes its ID, event name, registered hook and value. |
| `game_ui_key(s: State) -> int` | Optional. Change this value when any visible projection changes to avoid recomputing unchanged HUD edits. |
| `game_test() -> bool` or `game_test_NAME() -> bool` | Optional executable tests. `check-play2d` runs up to 64 exported tests in name order. Each receives its own VM budget. The runner reports the name of a failed test. |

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

Set `FLUXR_2D_SAMPLE` to an application source path and run `cargo bench --locked --bench ui_simulation`. It starts two fresh sessions. One receives idle input and one receives alternating movement and continuous pointer fire. Each discards 60 warmups and measures 600 steps and draw-program calls. Set `FLUXR_2D_STEPS` to change the number of measured steps. Results include checked execution and HUD projection. They exclude window presentation and GPU rendering.

On Windows x64, the release build ran Drifter for 3,600 measured steps per input sequence. With movement and fire, simulation took 0.31 ms median and 0.49 ms at p95. Producing the draw list took 0.38 ms median and 0.52 ms at p95. These values describe that input sequence. The sample's separate checked tests also exercise a full fragment pool and a dense collision cluster.
