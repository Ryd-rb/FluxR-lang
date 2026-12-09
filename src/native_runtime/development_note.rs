//! Portable note editing uses UTF-8 character boundaries and the platform clipboard.
#[derive(Default)]
pub(super) struct Editor {
    cursor: usize,
    anchor: usize,
}

impl Editor {
    fn range(&self) -> std::ops::Range<usize> {
        self.anchor.min(self.cursor)..self.anchor.max(self.cursor)
    }
    fn move_to(&mut self, to: usize, extend: bool) {
        self.cursor = to;
        if !extend {
            self.anchor = to;
        }
    }
    fn replace(&mut self, text: &mut String, insert: &str) {
        let start = self.range().start;
        text.replace_range(self.range(), insert);
        self.move_to(start + insert.len(), false);
    }
    fn adjacent(&self, text: &str, forward: bool) -> usize {
        if forward {
            text[self.cursor..]
                .chars()
                .next()
                .map_or(self.cursor, |c| self.cursor + c.len_utf8())
        } else {
            text[..self.cursor]
                .char_indices()
                .next_back()
                .map_or(0, |(i, _)| i)
        }
    }
    #[cfg_attr(windows, allow(dead_code))]
    pub fn input(&mut self, text: &mut String, submit: bool) {
        use macroquad::miniquad::window::{clipboard_get, clipboard_set};
        use macroquad::prelude::*;
        let ctrl = is_key_down(KeyCode::LeftControl)
            || is_key_down(KeyCode::RightControl)
            || is_key_down(KeyCode::LeftSuper)
            || is_key_down(KeyCode::RightSuper);
        let shift = is_key_down(KeyCode::LeftShift) || is_key_down(KeyCode::RightShift);
        if ctrl && is_key_pressed(KeyCode::A) {
            self.anchor = 0;
            self.cursor = text.len();
        }
        if ctrl
            && (is_key_pressed(KeyCode::C) || is_key_pressed(KeyCode::X))
            && !self.range().is_empty()
        {
            clipboard_set(&text[self.range()]);
            if is_key_pressed(KeyCode::X) {
                self.replace(text, "");
            }
        }
        if ctrl
            && is_key_pressed(KeyCode::V)
            && let Some(s) = clipboard_get()
        {
            self.replace(text, &s);
        }
        for (key, forward) in [(KeyCode::Left, false), (KeyCode::Right, true)] {
            if is_key_pressed(key) {
                let to = if !shift && !self.range().is_empty() {
                    if forward {
                        self.range().end
                    } else {
                        self.range().start
                    }
                } else {
                    self.adjacent(text, forward)
                };
                self.move_to(to, shift);
            }
        }
        if is_key_pressed(KeyCode::Home) {
            self.move_to(
                if ctrl {
                    0
                } else {
                    text[..self.cursor].rfind('\n').map_or(0, |i| i + 1)
                },
                shift,
            );
        }
        if is_key_pressed(KeyCode::End) {
            self.move_to(
                if ctrl {
                    text.len()
                } else {
                    text[self.cursor..]
                        .find('\n')
                        .map_or(text.len(), |i| i + self.cursor)
                },
                shift,
            );
        }
        for (key, forward) in [(KeyCode::Backspace, false), (KeyCode::Delete, true)] {
            if is_key_pressed(key) {
                if self.range().is_empty() {
                    self.anchor = self.adjacent(text, forward);
                }
                self.replace(text, "");
            }
        }
        if !submit && is_key_pressed(KeyCode::Enter) {
            self.replace(text, "\n");
        }
        while let Some(c) = get_char_pressed() {
            if !ctrl && !c.is_control() {
                self.replace(text, c.encode_utf8(&mut [0; 4]));
            }
        }
    }
    #[cfg_attr(windows, allow(dead_code))]
    pub fn display(&self, text: &str) -> String {
        let range = self.range();
        let start = text[..range.start]
            .char_indices()
            .rev()
            .nth(32)
            .map_or(0, |(i, _)| i);
        let selected: String = text[range.clone()].chars().take(32).collect();
        let after: String = text[range.end..].chars().take(32).collect();
        format!(
            "{}{}{}{}",
            &text[start..range.start],
            if range.is_empty() { "│" } else { "[" },
            selected,
            if range.is_empty() {
                after
            } else {
                format!("]{after}")
            }
        )
        .replace('\n', " ↵ ")
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn selection_replacement_preserves_multibyte_boundaries() {
        let mut editor = Editor::default();
        let mut text = String::new();
        editor.replace(&mut text, "é中\n🌍");
        let before = editor.adjacent(&text, false);
        editor.move_to(before, true);
        editor.replace(&mut text, "天");
        assert_eq!(text, "é中\n天");
        editor.move_to(0, false);
        assert_eq!(editor.adjacent(&text, true), 2);
    }
}
