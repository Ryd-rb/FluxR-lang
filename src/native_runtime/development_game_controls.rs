use macroquad::prelude::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GameCommand {
    Step(u8),
    Replay,
    Checkpoint,
    RestoreCode,
    RestoreState,
    Cancel,
}

#[derive(Default)]
pub(super) struct Toolbar {
    pub active: bool,
    pub can_state: bool,
    pub has_artifact: bool,
    pub busy: bool,
    pub selected: Option<GameCommand>,
}
impl Toolbar {
    fn actions(&self) -> impl Iterator<Item = (&'static str, GameCommand, bool)> {
        use GameCommand::*;
        [
            ("Step 1", Step(1), true),
            ("Step 10", Step(10), true),
            (
                if self.can_state {
                    "Checkpoint"
                } else {
                    "Save code"
                },
                Checkpoint,
                true,
            ),
            ("Replay", Replay, self.has_artifact && self.can_state),
            ("Restore code", RestoreCode, self.has_artifact),
            (
                "Restore state",
                RestoreState,
                self.has_artifact && self.can_state,
            ),
            ("Cancel", Cancel, self.busy),
        ]
        .into_iter()
        .filter(move |(_, c, _)| self.can_state || !matches!(c, Replay | RestoreState))
    }
    fn rect(index: usize, width: f32) -> Rect {
        let cols = ((width - 12.) / 98.).floor().clamp(1., 7.) as usize;
        let size = ((width - 12.) / cols as f32).clamp(36., 114.);
        Rect::new(
            6. + (index % cols) as f32 * size,
            48. + (index / cols) as f32 * 27.,
            size - 3.,
            25.,
        )
    }
    pub fn input(&mut self, point: Vec2, pressed: bool) -> bool {
        if !self.active {
            return false;
        }
        let control = is_key_down(KeyCode::LeftControl) || is_key_down(KeyCode::RightControl);
        let shift = is_key_down(KeyCode::LeftShift) || is_key_down(KeyCode::RightShift);
        use GameCommand::*;
        let key = if !control {
            None
        } else if is_key_pressed(KeyCode::Period) {
            Some(Step(if shift { 10 } else { 1 }))
        } else if is_key_pressed(KeyCode::S) {
            Some(Checkpoint)
        } else if is_key_pressed(KeyCode::P) {
            Some(Replay)
        } else if is_key_pressed(KeyCode::Z) {
            Some(if shift { RestoreState } else { RestoreCode })
        } else if is_key_pressed(KeyCode::F9) {
            Some(Cancel)
        } else {
            None
        };
        let hit = self
            .actions()
            .enumerate()
            .find(|(i, (_, cmd, _))| {
                (pressed && Self::rect(*i, screen_width()).contains(point)) || key == Some(*cmd)
            })
            .map(|(_, (_, cmd, enabled))| (cmd, enabled));
        if let Some((cmd, enabled)) = hit {
            if enabled && (!self.busy || cmd == Cancel) {
                self.selected = Some(cmd);
            }
            return true;
        }
        false
    }
    pub fn draw(&self) {
        if !self.active {
            return;
        }
        for (i, (label, cmd, enabled)) in self.actions().enumerate() {
            let r = Self::rect(i, screen_width());
            draw_rectangle(r.x, r.y, r.w, r.h, Color::from_rgba(29, 48, 54, 243));
            let color = if enabled && (!self.busy || cmd == GameCommand::Cancel) {
                WHITE
            } else {
                GRAY
            };
            draw_text(label, r.x + 4., r.y + 17., 15., color);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn game_toolbar_exposes_only_supported_actions_and_wraps() {
        let mut toolbar = Toolbar {
            active: true,
            ..Default::default()
        };
        let enabled = |t: &Toolbar, cmd| t.actions().any(|(_, c, ok)| c == cmd && ok);
        assert!(enabled(&toolbar, GameCommand::Step(1)));
        assert!(!enabled(&toolbar, GameCommand::RestoreCode));
        assert!(
            !toolbar
                .actions()
                .any(|(_, c, _)| c == GameCommand::RestoreState)
        );
        toolbar.has_artifact = true;
        assert!(enabled(&toolbar, GameCommand::RestoreCode));
        toolbar.can_state = true;
        assert!(enabled(&toolbar, GameCommand::RestoreState));
        let a = Toolbar::rect(0, 320.);
        let b = Toolbar::rect(3, 320.);
        assert!(a.bottom() <= b.top());
    }
}
