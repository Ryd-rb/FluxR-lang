//! Ephemeral selector compression. No handle is a capability or artifact ID.
use super::*;
use crate::structured::authoring::DraftBinding;
use std::sync::atomic::{AtomicU64, Ordering};
use wire::HandleAction;

pub const MAX_HANDLES: usize = 32;
pub const MAX_HANDLE_REQUESTS: u64 = 32;
// Randomness prevents accidental aliases across process restarts; this checked,
// non-recycled session ordinal guarantees distinct namespaces within a process.
static NEXT_SESSION: AtomicU64 = AtomicU64::new(0);
fn next_session(counter: &AtomicU64) -> Result<u64> {
    counter
        .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
        .map_err(|_| error("resource_limit", "handle session namespace exhausted"))
}

#[derive(Clone)]
pub(super) struct Entry {
    pub(super) owner: u64,
    serial: u64,
    source: Arc<CurrentSource>,
    base: Base,
    draft: String,
    declaration: DeclarationKey,
    binding: DraftBinding,
    expires_at: u64,
}
pub(super) struct Handles {
    namespace: String,
    next: u64,
    pub(super) entries: BTreeMap<String, Entry>,
}
impl Handles {
    pub(super) fn new(instance: &str) -> Result<Self> {
        let session = next_session(&NEXT_SESSION)?;
        Ok(Self {
            namespace: format!("h{}-{:x}", &instance[..16], session),
            next: 0,
            entries: BTreeMap::new(),
        })
    }
    pub(super) fn preflight(&self, now: u64) -> Result<()> {
        self.next
            .checked_add(1)
            .and_then(|_| now.checked_add(MAX_HANDLE_REQUESTS))
            .ok_or_else(|| error("resource_limit", "handle counter or deadline exhausted"))?;
        Ok(())
    }
}
impl EditSession {
    fn handle_entry(&self, owner: u64, handle: &str, allow_expired: bool) -> Result<Entry> {
        let entry = self
            .handles
            .entries
            .get(handle)
            .filter(|entry| entry.owner == owner)
            .ok_or_else(|| {
                error(
                    "invalid_handle",
                    "handle absent, foreign, revoked or evicted",
                )
            })?;
        if !allow_expired && self.requests > entry.expires_at {
            return Err(error(
                "expired_handle",
                "handle expired; explicitly refresh full selectors",
            ));
        }
        let draft = self.clients[&owner]
            .draft
            .as_ref()
            .filter(|draft| draft.id == entry.draft)
            .ok_or_else(|| error("stale_handle", "handle draft was released or expired"))?;
        if entry.base != self.base
            || !Arc::ptr_eq(&entry.source, &self.source)
            || draft.declaration != entry.declaration
            || draft.current.binding() != &entry.binding
        {
            return Err(error(
                "stale_handle",
                "handle capture, target or draft generation changed",
            ));
        }
        Ok(entry.clone())
    }

    pub(super) fn bind_handle(
        &mut self,
        owner: u64,
        id: &str,
        generation: Counter,
        previous: Option<&str>,
    ) -> Result<Value> {
        // Refresh can extend an expired mapping, but can never infer a newer
        // generation or retarget it. Eviction/revocation requires a full bind.
        if let Some(handle) = previous {
            let entry = self.handle_entry(owner, handle, true)?;
            if entry.draft != id || entry.binding.generation != generation.0 {
                return Err(error(
                    "stale_handle",
                    "refresh selectors differ from the handle",
                ));
            }
        }
        let draft = self.clients[&owner]
            .draft
            .as_ref()
            .filter(|draft| draft.id == id)
            .ok_or_else(|| error("ownership", "cannot bind an absent or foreign draft"))?;
        if draft.current.binding().generation != generation.0 {
            return Err(error(
                "stale_generation",
                "cannot bind an old draft generation",
            ));
        }
        self.handles.preflight(self.requests)?;
        let serial = self.handles.next + 1;
        let expires_at = self.requests + MAX_HANDLE_REQUESTS;
        let entry = Entry {
            owner,
            serial,
            source: self.source.clone(),
            base: self.base(),
            draft: draft.id.clone(),
            declaration: draft.declaration.clone(),
            binding: draft.current.binding().clone(),
            expires_at,
        };
        let token = format!("{}-{:x}", self.handles.namespace, serial);
        // Only successful explicit bind/refresh extends the draft's lifetime.
        self.clients
            .get_mut(&owner)
            .expect("owned client")
            .draft
            .as_mut()
            .expect("validated draft")
            .touched = self.requests;
        self.handles.next = serial;
        if let Some(handle) = previous {
            self.handles.entries.remove(handle);
        }
        if self.handles.entries.len() >= MAX_HANDLES {
            let oldest = self
                .handles
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.serial)
                .map(|(token, _)| token.clone())
                .expect("bounded nonempty mappings");
            self.handles.entries.remove(&oldest);
        }
        self.handles.entries.insert(token.clone(), entry);
        Ok(json!({"handle":token,"expires_at":Counter(expires_at)}))
    }

    pub(super) fn handle_operation(
        &mut self,
        owner: u64,
        handle: &str,
        action: HandleAction,
        advance: bool,
        cancel: &Cancellation,
    ) -> Result<Value> {
        if advance && !matches!(action, HandleAction::Edit { .. }) {
            return Err(error(
                "invalid_request",
                "continue is supported only for an edit",
            ));
        }
        let entry = self.handle_entry(owner, handle, matches!(action, HandleAction::Revoke {}))?;
        if matches!(action, HandleAction::Revoke {}) {
            self.handles.entries.remove(handle);
            return Ok(json!({"status":"revoked"}));
        }
        if advance {
            self.handles.preflight(self.requests)?;
        }
        let is_edit = matches!(action, HandleAction::Edit { .. });
        let command = action.into_command(entry.draft.clone(), Counter(entry.binding.generation));
        // The full-selector route remains the sole authority/check/preparation/
        // publication implementation. Failed actions leave the mapping intact.
        let mut result = self.draft_operation(owner, command, cancel)?;
        if is_edit {
            result.as_object_mut().expect("edit reply").remove("draft");
            if advance {
                let generation = Counter(
                    self.clients[&owner]
                        .draft
                        .as_ref()
                        .expect("successful edit retains draft")
                        .current
                        .binding()
                        .generation,
                );
                let next = self.bind_handle(owner, &entry.draft, generation, None)?;
                self.handles.entries.remove(handle);
                result["handle"] = next["handle"].clone();
                result["expires_at"] = next["expires_at"].clone();
            }
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counter_and_deadline_exhaustion_fail_closed_without_recycling() {
        let mut handles = Handles::new("0123456789abcdef0123456789abcdef").unwrap();
        assert!(handles.preflight(0).is_ok());
        handles.next = u64::MAX;
        assert!(handles.preflight(0).is_err());
        assert_eq!(handles.next, u64::MAX);
        handles.next = 0;
        assert!(
            handles
                .preflight(u64::MAX - MAX_HANDLE_REQUESTS + 1)
                .is_err()
        );
        assert_eq!(handles.next, 0);
        assert!(handles.entries.is_empty());
        let sessions = AtomicU64::new(u64::MAX - 1);
        assert_eq!(next_session(&sessions).unwrap(), u64::MAX - 1);
        assert!(next_session(&sessions).is_err());
        assert_eq!(sessions.load(Ordering::Relaxed), u64::MAX);
    }

    #[test]
    fn continuation_exhaustion_cannot_apply_an_edit_or_revoke_its_input() {
        let mut session = EditSession::open(
            "overflow.fluxr",
            "fluxr 1\npub score 1 x int int ret add x 1\n",
            [37; 32],
        )
        .unwrap();
        let client = session.connect().unwrap();
        let bytes = serde_json::to_vec(&json!({"protocol":PROTOCOL,"id":"1",
            "base":session.base(),"command":{"op":"draft_handle","declaration":{"name":"score"}}}))
        .unwrap();
        let setup: Value = serde_json::from_slice(&session.handle_line(&client, &bytes)).unwrap();
        assert_eq!(setup["ok"], true, "{setup}");
        let handle = setup["result"]["handle"].as_str().unwrap();
        session.handles.next = u64::MAX;
        let bytes = serde_json::to_vec(&json!({"protocol":PROTOCOL,"id":"2",
            "command":{"op":"handle","handle":handle,"continue":true,
                "action":{"op":"edit","edit":{"body":"ret x"}}}}))
        .unwrap();
        let response: Value =
            serde_json::from_slice(&session.handle_line(&client, &bytes)).unwrap();
        assert_eq!(response["error"]["code"], "resource_limit", "{response}");
        assert_eq!(
            session.clients[&client.id]
                .draft
                .as_ref()
                .unwrap()
                .current
                .binding()
                .generation,
            0
        );
        assert!(session.handles.entries.contains_key(handle));
        // Deadline overflow is likewise rejected before editing.
        session.handles.next = 1;
        session.requests = u64::MAX - MAX_HANDLE_REQUESTS;
        session
            .clients
            .get_mut(&client.id)
            .unwrap()
            .draft
            .as_mut()
            .unwrap()
            .touched = session.requests;
        session.handles.entries.get_mut(handle).unwrap().expires_at = u64::MAX;
        let bytes = serde_json::to_vec(&json!({"protocol":PROTOCOL,"id":"3",
            "command":{"op":"handle","handle":handle,"continue":true,
                "action":{"op":"edit","edit":{"body":"ret x"}}}}))
        .unwrap();
        let response: Value =
            serde_json::from_slice(&session.handle_line(&client, &bytes)).unwrap();
        assert_eq!(response["error"]["code"], "resource_limit", "{response}");
        assert_eq!(
            session.clients[&client.id]
                .draft
                .as_ref()
                .unwrap()
                .current
                .binding()
                .generation,
            0
        );
        assert!(session.handles.entries.contains_key(handle));
    }
}
