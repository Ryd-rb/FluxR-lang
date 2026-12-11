//! Shared, bounded chart geometry. Hosts map normalized coordinates into their
//! plot rectangle; they do not interpret retained chart data independently.
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

pub const MAX_MARKS: usize = 2048;
pub const MAX_SERIES: usize = 8;
pub const MAX_INPUT_POINTS: usize = 16_384;
pub const EXTRA_COLORS: [&str; 5] = ["#b59bea", "#e5bf74", "#74c5dc", "#e89cc7", "#b4ce80"];

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Primitive {
    Path {
        points: Vec<[f32; 2]>,
        color: u8,
        fill: bool,
    },
    Rect {
        x: f32,
        y: f32,
        width: f32,
        height: f32,
        color: u8,
        opacity: f32,
    },
    Dot {
        x: f32,
        y: f32,
        radius: f32,
        color: u8,
    },
    Triangle {
        points: [[f32; 2]; 3],
        color: u8,
        opacity: f32,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Chart {
    pub chart_type: String,
    pub primitives: Vec<Primitive>,
    pub summary: String,
    pub series: Vec<String>,
    pub sampled_points: usize,
}

#[derive(Clone, Copy)]
struct Point {
    x: f64,
    y: f64,
    low: f64,
    high: f64,
    open: f64,
    value: f64,
}
fn number(value: &Value) -> Option<f64> {
    value.as_f64().filter(|v| v.is_finite())
}
fn field(value: &Value, key: &str) -> Option<f64> {
    value.get(key).and_then(number)
}
fn parse(value: &Value, index: usize, kind: &str) -> Option<Point> {
    let x = if value.get("x").is_some() {
        field(value, "x")?
    } else {
        index as f64
    };
    let (y, low, high, open, intensity) = match kind {
        "candlestick" | "ohlc" => {
            let (o, h, l, c) = (
                field(value, "open")?,
                field(value, "high")?,
                field(value, "low")?,
                field(value, "close")?,
            );
            if l > o.min(c) || h < o.max(c) || l > h {
                return None;
            }
            (c, l, h, o, c)
        }
        "heatmap" => {
            let y = field(value, "y")?;
            (y, y, y, y, field(value, "value")?)
        }
        _ => {
            let y = if kind == "volume" && value.get("volume").is_some() {
                field(value, "volume")?
            } else if value.is_object() {
                if value.get("y").is_some() {
                    field(value, "y")?
                } else if value.get("value").is_some() {
                    field(value, "value")?
                } else {
                    field(value, "close")?
                }
            } else {
                number(value)?
            };
            (y, y, y, y, y)
        }
    };
    Some(Point {
        x,
        y,
        low,
        high,
        open,
        value: intensity,
    })
}

/// Each series inspects at most MAX_INPUT_POINTS / series_count latest entries.
/// Uniform buckets retain endpoints; invalid entries break paths even when
/// decimation would otherwise skip them. Discrete charts omit invalid marks.
fn sample(values: &[Value], kind: &str, budget: usize, scan_budget: usize) -> Vec<Option<Point>> {
    let start = values.len().saturating_sub(scan_budget);
    let count = values.len() - start;
    if count == 0 {
        return vec![];
    }
    let slots = count.min(budget.max(1));
    let mut result = Vec::with_capacity(slots);
    for slot in 0..slots {
        let a = slot * count / slots;
        let b = (slot + 1) * count / slots;
        let chosen = if slots == 1 {
            count - 1
        } else {
            (slot * (count - 1) / (slots - 1)).clamp(a, b - 1)
        };
        let mut bucket = None::<Point>;
        let mut chosen_point = None;
        let mut valid = true;
        for offset in a..b {
            let Some(point) = parse(&values[start + offset], start + offset, kind) else {
                valid = false;
                break;
            };
            if offset == chosen {
                chosen_point = Some(point);
            }
            if let Some(first) = &mut bucket {
                match kind {
                    "ohlc" | "candlestick" => {
                        first.low = first.low.min(point.low);
                        first.high = first.high.max(point.high);
                        first.y = point.y;
                        first.value = point.y;
                    }
                    "volume" => {
                        first.y = (first.y + point.y).clamp(-f64::MAX, f64::MAX);
                        first.low = first.y;
                        first.high = first.y;
                        first.value = first.y;
                    }
                    _ => {}
                }
            } else {
                bucket = Some(point);
            }
        }
        let financial = matches!(kind, "ohlc" | "candlestick" | "volume");
        result.push(if !valid {
            None
        } else if financial {
            bucket
        } else {
            chosen_point
        });
    }
    result
}

// Divide before subtracting, avoiding overflow for finite extreme JSON numbers.
fn unit(value: f64, low: f64, high: f64) -> f32 {
    if low == high {
        return 0.5;
    }
    let scale = low.abs().max(high.abs()).max(f64::MIN_POSITIVE);
    ((value / scale - low / scale) / (high / scale - low / scale)).clamp(0.0, 1.0) as f32
}
fn range(values: impl Iterator<Item = f64>) -> (f64, f64) {
    values.fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), v| {
        (lo.min(v), hi.max(v))
    })
}
fn spacing(mut values: Vec<f32>) -> f32 {
    values.sort_by(f32::total_cmp);
    values
        .windows(2)
        .map(|p| p[1] - p[0])
        .filter(|v| *v > 0.00001)
        .fold(1.0, f32::min)
}
fn flush(points: &mut Vec<[f32; 2]>, color: u8, output: &mut Vec<Primitive>) {
    if points.len() == 1 {
        output.push(Primitive::Dot {
            x: points[0][0],
            y: points[0][1],
            radius: 0.006,
            color,
        });
        points.clear();
    } else if !points.is_empty() {
        output.push(Primitive::Path {
            points: std::mem::take(points),
            color,
            fill: false,
        });
    }
}

/// Build normalized plot geometry from chart node props. Supported chart_type
/// values: line (default), candlestick, ohlc, bar, volume, area, scatter,
/// heatmap, multi_line. Numeric/{value} y, {x,y}, OHLC, heatmap {x,y,value},
/// and series [{name,points}] are accepted. max_marks limits total samples.
/// Source scans, series, samples and output geometry have hard global budgets.
pub fn build(props: &Map<String, Value>, width: f32, height: f32) -> Chart {
    let kind = props
        .get("chart_type")
        .and_then(Value::as_str)
        .unwrap_or("line");
    let mut chart = Chart {
        chart_type: kind.into(),
        primitives: vec![],
        summary: "No chart data".into(),
        series: vec![],
        sampled_points: 0,
    };
    if !matches!(
        kind,
        "line"
            | "candlestick"
            | "ohlc"
            | "bar"
            | "volume"
            | "area"
            | "scatter"
            | "heatmap"
            | "multi_line"
    ) {
        chart.summary = "Unsupported chart type".into();
        return chart;
    }
    if !width.is_finite() || !height.is_finite() || width <= 0.0 || height <= 0.0 {
        return chart;
    }
    let requested = props
        .get("max_marks")
        .and_then(Value::as_u64)
        .unwrap_or(MAX_MARKS as u64)
        .clamp(1, MAX_MARKS as u64) as usize;
    let viewport_budget = if kind == "heatmap" || kind == "scatter" {
        ((width as f64 * height as f64 / 16.0).clamp(1.0, MAX_MARKS as f64)) as usize
    } else {
        ((width as f64 * 2.0).clamp(1.0, MAX_MARKS as f64)) as usize
    };
    let budget = requested.min(viewport_budget).max(1);
    let inputs: Vec<(&str, &[Value])> = if kind == "multi_line" {
        props
            .get("series")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .take(MAX_SERIES.min(budget))
                    .map(|s| {
                        (
                            s.get("name").and_then(Value::as_str).unwrap_or("Series"),
                            s.get("points")
                                .and_then(Value::as_array)
                                .map(Vec::as_slice)
                                .unwrap_or(&[]),
                        )
                    })
                    .collect()
            })
            .unwrap_or_default()
    } else {
        let values = if kind == "heatmap" {
            props.get("cells").or_else(|| props.get("points"))
        } else if matches!(kind, "candlestick" | "ohlc" | "volume") {
            props.get("candles").or_else(|| props.get("points"))
        } else {
            props.get("points")
        };
        vec![(
            "",
            values
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or(&[]),
        )]
    };
    let count = inputs.len().max(1);
    let data: Vec<Vec<Option<Point>>> = inputs
        .iter()
        .enumerate()
        .map(|(i, (_, v))| {
            sample(
                v,
                kind,
                budget / count + usize::from(i < budget % count),
                MAX_INPUT_POINTS / count,
            )
        })
        .collect();
    chart.series = inputs
        .iter()
        .enumerate()
        .map(|(i, (name, _))| {
            if name.is_empty() {
                format!("Series {}", i + 1)
            } else {
                name.chars().take(80).collect()
            }
        })
        .collect();
    chart.sampled_points = data.iter().flatten().filter(|p| p.is_some()).count();
    if chart.sampled_points == 0 {
        return chart;
    }
    let all: Vec<Point> = data.iter().flatten().filter_map(|p| *p).collect();
    let (xmin, xmax) = range(all.iter().map(|p| p.x));
    let (mut ymin, mut ymax) = range(all.iter().flat_map(|p| [p.low, p.high]));
    if matches!(kind, "bar" | "volume" | "area") {
        ymin = ymin.min(0.0);
        ymax = ymax.max(0.0);
    }
    let x = |v| 0.04 + unit(v, xmin, xmax) * 0.92;
    let y = |v| 0.96 - unit(v, ymin, ymax) * 0.92;
    let zero = y(0.0);
    let cell_x = if matches!(kind, "ohlc" | "candlestick" | "bar" | "volume" | "heatmap") {
        (spacing(all.iter().map(|p| x(p.x)).collect()) * 0.8).min(0.08)
    } else {
        0.0
    };
    let cell_y = if kind == "heatmap" {
        (spacing(all.iter().map(|p| y(p.y)).collect()) * 0.8).min(0.08)
    } else {
        0.0
    };
    let (vmin, vmax) = range(all.iter().map(|p| p.value));
    for (series, points) in data.iter().enumerate() {
        let color = series as u8;
        let mut path = vec![];
        let mut previous: Option<[f32; 2]> = None;
        for point in points {
            let Some(p) = point else {
                flush(&mut path, color, &mut chart.primitives);
                previous = None;
                continue;
            };
            let at = [x(p.x), y(p.y)];
            match kind {
                "line" | "multi_line" | "area" => {
                    if kind == "area" {
                        if let Some(a) = previous {
                            // Split at zero crossings to avoid overlapping bow-tie fills.
                            let mut segments = vec![(a, at)];
                            if (a[1] - zero) * (at[1] - zero) < 0.0 {
                                let t = (zero - a[1]) / (at[1] - a[1]);
                                let cross = [a[0] + t * (at[0] - a[0]), zero];
                                segments = vec![(a, cross), (cross, at)];
                            }
                            for (a, b) in segments {
                                for tri in [[a, b, [b[0], zero]], [a, [b[0], zero], [a[0], zero]]] {
                                    chart.primitives.push(Primitive::Triangle {
                                        points: tri,
                                        color,
                                        opacity: 0.25,
                                    });
                                }
                            }
                        }
                    }
                    path.push(at);
                    previous = Some(at);
                }
                "scatter" => chart.primitives.push(Primitive::Dot {
                    x: at[0],
                    y: at[1],
                    radius: 0.008,
                    color,
                }),
                "bar" | "volume" => chart.primitives.push(Primitive::Rect {
                    x: at[0] - cell_x / 2.0,
                    y: at[1].min(zero),
                    width: cell_x,
                    height: (at[1] - zero).abs(),
                    color: if p.y < 0.0 { 2 } else { 0 },
                    opacity: 1.0,
                }),
                "heatmap" => chart.primitives.push(Primitive::Rect {
                    x: at[0] - cell_x / 2.0,
                    y: at[1] - cell_y / 2.0,
                    width: cell_x,
                    height: cell_y,
                    color: 0,
                    opacity: 0.15 + unit(p.value, vmin, vmax) * 0.85,
                }),
                "candlestick" | "ohlc" => {
                    let color = if p.y >= p.open { 1 } else { 2 };
                    chart.primitives.push(Primitive::Path {
                        points: vec![[at[0], y(p.low)], [at[0], y(p.high)]],
                        color,
                        fill: false,
                    });
                    if kind == "candlestick" && p.open != p.y {
                        chart.primitives.push(Primitive::Rect {
                            x: at[0] - cell_x / 2.0,
                            y: y(p.open).min(at[1]),
                            width: cell_x,
                            height: (y(p.open) - at[1]).abs(),
                            color,
                            opacity: 1.0,
                        });
                    } else if kind == "candlestick" {
                        chart.primitives.push(Primitive::Path {
                            points: vec![
                                [at[0] - cell_x / 2.0, at[1]],
                                [at[0] + cell_x / 2.0, at[1]],
                            ],
                            color,
                            fill: false,
                        });
                    } else {
                        chart.primitives.push(Primitive::Path {
                            points: vec![[at[0] - cell_x / 2.0, y(p.open)], [at[0], y(p.open)]],
                            color,
                            fill: false,
                        });
                        chart.primitives.push(Primitive::Path {
                            points: vec![[at[0], at[1]], [at[0] + cell_x / 2.0, at[1]]],
                            color,
                            fill: false,
                        });
                    }
                }
                _ => {}
            }
        }
        flush(&mut path, color, &mut chart.primitives);
    }
    let label = kind.replace('_', " ");
    let reduced = inputs.iter().map(|(_, v)| v.len()).sum::<usize>() > chart.sampled_points;
    chart.summary = format!(
        "{label}: {}{} samples; low {ymin}; high {ymax}; last {}",
        if reduced { "sampled " } else { "" },
        chart.sampled_points,
        all.last().unwrap().y
    );
    if kind == "multi_line" {
        chart.summary.push_str(&format!(
            "; {} series: {}",
            chart.series.len(),
            chart.series.join(", ")
        ));
    }
    if kind == "heatmap" {
        chart
            .summary
            .push_str(&format!("; intensity {vmin} to {vmax}"));
    }
    chart
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn chart(value: Value) -> Chart {
        build(value.as_object().unwrap(), 400.0, 200.0)
    }
    #[test]
    fn kinds_build_distinct_semantic_geometry() {
        for kind in [
            "line",
            "bar",
            "volume",
            "area",
            "scatter",
            "heatmap",
            "candlestick",
            "ohlc",
            "multi_line",
        ] {
            let c = chart(
                json!({"chart_type":kind,"points":[{"x":0,"y":-2,"value":1,"open":2,"high":5,"low":1,"close":3,"volume":10},{"x":1,"y":4,"value":2,"open":4,"high":5,"low":1,"close":2,"volume":20}],"series":[{"name":"a","points":[1,2]},{"name":"b","points":[3,4]}]}),
            );
            assert!(!c.primitives.is_empty(), "{kind}");
            assert_eq!(c.chart_type, kind);
            assert!(c.summary.contains("samples"));
            assert!(serde_json::to_string(&c).is_ok());
        }
        let p = json!({"points":[{"open":1,"high":3,"low":0,"close":2}]});
        let mut props = p.as_object().unwrap().clone();
        props.insert("chart_type".into(), json!("ohlc"));
        assert_eq!(build(&props, 200.0, 100.0).primitives.len(), 3);
        props.insert("chart_type".into(), json!("candlestick"));
        assert_eq!(build(&props, 200.0, 100.0).primitives.len(), 2);
    }
    #[test]
    fn bucketed_bars_keep_open_high_low_close_and_total_volume() {
        let v = json!([{"open":3,"high":6,"low":2,"close":4,"volume":5},{"open":4,"high":7,"low":1,"close":2,"volume":8}]);
        let bars = v.as_array().unwrap();
        let candle = sample(bars, "ohlc", 1, 16)[0].unwrap();
        assert_eq!(
            (candle.open, candle.high, candle.low, candle.y),
            (3.0, 7.0, 1.0, 2.0)
        );
        assert_eq!(sample(bars, "volume", 1, 16)[0].unwrap().y, 13.0);
    }
    #[test]
    fn signed_baselines_flat_data_gaps_and_bad_config_are_safe() {
        let c = chart(json!({"chart_type":"bar","points":[-2,2]}));
        let rects: Vec<_> = c
            .primitives
            .iter()
            .filter_map(|p| {
                if let Primitive::Rect { y, height, .. } = p {
                    Some((*y, *height))
                } else {
                    None
                }
            })
            .collect();
        assert!((rects[0].0 - (rects[1].0 + rects[1].1)).abs() < 0.0001);
        let c = chart(json!({"points":[2,2,null,2,"bad",2]}));
        assert_eq!(c.sampled_points, 4);
        assert_eq!(c.primitives.len(), 3);
        assert!(
            chart(json!({"chart_type":"bad","points":[1]}))
                .primitives
                .is_empty()
        );
        assert!(chart(json!({"points":[null,"3",{}]})).primitives.is_empty());
        assert!(
            build(json!({"points":[1]}).as_object().unwrap(), f32::NAN, 50.0)
                .primitives
                .is_empty()
        );
        let c = chart(json!({"points":[-1e308,1e308]}));
        assert!(serde_json::to_string(&c).is_ok());
        if let Primitive::Path { points, .. } = &c.primitives[0] {
            assert!(
                points
                    .iter()
                    .flatten()
                    .all(|v| v.is_finite() && (0.0..=1.0).contains(v))
            );
        } else {
            panic!("expected path");
        }
    }
    #[test]
    fn point_series_viewport_and_geometry_budgets_are_bounded() {
        let points: Vec<_> = (0..100_000).map(|i| json!(i % 17)).collect();
        let c = chart(json!({"chart_type":"area","points":points,"max_marks":64}));
        assert_eq!(c.sampled_points, 64);
        assert!(c.primitives.len() <= 4 * 64 + 1);
        let c = chart(
            json!({"chart_type":"multi_line","series":(0..20).map(|i|json!({"name":format!("s{i}"),"points":[1,2,3]})).collect::<Vec<_>>(),"max_marks":10}),
        );
        assert_eq!(c.series.len(), 8);
        assert!(c.sampled_points <= 10);
        assert!(c.primitives.iter().enumerate().all(|(i, p)| match p {
            Primitive::Path { color, .. } | Primitive::Dot { color, .. } => *color == i as u8,
            _ => false,
        }));
        let c = build(json!({"points":[1,2,3,4,5]}).as_object().unwrap(), 1.0, 1.0);
        assert!(c.sampled_points <= 2);
    }
}
