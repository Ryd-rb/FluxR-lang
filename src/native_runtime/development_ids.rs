use crate::dev_overlay::{
    MAX_COMPONENTS,
    inspection::{BoundsMethod, Stability},
};
use std::collections::{BTreeMap, BTreeSet};

/// Optional host side table for a single presentation. Duplicate and oversized keys fall back.
#[derive(Default)]
pub(super) struct DrawIds {
    stamp: Option<(u64, u64)>,
    keys: BTreeMap<usize, String>,
}
impl DrawIds {
    pub fn install(&mut self, tick: u64, generation: u64, entries: &[(usize, String)]) {
        self.stamp = Some((tick, generation));
        self.keys.clear();
        if entries.len() > MAX_COMPONENTS {
            return;
        }
        let mut ids = BTreeSet::new();
        let mut indices = BTreeSet::new();
        let mut duplicates = BTreeSet::new();
        let mut ambiguous = BTreeSet::new();
        for (i, key) in entries {
            if !ids.insert(key.as_str()) {
                duplicates.insert(key.as_str());
            }
            if !indices.insert(*i) {
                ambiguous.insert(*i);
            }
        }
        for (i, key) in entries {
            if !key.is_empty()
                && key.len() <= 240
                && !duplicates.contains(key.as_str())
                && !ambiguous.contains(i)
            {
                self.keys.insert(*i, format!("entity/{key}"));
            }
        }
    }
    pub fn identity(&self, tick: u64, generation: u64, index: usize) -> String {
        if self.stamp == Some((tick, generation))
            && let Some(id) = self.keys.get(&index)
        {
            return id.clone();
        }
        format!("frame/{generation}/{tick}/{index}")
    }
}
pub(super) fn stability(id: &str) -> Stability {
    if id.starts_with("frame/") {
        Stability::FrameLocal
    } else {
        Stability::Stable
    }
}
pub(super) fn method(kind: &str) -> BoundsMethod {
    match kind {
        "line" => BoundsMethod::ProjectedLine,
        "box" | "sphere" => BoundsMethod::ConservativeVolume,
        "mesh (estimated bounds)" | "placed mesh (estimated bounds)" => BoundsMethod::MeshEstimate,
        "background" | "scene layer" => BoundsMethod::SceneWide,
        _ => BoundsMethod::ClientRect,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn inspection_reordered_entities_retain_keys_and_fallbacks_expire() {
        let mut ids = DrawIds::default();
        ids.install(1, 1, &[(0, "hero".into()), (2, "npc".into())]);
        let hero = ids.identity(1, 1, 0);
        let fallback = ids.identity(1, 1, 1);
        assert_eq!(stability(&fallback), Stability::FrameLocal);
        ids.install(2, 1, &[(1, "npc".into()), (3, "hero".into())]);
        assert_eq!(ids.identity(2, 1, 3), hero);
        assert_ne!(ids.identity(2, 1, 0), fallback);
        ids.install(3, 1, &[(0, "npc".into()), (1, "npc".into())]);
        assert_eq!(stability(&ids.identity(3, 1, 1)), Stability::FrameLocal);
        assert_eq!(stability(&ids.identity(4, 1, 3)), Stability::FrameLocal);
    }
}
