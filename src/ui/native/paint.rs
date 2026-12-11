use super::{Bounds, Layout, LiveUi, Node, TOOLBAR, number, slots, steps};
use crate::ui::{theme, web::Theme};
use macroquad::prelude::*;
use serde_json::Value;

#[derive(Clone, Copy)]
struct Ink {
    bg: Color,
    surface: Color,
    raised: Color,
    text: Color,
    muted: Color,
    border: Color,
    accent: Color,
    on: Color,
    up: Color,
    down: Color,
}

fn hex(s: &str) -> Option<Color> {
    let s = s.strip_prefix('#')?;
    if !s.is_ascii() {
        return None;
    }
    let short = matches!(s.len(), 3 | 4);
    if !short && !matches!(s.len(), 6 | 8) {
        return None;
    }
    let channel = |i: usize| {
        if short {
            u8::from_str_radix(s.get(i..i + 1)?, 16)
                .ok()
                .map(|n| n * 17)
        } else {
            u8::from_str_radix(s.get(2 * i..2 * i + 2)?, 16).ok()
        }
    };
    Some(Color::from_rgba(
        channel(0)?,
        channel(1)?,
        channel(2)?,
        channel(3).unwrap_or(255),
    ))
}
impl Ink {
    fn new(t: &Theme) -> Self {
        let p = t.palette();
        let c = |s| hex(s).unwrap_or(WHITE);
        let mut ink = Self {
            bg: c(p.background),
            surface: c(p.surface),
            raised: c(p.raised),
            text: c(p.text),
            muted: c(p.muted),
            border: c(p.border),
            accent: c(p.accent),
            on: c(p.on_accent),
            up: c(p.positive),
            down: c(p.negative),
        };
        if t.preset.is_none() {
            ink.accent = c(&t.accent);
            ink.on = c(theme::on_accent(&t.accent).unwrap_or("#ffffff"));
        }
        ink
    }
    fn override_node(mut self, n: &Node) -> Self {
        if let Some(a) = n.props.get("appearance") {
            let read = |k: &str| a.get(k).and_then(Value::as_str).and_then(hex);
            if let Some(c) = read("surface") {
                self.surface = c;
            }
            if let Some(c) = read("foreground") {
                self.text = c;
                self.muted = c;
            }
            if let Some(c) = read("border") {
                self.border = c;
            }
            if let Some(s) = a.get("accent").and_then(Value::as_str)
                && let Some(c) = hex(s)
            {
                self.accent = c;
                self.on = hex(theme::on_accent(s).unwrap_or("#ffffff")).unwrap_or(WHITE);
            }
        }
        self
    }
}

enum Mark {
    Box(Bounds, Color, f32),
    Line(f32, f32, f32, f32, f32, Color),
    Dot(f32, f32, f32, Color),
    Text {
        bounds: Bounds,
        text: String,
        size: f32,
        color: Color,
        wrap: bool,
    },
}
struct Layer {
    id: String,
    clip: Bounds,
    rect: Bounds,
    interactive: bool,
    marks: Vec<Mark>,
    data_clip: Bounds,
    data: Vec<Mark>,
}
pub(super) struct Scene {
    pub layout: Layout,
    pub controls: Vec<String>,
    layers: Vec<Layer>,
    ink: Ink,
    preset: Option<String>,
}

fn display(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        value => value.to_string(),
    }
}
fn prop(n: &Node, k: &str) -> String {
    n.props.get(k).map(display).unwrap_or_default()
}
fn inset(r: Bounds, d: f32) -> Bounds {
    Bounds::new(
        r.x + d,
        r.y + d,
        (r.width - 2.0 * d).max(0.0),
        (r.height - 2.0 * d).max(0.0),
    )
}
fn band(r: Bounds, x: f32, y: f32, h: f32) -> Bounds {
    Bounds::new(r.x + x, r.y + y, (r.width - x * 2.0).max(0.0), h.max(0.0))
}
fn label(m: &mut Vec<Mark>, r: Bounds, text: impl Into<String>, size: f32, c: Color) {
    m.push(Mark::Text {
        bounds: r,
        text: text.into(),
        size,
        color: c,
        wrap: false,
    });
}
fn panel(m: &mut Vec<Mark>, r: Bounds, p: Ink, rad: f32) {
    m.push(Mark::Box(r, p.border, rad));
    m.push(Mark::Box(inset(r, 1.0), p.surface, (rad - 1.0).max(0.0)));
}
fn rule(m: &mut Vec<Mark>, r: Bounds, y: f32, c: Color) {
    m.push(Mark::Line(r.x, y, r.x + r.width, y, 1.0, c));
}

impl Scene {
    pub fn render(app: &LiveUi, layout: Layout) -> Self {
        let theme = &app.config().theme;
        let ink = Ink::new(theme);
        let doc = app.document();
        let mut controls = Vec::new();
        let mut layers = Vec::with_capacity(layout.items.len());
        let mut stack = Vec::<(Ink, bool, f32)>::new();
        // Layout records ranges in the same preorder as visible items.
        let mut ranges = layout.virtual_ranges.iter().peekable();
        for item in &layout.items {
            let n = doc.node(&item.id).expect("retained layout node");
            stack.truncate(item.depth as usize);
            let (parent, disabled, radius) =
                stack.last().copied().unwrap_or((ink, false, theme.radius));
            let p = parent.override_node(n);
            let radius = n
                .props
                .get("appearance")
                .and_then(|a| a.get("radius"))
                .and_then(Value::as_f64)
                .filter(|r| r.is_finite())
                .map_or(radius, |r| r.clamp(0.0, 32.0) as f32);
            let disabled = disabled || n.props.get("disabled") == Some(&Value::Bool(true));
            stack.push((p, disabled, radius));
            let interactive = !disabled
                && ["click", "change", "select"]
                    .iter()
                    .any(|e| n.events.contains_key(*e));
            if interactive {
                controls.push(n.id.clone());
            }
            let mut marks = Vec::new();
            if n.props
                .get("appearance")
                .and_then(|a| a.get("surface"))
                .and_then(Value::as_str)
                .and_then(hex)
                .is_some()
            {
                marks.push(Mark::Box(item.rect, p.surface, 0.0));
            }
            widget(&mut marks, n, item.rect, p, radius, theme.density, disabled);
            let padding = n.style.padding;
            let header = crate::ui::layout::header_height(n);
            let data_clip = Bounds::new(
                item.rect.x + padding,
                item.rect.y + padding + header,
                (item.rect.width - 2.0 * padding).max(0.0),
                (item.rect.height - 2.0 * padding - header).max(0.0),
            )
            .intersection(item.clip);
            let mut data = Vec::new();
            if ranges.peek().is_some_and(|range| range.id == n.id) {
                let range = ranges.next().expect("peeked virtual range");
                let columns = n
                    .props
                    .get("columns")
                    .and_then(Value::as_array)
                    .map(Vec::as_slice)
                    .unwrap_or(&[]);
                for index in range.start..range.end {
                    let y = range.offset_y + (index - range.start) as f32 * range.row_height;
                    let row = Bounds::new(
                        item.rect.x + padding,
                        y,
                        (item.rect.width - 2.0 * padding).max(0.0),
                        range.row_height,
                    );
                    if row.intersection(data_clip).is_empty() {
                        continue;
                    }
                    if let Some(val) = app.native_row(&n.id, index) {
                        if columns.is_empty() {
                            label(&mut data, inset(row, 2.0), display(&val), 15.0, p.text);
                        } else {
                            cells(&mut data, row, columns, Some(&val), p);
                        }
                    }
                }
            }
            layers.push(Layer {
                id: item.id.clone(),
                clip: item.clip,
                rect: item.rect,
                interactive,
                marks,
                data_clip,
                data,
            });
        }
        Self {
            layout,
            controls,
            layers,
            ink,
            preset: theme.preset.clone(),
        }
    }

    pub fn draw(&self, title: &str, font: Option<&Font>, pointer: (f32, f32), focus: Option<&str>) {
        clear_background(self.ink.bg);
        let hover = self.layout.hit_test(pointer.0, pointer.1);
        for layer in &self.layers {
            if layer.marks.is_empty() && layer.data.is_empty() && !layer.interactive {
                continue;
            }
            clip(Some(layer.clip));
            for mark in &layer.marks {
                draw_mark(mark, font, layer.clip);
            }
            if !layer.data_clip.is_empty() {
                clip(Some(layer.data_clip));
                for mark in &layer.data {
                    draw_mark(mark, font, layer.data_clip);
                }
                clip(Some(layer.clip));
            }
            if layer.interactive
                && (hover == Some(layer.id.as_str()) || focus == Some(layer.id.as_str()))
            {
                let r = inset(layer.rect, 1.0);
                draw_rectangle_lines(r.x, r.y, r.width, r.height, 2.0, self.ink.accent);
            }
        }
        clip(None);
        let w = self.layout.viewport.width;
        draw_rectangle(0.0, 0.0, w, TOOLBAR, self.ink.surface);
        draw_line(0.0, TOOLBAR - 1.0, w, TOOLBAR - 1.0, 1.0, self.ink.border);
        if w > 500.0 {
            draw_string(title, 12.0, 28.0, 18.0, self.ink.text, font);
        }
        for (name, r) in slots(w) {
            let active = self.preset.as_deref() == Some(name);
            fill(
                r,
                if active {
                    self.ink.accent
                } else {
                    self.ink.raised
                },
                5.0,
            );
            let size = 15.0;
            let mw = measure_text(name, font, size as u16, 1.0).width;
            draw_string(
                name,
                r.x + ((r.width - mw) / 2.0).max(0.0),
                r.y + 21.0,
                size,
                if active { self.ink.on } else { self.ink.text },
                font,
            );
        }
    }
}

fn widget(m: &mut Vec<Mark>, n: &Node, r: Bounds, p: Ink, rad: f32, density: f32, disabled: bool) {
    let text = &n.text;
    let fs = (16.0 * density).clamp(11.0, 23.0);
    let muted = if disabled { p.muted } else { p.text };
    match n.kind.as_str() {
        "container" | "row" | "column" => {}
        "card" | "hud" | "page" | "sidebar" => {
            panel(m, r, p, rad);
            if !text.is_empty() {
                label(m, band(r, n.style.padding, 4.0, 32.0), text, 20.0, p.text);
            }
        }
        "heading" => label(
            m,
            band(r, 2.0, 0.0, r.height),
            text,
            if n.props.get("level").and_then(Value::as_u64).unwrap_or(1) == 1 {
                33.0
            } else {
                21.0
            },
            p.text,
        ),
        "button" => {
            m.push(Mark::Box(
                r,
                if disabled { p.raised } else { p.accent },
                rad.min(9.0),
            ));
            label(
                m,
                inset(r, 8.0),
                text,
                fs,
                if disabled { p.muted } else { p.on },
            );
        }
        "switch" | "toggle" | "checkbox" => {
            let on = n.props.get("checked") == Some(&Value::Bool(true));
            let y = r.y + r.height * 0.5;
            if n.kind == "checkbox" {
                m.push(Mark::Box(
                    Bounds::new(r.x + 5.0, y - 9.0, 18.0, 18.0),
                    if on { p.accent } else { p.border },
                    3.0,
                ));
                if on {
                    m.push(Mark::Line(r.x + 9.0, y, r.x + 13.0, y + 4.0, 2.0, p.on));
                    m.push(Mark::Line(
                        r.x + 13.0,
                        y + 4.0,
                        r.x + 20.0,
                        y - 5.0,
                        2.0,
                        p.on,
                    ));
                }
            } else {
                m.push(Mark::Box(
                    Bounds::new(r.x + 3.0, y - 9.0, 33.0, 18.0),
                    if on { p.accent } else { p.border },
                    9.0,
                ));
                m.push(Mark::Dot(
                    r.x + if on { 26.0 } else { 12.0 },
                    y,
                    6.0,
                    if on { p.on } else { p.surface },
                ));
            }
            label(
                m,
                Bounds::new(r.x + 40.0, r.y, (r.width - 42.0).max(0.0), r.height),
                text,
                fs,
                muted,
            );
        }
        "input" | "textarea" => {
            label(m, band(r, 4.0, 0.0, 20.0), text, 14.0, p.muted);
            let field = band(r, 1.0, 21.0, r.height - 22.0);
            panel(m, field, p, rad * 0.5);
            let value = prop(n, "value");
            let blank = value.is_empty();
            label(
                m,
                inset(field, 5.0),
                if blank { prop(n, "placeholder") } else { value },
                fs,
                if blank { p.muted } else { p.text },
            );
        }
        "slider" | "health_bar" | "progress" => {
            let (min, max, _) = steps(n);
            let v = number(n, "value", min);
            let t = if max == min {
                0.0
            } else {
                ((v - min) / (max - min)).clamp(0.0, 1.0) as f32
            };
            let bar = band(r, 12.0, r.height - 13.0, 5.0);
            label(
                m,
                band(r, 10.0, 0.0, r.height - 15.0),
                format!("{text}   {v}"),
                fs,
                p.text,
            );
            m.push(Mark::Box(bar, p.raised, 2.0));
            m.push(Mark::Box(
                Bounds {
                    width: bar.width * t,
                    ..bar
                },
                p.accent,
                2.0,
            ));
            if n.kind == "slider" {
                m.push(Mark::Dot(bar.x + bar.width * t, bar.y + 2.5, 6.0, p.accent));
            }
        }
        "inventory" => {
            label(m, band(r, 6.0, 0.0, 21.0), text, 15.0, p.muted);
            if let Some(opts) = n.props.get("options").and_then(Value::as_array) {
                let w = (r.width - 12.0).max(0.0) / opts.len().max(1) as f32;
                for (i, opt) in opts.iter().enumerate() {
                    let cell = Bounds::new(
                        r.x + 6.0 + i as f32 * w,
                        r.y + 23.0,
                        (w - 4.0).max(0.0),
                        (r.height - 26.0).max(0.0),
                    );
                    let active = Some(opt.get("value").unwrap_or(opt)) == n.props.get("value");
                    m.push(Mark::Box(
                        cell,
                        if active { p.accent } else { p.raised },
                        rad * 0.6,
                    ));
                    label(
                        m,
                        inset(cell, 6.0),
                        display(opt.get("label").unwrap_or(opt)),
                        fs,
                        if active { p.on } else { p.text },
                    );
                }
            }
        }
        "stat" | "price_ticker" => {
            panel(m, r, p, rad);
            label(m, band(r, 13.0, 8.0, 23.0), text, 15.0, p.muted);
            label(m, band(r, 13.0, 32.0, 39.0), prop(n, "value"), 30.0, p.text);
            label(
                m,
                band(r, 13.0, 74.0, 20.0),
                prop(n, "description"),
                13.0,
                p.muted,
            );
        }
        "chart" | "minimap" => {
            panel(m, r, p, rad);
            label(m, band(r, 12.0, 4.0, 27.0), text, 17.0, p.text);
            let plot = band(r, 16.0, 34.0, r.height - 44.0);
            for i in 0..=3 {
                rule(m, plot, plot.y + plot.height * i as f32 / 3.0, p.border);
            }
            let points = n
                .props
                .get("points")
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            if n.kind == "minimap" {
                for i in 0..=8 {
                    let x = plot.x + plot.width * i as f32 / 8.0;
                    m.push(Mark::Line(
                        x,
                        plot.y,
                        x,
                        plot.y + plot.height,
                        1.0,
                        p.border,
                    ));
                }
                for pt in points {
                    if let (Some(x), Some(y)) = (
                        pt.get("x").and_then(Value::as_f64),
                        pt.get("y").and_then(Value::as_f64),
                    ) {
                        let x = plot.x + plot.width * (x as f32 / 100.0).clamp(0.0, 1.0);
                        let y = plot.y + plot.height * (y as f32 / 100.0).clamp(0.0, 1.0);
                        m.push(Mark::Dot(x, y, 5.0, p.accent));
                        m.push(Mark::Dot(x, y, 2.0, p.on));
                    }
                }
            } else {
                let numbers: Vec<_> = points.iter().filter_map(Value::as_f64).collect();
                let min = numbers.iter().copied().fold(f64::INFINITY, f64::min);
                let max = numbers.iter().copied().fold(f64::NEG_INFINITY, f64::max);
                let mut prev = None;
                for (i, v) in numbers.iter().enumerate() {
                    let x = plot.x
                        + plot.width * i as f32 / (numbers.len().saturating_sub(1)).max(1) as f32;
                    let t = if max == min {
                        0.5
                    } else {
                        ((v - min) / (max - min)) as f32
                    };
                    let y = plot.y + plot.height * (1.0 - t);
                    if let Some((a, b)) = prev {
                        m.push(Mark::Line(a, b, x, y, 2.5, p.accent));
                    }
                    prev = Some((x, y));
                }
                if let Some((x, y)) = prev {
                    m.push(Mark::Dot(x, y, 3.5, p.accent));
                }
            }
        }
        "order_book" | "table" | "data_table" | "position_table" | "scoreboard" => {
            panel(m, r, p, rad);
            let columns = n
                .props
                .get("columns")
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            if n.virtual_rows.is_some() {
                cells(m, band(r, 8.0, 0.0, 30.0), columns, None, p);
                return;
            }
            label(m, band(r, 12.0, 5.0, 29.0), text, 18.0, p.text);
            cells(m, band(r, 8.0, 38.0, 24.0), columns, None, p);
            if let Some(rows) = n.props.get("rows").and_then(Value::as_array) {
                let count = ((r.height - 65.0) / 26.0).floor().max(0.0) as usize;
                if rows.is_empty() {
                    label(m, band(r, 12.0, 66.0, 40.0), "No rows", 15.0, p.muted);
                }
                for (i, row) in rows[rows.len().saturating_sub(count)..].iter().enumerate() {
                    let band = band(r, 8.0, 65.0 + i as f32 * 26.0, 26.0);
                    rule(m, band, band.y, p.border);
                    cells(m, band, columns, Some(row), p);
                }
            }
        }
        "separator" => rule(m, r, r.y + r.height / 2.0, p.border),
        _ => {
            m.push(Mark::Text {
                bounds: band(r, 2.0, 0.0, r.height),
                text: text.clone(),
                size: fs,
                color: p.text,
                wrap: true,
            });
        }
    }
}
fn cells(m: &mut Vec<Mark>, r: Bounds, columns: &[Value], row: Option<&Value>, p: Ink) {
    let width = r.width / columns.len().max(1) as f32;
    for (i, col) in columns.iter().enumerate() {
        let key = col.get("key").unwrap_or(col).as_str().unwrap_or("");
        let text = match row {
            Some(v) => v
                .get(key)
                .or_else(|| v.get(i))
                .map(display)
                .unwrap_or_default(),
            None => display(col.get("label").unwrap_or(col)),
        };
        let color = match (key, text.as_str()) {
            ("side", "ask" | "SELL") => p.down,
            ("side", "bid" | "BUY") => p.up,
            _ if row.is_some() => p.text,
            _ => p.muted,
        };
        label(
            m,
            Bounds::new(
                r.x + 5.0 + width * i as f32,
                r.y,
                (width - 8.0).max(0.0),
                r.height,
            ),
            text,
            15.0,
            color,
        );
    }
}

fn clip(r: Option<Bounds>) {
    let dpi = screen_dpi_scale();
    // Macroquad queues each draw with its current physical-pixel scissor.
    unsafe {
        get_internal_gl().quad_gl.scissor(r.map(|r| {
            let x = (r.x * dpi).floor();
            let y = (r.y * dpi).floor();
            (
                x as i32,
                y as i32,
                ((r.x + r.width) * dpi - x).ceil() as i32,
                ((r.y + r.height) * dpi - y).ceil() as i32,
            )
        }));
    }
}
fn fill(r: Bounds, c: Color, radius: f32) {
    if r.is_empty() {
        return;
    }
    let d = radius.clamp(0.0, r.width.min(r.height) * 0.5);
    if d < 1.0 {
        draw_rectangle(r.x, r.y, r.width, r.height, c);
        return;
    }
    draw_rectangle(r.x + d, r.y, r.width - 2.0 * d, r.height, c);
    draw_rectangle(r.x, r.y + d, r.width, r.height - 2.0 * d, c);
    for x in [r.x + d, r.x + r.width - d] {
        for y in [r.y + d, r.y + r.height - d] {
            draw_circle(x, y, d, c);
        }
    }
}
fn draw_string(s: &str, x: f32, y: f32, size: f32, color: Color, font: Option<&Font>) {
    draw_text_ex(
        s,
        x,
        y,
        TextParams {
            font,
            font_size: size.round() as u16,
            color,
            ..Default::default()
        },
    );
}
fn draw_mark(mark: &Mark, font: Option<&Font>, parent: Bounds) {
    match mark {
        Mark::Box(r, c, rad) => fill(*r, *c, *rad),

        Mark::Dot(x, y, r, c) => draw_circle(*x, *y, *r, *c),
        Mark::Line(x, y, xx, yy, w, c) => draw_line(*x, *y, *xx, *yy, *w, *c),
        Mark::Text {
            bounds: r,
            text,
            size,
            color,
            wrap,
        } => {
            if text.is_empty() || r.intersection(parent).is_empty() {
                return;
            }
            clip(Some(r.intersection(parent)));
            let height = size * 1.25;
            if *wrap
                && r.height >= 2.0 * height
                && measure_text(text, font, size.round() as u16, 1.0).width > r.width
            {
                let mut line = String::new();
                let space = measure_text(" ", font, size.round() as u16, 1.0).width;
                let mut line_width = 0.0;
                let mut y = r.y + size;
                for word in text.split_whitespace() {
                    let width = measure_text(word, font, size.round() as u16, 1.0).width;
                    if !line.is_empty() && line_width + space + width > r.width {
                        draw_string(&line, r.x, y, *size, *color, font);
                        y += height;
                        if y > r.y + r.height {
                            break;
                        }
                        line.clear();
                        line_width = 0.0;
                    }
                    if !line.is_empty() {
                        line.push(' ');
                        line_width += space;
                    }
                    line.push_str(word);
                    line_width += width;
                }
                if y <= r.y + r.height {
                    draw_string(&line, r.x, y, *size, *color, font);
                }
            } else {
                draw_string(
                    text,
                    r.x,
                    r.y + (r.height - size) * 0.5 + size * 0.78,
                    *size,
                    *color,
                    font,
                );
            }
            clip(Some(parent));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{Edit, EditBatch, NodePatch, VirtualRows, layout, live::UiEvent};
    use serde_json::json;

    fn trading() -> LiveUi {
        LiveUi::from_source(include_str!("../../../examples/ui/trading.fluxr")).unwrap()
    }

    fn render(ui: &LiveUi) -> Scene {
        Scene::render(
            ui,
            layout(ui.document(), Bounds::new(0.0, TOOLBAR, 1000.0, 2400.0)).unwrap(),
        )
    }

    fn event(ui: &mut LiveUi, id: &str, value: Value) {
        ui.event(UiEvent {
            expected_revision: ui.document().revision(),
            id: id.into(),
            event: if id == "trade-size" {
                "change"
            } else {
                "click"
            }
            .into(),
            value,
        })
        .unwrap();
    }

    #[test]
    fn trading_render_tracks_injected_layout_and_retains_handlers_across_themes() {
        let mut ui = trading();
        event(&mut ui, "trade-size", json!(2));
        event(&mut ui, "paper-buy", Value::Null);
        let before = render(&ui);
        let chart = before.layout.item("price-chart").unwrap().rect;
        assert!(before.controls.iter().any(|id| id == "paper-buy"));
        assert!(!before.controls.iter().any(|id| id == "risk-limit"));
        ui.inject(ui.document().revision(), "trading-desk".into(), Some(0),
            Some("fluxr 1\npub render 1 ctx uint uint ret call ui_label 2 call ui_str 1 utf8 \"agent-note\" call ui_str 1 utf8 \"Session note\"\n"),
            None, Value::Null).unwrap();
        let inserted = render(&ui);
        let shifted = inserted.layout.item("price-chart").unwrap().rect;
        assert!(shifted.y > chart.y);
        assert!(inserted.layout.item("agent-note").is_some());
        let position = ui.document().node("position").unwrap().props.clone();
        let history = ui.document().node("trade-history").unwrap().props.clone();
        for preset in theme::PRESETS {
            ui.set_theme_preset(ui.document().revision(), preset)
                .unwrap();
            let scene = render(&ui);
            assert_eq!(scene.layout.item("price-chart").unwrap().rect, shifted);
            assert_eq!(ui.document().node("position").unwrap().props, position);
            assert_eq!(ui.document().node("trade-history").unwrap().props, history);
            assert!(
                scene
                    .layers
                    .iter()
                    .all(|layer| layer.clip.intersection(scene.layout.viewport) == layer.clip)
            );
        }
        // A subsequent event observes the retained position rather than reseeding it.
        event(&mut ui, "paper-sell", Value::Null);
        let final_scene = render(&ui);
        assert_eq!(
            ui.document().node("position").unwrap().props["value"],
            json!(0)
        );
        assert_eq!(
            ui.document().node("trade-history").unwrap().props["rows"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        assert!(final_scene.controls.iter().any(|id| id == "paper-sell"));
    }

    #[test]
    fn virtual_rows_have_a_separate_content_clip_below_each_sticky_header() {
        let mut ui = LiveUi::from_source("fluxr 1\npub render 1 ctx uint uint ret call ui_column 2 call ui_str 1 utf8 \"root\" call ui_array 0\n").unwrap();
        let mut edits = Vec::new();
        for id in ["first", "second"] {
            let mut node = Node::new(id, "data_table");
            node.props
                .insert("columns".into(), json!([{"key":"level","label":"Level"}]));
            node.style.height = Some(132.0);
            node.style.padding = 8.0;
            node.style.scroll_row = 10;
            node.style.scroll_y = 7.0;
            node.virtual_rows = Some(VirtualRows {
                row_count: 50_000_000,
                row_height: 20.0,
                overscan: 2,
            });
            edits.push(Edit::Insert {
                parent: "root".into(),
                index: None,
                node,
            });
        }
        ui.apply(EditBatch {
            expected_revision: ui.document().revision(),
            edits,
        })
        .unwrap();
        ui.set_row_provider(ui.document().revision(), |_, row| {
            Some(json!({"level":row}))
        })
        .unwrap();
        let scene = render(&ui);
        assert_eq!(scene.layout.virtual_ranges.len(), 2);
        for id in ["first", "second"] {
            let layer = scene.layers.iter().find(|layer| layer.id == id).unwrap();
            let range = scene
                .layout
                .virtual_ranges
                .iter()
                .find(|range| range.id == id)
                .unwrap();
            assert_eq!(layer.data_clip.y, layer.rect.y + 8.0 + 32.0);
            assert_eq!(layer.data_clip.height, 132.0 - 16.0 - 32.0);
            assert!(range.offset_y < layer.data_clip.y);
            assert!(!layer.data.is_empty());
            assert!(layer.data.len() <= 6);
            assert!(layer.data.iter().all(|mark| match mark {
                Mark::Text { bounds, .. } => !bounds.intersection(layer.data_clip).is_empty(),
                _ => false,
            }));
        }
    }

    #[test]
    fn local_radius_inherits_through_rendered_subtrees() {
        let mut ui = trading();
        ui.apply(EditBatch {
            expected_revision: ui.document().revision(),
            edits: vec![Edit::Update {
                id: "trading-desk".into(),
                patch: NodePatch {
                    props: Some(
                        serde_json::from_value(json!({"appearance":{"radius":6}})).unwrap(),
                    ),
                    ..Default::default()
                },
            }],
        })
        .unwrap();
        let scene = render(&ui);
        let chart = scene
            .layers
            .iter()
            .find(|layer| layer.id == "price-chart")
            .unwrap();
        assert!(matches!(chart.marks.first(), Some(Mark::Box(_, _, radius)) if *radius == 6.0));
    }
}
