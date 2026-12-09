# Development component inspection

Version 2 reports bind the annotation to the admitted code and presentation observation. A selection freezes its components, retained matching events, event sequence range, viewport and available source information. An open draft may still describe an earlier presentation after publication. Use the report's expected code when preparing an edit. Selecting again captures a new observation.

Each row has an ID, kind and client bounds. Additive `metadata` describes `stability`, `bounds_method`, optional `parent` and optional `source`. A source reference names an admitted module, its SHA-256, its producing declaration and a half-open UTF-8 byte span. A frame function can identify the producer of a group of draws without identifying a separate declaration for each primitive. A missing reference means the adapter has no verified location. Reader implementations should accept older rows without metadata.

Native draw hosts can call `Panel::set_draw_ids(tick, entries)` with unique application IDs and indices for the current presentation. Explicit keys are scoped to that observation. Unidentified draws use the presentation generation, tick and draw position and are labelled `frame_local`. The bounded activity sampler follows explicit IDs across positions. A draw leaving the sampled prefix is recorded as leaving observation. Win32 controls use their owner-issued widget IDs. Browser extension hooks may provide explicit component IDs and metadata in a captured component list.

The bounds method is one of `client_rect`, `projected_line`, `conservative_volume`, `mesh_estimate` or `scene_wide`. Logical client coordinates and DPI belong to the capture. The list is bounded to 512 rows. `more_components` warns when either the adapter or selection omitted candidates. The event range describes the observation window. Selected events are filtered by ID and retained generation. The sequence high-water mark persists across generation changes.

Inspector clients should retain the displayed selection, show the selected and live identities, and offer a deliberate refresh. Source opening must validate the admitted module and revision against the editor's bound buffer. State observations and source spans are optional. A report, source location or displayed object ID carries no publication authority.

## Selecting a component

In a paused native renderer, Ctrl+I opens the component list. Type to filter by ID or kind. Use Up, Down and Enter to select a single component, including one whose bounds overlap another. Enter with no match selects the viewport for an area-only note. F5 or Ctrl+R refreshes a list after the presentation changes. The composer preserves the draft. Ctrl+E reads the retained event and state-revision details. Ctrl+H opens recent preview outcomes.

In the Windows control host, Ctrl+I opens a native component picker. Type an ID prefix, use the arrows, and confirm the selection. The detail control shows the retained identity and bounds method. Open source requires a captured declaration and loads its checked module revision into the existing source editor. A stale selection or dirty buffer requires explicit action. Ctrl+E opens the selected events and Ctrl+H shows the most recent 32 preview outcomes. The renderer and game can identify a producing declaration without providing an editable source buffer.

The browser provides keyboard selection, explicit refresh and retained preview outcomes through the development adapter. Hosts can supply an admitted-source callback. The included scene demo has no source editor binding for component declarations. The current controls report available observations; they do not assign a state snapshot to an adapter that exposes no state.
