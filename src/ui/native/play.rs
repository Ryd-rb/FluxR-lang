//! Native input and 2D primitives shared by checked interactive applications.
use super::{Bounds, Input, Scene, emit, scroll, server};
use crate::{structured::Value as Vm, ui::live::game::FrameInput};
use anyhow::{Context, Result, bail, ensure};
use macroquad::{Window, miniquad, prelude::*};
use serde_json::Value;
use std::sync::{Arc, Mutex};

#[derive(Default)]
struct Pad {
    lx: f32,
    ly: f32,
    rx: f32,
    ry: f32,
    buttons: u16,
    rt: bool,
    lt: bool,
}

#[cfg(windows)]
mod device {
    use super::Pad;
    #[repr(C)]
    #[derive(Default)]
    struct State {
        packet: u32,
        buttons: u16,
        lt: u8,
        rt: u8,
        lx: i16,
        ly: i16,
        rx: i16,
        ry: i16,
    }
    #[link(name = "xinput9_1_0")]
    unsafe extern "system" {
        fn XInputGetState(slot: u32, state: *mut State) -> u32;
    }
    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetForegroundWindow() -> isize;
        fn GetWindowThreadProcessId(hwnd: isize, pid: *mut u32) -> u32;
    }
    pub fn foreground() -> bool {
        let mut process = 0;
        unsafe {
            GetWindowThreadProcessId(GetForegroundWindow(), &mut process);
        }
        process == std::process::id()
    }
    fn axis(v: i16) -> f32 {
        let n = (f32::from(v) / 32767.0).clamp(-1.0, 1.0);
        n.signum() * ((n.abs() - 0.18) / 0.82).max(0.0)
    }
    #[derive(Default)]
    pub struct Controller {
        slot: Option<u32>,
        retry: f64,
    }
    impl Controller {
        pub fn read(&mut self, now: f64) -> Pad {
            if self.slot.is_none() && now < self.retry {
                return Pad::default();
            }
            for index in 0..4 {
                if self.slot.is_some_and(|s| index != s) {
                    continue;
                }
                let mut s = State::default();
                if unsafe { XInputGetState(index, &mut s) } == 0 {
                    self.slot = Some(index);
                    return Pad {
                        lx: axis(s.lx),
                        ly: -axis(s.ly),
                        rx: axis(s.rx),
                        ry: -axis(s.ry),
                        buttons: s.buttons,
                        rt: s.rt > 30,
                        lt: s.lt > 30,
                    };
                }
            }
            self.slot = None;
            self.retry = now + 1.0;
            Pad::default()
        }
    }
}
#[cfg(not(windows))]
mod device {
    #[derive(Default)]
    pub struct Controller;
    impl Controller {
        pub fn read(&mut self, _now: f64) -> super::Pad {
            super::Pad::default()
        }
    }
    pub fn foreground() -> bool {
        true
    }
}

fn components(v: &Vm) -> Result<&[Vm]> {
    if let Vm::Record(r) = v {
        Ok(r)
    } else {
        bail!("shape payload is not a record")
    }
}
fn scalar(v: &Vm) -> Result<f32> {
    if let Vm::F32(bits) = v {
        let n = f32::from_bits(*bits);
        if n.is_finite() && n.abs() <= 1.0e8 {
            return Ok(n);
        }
    }
    bail!("shape coordinate out of range")
}
fn rgb(v: &Vm) -> Result<Color> {
    let Vm::I64(c) = v else {
        bail!("invalid draw color")
    };
    ensure!((0..=0xffffff).contains(c), "invalid RGB color");
    Ok(Color::from_rgba(
        (c >> 16) as u8,
        (c >> 8) as u8,
        *c as u8,
        255,
    ))
}
enum Shape {
    Clear(Color),
    Line(Vec2, Vec2, f32, Color),
    Circle(Vec2, f32, Color, bool),
    Triangle(Vec2, Vec2, Vec2, Color),
    Text(Vec2, f32, String, Color),
}
impl Shape {
    fn decode(value: &Vm) -> Result<Self> {
        let Vm::Variant(tag, Some(data)) = value else {
            bail!("draw command has no payload")
        };
        if *tag == 0 {
            return Ok(Self::Clear(rgb(data)?));
        }
        let a = components(data)?;
        let xy = |i: usize| -> Result<Vec2> { Ok(vec2(scalar(&a[i])?, scalar(&a[i + 1])?)) };
        Ok(match (*tag, a.len()) {
            (1, 6) => Self::Line(
                xy(0)?,
                xy(2)?,
                scalar(&a[4])?.clamp(0.0, 256.0),
                rgb(&a[5])?,
            ),
            (2 | 3, 4) => Self::Circle(
                xy(0)?,
                scalar(&a[2])?.clamp(0.0, 8192.0),
                rgb(&a[3])?,
                *tag == 3,
            ),
            (4, 7) => Self::Triangle(xy(0)?, xy(2)?, xy(4)?, rgb(&a[6])?),
            (5, 5) => {
                let Vm::List(bytes) = &a[3] else {
                    bail!("text expects UTF-8 bytes")
                };
                ensure!(bytes.len() <= 4096, "drawing text exceeds 4096 bytes");
                let bytes = bytes
                    .iter()
                    .map(|b| {
                        if let Vm::U64(v) = b {
                            u8::try_from(*v).context("out-of-range byte")
                        } else {
                            bail!("invalid text byte")
                        }
                    })
                    .collect::<Result<Vec<_>>>()?;
                Self::Text(
                    xy(0)?,
                    scalar(&a[2])?.clamp(1.0, 240.0),
                    String::from_utf8(bytes)?,
                    rgb(&a[4])?,
                )
            }
            _ => bail!("unsupported draw command"),
        })
    }
    fn paint(&self, w: f32, h: f32) {
        match self {
            Self::Clear(c) => draw_rectangle(0.0, 0.0, w, h, *c),
            Self::Line(a, b, w, c) => draw_line(a.x, a.y, b.x, b.y, *w, *c),
            Self::Circle(p, r, c, true) => draw_circle(p.x, p.y, *r, *c),
            Self::Circle(p, r, c, false) => draw_circle_lines(p.x, p.y, *r, 1.5, *c),
            Self::Triangle(a, b, c, ink) => draw_triangle(*a, *b, *c, *ink),
            Self::Text(p, size, text, c) => {
                draw_text(text, p.x, p.y, *size, *c);
            }
        }
    }
}
fn decode_shapes(value: &Vm, out: &mut Vec<Shape>) -> Result<()> {
    let Vm::List(list) = value else {
        bail!("game_draw must return a draw list")
    };
    out.clear();
    out.reserve(list.len());
    for value in list.iter() {
        out.push(Shape::decode(value)?);
    }
    Ok(())
}

pub fn check(args: &[String]) -> Result<()> {
    ensure!(
        args.len() == 1,
        "usage: fluxr-cli check-play2d APPLICATION.fluxr"
    );
    let (mut ui, _) = server::load_application(args, "check-play2d")?;
    ui.start_game()?;
    let checks = ui.test_game()?;
    let input = FrameInput {
        dt: 1.0 / 60.0,
        width: 900.0,
        height: 700.0,
        ..Default::default()
    };
    ui.step_game(input)?;
    let mut cmds = Vec::new();
    decode_shapes(&ui.draw_game(input)?, &mut cmds)?;
    println!(
        "Checked 2D application: {checks} checked tests; {} draw commands; HUD revision {}",
        cmds.len(),
        ui.document().revision()
    );
    Ok(())
}

pub fn run(args: &[String]) -> Result<()> {
    let (mut ui, port) = server::load_application(args, "play2d")?;
    ui.start_game()?;
    let title = ui.config().title.clone();
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let listener = rt.block_on(server::bind(port))?;
    let addr = listener.local_addr()?;
    let ui = Arc::new(Mutex::new(ui));
    let task = rt.spawn(server::serve_shared(listener, ui.clone()));
    let failure = Arc::new(Mutex::new(None));
    let report = failure.clone();
    Window::from_config(
        miniquad::conf::Conf {
            window_title: title.clone(),
            window_width: 1200,
            window_height: 760,
            high_dpi: true,
            ..Default::default()
        },
        async move {
            eprintln!("FluxR 2D window  {title}\nHUD  http://{addr}/\nMCP  http://{addr}/mcp");
            if let Err(e) = show(ui).await {
                *report.lock().expect("game result") = Some(e);
            }
        },
    );
    task.abort();
    if let Some(e) = failure.lock().expect("game result").take() {
        return Err(e);
    }
    Ok(())
}

/// A floating HUD keeps the full world viewport and anchors its retained tree
/// above the lower edge. Unoccupied space passes pointer input to the world.
fn viewports(
    props: &serde_json::Map<String, Value>,
    width: f32,
    height: f32,
) -> (Bounds, Bounds, bool) {
    let (width, height) = (width.max(1.0), height.max(1.0));
    let dimension = |name: &str, fallback: f32| {
        props
            .get(name)
            .and_then(Value::as_f64)
            .map_or(fallback, |v| v as f32)
    };
    if props.get("overlay_mode").and_then(Value::as_str) == Some("floating") {
        let w = dimension("overlay_width", 320.0).clamp(0.0, width);
        let h = dimension("overlay_height", 48.0).clamp(0.0, height);
        let margin = 14.0_f32.min(height - h);
        return (
            Bounds::new(0.0, 0.0, width, height),
            Bounds::new((width - w) * 0.5, height - h - margin, w, h),
            true,
        );
    }
    let w = (width - dimension("overlay_width", 280.0).clamp(0.0, width * 0.48)).max(1.0);
    (
        Bounds::new(0.0, 0.0, w, height),
        Bounds::new(w, 0.0, width - w, height),
        false,
    )
}

async fn show(ui: server::SharedUi) -> Result<()> {
    let mut scene = None::<Scene>;
    let mut focus = Input::default();
    let mut device = device::Controller::default();
    let mut old_buttons = 0u16;
    let mut last_mouse = mouse_position();
    let mut use_mouse = true;
    let mut elapsed = 0.0f32;
    let mut commands = Vec::new();
    let mut inactive_frame = None;
    let subscriber = macroquad::input::utils::register_input_subscriber();
    loop {
        let active = device::foreground();
        let pointer = mouse_position();
        let pad = if active {
            device.read(get_time())
        } else {
            Pad::default()
        };
        if pad.rx.abs() + pad.ry.abs() > 0.0 {
            use_mouse = false;
        }
        if pointer != last_mouse || is_mouse_button_pressed(MouseButton::Left) {
            use_mouse = true;
        }
        last_mouse = pointer;
        let pressed = pad.buttons & !old_buttons;
        old_buttons = pad.buttons;
        let mut wheel = super::Wheel::default();
        macroquad::input::utils::repeat_all_miniquad_input(&mut wheel, subscriber);
        let world = {
            let mut app = ui.lock().expect("game lock");
            let root = app
                .document()
                .node(app.document().root_id())
                .expect("HUD root");
            let (world, bounds, floating) = viewports(&root.props, screen_width(), screen_height());
            let (w, h) = (world.width, world.height);
            if scene.as_ref().is_none_or(|s| {
                s.layout.revision != app.document().revision() || s.layout.viewport != bounds
            }) {
                let layout = app.frame_layout(bounds)?;
                scene = Some(Scene::render(&app, layout));
            }
            let s = scene.as_ref().expect("HUD");
            if focus
                .focus
                .as_ref()
                .is_some_and(|id| !s.controls.contains(id))
            {
                focus.focus = None;
            }
            if active && is_key_pressed(KeyCode::Escape) {
                focus.focus = None;
            }
            let pointer_hit = s.layout.hit_test(pointer.0, pointer.1);
            let on_hud = if floating {
                pointer_hit.is_some_and(|id| s.controls.iter().any(|key| key == id))
            } else {
                bounds.contains(pointer.0, pointer.1)
            };
            let forward = pressed & 2 != 0 || is_key_pressed(KeyCode::Tab);
            let back = pressed & 1 != 0;
            if active && (forward || back) {
                let i = s
                    .controls
                    .iter()
                    .position(|v| Some(v) == focus.focus.as_ref());
                let next = if back {
                    i.and_then(|v| v.checked_sub(1))
                        .or_else(|| i.is_none().then(|| s.controls.len().saturating_sub(1)))
                } else {
                    Some(i.map_or(0, |v| v + 1))
                };
                if let Some(id) = next.and_then(|i| s.controls.get(i)) {
                    focus.focus = Some(id.clone());
                } else {
                    let before = app.document().revision();
                    scroll(
                        &mut app,
                        &s.layout,
                        None,
                        (h as f64 * 0.65) * if back { -1.0 } else { 1.0 },
                    )?;
                    if app.document().revision() == before {
                        focus.focus = if back {
                            s.controls.last()
                        } else {
                            s.controls.first()
                        }
                        .cloned();
                    } else {
                        focus.focus = None;
                    }
                }
            }
            if active && on_hud && wheel.0 != 0.0 {
                scroll(
                    &mut app,
                    &s.layout,
                    s.layout.hit_test(pointer.0, pointer.1),
                    -(wheel.0 as f64) * if cfg!(windows) { 52.0 / 120.0 } else { 52.0 },
                )?;
            }
            let click = active && is_mouse_button_pressed(MouseButton::Left);
            if click {
                focus.focus = None;
            }
            let key = active
                .then(get_last_key_pressed)
                .flatten()
                .map(|k| format!("{k:?}").to_ascii_lowercase());
            let shortcut = if key.is_some() || pressed & 0x10 != 0 {
                s.controls
                    .iter()
                    .find(|id| {
                        app.document().node(id).is_some_and(|node| {
                            let shortcut = node.props.get("shortcut").and_then(Value::as_str);
                            (key.is_some() && key.as_deref() == shortcut)
                                || (pressed & 0x10 != 0
                                    && node.props.get("gamepad_shortcut").and_then(Value::as_str)
                                        == Some("start"))
                        })
                    })
                    .map(String::as_str)
            } else {
                None
            };
            let hit = if s.layout.revision != app.document().revision() {
                None
            } else if shortcut.is_some() {
                shortcut
            } else if click && on_hud {
                s.layout.hit_test(pointer.0, pointer.1)
            } else if active && (pressed & 0x1000 != 0 || is_key_pressed(KeyCode::Enter)) {
                focus.focus.as_deref()
            } else {
                None
            };
            if let Some(id) = hit
                && s.controls.iter().any(|k| k == id)
                && app
                    .document()
                    .node(id)
                    .is_some_and(|n| n.events.contains_key("click"))
                && let Err(error) = emit(&mut app, id, "click", Value::Null)
            {
                eprintln!("HUD click rejected: {error}");
            }
            let key = |a, b| active && (is_key_down(a) || is_key_down(b));
            let input = FrameInput {
                dt: 1.0 / 60.0,
                width: w,
                height: h,
                mouse_x: pointer.0,
                mouse_y: pointer.1,
                left_x: pad.lx,
                left_y: pad.ly,
                right_x: pad.rx,
                right_y: pad.ry,
                up: key(KeyCode::W, KeyCode::Up),
                down: key(KeyCode::S, KeyCode::Down),
                left: key(KeyCode::A, KeyCode::Left),
                right: key(KeyCode::D, KeyCode::Right),
                mouse_down: active && !on_hud && is_mouse_button_down(MouseButton::Left),
                space: active && is_key_down(KeyCode::Space),
                shift: key(KeyCode::LeftShift, KeyCode::RightShift),
                pad_a: pad.buttons & 0x1000 != 0 && focus.focus.is_none(),
                pad_b: pad.buttons & 0x2000 != 0,
                right_trigger: pad.rt,
                left_trigger: pad.lt,
                mouse_active: active && use_mouse && !on_hud,
            };
            if active {
                elapsed = (elapsed + get_frame_time()).min(4.0 / 60.0);
            } else {
                elapsed = 0.0;
            }
            while elapsed >= 1.0 / 60.0 {
                app.step_game(input)?;
                elapsed -= 1.0 / 60.0;
            }
            // Background windows have frozen simulation. Input, viewport and
            // live HUD actions can still invalidate their last presentation.
            let frozen = (!active).then_some((app.document().revision(), input));
            if frozen.is_none() || frozen != inactive_frame {
                decode_shapes(&app.draw_game_at(input, elapsed)?, &mut commands)?;
                inactive_frame = frozen;
            }
            if app.document().revision() != s.layout.revision {
                let root = app
                    .document()
                    .node(app.document().root_id())
                    .expect("HUD root");
                let (_, updated, _) = viewports(&root.props, screen_width(), screen_height());
                let frame = app.frame_layout(updated)?;
                scene = Some(Scene::render(&app, frame));
            }
            world
        };
        let hud = scene.as_ref().expect("HUD");
        clear_background(hud.background());
        super::paint::clip(Some(world));
        for cmd in &commands {
            cmd.paint(world.width, world.height);
        }
        super::paint::clip(None);
        hud.draw_layers(None, Some(pointer), focus.focus.as_deref());
        next_frame().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{
        layout,
        live::{LiveUi, UiEvent},
    };
    use serde_json::json;

    #[test]
    fn full_window_flight_and_reconfigurable_equipment_controls() {
        let mut app =
            LiveUi::from_source(include_str!("../../../examples/games/asteroids/game.fluxr"))
                .unwrap();
        app.start_game().unwrap();
        for width in [190.0, 900.0] {
            for opened in [false, true] {
                let root = app.document().node(app.document().root_id()).unwrap();
                let (world, bounds, floating) = viewports(&root.props, width, 460.0);
                assert!(floating && world.width == width && world.height == 460.0);
                assert_eq!(bounds.intersection(world), bounds);
                let scene = Scene::render(&app, layout(app.document(), bounds).unwrap());
                assert_eq!(scene.controls.len(), if opened { 8 } else { 1 });
                for id in &scene.controls {
                    let r = scene.layout.item(id).unwrap().rect;
                    assert!(r.width > 0.0 && r.height > 0.0);
                    assert_eq!(r.intersection(bounds), r);
                    assert_eq!(
                        scene
                            .layout
                            .hit_test(r.x + r.width / 2.0, r.y + r.height / 2.0),
                        Some(id.as_str())
                    );
                }
                let id = if opened { "close-bay" } else { "open-bay" };
                app.event(UiEvent {
                    expected_revision: app.document().revision(),
                    id: id.into(),
                    event: "click".into(),
                    value: Value::Null,
                })
                .unwrap();
            }
        }
        let (world, side, floating) = viewports(
            json!({"overlay_width":300}).as_object().unwrap(),
            900.0,
            460.0,
        );
        assert!(!floating);
        assert_eq!((world.width, side.x, side.width), (600.0, 600.0, 300.0));
        let input = FrameInput {
            dt: 1.0 / 60.0,
            width: 900.0,
            height: 460.0,
            ..Default::default()
        };
        app.step_game(input).unwrap();
        let revision = app.document().revision();
        for remainder in [0.0, 0.008, 1.0 / 60.0] {
            let frame = app.draw_game_at(input, remainder).unwrap();
            assert!(matches!(frame, Vm::List(list) if !list.is_empty() && list.len() <= 8192));
        }
        assert_eq!(app.document().revision(), revision);
        assert!(app.draw_game_at(input, f32::NAN).is_err());
    }
}
