use macroquad::prelude::*;
use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

const CAPACITY: usize = 16;
const DETAIL_BYTES: usize = 2048;
const NOTICE: Duration = Duration::from_secs(5);

struct Entry {
    title: String,
    detail: String,
    time: Instant,
}

#[derive(Default)]
pub(super) struct Outcomes {
    entries: VecDeque<Entry>,
    evicted: u64,
    selected: Option<usize>,
    page: usize,
}

impl Outcomes {
    pub fn record(&mut self, title: String, detail: &str) {
        let detail = if detail.len() > DETAIL_BYTES {
            format!(
                "{}… [truncated]",
                &detail[..detail.floor_char_boundary(DETAIL_BYTES - 20)]
            )
        } else {
            detail.to_owned()
        };
        if self.entries.len() == CAPACITY {
            self.entries.pop_back();
            self.evicted = self.evicted.saturating_add(1);
        }
        self.entries.push_front(Entry {
            title,
            detail,
            time: Instant::now(),
        });
        if let Some(selected) = &mut self.selected {
            *selected = (*selected + 1).min(self.entries.len() - 1);
        }
    }

    pub fn show_latest(&mut self) {
        self.selected = (!self.entries.is_empty()).then_some(0);
        self.page = 0;
    }
    pub fn close_view(&mut self) {
        self.selected = None;
        self.page = 0;
    }

    pub fn showing(&self, open: bool) -> bool {
        open || self
            .entries
            .front()
            .is_some_and(|entry| entry.time.elapsed() < NOTICE)
    }
    fn dismiss(&mut self, index: usize) {
        self.entries.remove(index);
        self.selected = self
            .entries
            .len()
            .checked_sub(1)
            .map(|last| index.min(last));
        self.page = 0;
    }

    fn button() -> Rect {
        Rect::new(8., 8., 112., 32.)
    }

    pub fn input(&mut self, point: Vec2, pressed: bool) -> bool {
        if self.entries.is_empty() {
            return false;
        }
        if (pressed && Self::button().contains(point))
            || (is_key_pressed(KeyCode::H)
                && (is_key_down(KeyCode::LeftControl) || is_key_down(KeyCode::RightControl)))
        {
            self.selected = if self.selected.is_none() {
                Some(0)
            } else {
                None
            };
            self.page = 0;
            return true;
        }
        let Some(mut index) = self.selected else {
            return false;
        };
        if is_key_pressed(KeyCode::Delete) {
            self.dismiss(index);
            return true;
        }
        if is_key_pressed(KeyCode::Right) {
            index = (index + 1).min(self.entries.len() - 1);
        }
        if is_key_pressed(KeyCode::Left) {
            index = index.saturating_sub(1);
        }
        if self.selected != Some(index) {
            self.page = 0;
            self.selected = Some(index);
        }
        if is_key_pressed(KeyCode::PageDown) {
            self.page = (self.page + 1).min(self.lines(index).len().saturating_sub(1));
        }
        if is_key_pressed(KeyCode::PageUp) {
            self.page = self.page.saturating_sub(1);
        }
        true
    }

    fn lines(&self, index: usize) -> Vec<String> {
        let mut lines = Vec::new();
        let mut line = String::new();
        let mut width = 0.;
        for ch in self.entries[index].detail.chars() {
            let advance = measure_text(ch.encode_utf8(&mut [0; 4]), None, 18, 1.).width;
            if ch == '\n' || (!line.is_empty() && width + advance > (screen_width() - 36.).max(40.))
            {
                lines.push(std::mem::take(&mut line));
                width = 0.;
            }
            if ch != '\n' && ch != '\r' {
                line.push(ch);
                width += advance;
            }
        }
        lines.push(line);
        lines
    }

    pub fn draw(&self, open: bool) {
        let Some(latest) = self.entries.front() else {
            return;
        };
        if !open {
            draw_rectangle(
                8.,
                8.,
                (measure_text(&latest.title, None, 18, 1.).width + 24.).min(screen_width()),
                32.,
                DARKGRAY,
            );
            draw_text(&latest.title, 16., 30., 18., WHITE);
            return;
        }
        let button = Self::button();
        if let Some(index) = self.selected {
            draw_rectangle(
                0.,
                0.,
                screen_width(),
                screen_height(),
                Color::from_rgba(19, 31, 37, 248),
            );
            let entry = &self.entries[index];
            draw_text(&entry.title, 16., 67., 22., WHITE);
            draw_text(
                &format!(
                    "{} of {} · {} older evicted",
                    index + 1,
                    self.entries.len(),
                    self.evicted
                ),
                16.,
                92.,
                17.,
                LIGHTGRAY,
            );
            draw_text(
                "← → history   PgUp/PgDn detail   Delete dismiss",
                16.,
                116.,
                16.,
                LIGHTGRAY,
            );
            for (i, line) in self.lines(index).iter().skip(self.page).enumerate() {
                let y = 144. + i as f32 * 22.;
                if y > screen_height() {
                    break;
                }
                draw_text(line, 16., y, 18., WHITE);
            }
        }
        draw_rectangle(button.x, button.y, button.w, button.h, DARKGRAY);
        draw_text(
            if self.selected.is_some() {
                "Back"
            } else {
                "Outcomes"
            },
            16.,
            30.,
            18.,
            WHITE,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn outcome_history_is_bounded_and_independent_of_panel_visibility() {
        let mut history = Outcomes::default();
        assert!(!history.showing(false));
        history.record("Report saved".into(), "report-1.json");
        history.record("Preview 1 accepted".into(), "");
        history.record("Preview 2 rejected".into(), "bad frame");
        history.selected = Some(0);
        history.close_view();
        assert!(history.showing(false));
        assert_eq!(history.entries[0].detail, "bad frame");
        history.dismiss(0);
        assert_eq!(history.entries[0].title, "Preview 1 accepted");
        for n in 0..CAPACITY {
            history.record(format!("Preview {n} rejected"), &"é".repeat(DETAIL_BYTES));
        }
        assert_eq!(history.evicted, 2);
        assert_eq!(history.entries.len(), CAPACITY);
        assert!(
            history
                .entries
                .iter()
                .all(|e| e.detail.len() <= DETAIL_BYTES && e.detail.ends_with("[truncated]"))
        );
    }
}
