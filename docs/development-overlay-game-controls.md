# Paused game controls

The interactive development game host handles control requests on the coordinator that owns the visible world. Open the overlay with its configured pause key. The toolbar also accepts these keyboard shortcuts while the game panel has focus.

| Action | Shortcut | Effect |
| --- | --- | --- |
| Step 1 | Ctrl+. | Advance one fixed tick. |
| Step 10 | Ctrl+Shift+. | Advance up to ten fixed ticks, one per owner turn. |
| Save code / Checkpoint | Ctrl+S | Retain the current admitted code. With a configured state schema, capture its checkpoint and start a bounded input trace. |
| Replay | Ctrl+P | Replay the saved fixed inputs from their checkpoint, subject to the expected world and code. |
| Restore code | Ctrl+Z | Restore the saved code on the current compatible state. |
| Restore state | Ctrl+Shift+Z | Restore the checkpoint's logical world including its code and tick. Already emitted external effects stay emitted. |
| Cancel | Ctrl+F9 | Stop pending work at the next owner boundary. |

Set `FLUXR_OVERLAY_CHECKPOINT_SCHEMA` to a JSON file containing the game's explicit `state_schema::Schema` to enable stateful controls. The file is bounded to 65,536 bytes. Its ID must match the game manifest and its shape must match the admitted state type. For the live-patch integer example, use `{"id":"minimal-counter@v1","shape":"i64"}`. The coordinator also checks provider and resource support at capture and restore. The toolbar reports an unavailable schema and keeps ordinary stepping and code controls available.

The UI targets its latest saved artifact. Every command uses a session-local request number and the exact observed WorldPin. The game host emits structured `game_control` records with an action, phase and observed identity. Ctrl+H shows recent outcomes. Success of a control and presentation of a rendered frame are separate observations. Closing the panel cancels outstanding multi-tick work. The native application, Windows control host and browser expose only their own supported controls.
