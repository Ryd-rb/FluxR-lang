# Develop from a running FluxR app

Press **F12** in a development build, drag across the part of the app you want to
change, describe the change, and choose **Send**. Sending the report resumes the
app. A Windows handheld requests its system touch keyboard when the note gets
focus. Native Linux handhelds in a Steam Deck or Gamescope session ask Steam
for its on-screen keyboard. On the web the note is a native textarea. A
handheld back button mapped to the configured function key can open the overlay.
Use the same hotkey to leave
without sending, or choose **Overlay feedback** (Win32: **Edit overlay itself**)
to report a problem with the tool.

## Keyboard annotation

In a native renderer or Windows control host, press Ctrl+I to choose a
component. In the browser, Tab to the component list, use the arrows and Space,
then Tab to the note. Send from the browser textarea with Enter and insert a
newline with Shift+Enter. Native composers use Ctrl+Enter to send and Enter
for a newline. Escape or the configured pause key closes the annotation.
Reopening preserves an unsent draft. Ctrl+H shows native preview history.
The browser inspector has a retained preview history section.

The selection records the admitted generation, client bounds and bounded event
history. The inspector labels frame-local IDs and estimated bounds. Source
navigation checks the module, digest and span. A captured selection remains
available when a newer frame arrives. [Inspection and source navigation](development-overlay-inspection.md)

## Choose a preview protocol

Native hosts default to version 1. Set `"preview_protocol": 2` in the
configuration file to select pinned native previews. The supplied development
browser scene editor negotiates version 2. A custom browser host supplies its
own admitted identity and publication callback when opting in.

Version 2 reports include `annotation.preview` with the session directory
and next filename. Copy the report's expected code into a version 2 request.
Read the receipt for the outcome and retry the same logical attempt after a
lost reply. An activated receipt identifies admitted code. The later
presentation observation comes from the host that applied or drew that
generation. A rejected or stale attempt leaves the previous program usable.
[Protocol](development-overlay-protocol-v2.md) · [Native delivery](development-overlay-native-v2.md) · [Browser integration](../tools/dev-overlay/README.md)

On desktop use Ctrl+Break to cancel a checked preview. The native canvas and
game hosts use Ctrl+F9. Cancellation is cooperative. The game owner can step
while paused, restore saved code against current state, and replay or restore
saved state when an explicit checkpoint schema is configured.
[Game controls and retention](development-overlay-game-controls.md)

## Watch a session

Watch `.fluxr-dev/session-*/report-*.json` under the launch directory. Each JSON
file appears by rename after the writer finishes. It includes the request,
selection in client coordinates, app and host, intersecting components, recent
component events, and an agent prompt. The prompt asks the agent to try a small
checked change, inspect the visible result, then consolidate it in source with
tests. Publishing a report does not launch an agent.

For the version 1 file workflow, read `preview.directory`, `preview.next_file` and `preview.format` from the report.
Web reports also include the served `app_root` so the agent can locate the site.
In the preview directory, write the payload to a fresh temporary file, close it, and
rename it to the indicated filename. Use one writer per session. For
`preview-1.fluxr`, read `receipt-1.json` for `accepted`, the error if rejected,
and the next filename. Even a rejected preview advances the attempt number.
Later reports from the same app may share the same next filename. Follow the
latest receipt before sending another change. The inbox belongs to one running
session and previews are temporary. Keep the final change in the project.

| Host | Version 1 payload and publication |
| --- | --- |
| Win32 application host | A first line of `module <bundle-relative module path>`, then the full checked FluxR source for that module. The host relinks the candidate and validates its desktop frame against retained state. The **Code** control also exposes manual preview and reload. |
| Native application renderer | The complete compact module assembled from the running program manifest. The host checks its interface, evaluates `app_frame` against current state, and prepares the draw and audio requests. |
| Graphical game host | A JSON `PrepareRequest` with checked body edits. The host trial-evaluates the new frame, validates its presentation, and activates through the game publication coordinator between ticks. |
| Browser scene editor | Compact timeline source, starting from the compact editor or `web/well.fluxr`. Accepted source updates the running WASM scene at the current animation time. |

To try a visible native preview, launch the included live-patch game from
the repository root:

```sh
cargo run --locked --manifest-path crates/fluxr-game-host/Cargo.toml -- crates/fluxr-game-host/examples/live-patch/game.json
```

Press F12, select part of the window, and send “Make the background dark teal.”
For a version 1 session, publish this payload to the filename specified by the report. The next
presentation clears the window to teal and keeps the existing counter logic.

```json
{"edits":[{"name":"game_frame","tail":"ret new Frame 3 add state call gain 0 list enum Draw 1 wrap Draw Clear 611219199 false"}]}
```

Win32 uses keyed controls. The native renderer identifies draw commands by their
position in the frame and projects supported primitives to screen coordinates.
Mesh estimates and scene-wide layers are labeled. With history enabled, the native
renderer samples up to 48 draw commands four times a second and records changes
to their scalar parameters. Web adapters supply stable
component IDs and client bounds. History is bounded and scoped to the selection.
An empty region can still carry a request. Native overlay changes that require
Rust code take effect after rebuilding the development host.

## Configuration

Set `FLUXR_OVERLAY_CONFIG` to a UTF-8 JSON file before launch. All keys are
optional. An absolute report directory lets one watcher serve multiple apps.

```json
{
  "pause_key": "F12",
  "report_dir": ".fluxr-dev",
  "history_limit": 64,
  "sampled_draws": 48,
  "sample_ms": 250,
  "note_limit": 4096,
  "poll_ms": 200,
  "touch_keyboard": true,
  "agent_instructions": ""
}
```

Choose F1 through F12, 0–512 history entries, 1–16384 UTF-8 bytes per note, and
50–5000 milliseconds between inbox checks. For native renderer activity, choose
0–256 sampled draws and a sampling interval of 50–5000 milliseconds.
`agent_instructions` appends
project-specific guidance. Native hosts create their session directory on the
first successful report. The game loop retains the last draw list by shared
reference. Geometry inspection runs on interaction. Pause stops local
simulation advances and desktop event dispatch. Previously dispatched work,
audio playback, network peers, and external services retain their own lifecycles.

## Start the web adapter

Build the **development** WASM library with the pinned toolchain and matching
wasm-bindgen CLI. Set CARGO_TARGET_DIR and FLUXR_PUBLIC_ROOT to absolute external directories and stage the editor assets there.

```sh
cargo build --locked --lib --target wasm32-unknown-unknown
mkdir -p "$FLUXR_PUBLIC_ROOT/pkg"
cp web/index.html web/editor.js web/playback.js web/well.fluxr web/well.replay.json "$FLUXR_PUBLIC_ROOT/"
wasm-bindgen --target web --out-dir "$FLUXR_PUBLIC_ROOT/pkg" "$CARGO_TARGET_DIR/wasm32-unknown-unknown/debug/fluxr.wasm"
python -B tools/overlay_web.py --web "$FLUXR_PUBLIC_ROOT"
```

Open `http://127.0.0.1:58843`. The development server accepts same-origin
writes and stores the reports locally. It supports `--config`, `--report-dir`,
`--port`, and `--web`. For another FluxR website, serve a dedicated public
asset directory with `--custom-app --web <directory>`, initialize the same
development WASM at `/pkg/fluxr.js`, then import `attachOverlay` from
`/__fluxr/overlay.js` in the site's development entry. Supply:

- `setPaused(bool)` to stop and resume the app's clock and input.
- `components()` returning an array of `{id, kind, bounds, event?}`. Bounds
  are client-coordinate rectangles. An optional event describes the current
  presentation. Use matching DOM IDs or `data-fluxr-id` for input history.
- `apply(source)` to validate and publish checked FluxR instructions. Throw on
  rejection and keep the previous presentation running.
- `instructions` describing the exact live payload and authored source.

Release builds omit the Rust overlay modules and WASM overlay exports through
Cargo profile selection. Deploy the ordinary web directory with release WASM.
The development browser adapter lives under `tools/dev-overlay/` and is
served only by the local development server.
