use super::{Component, MAX_COMPONENTS, Region, protocol::CodePin};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Stability {
    Stable,
    FrameLocal,
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BoundsMethod {
    ClientRect,
    ProjectedLine,
    ConservativeVolume,
    MeshEstimate,
    SceneWide,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SourceRef {
    pub module: String,
    pub source_sha256: String,
    pub declaration: String,
    pub start_byte: usize,
    pub end_byte: usize,
}
impl SourceRef {
    /// Resolve a producer declaration only in the exact admitted document.
    pub fn producer(
        module: &str,
        doc: &crate::structured::SourceDocument,
        name: &str,
        code: &CodePin,
    ) -> Option<Self> {
        let i = doc
            .source
            .functions
            .iter()
            .position(|f| f.name == name && f.receiver.is_none())?;
        let function = doc.source_map().functions().get(i)?;
        let span = function.span();
        let source = Self {
            module: module.into(),
            source_sha256: function.identity().revision.clone(),
            declaration: name.into(),
            start_byte: span.start,
            end_byte: span.end,
        };
        source.matches(code, Some(module)).then_some(source)
    }
    fn matches(&self, code: &CodePin, module: Option<&str>) -> bool {
        self.source_sha256 == code.source_sha256
            && module.is_none_or(|m| m == self.module)
            && !self.module.is_empty()
            && self.module.len() <= 256
            && !self.declaration.is_empty()
            && self.declaration.len() <= 256
            && self.start_byte < self.end_byte
            && self.end_byte <= 8 * 1024 * 1024
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Metadata {
    pub stability: Stability,
    pub bounds_method: BoundsMethod,
    #[serde(default)]
    pub parent: Option<String>,
    #[serde(default)]
    pub source: Option<SourceRef>,
}
impl Metadata {
    pub fn new(stability: Stability, bounds_method: BoundsMethod) -> Self {
        Self {
            stability,
            bounds_method,
            parent: None,
            source: None,
        }
    }
    pub(super) fn checked(mut self, code: Option<&CodePin>, module: Option<&str>) -> Self {
        self.parent = self.parent.filter(|p| !p.is_empty() && p.len() <= 256);
        self.source = self
            .source
            .filter(|s| code.is_some_and(|c| s.matches(c, module)));
        self
    }
}
pub type MetadataMap = BTreeMap<String, Metadata>;

pub(super) fn select(rows: &[Component], area: Region) -> (Vec<&Component>, bool) {
    let mut retained = BTreeMap::new();
    let mut omitted = false;
    for (i, c) in rows
        .iter()
        .enumerate()
        .filter(|(_, c)| area.intersects(c.bounds))
    {
        if c.id.is_empty() || c.id.len() > 256 || c.kind.len() > 256 {
            omitted = true;
            continue;
        }
        retained.insert((&c.id, i), c);
        if retained.len() > MAX_COMPONENTS {
            omitted = true;
            retained.pop_last();
        }
    }
    (retained.into_values().collect(), omitted)
}

pub(super) fn annotate(
    report: &mut serde_json::Value,
    metadata: &MetadataMap,
    code: Option<&CodePin>,
    module: Option<&str>,
) {
    if let Some(rows) = report["components"].as_array_mut() {
        for row in rows {
            if let Some(m) = row["id"].as_str().and_then(|id| metadata.get(id)) {
                row["metadata"] = serde_json::json!(m.clone().checked(code, module));
            }
        }
    }
}
