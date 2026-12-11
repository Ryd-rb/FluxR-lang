# Author a live component

Start with `ui_inspect` to get the root ID, child IDs and current revision. Use
`ui_catalog` to find component kinds. `ui_view` returns the visible result at
a requested size. Call `ui_source` on any component to read its owning module.

A checked FluxR file starts with `fluxr 1`. Its exported `render` accepts a
JSON handle and returns a node tree. The library links the helpers below into
each module. This component can be inserted once per unique ID:

```text
fluxr 1
pub render 1 ctx uint uint ret call ui_label 2 call ui_get 2 ctx call ui_str 1 utf8 "id" call ui_str 1 utf8 "Connected"
```

Pass the file to `ui_define` as `source` with a template name. Invoke
`ui_inject` with the current `expected_revision`, `parent`, template name
and `context: {"id":"connection"}`. An optional zero-based `index` controls
sibling order. For a one-off injection supply the source directly. Duplicate
IDs and failed renders reject the entire injection.

Nodes carry `id`, `kind`, `text`, `props`, `events`, `style` and an optional
`virtual_rows` descriptor. A subtree is `{"node":{...},"children":[...]}`.
Assign `events: {"click":"refresh"}` to bind a click. Export
`pub event 1 ctx uint uint ...` to return `{"state":...,"edits":[...]}`.
Context contains `id`, `event`, `hook`, `value`, the current `node`, and the
owner's previous `state` (initially null). A child inherits its nearest
mounted handler. Use `ui_rebind` to replace that logic while preserving the UI.
A handler can address any node in the application. Pure checked helpers have
no filesystem, network or order-placement capabilities.

Use `ui_apply` with an observed revision and an ordered `edits` array:

```json
[
  {"op":"insert","parent":"root","node":{"id":"feed","kind":"data_table","virtual_rows":{"row_count":1000000,"row_height":24}}},
  {"op":"set_rows","id":"feed","rows":[{"index":0,"value":["ACME",123.45]}]},
  {"op":"update","id":"feed","patch":{"style":{"height":300},"props":{"columns":["Symbol","Price"]}}}
]
```

`update` replaces each supplied field, including the complete props, events or
style object. Omitted fields keep their values. Use `insert_tree` with `parent`
and `tree` for composition. Use `remove` with `id` to retire a subtree,
`resize_rows` with `id` and `row_count` to resize a virtual source, and
`set_rows` with a null row value to evict a cached row. For an exact row seek,
set `style.scroll_row` and reset `style.scroll_y`. Read the current style before
changing just one of its fields. A stale revision returns an error. Inspect
again before rebasing your intended changes.

Move an existing node with `{"op":"move","id":"feed","parent":"root","index":0}`.
The index is in the destination after detaching the moved node. For subtree
presentation set `props.appearance`. Root `props.theme` declares an initial named
preset: `paper`, `nebula`, `ember` or `graphite`. Root `props.windowTitle` declares
the title. Undeclared applications use the neutral `graphite` palette. The native
host toolbar and F6 switch the running preset without rebuilding the tree.

Use `ui_theme` to replace shared browser/native presentation with the observed
revision, for example:

```json
{"expected_revision":3,"config":{"title":"My application","theme":{"preset":"nebula"}}}
```

Preserve the current `title`, `radius` and `density` when desired. For a custom
`mode` and `accent`, omit `preset` or set it null. Named presets supply the full
semantic palette and chart tokens; local appearance overrides remain in effect.
The derived `config.palette` returned by `ui_view` is for inspection and must
not be sent back to `ui_theme`. The catalog lists supported props and events;
the native host implements the sample widget scope, while the browser supports
the broader catalog.

Use kind `chart` with chart_type line, candlestick, ohlc, bar, volume, area, scatter, heatmap or multi_line. The default is line. Supply points as numbers or x/y observations. Supply candles with open/high/low/close/volume, heatmap cells with x/y/value, or named series with points. Use max_marks to bound displayed samples. Inspect a chart and use an update edit with patch.merge_props to change only selected top-level properties. For example {"op":"update","id":"price-chart","patch":{"merge_props":{"chart_type":"ohlc"}}}. Chart rendering and retained edits are shared by native and browser hosts.
