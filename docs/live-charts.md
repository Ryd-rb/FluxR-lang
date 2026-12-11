# Live charts

The `chart` component uses the same Rust geometry builder in the native window and the browser. Northstar's **Chart type** control selects a view of its synthetic feed. **Advance synthetic tick** appends a quote. Chart selection preserves the paper position, cash, and fills.

| `chart_type` | Input |
| --- | --- |
| `line` or `area` | `points` as numbers, objects with `value`, or coordinates with `x` and `y` |
| `bar` | One value per bar. Positive and negative bars extend from zero. |
| `volume` | `candles` or `points` with a `volume` field, or numeric volumes |
| `candlestick` or `ohlc` | `candles` or `points` with `open`, `high`, `low`, and `close`. An optional numeric `x` sets the horizontal coordinate. |
| `scatter` | `points` containing numeric `x` and `y` |
| `heatmap` | `cells` or `points` containing numeric `x`, `y`, and intensity `value` |
| `multi_line` | `series` containing objects with `name` and `points`. Series share axis scales. |

A plain array such as `{"points":[4,8,6]}` is a line chart. Positions default to sample index. For multi-series input, supply common numeric timestamps in `x` to align irregularly spaced quotes.

## Add a chart through MCP

Call `ui_inspect` for the current revision and parent ID. Pass the following source to `ui_inject` with `expected_revision`, `parent` and `context: {}`. The returned component remains addressable by its ID.

```text
fluxr 1
pub render 1 ctx uint uint ret call ui_node 5 call ui_str 1 utf8 "desk-volume" call ui_str 1 utf8 "chart" call ui_str 1 utf8 "Trade volume" call ui_json 1 utf8 "{\"chart_type\":\"volume\",\"points\":[20,35,18]}" call ui_array 0
```

To reconfigure it, call `ui_apply` with the latest revision and an edit like this one. `merge_props` updates only the supplied top-level properties. `props` still replaces the complete property map.

```json
{"op":"update","id":"desk-volume","patch":{"merge_props":{"chart_type":"candlestick","candles":[{"x":0,"open":19,"high":24,"low":17,"close":22}]}}}
```

Call `ui_view` for the visible chart's normalized geometry and summary. `ui_inspect` returns the retained properties even when the chart is offscreen. To use Northstar's own selector through MCP, call `ui_event` with ID `chart-mode`, event `change`, and a chart type string as the value.

## Data limits

A chart examines up to 16,384 recent input entries across at most eight series. The viewport and `max_marks` bound the displayed sample count to at most 2,048. A displayed financial bar can emit several drawing primitives. Dense candles combine the first open, highest high, lowest low and final close in each bucket. Volume buckets add the source volumes. Missing or invalid observations break paths. The retained node byte and cell limits also apply. Keep larger market histories in the host and publish a bounded display window.

Northstar keeps 64 closing prices and midpoints, 12 candles, and 24 heatmap cells. The depth heatmap has three synthetic levels per tick. No external market connection is required.
