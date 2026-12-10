//! A native game loop and the MCP host share the same retained application.
//! Cache painting data between revisions so agent compilation never stalls a frame.
use std::sync::{Arc, Mutex};

use fluxr::ui::{
    Layout, Rect as UiRect, layout,
    live::{LiveUi, UiEvent},
    server,
};
use macroquad::prelude::*;
use serde_json::Value;

struct Label {
    text: String,
    button: bool,
    heading: bool,
}

struct Frame {
    layout: Layout,
    labels: Vec<Label>,
}

impl Frame {
    fn new(ui: &LiveUi, size: UiRect) -> anyhow::Result<Self> {
        let layout = layout(ui.document(), size)?;
        let labels = layout
            .items
            .iter()
            .map(|item| {
                let node = ui
                    .document()
                    .node(&item.id)
                    .expect("same retained revision");
                Label {
                    text: node.text.clone(),
                    button: node.events.contains_key("click"),
                    heading: node.kind == "heading",
                }
            })
            .collect();
        Ok(Self { layout, labels })
    }

    fn draw(&self, pointer: (f32, f32)) {
        let hovered = self.layout.hit_test(pointer.0, pointer.1);
        let dpi = screen_dpi_scale();
        for (item, label) in self.layout.items.iter().zip(&self.labels) {
            if label.text.is_empty() {
                continue;
            }
            let bounds = item.rect;
            let clip = item.clip;
            // Macroquad's batcher accepts scissor rectangles in physical pixels.
            // Access lasts for this call on the graphics thread only.
            unsafe {
                get_internal_gl().quad_gl.scissor(Some((
                    (clip.x * dpi).floor() as i32,
                    (clip.y * dpi).floor() as i32,
                    (clip.width * dpi).ceil() as i32,
                    (clip.height * dpi).ceil() as i32,
                )));
            }
            if label.button {
                let fill = if hovered == Some(item.id.as_str()) {
                    Color::from_rgba(27, 105, 98, 235)
                } else {
                    Color::from_rgba(23, 63, 69, 235)
                };
                draw_rectangle(bounds.x, bounds.y, bounds.width, bounds.height, fill);
            }
            let font = if label.heading { 27.0 } else { 18.0 };
            draw_text(
                &label.text,
                bounds.x + 8.0,
                bounds.y + bounds.height.min(font + 5.0),
                font,
                WHITE,
            );
        }
        // Restore the caller's full viewport for its next pass.
        unsafe {
            get_internal_gl().quad_gl.scissor(None);
        }
    }
}

#[macroquad::main("FluxR | Relay Station")]
async fn main() -> anyhow::Result<()> {
    let source = include_str!("native-hud/hud.fluxr");
    let ui = Arc::new(Mutex::new(LiveUi::from_source(source)?));
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let listener = runtime.block_on(server::bind(0))?;
    eprintln!(
        "Live HUD MCP endpoint http://{}/mcp",
        listener.local_addr()?
    );
    let task = runtime.spawn(server::serve_shared(listener, ui.clone()));
    let mut frame = None::<Frame>;
    loop {
        if is_key_pressed(KeyCode::Escape) {
            break;
        }
        let size = UiRect::new(0.0, 0.0, screen_width().min(480.0), screen_height());
        let pointer = mouse_position();
        if let Ok(mut app) = ui.try_lock() {
            if let Some(frame) = &frame
                && is_mouse_button_pressed(MouseButton::Left)
                && let Some(id) = frame.layout.hit_test(pointer.0, pointer.1)
                && app
                    .document()
                    .node(id)
                    .is_some_and(|n| n.events.contains_key("click"))
            {
                let input = UiEvent {
                    expected_revision: frame.layout.revision,
                    id: id.to_owned(),
                    event: "click".into(),
                    value: Value::Null,
                };
                if let Err(e) = app.event(input) {
                    eprintln!("HUD click: {e}");
                }
            }
            if frame.as_ref().is_none_or(|f| {
                f.layout.revision != app.document().revision() || f.layout.viewport != size
            }) {
                frame = Some(Frame::new(&app, size)?);
            }
        }
        clear_background(Color::from_rgba(10, 18, 29, 255));
        // A rotating radar sweep animates independently of the retained HUD.
        let center = vec2(screen_width() * 0.72, screen_height() * 0.55);
        let radius = screen_width().min(screen_height()) * 0.2;
        for ring in [0.25, 0.5, 0.75, 1.0] {
            draw_circle_lines(center.x, center.y, radius * ring, 1.0, DARKGRAY);
        }
        let angle = (get_time() * 0.8) as f32;
        draw_line(
            center.x,
            center.y,
            center.x + radius * angle.cos(),
            center.y + radius * angle.sin(),
            2.0,
            Color::from_rgba(77, 210, 174, 255),
        );
        if let Some(frame) = &frame {
            frame.draw(pointer);
        }
        next_frame().await;
    }
    task.abort();
    Ok(())
}
