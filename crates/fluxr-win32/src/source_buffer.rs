//! Display-independent identity and draft rules for the development source editor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct LoadRequest {
    pub id: u64,
    pub path: String,
}

#[derive(Debug)]
pub(super) struct LoadedBuffer {
    pub path: String,
    pub revision: String,
    pub text: String,
    pub dirty: bool,
    baseline: String,
}

#[derive(Default, Debug)]
pub(super) struct SourceBuffer {
    pub selected: String,
    pub loaded: Option<LoadedBuffer>,
    pub pending: Option<LoadRequest>,
    next_request: u64,
}

impl SourceBuffer {
    pub fn select(&mut self, path: String) {
        if self.selected != path {
            self.selected = path;
            self.pending = None;
        }
    }

    pub fn edit(&mut self, text: String) {
        if let Some(buffer) = &mut self.loaded {
            if buffer.text == text {
                return;
            }
            buffer.dirty = text != buffer.baseline;
            buffer.text = text;
            // A draft edited after a request was sent must not be overwritten.
            self.pending = None;
        }
    }

    pub fn request(&mut self, discard: bool) -> Result<LoadRequest, &'static str> {
        if self.selected.is_empty() {
            return Err("Select a bundle module before loading");
        }
        if self.loaded.as_ref().is_some_and(|buffer| buffer.dirty) && !discard {
            return Err("Draft retained. Use Discard + load to replace it after a successful load");
        }
        self.next_request = self
            .next_request
            .checked_add(1)
            .ok_or("Load request limit reached")?;
        let request = LoadRequest {
            id: self.next_request,
            path: self.selected.clone(),
        };
        self.pending = Some(request.clone());
        Ok(request)
    }

    pub fn complete(&mut self, id: u64, path: &str, source: Option<(&str, &str)>) -> bool {
        if !self
            .pending
            .as_ref()
            .is_some_and(|request| request.id == id && request.path == path)
            || self.selected != path
        {
            return false;
        }
        self.pending = None;
        if let Some((revision, text)) = source {
            self.loaded = Some(LoadedBuffer {
                path: path.into(),
                revision: revision.into(),
                text: text.into(),
                dirty: false,
                baseline: text.into(),
            });
        }
        true
    }

    pub fn preview(&self) -> Option<&LoadedBuffer> {
        self.loaded
            .as_ref()
            .filter(|buffer| self.pending.is_none() && buffer.path == self.selected)
    }

    pub fn accepted(
        &mut self,
        path: &str,
        previous_revision: &str,
        revision: &str,
        submitted: &str,
    ) {
        if let Some(buffer) = &mut self.loaded
            && buffer.path == path
            && buffer.revision == previous_revision
        {
            buffer.revision = revision.into();
            buffer.baseline = submitted.into();
            buffer.dirty = buffer.text != buffer.baseline;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn loaded_a() -> SourceBuffer {
        let mut model = SourceBuffer::default();
        model.select("a.fluxr".into());
        let a = model.request(false).unwrap();
        assert!(model.complete(a.id, &a.path, Some(("rev-a", "source A"))));
        model
    }

    #[test]
    fn selection_and_pending_load_never_relabel_the_loaded_text() {
        let mut model = loaded_a();
        model.select("b.fluxr".into());
        assert!(model.preview().is_none());
        let request = model.request(false).unwrap();
        assert!(model.preview().is_none());
        assert_eq!(model.loaded.as_ref().unwrap().path, "a.fluxr");
        assert!(model.complete(
            request.id,
            &request.path,
            Some(("rev-b", "different source B"))
        ));
        let preview = model.preview().unwrap();
        assert_eq!(
            (&*preview.path, &*preview.revision, &*preview.text),
            ("b.fluxr", "rev-b", "different source B")
        );
    }

    #[test]
    fn late_reply_and_failed_unknown_module_preserve_the_draft() {
        let mut model = loaded_a();
        let late_a = model.request(false).unwrap();
        model.select("b.fluxr".into());
        let b = model.request(false).unwrap();
        assert!(!model.complete(late_a.id, &late_a.path, Some(("late", "late A"))));
        assert!(model.complete(b.id, &b.path, Some(("rev-b", "source B"))));
        assert!(!model.complete(late_a.id, &late_a.path, Some(("late", "late A"))));
        model.edit("draft B".into());
        model.select("unknown.fluxr".into());
        assert!(model.request(false).is_err());
        let unknown = model.request(true).unwrap();
        assert!(model.complete(unknown.id, &unknown.path, None));
        let draft = model.loaded.as_ref().unwrap();
        assert_eq!((&*draft.path, &*draft.text), ("b.fluxr", "draft B"));
        assert!(draft.dirty);
        assert!(model.preview().is_none());
        model.select("b.fluxr".into());
        assert_eq!(model.preview().unwrap().text, "draft B");
    }

    #[test]
    fn only_successful_explicit_discard_replaces_dirty_text() {
        let mut model = loaded_a();
        model.edit("draft A".into());
        model.select("b.fluxr".into());
        assert!(model.request(false).is_err());
        let b = model.request(true).unwrap();
        assert_eq!(model.loaded.as_ref().unwrap().text, "draft A");
        model.complete(b.id, &b.path, Some(("rev-b", "source B")));
        assert!(!model.loaded.as_ref().unwrap().dirty);
        assert_eq!(model.preview().unwrap().text, "source B");
    }

    #[test]
    fn editing_after_request_invalidates_the_reply_and_acceptance_retains_newer_edits() {
        let mut model = loaded_a();
        let request = model.request(false).unwrap();
        model.edit("draft A".into());
        assert!(!model.complete(request.id, &request.path, Some(("new", "overwrite"))));
        model.accepted("a.fluxr", "wrong revision", "new", "overwrite");
        assert_eq!(model.preview().unwrap().revision, "rev-a");
        model.accepted("a.fluxr", "rev-a", "rev-a2", "submitted A");
        let buffer = model.preview().unwrap();
        assert_eq!(buffer.revision, "rev-a2");
        assert_eq!(buffer.text, "draft A");
        assert!(buffer.dirty);
    }
}
