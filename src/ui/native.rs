//! Native window and loopback MCP endpoint sharing a retained FluxR application.
mod paint;
pub mod play;

use super::{
    Layout, Node, Rect as Bounds,
    live::{LiveUi, UiEvent},
    server,
    theme::PRESETS,
};
use anyhow::Result;
use macroquad::{Window, miniquad, prelude::*};
use paint::Scene;
use serde_json::{Value, json};
use std::path::Path;
use std::sync::{Arc, Mutex};

const TOOLBAR: f32 = 44.0;

#[cfg(windows)]
mod windows_wake {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentThreadId() -> u32;
    }
    #[link(name = "user32")]
    unsafe extern "system" {
        fn PostThreadMessageW(thread: u32, message: u32, w: usize, l: isize) -> i32;
    }

    pub fn render_thread() -> u32 {
        // The native window has been created and its message queue exists here.
        unsafe { GetCurrentThreadId() }
    }

    pub fn notify(thread: u32) {
        // Miniquad drains its channel before blocking in GetMessageW. Wake the
        // owning thread with WM_NULL after queuing the redraw, including at idle.
        unsafe {
            PostThreadMessageW(thread, 0, 0, 0);
        }
    }
}

pub fn run(args: &[String]) -> Result<()> {
    let (ui, port) = server::load_application(args, "ui-native")?;
    let title = ui
        .document()
        .node(ui.document().root_id())
        .and_then(|n| n.props.get("windowTitle"))
        .and_then(Value::as_str)
        .unwrap_or_else(|| {
            Path::new(&args[0])
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("FluxR UI")
        })
        .to_owned();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let listener = runtime.block_on(server::bind(port))?;
    let addr = listener.local_addr()?;
    let ui = Arc::new(Mutex::new(ui));
    let handle = runtime.handle().clone();
    let task = runtime.spawn(server::serve_shared(listener, ui.clone()));
    let conf = macroquad::conf::Conf {
        miniquad_conf: miniquad::conf::Conf {
            window_title: title.clone(),
            window_width: 960,
            window_height: 720,
            high_dpi: true,
            platform: miniquad::conf::Platform {
                blocking_event_loop: true,
                // Input-driven windows present on demand. The desktop compositor handles refresh.
                swap_interval: Some(0),
                ..Default::default()
            },
            ..Default::default()
        },
        update_on: Some(macroquad::conf::UpdateTrigger {
            key_down: true,
            mouse_down: true,
            mouse_up: true,
            mouse_motion: true,
            mouse_wheel: true,
            touch: true,
            ..Default::default()
        }),
        ..Default::default()
    };
    Window::from_config(conf, async move {
        #[cfg(windows)]
        let render_thread = windows_wake::render_thread();
        let mut changes = ui.lock().expect("UI lock").subscribe();
        let wake = handle.spawn(async move {
            while changes.changed().await.is_ok() {
                miniquad::window::schedule_update();
                #[cfg(windows)]
                windows_wake::notify(render_thread);
            }
        });
        eprintln!("FluxR native window  {title}\nBrowser  http://{addr}/\nMCP  http://{addr}/mcp");
        if let Err(e) = show(ui, &title).await {
            eprintln!("Native window error: {e}");
        }
        wake.abort();
    });
    task.abort();
    Ok(())
}

#[derive(Default)]
struct Input {
    focus: Option<String>,
    dragged: Option<String>,
}

async fn show(ui: server::SharedUi, title: &str) -> Result<()> {
    let mut scene = None::<Scene>;
    let trace = std::env::var_os("FLUXR_UI_TRACE").is_some();
    let mut input = Input::default();
    let subscriber = macroquad::input::utils::register_input_subscriber();
    let font = std::env::var_os("WINDIR")
        .and_then(|w| std::fs::read(Path::new(&w).join("Fonts/segoeui.ttf")).ok())
        .and_then(|bytes| load_ttf_font_from_bytes(&bytes).ok());
    loop {
        let viewport = Bounds::new(
            0.0,
            TOOLBAR,
            screen_width(),
            (screen_height() - TOOLBAR).max(0.0),
        );
        let mouse = mouse_position();
        let mut wheel = Wheel::default();
        macroquad::input::utils::repeat_all_miniquad_input(&mut wheel, subscriber);
        {
            let mut app = ui.lock().expect("UI lock");
            let stale = scene.as_ref().is_none_or(|s| {
                s.layout.revision != app.document().revision() || s.layout.viewport != viewport
            });
            let old_hit = if stale && is_mouse_button_pressed(MouseButton::Left) {
                scene
                    .as_ref()
                    .and_then(|s| s.layout.hit_test(mouse.0, mouse.1))
                    .map(str::to_owned)
            } else {
                None
            };
            if stale {
                let frame = app.frame_layout(viewport)?;
                scene = Some(Scene::render(&app, frame));
            }
            let current = scene.as_ref().expect("rendered scene");
            // A simultaneous relayout must not send a click to a different button.
            let safe_press = !stale
                || mouse.1 < TOOLBAR
                || old_hit.as_deref() == current.layout.hit_test(mouse.0, mouse.1);
            if let Err(e) = input.apply(&mut app, current, mouse, safe_press, wheel.0) {
                eprintln!("Native input: {e}");
            }
            let changed = app.document().revision() != current.layout.revision;
            if changed {
                let frame = app.frame_layout(viewport)?;
                scene = Some(Scene::render(&app, frame));
            }
            if stale || changed {
                if trace {
                    eprintln!(
                        "Native layout revision {} at {}x{}",
                        app.document().revision(),
                        viewport.width,
                        viewport.height
                    );
                }
            }
        }
        let current = scene.as_ref().expect("rendered scene");
        current.draw(title, font.as_ref(), mouse, input.focus.as_deref());
        next_frame().await;
    }
}

fn option_bounds(r: Bounds, count: usize, i: usize) -> Bounds {
    let width = (r.width - 12.0).max(0.0);
    let columns = (width / 84.0).floor().max(1.0) as usize;
    let columns = columns.min(count.max(1));
    let rows = count.max(1).div_ceil(columns);
    let h = (r.height - 23.0).max(0.0) / rows as f32;
    let w = width / columns as f32;
    Bounds::new(
        r.x + 6.0 + (i % columns) as f32 * w,
        r.y + 23.0 + (i / columns) as f32 * h,
        (w - 3.0).max(0.0),
        (h - 3.0).max(0.0),
    )
}

fn slots(width: f32) -> impl Iterator<Item = (&'static str, Bounds)> {
    let step = ((width - 16.0) / PRESETS.len() as f32).clamp(0.0, 84.0);
    PRESETS.iter().enumerate().map(move |(i, &name)| {
        (
            name,
            Bounds::new(
                width - 8.0 - step * (PRESETS.len() - i) as f32,
                6.0,
                (step - 3.0).max(0.0),
                32.0,
            ),
        )
    })
}

fn emit(ui: &mut LiveUi, id: &str, event: &str, value: Value) -> Result<()> {
    ui.event(UiEvent {
        expected_revision: ui.document().revision(),
        id: id.into(),
        event: event.into(),
        value,
    })?;
    Ok(())
}

fn number(n: &Node, key: &str, default: f64) -> f64 {
    n.props.get(key).and_then(Value::as_f64).unwrap_or(default)
}

fn steps(n: &Node) -> (f64, f64, f64) {
    let min = number(n, "min", 0.0);
    (
        min,
        number(n, "max", 100.0).max(min),
        number(n, "step", 1.0).max(f64::EPSILON),
    )
}

fn slider_value(n: &Node, raw: f64) -> Value {
    let (min, max, step) = steps(n);
    let value = (min + ((raw - min) / step).round() * step).clamp(min, max);
    if value.fract() == 0.0 && value.abs() < i64::MAX as f64 {
        json!(value as i64)
    } else {
        json!(value)
    }
}

fn scroll(ui: &mut LiveUi, layout: &Layout, hit: Option<&str>, delta: f64) -> Result<()> {
    let mut id = hit.or(Some(ui.document().root_id()));
    while let Some(key) = id {
        if let Some(r) = layout.scroll_regions.iter().find(|r| r.id == key) {
            if let Some(range) = layout.virtual_ranges.iter().find(|r| r.id == key) {
                let h = range.row_height as f64;
                let offset = r.scroll_y + delta;
                let row = r
                    .scroll_row
                    .saturating_add_signed((offset / h).floor() as i64);
                let mut frac = offset.rem_euclid(h);
                if row == 0 && delta < 0.0 && offset < -(r.scroll_row as f64) * h {
                    frac = 0.0;
                }
                let bounded = row.min(r.max_scroll_row);
                if bounded == r.max_scroll_row {
                    frac = if row > bounded {
                        r.max_scroll_y
                    } else {
                        frac.min(r.max_scroll_y)
                    };
                }
                if bounded != r.scroll_row || frac != r.scroll_y {
                    return emit(
                        ui,
                        &r.id,
                        "scroll",
                        json!({"row":bounded.to_string(),"offset":frac}),
                    );
                }
            } else {
                let next = (r.scroll_y + delta).clamp(0.0, r.max_scroll_y);
                if next != r.scroll_y {
                    return emit(ui, &r.id, "scroll", json!(next));
                }
            }
        }
        id = ui.document().parent(key);
    }
    Ok(())
}

/// Macroquad's snapshot keeps the last wheel packet. High-resolution wheels can
/// send several signed deltas between redraws, so integrate each packet once.
#[derive(Default)]
struct Wheel(f32);
impl miniquad::EventHandler for Wheel {
    fn update(&mut self) {}
    fn draw(&mut self) {}
    fn mouse_wheel_event(&mut self, _x: f32, y: f32) {
        self.0 += y;
    }
}

impl Input {
    fn apply(
        &mut self,
        app: &mut LiveUi,
        scene: &Scene,
        mouse: (f32, f32),
        safe_press: bool,
        mut wheel: f32,
    ) -> Result<()> {
        let rev = scene.layout.revision;
        let pressed = safe_press && is_mouse_button_pressed(MouseButton::Left);
        if is_key_pressed(KeyCode::F6) {
            let current = app.config().theme.preset.as_deref();
            let next = PRESETS
                .iter()
                .position(|&n| Some(n) == current)
                .map_or(0, |i| (i + 1) % PRESETS.len());
            app.set_theme_preset(rev, PRESETS[next])?;
            return Ok(());
        }
        if pressed && mouse.1 < TOOLBAR {
            if let Some((name, _)) =
                slots(scene.layout.viewport.width).find(|(_, r)| r.contains(mouse.0, mouse.1))
            {
                app.set_theme_preset(rev, name)?;
            }
            return Ok(());
        }
        let hit = scene.layout.hit_test(mouse.0, mouse.1);

        if cfg!(target_os = "windows") {
            wheel /= 120.0;
        }
        let page = scene.layout.viewport.height as f64 * 0.85;
        let delta = if is_key_pressed(KeyCode::PageDown) {
            page
        } else if is_key_pressed(KeyCode::PageUp) {
            -page
        } else {
            -(wheel as f64) * 52.0
        };
        if delta != 0.0 {
            return scroll(app, &scene.layout, hit, delta);
        }
        if is_key_pressed(KeyCode::Tab) && !scene.controls.is_empty() {
            let reverse = is_key_down(KeyCode::LeftShift) || is_key_down(KeyCode::RightShift);
            let len = scene.controls.len();
            let pos = scene
                .controls
                .iter()
                .position(|s| Some(s) == self.focus.as_ref());
            let next = if reverse {
                pos.map_or(len - 1, |i| (i + len - 1) % len)
            } else {
                pos.map_or(0, |i| (i + 1) % len)
            };
            self.focus = Some(scene.controls[next].clone());
        }
        if pressed {
            self.focus = hit
                .filter(|id| scene.controls.iter().any(|s| s == id))
                .map(str::to_owned);
            self.dragged = self
                .focus
                .as_ref()
                .filter(|id| app.document().node(id).is_some_and(|n| n.kind == "slider"))
                .cloned();
        }
        if !is_mouse_button_down(MouseButton::Left) {
            self.dragged = None;
        }
        let mut typed = String::new();
        while let Some(ch) = get_char_pressed() {
            if !ch.is_control() {
                typed.push(ch);
            }
        }
        let Some(id) = self.focus.as_deref() else {
            return Ok(());
        };
        let Some(rect) = scene.layout.item(id).map(|i| i.rect) else {
            return Ok(());
        };
        let Some(n) = app.document().node(id) else {
            return Ok(());
        };
        let activate = pressed || is_key_pressed(KeyCode::Space) || is_key_pressed(KeyCode::Enter);
        let value = n.props.get("value").unwrap_or(&Value::Null);
        match n.kind.as_str() {
            "input" | "textarea" if !typed.is_empty() || is_key_pressed(KeyCode::Backspace) => {
                let mut s = value.as_str().unwrap_or("").to_owned();
                if is_key_pressed(KeyCode::Backspace) {
                    s.pop();
                }
                s.push_str(&typed);
                emit(app, id, "change", json!(s))?;
            }
            "slider"
                if self.dragged.is_some()
                    || is_key_pressed(KeyCode::Right)
                    || is_key_pressed(KeyCode::Left) =>
            {
                let (min, max, step) = steps(n);
                let raw = if self.dragged.is_some() {
                    let t = ((mouse.0 - rect.x - 12.0) / (rect.width - 24.0).max(1.0))
                        .clamp(0.0, 1.0) as f64;
                    min + t * (max - min)
                } else {
                    value.as_f64().unwrap_or(min)
                        + if is_key_pressed(KeyCode::Right) {
                            step
                        } else {
                            -step
                        }
                };
                let v = slider_value(n, raw);
                if v != *value {
                    emit(app, id, "change", v)?;
                }
            }
            "switch" | "toggle" | "checkbox" if activate => {
                let v = !n
                    .props
                    .get("checked")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                emit(app, id, "change", json!(v))?;
            }
            "inventory" | "toggle_group"
                if (pressed && mouse.1 >= rect.y + 22.0)
                    || is_key_pressed(KeyCode::Right)
                    || is_key_pressed(KeyCode::Left) =>
            {
                if let Some(opts) = n
                    .props
                    .get("options")
                    .and_then(Value::as_array)
                    .filter(|opts| !opts.is_empty())
                {
                    let i = if pressed {
                        let Some(i) = (0..opts.len()).find(|i| {
                            option_bounds(rect, opts.len(), *i).contains(mouse.0, mouse.1)
                        }) else {
                            return Ok(());
                        };
                        i
                    } else {
                        let old = opts
                            .iter()
                            .position(|o| o.get("value").unwrap_or(o) == value)
                            .unwrap_or(0);
                        (old + if is_key_pressed(KeyCode::Right) {
                            1
                        } else {
                            opts.len() - 1
                        }) % opts.len()
                    };
                    if let Some(opt) = opts.get(i)
                        && opt.get("disabled") != Some(&Value::Bool(true))
                    {
                        let v = opt.get("value").unwrap_or(opt).clone();
                        let event = if n.kind == "inventory" {
                            "select"
                        } else {
                            "change"
                        };
                        emit(app, id, event, v)?;
                    }
                }
            }
            _ if activate && n.events.contains_key("click") => emit(app, id, "click", Value::Null)?,
            _ => {}
        }
        Ok(())
    }
}
