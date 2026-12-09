//! Macroquad input and presentation for the Rust development overlay.
use crate::dev_overlay::interaction::{Action, Mode};
use crate::dev_overlay::note_budget::NoteBudget;
#[cfg(any(not(windows), test))]
#[path = "development_note.rs"]
mod portable_note;
use crate::{
    dev_overlay::{Component, Config, Region, Session},
    structured::Value,
};
use macroquad::prelude::*;

#[path = "development_activity.rs"]
mod activity;
#[path = "development_game_controls.rs"]
mod game_controls;
#[path = "development_ids.rs"]
mod ids;
#[path = "development_inspector.rs"]
mod inspector;
pub use game_controls::GameCommand;
#[cfg(windows)]
#[path = "../dev_overlay/windows_keyboard.rs"]
mod keyboard;
#[path = "development_outcomes.rs"]
mod outcomes;
#[cfg(windows)]
#[path = "../dev_overlay/windows_note.rs"]
mod windows_note;

pub struct Panel {
    activity: activity::Activity,
    ids: ids::DrawIds,
    inspector: inspector::Inspector,
    game: game_controls::Toolbar,
    producer: Option<crate::dev_overlay::inspection::SourceRef>,
    omitted: bool,
    outcomes: outcomes::Outcomes,
    #[cfg(windows)]
    composer: Option<windows_note::Composer>,
    pub session: Session,
    key: KeyCode,
    mode: Mode,
    held_at_pause: u8,
    #[cfg(not(windows))]
    editor: portable_note::Editor,
    start: Option<(f32, f32)>,
    area: Option<Region>,
    note: String,
    status: String,
    overlay_target: bool,
    components: Vec<Component>,
    geometry: Option<InspectionGeometry>,
    presentation_generation: u64,
}

#[derive(Clone, Copy, PartialEq)]
struct InspectionGeometry {
    size: Vec2,
    dpi: f32,
    tick: u64,
    generation: u64,
}

impl InspectionGeometry {
    fn current(tick: u64, generation: u64) -> Self {
        Self {
            size: vec2(screen_width(), screen_height()),
            dpi: screen_dpi_scale(),
            tick,
            generation,
        }
    }
}
fn rect(r: Rect) -> Region {
    Region {
        x: r.x,
        y: r.y,
        width: r.w,
        height: r.h,
    }
}
impl Panel {
    pub fn new(app: String, host: &'static str, instructions: String) -> Result<Self, String> {
        let config = Config::load()?;
        let keys = [
            KeyCode::F1,
            KeyCode::F2,
            KeyCode::F3,
            KeyCode::F4,
            KeyCode::F5,
            KeyCode::F6,
            KeyCode::F7,
            KeyCode::F8,
            KeyCode::F9,
            KeyCode::F10,
            KeyCode::F11,
            KeyCode::F12,
        ];
        let key = keys[config.pause_key[1..].parse::<usize>().unwrap() - 1];
        Ok(Self {
            activity: Default::default(),
            ids: Default::default(),
            inspector: Default::default(),
            game: Default::default(),
            producer: None,
            omitted: false,
            outcomes: Default::default(),
            #[cfg(windows)]
            composer: None,
            session: Session::new(config, app, host, instructions),
            key,
            mode: Mode::Running,
            held_at_pause: 0,
            #[cfg(not(windows))]
            editor: Default::default(),
            start: None,
            area: None,
            note: String::new(),
            status: String::new(),
            overlay_target: false,
            components: vec![],
            geometry: None,
            presentation_generation: 0,
        })
    }
    fn controls(&self) -> [Rect; 4] {
        Self::control_layout(
            screen_width(),
            screen_height(),
            self.area.is_some() && self.start.is_none(),
        )
    }
    fn control_layout(w: f32, h: f32, editing: bool) -> [Rect; 4] {
        let w = w.max(1.);
        let h = h.max(1.);
        let bar = h.min(100.);
        let top = h - bar;
        let header = (bar * 0.32).min(32.);
        let row = (bar - header).max(0.);
        let send = (w * 0.28).min(94.);
        let target = (w * 0.48).min(129.);
        [
            Rect::new(0., top, w, bar),
            Rect::new(0., top + header, w - send, row),
            Rect::new(w - send, top + header, send, row),
            Rect::new(
                w - target,
                if editing { top } else { h - header },
                target,
                header,
            ),
        ]
    }
    /// Ignore keys held during annotation until their physical release.
    pub fn gameplay_keys(&mut self, held: u8, consumed: bool) -> u8 {
        if consumed {
            self.held_at_pause |= held;
        } else {
            self.held_at_pause &= held;
        }
        held & !self.held_at_pause
    }
    fn ask_keyboard(&mut self) {
        self.mode = self.mode.next(Action::Choose);
        #[cfg(windows)]
        {
            if self.composer.is_none() {
                let key = 0x70 + self.session.config.pause_key[1..].parse::<usize>().unwrap() - 1;
                match windows_note::Composer::new(&self.note, self.session.config.note_limit, key) {
                    Ok(composer) => self.composer = Some(composer),
                    Err(e) => {
                        self.status = e;
                        return;
                    }
                }
            }
            if let Some(composer) = &self.composer {
                composer.status(&self.session.selection_description());
                composer.focus();
                if self.session.config.touch_keyboard
                    && let Err(e) = keyboard::show(composer.window())
                {
                    self.status = e;
                    composer.status(&self.status);
                }
            }
        }
        #[cfg(not(windows))]
        if self.session.config.touch_keyboard {
            #[cfg(target_os = "linux")]
            if std::env::var("SteamDeck").as_deref() == Ok("1")
                || std::env::var("XDG_CURRENT_DESKTOP")
                    .unwrap_or_default()
                    .split(':')
                    .any(|name| name.eq_ignore_ascii_case("gamescope"))
            {
                // Ask the active Steam session for its keyboard once per explicit edit.
                // The opener owns its own process lifetime and can take focus.
                let result = std::thread::Builder::new()
                    .name("FluxR touch keyboard".into())
                    .spawn(|| {
                        let result = std::process::Command::new("xdg-open")
                            .arg("steam://open/keyboard")
                            .status();
                        if !result.is_ok_and(|s| s.success()) {
                            eprintln!("Steam keyboard request failed");
                        }
                    });
                if let Err(e) = result {
                    self.status = e.to_string();
                }
                return;
            }
            macroquad::miniquad::window::show_keyboard(true);
        }
    }
    pub fn set_draw_ids(&mut self, tick: u64, entries: &[(usize, String)]) {
        self.ids
            .install(tick, self.presentation_generation, entries);
        self.geometry = None;
    }
    pub fn set_producer(&mut self, producer: Option<crate::dev_overlay::inspection::SourceRef>) {
        self.producer = producer;
    }
    fn capture(&mut self, panel: Rect, selected: Option<&[Component]>) {
        use crate::dev_overlay::inspection::*;
        let (Some(key), Some(area)) = (self.geometry, self.area) else {
            return;
        };
        let controls = [Component {
            id: "overlay.panel".into(),
            kind: "annotation panel".into(),
            bounds: rect(panel),
        }];
        let (rows, target) = if self.overlay_target {
            (&controls[..], "overlay")
        } else {
            (selected.unwrap_or(&self.components[..]), "app")
        };
        let metadata = rows
            .iter()
            .filter(|c| area.intersects(c.bounds))
            .map(|c| {
                let mut m = Metadata::new(ids::stability(&c.id), ids::method(&c.kind));
                if !self.overlay_target {
                    m.source = self.producer.clone();
                }
                (c.id.clone(), m)
            })
            .collect();
        let observation = serde_json::json!({"tick":key.tick,"presentation_generation":key.generation,
            "viewport":{"width":key.size.x,"height":key.size.y,"dpi":key.dpi}});
        if let Err(e) = self.session.capture_selection(
            area,
            rows,
            target,
            &metadata,
            observation,
            self.omitted && !self.overlay_target,
        ) {
            self.status = e;
        }
    }
    pub fn update_components(
        &mut self,
        draws: &[Value],
        labels: &[String],
        font: Option<&Font>,
        tick: u64,
    ) {
        // A newly accepted presentation can retain the same simulation tick.
        self.presentation_generation = self.presentation_generation.wrapping_add(1);
        if self.mode.open() {
            self.refresh_geometry(
                draws,
                labels,
                font,
                InspectionGeometry::current(tick, self.presentation_generation),
            );
        }
    }

    fn refresh_geometry(
        &mut self,
        draws: &[Value],
        labels: &[String],
        font: Option<&Font>,
        key: InspectionGeometry,
    ) {
        if self.geometry == Some(key) {
            return;
        }
        if self
            .geometry
            .is_some_and(|prior| prior.size != key.size || prior.dpi != key.dpi)
            && (self.start.is_some() || self.area.is_some())
        {
            self.start = None;
            self.area = None;
            #[cfg(windows)]
            if let Some(composer) = self.composer.take() {
                self.note = composer.value();
            }
            self.session.clear_selection();
            self.status = "Viewport changed. Select the region again.".into();
        }
        self.components = super::canvas::components(draws, labels, font, key.size, |i| {
            self.ids.identity(key.tick, key.generation, i)
        });
        self.omitted = self.components.len() > crate::dev_overlay::MAX_COMPONENTS;
        self.components.truncate(crate::dev_overlay::MAX_COMPONENTS);
        self.geometry = Some(key);
    }
    /// True consumes the entire frame, including the key used to resume.
    pub fn input(
        &mut self,
        draws: &[Value],
        labels: &[String],
        font: Option<&Font>,
        tick: u64,
    ) -> bool {
        if self.mode.open() {
            self.refresh_geometry(
                draws,
                labels,
                font,
                InspectionGeometry::current(tick, self.presentation_generation),
            );
        } else {
            self.activity.observe(
                &mut self.session,
                draws,
                tick,
                self.presentation_generation,
                &self.ids,
            );
        }
        while let Some(phase) = self.session.next_phase() {
            self.outcomes.record("Preview history".into(), &phase);
        }
        let pressed = is_mouse_button_pressed(MouseButton::Left);
        let point = mouse_position();
        #[cfg(windows)]
        let native_submit = if let Some(action) = self.composer.as_mut().and_then(|c| c.poll()) {
            match action {
                windows_note::Action::Draft(note) => {
                    self.note = note;
                    self.status.clear();
                    false
                }
                windows_note::Action::Send(note) => {
                    self.note = note;
                    true
                }
                windows_note::Action::Cancel(note) => {
                    self.note = note;
                    self.composer = None;
                    self.mode = self.mode.next(Action::Close);
                    self.start = None;
                    self.area = None;
                    return true;
                }
            }
        } else {
            false
        };
        #[cfg(not(windows))]
        let native_submit = false;
        if self.mode.open() && self.inspector.open && is_key_pressed(KeyCode::Escape) {
            self.inspector.open = false;
            return true;
        }
        if is_key_pressed(self.key) || (self.mode.open() && is_key_pressed(KeyCode::Escape)) {
            self.inspector.open = false;
            self.session.clear_selection();
            self.mode = self.mode.next(if self.mode.open() {
                Action::Close
            } else {
                Action::Open
            });
            self.outcomes.close_view();
            self.start = None;
            if self.mode.open() {
                self.area = None;
                self.overlay_target = false;
                self.status.clear();
                self.geometry = None;
                self.refresh_geometry(
                    draws,
                    labels,
                    font,
                    InspectionGeometry::current(tick, self.presentation_generation),
                );
            } else {
                self.components.clear();
                #[cfg(windows)]
                {
                    if let Some(composer) = self.composer.take() {
                        self.note = composer.value();
                    }
                }
            }
            while get_char_pressed().is_some() {}
            return true;
        }
        if !self.mode.open() {
            if pressed && self.session.config.history_limit > 0 {
                let p = Region {
                    x: point.0,
                    y: point.1,
                    width: 1.,
                    height: 1.,
                };
                for c in super::canvas::components(
                    draws,
                    labels,
                    font,
                    vec2(screen_width(), screen_height()),
                    |i| self.ids.identity(tick, self.presentation_generation, i),
                )
                .iter()
                .filter(|c| c.bounds.intersects(p))
                {
                    self.session
                        .event(&c.id, &format!("pointer pressed at frame {tick}"));
                }
            }
            return false;
        }
        let [panel, editor, send, target] = self.controls();
        let p = vec2(point.0, point.1);
        if self.outcomes.input(p, pressed) {
            return true;
        }
        let ctrl = is_key_down(KeyCode::LeftControl) || is_key_down(KeyCode::RightControl);
        if ctrl && is_key_pressed(KeyCode::E) {
            self.outcomes
                .record("Selected events".into(), &self.session.selection_events());
            self.outcomes.show_latest();
            return true;
        }
        if (ctrl && is_key_pressed(KeyCode::I))
            || (self.inspector.open
                && (is_key_pressed(KeyCode::F5) || (ctrl && is_key_pressed(KeyCode::R))))
        {
            self.inspector
                .refresh(&self.components, self.geometry, self.omitted);
            while get_char_pressed().is_some() {}
            return true;
        }
        if self.inspector.open {
            self.inspector.navigate();
            if is_key_pressed(KeyCode::Enter) {
                match self.inspector.choose(self.geometry) {
                    Ok(choice) => {
                        let rows: Vec<_> = choice.into_iter().collect();
                        self.area = Some(rows.first().map_or_else(
                            || Region::from_points((0., 0.), (screen_width(), screen_height())),
                            |c| c.bounds,
                        ));
                        self.overlay_target = false;
                        self.start = None;
                        self.capture(panel, Some(&rows));
                        self.inspector.open = false;
                        self.status.clear();
                        self.ask_keyboard();
                    }
                    Err(e) => self.status = e,
                }
            }
            return true;
        }
        if self.game.input(p, pressed) {
            return true;
        }
        let editing = self.area.is_some();
        let mut submit = native_submit;
        if pressed {
            if target.contains(p) {
                self.overlay_target = !self.overlay_target;
                self.area = self.overlay_target.then(|| rect(panel));
                self.session
                    .event("overlay.panel", "feedback target selected");
                self.session.clear_selection();
                if self.overlay_target {
                    self.capture(panel, None);
                    self.ask_keyboard();
                }
            } else if editing && send.contains(p) {
                submit = true
            } else if editing && editor.contains(p) {
                self.ask_keyboard();
            } else {
                self.session.clear_selection();
                self.mode = self.mode.next(Action::Start);
                self.start = Some(point);
                self.status.clear();
            }
        }
        if self.start.is_some()
            && !pressed
            && !is_mouse_button_down(MouseButton::Left)
            && !is_mouse_button_released(MouseButton::Left)
        {
            self.mode = self.mode.next(Action::Lost);
            self.start = None;
            self.area = None;
            self.status = "Selection cancelled. Select a component or drag a new region.".into();
        }
        if let Some(a) = self.start {
            let b = (
                point.0.clamp(0., screen_width()),
                point.1.clamp(0., screen_height()),
            );
            self.area = Some(Region::from_points(a, b));
            if is_mouse_button_released(MouseButton::Left) {
                self.start = None;
                if let Some(r) = &mut self.area {
                    r.width = r.width.max(1.);
                    r.height = r.height.max(1.);
                }
                self.capture(panel, None);
                self.ask_keyboard();
            }
        }
        if self.area.is_some() && self.start.is_none() {
            #[cfg(not(windows))]
            self.editor
                .input(&mut self.note, ctrl && is_key_pressed(KeyCode::Enter));
            #[cfg(windows)]
            if submit
                && !native_submit
                && let Some(composer) = &self.composer
            {
                self.note = composer.value();
            }
            #[cfg(windows)]
            let enter = false;
            #[cfg(not(windows))]
            let enter = ctrl && is_key_pressed(KeyCode::Enter);
            if submit || enter {
                let budget = NoteBudget::new(&self.note, self.session.config.note_limit);
                if !budget.valid() {
                    self.status = format!("Edit the note before sending · {}", budget.count());
                    return true;
                }
                let target = if self.overlay_target {
                    "overlay"
                } else {
                    "app"
                };
                self.mode = self.mode.next(Action::Send);
                match self
                    .session
                    .submit_selection(self.area.unwrap(), &self.note, target)
                {
                    Ok(path) => {
                        self.outcomes
                            .record("Report saved".into(), &path.display().to_string());
                        self.note.clear();
                        #[cfg(not(windows))]
                        {
                            self.editor = Default::default();
                        }
                        self.area = None;
                        self.mode = self.mode.next(Action::Sent);
                        self.overlay_target = false;
                        self.status = "Report sent".into();
                        #[cfg(windows)]
                        {
                            self.composer = None;
                        }
                    }
                    Err(e) => {
                        self.mode = self.mode.next(Action::Failed);
                        self.outcomes.record("Report delivery failed".into(), &e);
                        self.status = e;
                        #[cfg(windows)]
                        if let Some(composer) = &self.composer {
                            composer.status(&self.status);
                        }
                    }
                }
            }
        }
        true
    }
    pub fn draw(&self) {
        if !self.outcomes.showing(self.mode.open()) {
            return;
        }
        push_camera_state();
        set_default_camera();
        if self.mode.open() {
            self.draw_annotation();
        }
        self.outcomes.draw(self.mode.open());
        pop_camera_state();
    }
    fn draw_annotation(&self) {
        let [panel, editor, send, target] = self.controls();
        if let Some(r) = self.area {
            draw_rectangle(
                r.x,
                r.y,
                r.width,
                r.height,
                Color::new(0.12, 0.65, 0.72, 0.14),
            );
            draw_rectangle_lines(r.x, r.y, r.width, r.height, 3., SKYBLUE);
        }
        let editing = self.area.is_some() && self.start.is_none();
        let top = panel.y;
        let h = if editing { 100. } else { 32. };
        let y = if editing { top } else { screen_height() - 32. };
        draw_rectangle(0., y, screen_width(), h, Color::from_rgba(19, 31, 37, 248));
        if self.inspector.open {
            self.inspector.draw(self.geometry);
        } else {
            self.game.draw();
        }
        let count;
        let status = if !self.status.is_empty() {
            &self.status
        } else if editing {
            count = format!(
                "{} · {}",
                NoteBudget::new(&self.note, self.session.config.note_limit).count(),
                self.session.selection_description()
            );
            &count
        } else {
            "Paused - drag an area or Ctrl+I for components - Ctrl+H for history"
        };
        let label = |s: &str, x: f32, y: f32, max: f32, color: Color| {
            let mut end = 0;
            for (i, c) in s.char_indices() {
                let next = i + c.len_utf8();
                if measure_text(&s[..next], None, 18, 1.).width > max {
                    break;
                }
                end = next;
            }
            draw_text(&s[..end], x, y, 18., color);
        };
        label(status, 10., y + 22., (screen_width() - 150.).max(1.), WHITE);
        // Keep the target action in the same position as its pointer hit area.
        draw_rectangle(target.x, target.y, target.w, target.h, DARKGRAY);
        draw_text(
            if self.overlay_target {
                "Overlay ✓"
            } else {
                "Overlay feedback"
            },
            target.x + 5.,
            target.y + 21.,
            16.,
            WHITE,
        );
        if editing {
            draw_rectangle(
                editor.x,
                editor.y,
                editor.w,
                editor.h,
                Color::from_rgba(40, 56, 65, 255),
            );
            #[cfg(not(windows))]
            let display = self.editor.display(&self.note);
            #[cfg(windows)]
            let display = &self.note;
            let mut from = display.len();
            let mut width = 0.;
            for (i, c) in display.char_indices().rev().take(512) {
                width += measure_text(c.encode_utf8(&mut [0; 4]), None, 18, 1.).width;
                if width > editor.w - 20. {
                    break;
                }
                from = i;
            }
            draw_text(
                if self.note.is_empty() {
                    "Type your request…"
                } else {
                    &display[from..]
                },
                editor.x + 8.,
                editor.y + 32.,
                18.,
                WHITE,
            );
            draw_rectangle(
                send.x,
                send.y,
                send.w,
                send.h,
                Color::from_rgba(40, 105, 116, 255),
            );
            let budget = NoteBudget::new(&self.note, self.session.config.note_limit);
            draw_text(
                "Send",
                send.x + 21.,
                send.y + 32.,
                20.,
                if budget.valid() { WHITE } else { LIGHTGRAY },
            );
        }
    }
    /// Installs controls only for a host that owns a step-capable game coordinator.
    pub fn configure_game_controls(&mut self, state: bool, has_artifact: bool, busy: bool) {
        self.game.active = true;
        self.game.can_state = state;
        self.game.has_artifact = has_artifact;
        self.game.busy = busy;
        self.session.set_game_controls(state);
    }
    pub fn take_game_command(&mut self) -> Option<GameCommand> {
        self.game.selected.take()
    }
    pub fn is_open(&self) -> bool {
        self.mode.open()
    }
    pub fn progress(&mut self, title: &str, detail: &str) {
        self.outcomes.record(title.into(), detail);
    }
    pub fn feedback(&mut self, result: Result<(), String>) {
        let attempt = self
            .session
            .last_preview_attempt()
            .map_or_else(String::new, |n| format!(" {n}"));
        match result {
            Ok(()) => self
                .outcomes
                .record(format!("Preview{attempt} accepted"), "Candidate applied"),
            Err(error) => self
                .outcomes
                .record(format!("Preview{attempt} rejected"), &error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Value::{F32, I64, Record, Variant};

    #[test]
    #[ignore = "requires a resizable native rendering surface"]
    fn paused_geometry_matches_resized_native_surface() {
        use crate::native_runtime::{WindowRequest, canvas, mesh};
        use std::sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        };
        let complete = Arc::new(AtomicBool::new(false));
        let observed = complete.clone();
        WindowRequest {
            title: "Overlay viewport check".into(),
            width: 800,
            height: 800,
            samples: 1,
            audio: false,
            high_dpi: false,
        }
        .open(4096, async move {
            let mut meshes = mesh::Catalog::transaction_fixture();
            let draws = [Variant(0, Some(I64(0).into()))];
            let mut panel = Panel::new("test".into(), "native", String::new()).unwrap();
            panel.mode = Mode::Selecting;
            let mut observed_widths = Vec::new();
            for side in [640., 320., 640.] {
                request_new_screen_size(side, side);
                for _ in 0..60 {
                    if (screen_width() - side).abs() < 1. && (screen_height() - side).abs() < 1. {
                        break;
                    }
                    next_frame().await;
                }
                assert!(panel.input(&draws, &[], None, 23));
                canvas::render(&draws, &[], None, screen_dpi_scale(), &mut meshes, None).unwrap();
                panel.draw();
                // Window managers may constrain requested client dimensions.
                assert_eq!(panel.components[0].bounds.width, screen_width());
                assert_eq!(panel.components[0].bounds.height, screen_height());
                observed_widths.push(screen_width());
                assert_eq!(panel.geometry.unwrap().tick, 23);
                next_frame().await;
            }
            assert!(observed_widths[1] < observed_widths[0]);
            assert!(observed_widths[2] > observed_widths[1]);
            observed.store(true, Ordering::SeqCst);
        });
        assert!(complete.load(Ordering::SeqCst));
    }

    #[test]
    #[ignore = "requires a graphics context; bounded pass and camera state checks"]
    fn closed_outcome_draw_preserves_control_and_camera() {
        use crate::native_runtime::{WindowRequest, canvas, mesh};
        use std::sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        };
        let complete = Arc::new(AtomicBool::new(false));
        let observed = complete.clone();
        WindowRequest {
            title: "Overlay outcome check".into(),
            width: 400,
            height: 300,
            samples: 1,
            audio: false,
            high_dpi: false,
        }
        .open(4096, async move {
            let mut meshes = mesh::Catalog::transaction_fixture();
            let draw = [Variant(0, Some(I64(0).into()))];
            for host in ["game", "native"] {
                let mut panel = Panel::new("test".into(), host, String::new()).unwrap();
                canvas::render(&draw, &[], None, 1., &mut meshes, None).unwrap();
                set_camera(&Camera3D {
                    position: vec3(0., 0., 4.),
                    ..Default::default()
                });
                panel.feedback(Err("checked frame rejected".into()));
                assert!(panel.outcomes.showing(false));
                assert!(!panel.input(&draw, &[], None, 7));
                panel.draw();
                assert!(unsafe { get_internal_gl().quad_gl.is_depth_test_enabled() });
                assert!(!panel.mode.open());
                panel.mode = Mode::Selecting;
                panel.refresh_geometry(&draw, &[], None, InspectionGeometry::current(7, 1));
                panel
                    .inspector
                    .refresh(&panel.components, panel.geometry, false);
                panel.draw();
                assert!(panel.inspector.open && panel.components.len() == 1);
                assert!(unsafe { get_internal_gl().quad_gl.is_depth_test_enabled() });
                next_frame().await;
            }
            observed.store(true, Ordering::SeqCst);
        });
        assert!(complete.load(Ordering::SeqCst));
    }

    #[test]
    fn small_controls_and_held_game_keys_follow_pause_edges() {
        for (w, h) in [(240., 120.), (180., 64.), (1440., 900.)] {
            let [_, editor, send, cancel] = Panel::control_layout(w, h, true);
            for r in [editor, send, cancel] {
                assert!(r.x >= 0. && r.y >= 0. && r.x + r.w <= w && r.y + r.h <= h && r.h > 0.);
            }
            assert!(editor.x + editor.w <= send.x);
        }
        let mut panel = Panel::new("test".into(), "game", String::new()).unwrap();
        for (held, paused, want) in [
            (1, false, 1),
            (3, true, 0),
            (3, false, 0),
            (1, false, 0),
            (0, false, 0),
            (1, false, 1),
        ] {
            assert_eq!(panel.gameplay_keys(held, paused), want);
        }
    }
    #[test]
    fn inspection_geometry_tracks_resize_dpi_and_presentation_without_ticking() {
        let point = |x, y, z| Record(vec![I64(x), I64(y), I64(z)].into());
        let command = |tag, v: Value| Variant(tag, Some(v.into()));
        let draws = [
            command(0, I64(0)),
            command(
                4,
                Record(
                    vec![
                        point(0, 0, 6),
                        point(0, 0, 0),
                        point(0, 1, 0),
                        F32(1f32.to_bits()),
                        F32(0.1f32.to_bits()),
                        F32(100f32.to_bits()),
                    ]
                    .into(),
                ),
            ),
            command(
                5,
                Record(vec![point(0, 0, 0), point(1, 1, 1), I64(0)].into()),
            ),
        ];
        let mut panel = Panel::new("test".into(), "test", "".into()).unwrap();
        let mut key = InspectionGeometry {
            size: Vec2::splat(800.),
            dpi: 1.,
            tick: 23,
            generation: 1,
        };
        panel.refresh_geometry(&draws, &[], None, key);
        let center = |p| Region {
            x: p,
            y: p,
            width: 1.,
            height: 1.,
        };
        assert!(panel.components[1].bounds.intersects(center(400.)));
        panel.start = Some((400., 400.));
        panel.area = Some(center(400.));
        panel.note = "keep draft".into();
        panel.overlay_target = true;
        key.size = Vec2::splat(400.);
        panel.refresh_geometry(&draws, &[], None, key);
        assert!(panel.components[1].bounds.intersects(center(200.)));
        assert!(!panel.components[1].bounds.intersects(center(400.)));
        assert_eq!(panel.components[0].bounds.width, 400.);
        assert!(panel.start.is_none() && panel.area.is_none());
        assert!(panel.overlay_target);
        assert_eq!(panel.note, "keep draft");
        panel.refresh_geometry(&[], &[], None, key);
        assert_eq!(panel.components.len(), 2); // same key reuses retained geometry
        key.dpi = 2.;
        panel.refresh_geometry(&[], &[], None, key);
        assert!(panel.components.is_empty());
        key.size = Vec2::splat(800.);
        panel.refresh_geometry(&draws, &[], None, key);
        assert!(panel.components[1].bounds.intersects(center(400.)));
        key.generation += 1;
        panel.refresh_geometry(&[], &[], None, key);
        assert!(panel.components.is_empty());
    }
}
