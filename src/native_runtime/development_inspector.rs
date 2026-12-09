use super::*;

#[derive(Default)]
pub(super) struct Inspector {
    pub open: bool,
    rows: Vec<Component>,
    query: String,
    cursor: usize,
    observed: Option<InspectionGeometry>,
    omitted: bool,
}

impl Inspector {
    pub fn refresh(
        &mut self,
        rows: &[Component],
        observed: Option<InspectionGeometry>,
        omitted: bool,
    ) {
        self.rows = rows.to_vec();
        self.rows.sort_by(|a, b| a.id.cmp(&b.id));
        self.observed = observed;
        self.omitted = omitted;
        self.cursor = 0;
        self.open = true;
    }
    fn matches(&self) -> impl Iterator<Item = &Component> {
        let term = self.query.to_lowercase();
        self.rows.iter().filter(move |r| {
            term.is_empty()
                || r.id.to_lowercase().contains(&term)
                || r.kind.to_lowercase().contains(&term)
        })
    }
    fn type_char(&mut self, ch: char) {
        if !ch.is_control() && self.query.len() + ch.len_utf8() <= 128 {
            self.query.push(ch);
            self.cursor = 0;
        }
    }
    pub fn choose(&self, live: Option<InspectionGeometry>) -> Result<Option<Component>, String> {
        if self.observed != live {
            return Err("Presentation changed. Press F5 to refresh the component list.".into());
        }
        Ok(self.matches().nth(self.cursor).cloned())
    }
    pub fn navigate(&mut self) {
        if is_key_pressed(KeyCode::Backspace) {
            self.query.pop();
            self.cursor = 0;
        }
        while let Some(c) = get_char_pressed() {
            self.type_char(c);
        }
        let count = self.matches().count();
        if is_key_pressed(KeyCode::Down) {
            self.cursor = (self.cursor + 1).min(count.saturating_sub(1));
        }
        if is_key_pressed(KeyCode::Up) {
            self.cursor = self.cursor.saturating_sub(1);
        }
    }
    pub fn draw(&self, live: Option<InspectionGeometry>) {
        let top = 47.;
        let height = (screen_height() - 142.).max(40.);
        draw_rectangle(
            3.,
            top,
            (screen_width() - 6.).max(1.),
            height,
            Color::from_rgba(20, 33, 39, 249),
        );
        let y = top + 20.;
        let stale = if self.observed != live {
            "  Earlier presentation"
        } else {
            ""
        };
        draw_text(
            &format!("Components   Search: {}{}", self.query, stale),
            12.,
            y,
            19.,
            WHITE,
        );
        draw_text(
            "Type to filter   Up/Down   Enter selects   F5 refreshes   Esc closes",
            12.,
            y + 21.,
            16.,
            LIGHTGRAY,
        );
        let capacity = ((height - 71.) / 21.).floor().clamp(1., 24.) as usize;
        let start = self.cursor.saturating_sub(capacity - 1);
        for (i, r) in self.matches().enumerate().skip(start).take(capacity) {
            let line = format!("{}  {}  {:?}", r.id, r.kind, ids::method(&r.kind));
            draw_text(
                &line,
                16.,
                y + 47. + (i - start) as f32 * 21.,
                17.,
                if i == self.cursor { YELLOW } else { WHITE },
            );
        }
        if self.matches().next().is_none() {
            draw_text(
                "No matching component. Enter annotates the viewport.",
                12.,
                y + 47.,
                16.,
                WHITE,
            );
        }
        if self.omitted {
            draw_text(
                "Additional components omitted",
                12.,
                top + height - 5.,
                15.,
                YELLOW,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn inspector_can_select_one_overlap_and_requires_refresh_after_change() {
        let bounds = Region::from_points((0., 0.), (5., 5.));
        let rows = ["front", "back"].map(|id| Component {
            id: id.into(),
            kind: "actor".into(),
            bounds,
        });
        let key = InspectionGeometry {
            size: Vec2::splat(100.),
            dpi: 1.,
            tick: 9,
            generation: 1,
        };
        let mut i = Inspector::default();
        i.refresh(&rows, Some(key), false);
        i.type_char('f');
        let selected = i.choose(Some(key)).unwrap().unwrap();
        assert_eq!(selected.id, "front");
        let mut panel = Panel::new("test".into(), "native", String::new()).unwrap();
        panel.components = rows.to_vec();
        panel.geometry = Some(key);
        panel.area = Some(bounds);
        panel.capture(
            Rect::new(0., 0., 1., 1.),
            Some(std::slice::from_ref(&selected)),
        );
        let report = panel.session.selected_report().unwrap();
        assert_eq!(report["components"].as_array().unwrap().len(), 1);
        assert_eq!(report["components"][0]["id"], "front");
        let later = InspectionGeometry {
            generation: 2,
            ..key
        };
        assert!(i.choose(Some(later)).is_err());
        i.refresh(&rows, Some(later), false);
        i.type_char('z');
        assert!(i.choose(Some(later)).unwrap().is_none());
    }
}
