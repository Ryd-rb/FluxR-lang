use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};
pub const MAX_DOCUMENT_NODES: usize = 100_000;
pub const MAX_TREE_DEPTH: usize = 256;
/// Deterministic retained-data budgets, including conservative per-cell overhead.
/// Allocator bookkeeping and host program state are outside this model's accounting.
pub const MAX_RETAINED_BYTES: usize = 64 * 1024 * 1024;
pub const MAX_NODE_BYTES: usize = 64 * 1024;
pub const MAX_ROW_BYTES: usize = 16 * 1024;
pub const MAX_JSON_DEPTH: usize = 32;
pub const MAX_NODE_CELLS: usize = 4096;
pub const MAX_ROW_CELLS: usize = 1024;
pub const MAX_ID_BYTES: usize = 256;
pub const MAX_EVENT_HOOKS: usize = 64;
/// Large data sources belong in the host row provider; this is a bounded working cache.
pub const MAX_CACHED_ROWS: usize = 16_384;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LayoutMode {
    Row,
    /// A horizontal control strip at every viewport width.
    Strip,
    #[default]
    Column,
    Overlay,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Style {
    pub layout: LayoutMode,
    pub width: Option<f32>,
    pub height: Option<f32>,
    pub gap: f32,
    pub padding: f32,
    pub hidden: bool,
    pub scroll_y: f64,
    /// Exact row seek for sources beyond floating-point pixel precision.
    pub scroll_row: u64,
}
impl Default for Style {
    fn default() -> Self {
        Self {
            layout: LayoutMode::Column,
            width: None,
            height: None,
            gap: 0.0,
            padding: 0.0,
            hidden: false,
            scroll_y: 0.0,
            scroll_row: 0,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct VirtualRows {
    pub row_count: u64,
    pub row_height: f32,
    pub overscan: u32,
}
impl Default for VirtualRows {
    fn default() -> Self {
        Self {
            row_count: 0,
            row_height: 24.0,
            overscan: 2,
        }
    }
}

/// A retained node. IDs are unique within a document and remain stable across edits.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Node {
    pub id: String,
    pub kind: String,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub props: Map<String, Value>,
    #[serde(default)]
    pub style: Style,
    /// Event name to opaque host hook. Hooks never execute during layout.
    #[serde(default)]
    pub events: BTreeMap<String, String>,
    #[serde(default)]
    pub children: Vec<String>,
    #[serde(default)]
    pub virtual_rows: Option<VirtualRows>,
}
impl Node {
    pub fn new(id: impl Into<String>, kind: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            kind: kind.into(),
            text: String::new(),
            props: Map::new(),
            style: Style::default(),
            events: BTreeMap::new(),
            children: Vec::new(),
            virtual_rows: None,
        }
    }
}

/// Nested, checked input form. Child relationships belong in `children`, not `node.children`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NodeSpec {
    pub node: Node,
    #[serde(default)]
    pub children: Vec<NodeSpec>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct NodePatch {
    pub kind: Option<String>,
    pub text: Option<String>,
    pub props: Option<Map<String, Value>>,
    /// Replace individual keys after an optional full props replacement.
    pub merge_props: Option<Map<String, Value>>,
    pub style: Option<Style>,
    pub events: Option<BTreeMap<String, String>>,
    /// Replace the virtual descriptor. Use `clear_virtual_rows` to remove it.
    pub virtual_rows: Option<VirtualRows>,
    pub clear_virtual_rows: bool,
}
impl NodePatch {
    fn apply(self, node: &mut Node) {
        if let Some(v) = self.kind {
            node.kind = v;
        }
        if let Some(v) = self.text {
            node.text = v;
        }
        if let Some(v) = self.props {
            node.props = v;
        }
        if let Some(fields) = self.merge_props {
            node.props.extend(fields);
        }
        if let Some(v) = self.style {
            node.style = v;
        }
        if let Some(v) = self.events {
            node.events = v;
        }
        if self.clear_virtual_rows {
            node.virtual_rows = None;
        }
        if let Some(v) = self.virtual_rows {
            node.virtual_rows = Some(v);
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RowEdit {
    pub index: u64,
    /// None removes a cached row; it does not shift indices.
    pub value: Option<Value>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Edit {
    Touch,
    Insert {
        parent: String,
        #[serde(default)]
        index: Option<usize>,
        node: Node,
    },
    InsertTree {
        parent: String,
        #[serde(default)]
        index: Option<usize>,
        tree: NodeSpec,
    },
    Update {
        id: String,
        patch: NodePatch,
    },
    Remove {
        id: String,
    },
    Move {
        id: String,
        parent: String,
        #[serde(default)]
        index: Option<usize>,
    },
    SetRows {
        id: String,
        rows: Vec<RowEdit>,
    },
    ResizeRows {
        id: String,
        row_count: u64,
    },
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EditBatch {
    pub expected_revision: u64,
    pub edits: Vec<Edit>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangeSet {
    pub revision: u64,
    pub changed: Vec<String>,
    pub removed: Vec<String>,
    pub retired: Vec<String>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EditError {
    Revision { expected: u64, actual: u64 },
    Missing(String),
    Duplicate(String),
    Invalid(String),
    RootRemoval,
    RevisionOverflow,
}
impl std::fmt::Display for EditError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for EditError {}

/// Retained topology plus sparse row cache. Row updates stage only changed values;
/// a million-row descriptor allocates no million-row array.
#[derive(Clone, Debug, Serialize)]
pub struct Document {
    revision: u64,
    root: String,
    nodes: BTreeMap<String, Node>,
    #[serde(skip)]
    parents: BTreeMap<String, String>,
    #[serde(skip)]
    rows: BTreeMap<String, BTreeMap<u64, CachedRow>>,
    #[serde(skip)]
    node_bytes: BTreeMap<String, usize>,
    #[serde(skip)]
    retained_bytes: usize,
    #[serde(skip)]
    cached_rows: usize,
}
#[derive(Clone, Debug)]
struct CachedRow {
    value: Value,
    bytes: usize,
}
impl Document {
    pub fn new(root: Node) -> Result<Self, EditError> {
        Self::from_tree(NodeSpec {
            node: root,
            children: Vec::new(),
        })
    }
    pub fn from_tree(tree: NodeSpec) -> Result<Self, EditError> {
        let root = tree.node.id.clone();
        let mut doc = Self {
            revision: 0,
            root,
            nodes: BTreeMap::new(),
            parents: BTreeMap::new(),
            rows: BTreeMap::new(),
            node_bytes: BTreeMap::new(),
            retained_bytes: 0,
            cached_rows: 0,
        };
        let mut pending = vec![(tree, None, 0usize)];
        while let Some((mut spec, parent, depth)) = pending.pop() {
            if depth > MAX_TREE_DEPTH || doc.nodes.len() >= MAX_DOCUMENT_NODES {
                return Err(EditError::Invalid(
                    "document size/depth limit exceeded".into(),
                ));
            }
            validate_node(&spec.node)?;
            if !spec.node.children.is_empty() {
                return Err(EditError::Invalid(
                    "NodeSpec node.children must be empty".into(),
                ));
            }
            let id = spec.node.id.clone();
            if doc.nodes.contains_key(&id) {
                return Err(EditError::Duplicate(id));
            }
            spec.node.children = spec.children.iter().map(|c| c.node.id.clone()).collect();
            let bytes = node_cost(&spec.node)?;
            doc.retained_bytes += bytes;
            if doc.retained_bytes > MAX_RETAINED_BYTES {
                return Err(EditError::Invalid("retained data budget exceeded".into()));
            }
            doc.node_bytes.insert(id.clone(), bytes);
            if let Some(parent) = parent {
                doc.parents.insert(id.clone(), parent);
            }
            doc.nodes.insert(id.clone(), spec.node);
            pending.extend(
                spec.children
                    .into_iter()
                    .rev()
                    .map(|c| (c, Some(id.clone()), depth + 1)),
            );
        }
        Ok(doc)
    }
    pub fn revision(&self) -> u64 {
        self.revision
    }
    pub fn root_id(&self) -> &str {
        &self.root
    }
    pub fn node(&self, id: &str) -> Option<&Node> {
        self.nodes.get(id)
    }
    pub fn nodes(&self) -> impl ExactSizeIterator<Item = &Node> {
        self.nodes.values()
    }
    pub fn parent(&self, id: &str) -> Option<&str> {
        self.parents.get(id).map(String::as_str)
    }
    pub fn descendants<'a>(&'a self, id: &'a str) -> Vec<&'a str> {
        let mut result = Vec::new();
        let mut pending = vec![id];
        while let Some(id) = pending.pop() {
            if let Some(node) = self.node(id) {
                result.push(node.id.as_str());
                pending.extend(node.children.iter().rev().map(String::as_str));
            }
        }
        result
    }
    pub fn row(&self, id: &str, index: u64) -> Option<&Value> {
        let descriptor = self.node(id)?.virtual_rows.as_ref()?;
        if index >= descriptor.row_count {
            return None;
        }
        self.rows.get(id)?.get(&index).map(|row| &row.value)
    }
    pub fn cached_row_count(&self, id: &str) -> usize {
        self.rows.get(id).map_or(0, BTreeMap::len)
    }
    pub fn total_cached_rows(&self) -> usize {
        self.cached_rows
    }
    pub fn retained_bytes(&self) -> usize {
        self.retained_bytes
    }
    /// Update the two fixed-size offsets in place. Node bytes, rows and
    /// topology are unchanged, so a plain scroll needs no staged subtree copy.
    pub(super) fn set_scroll(
        &mut self,
        expected: u64,
        id: &str,
        row: u64,
        y: f64,
    ) -> Result<ChangeSet, EditError> {
        if self.revision != expected {
            return Err(EditError::Revision {
                expected,
                actual: self.revision,
            });
        }
        if !(0.0..=1.0e25).contains(&y) {
            return Err(EditError::Invalid("invalid scroll offset".into()));
        }
        let revision = self
            .revision
            .checked_add(1)
            .ok_or(EditError::RevisionOverflow)?;
        let n = self
            .nodes
            .get_mut(id)
            .ok_or_else(|| EditError::Missing(id.into()))?;
        n.style.scroll_row = row;
        n.style.scroll_y = y;
        self.revision = revision;
        Ok(ChangeSet {
            revision,
            changed: vec![id.into()],
            removed: vec![],
            retired: vec![],
        })
    }
    pub fn touch(&mut self, expected_revision: u64) -> Result<ChangeSet, EditError> {
        self.apply(EditBatch {
            expected_revision,
            edits: vec![Edit::Touch],
        })
    }

    /// All edits succeed together or leave the revision, topology and row cache unchanged.
    /// Only touched nodes and row values are copied into the staging area.
    pub fn apply(&mut self, batch: EditBatch) -> Result<ChangeSet, EditError> {
        if batch.expected_revision != self.revision {
            return Err(EditError::Revision {
                expected: batch.expected_revision,
                actual: self.revision,
            });
        }
        if batch.edits.is_empty() {
            return Ok(ChangeSet {
                revision: self.revision,
                changed: vec![],
                removed: vec![],
                retired: vec![],
            });
        }
        let revision = self
            .revision
            .checked_add(1)
            .ok_or(EditError::RevisionOverflow)?;
        let mut staged: BTreeMap<String, Option<Node>> = BTreeMap::new();
        let mut parent_edits: BTreeMap<String, Option<String>> = BTreeMap::new();
        let mut row_edits: BTreeMap<(String, u64), Option<CachedRow>> = BTreeMap::new();
        let mut reset_rows = BTreeSet::new();
        let mut row_limits: BTreeMap<String, u64> = BTreeMap::new();
        let mut retired = BTreeSet::new();
        let mut structural_change = false;
        let mut edits = std::collections::VecDeque::from(batch.edits);
        while let Some(edit) = edits.pop_front() {
            match edit {
                Edit::Touch => {}
                Edit::InsertTree {
                    parent,
                    index,
                    tree,
                } => {
                    // Expand in preorder into this transaction's queue, never a partial commit.
                    let mut flat = Vec::new();
                    let mut pending = vec![(parent, index, tree)];
                    while let Some((parent, index, tree)) = pending.pop() {
                        let id = tree.node.id.clone();
                        pending.extend(
                            tree.children
                                .into_iter()
                                .rev()
                                .map(|tree| (id.clone(), None, tree)),
                        );
                        flat.push(Edit::Insert {
                            parent,
                            index,
                            node: tree.node,
                        });
                    }
                    for edit in flat.into_iter().rev() {
                        edits.push_front(edit);
                    }
                }
                Edit::Insert {
                    parent,
                    index,
                    node,
                } => {
                    structural_change = true;
                    validate_node(&node)?;
                    if !node.children.is_empty() {
                        return Err(EditError::Invalid(
                            "inserted nodes must have empty children".into(),
                        ));
                    }
                    if lookup(&self.nodes, &staged, &node.id).is_some() {
                        return Err(EditError::Duplicate(node.id));
                    }
                    let mut ancestor = Some(parent.as_str());
                    let mut depth = 1;
                    while let Some(id) = ancestor {
                        if depth > MAX_TREE_DEPTH {
                            return Err(EditError::Invalid("tree depth limit exceeded".into()));
                        }
                        ancestor = parent_edits
                            .get(id)
                            .and_then(|v| v.as_deref())
                            .or_else(|| self.parents.get(id).map(String::as_str));
                        depth += 1;
                    }
                    let p = staged_node(&self.nodes, &mut staged, &parent)?;
                    let index = index.unwrap_or(p.children.len());
                    if index > p.children.len() {
                        return Err(EditError::Invalid("child index out of bounds".into()));
                    }
                    p.children.insert(index, node.id.clone());
                    parent_edits.insert(node.id.clone(), Some(parent.clone()));
                    // Reusing an ID after removal must not resurrect its cached data.
                    reset_rows.insert(node.id.clone());
                    staged.insert(node.id.clone(), Some(node));
                }
                Edit::Update { id, patch } => {
                    if patch.clear_virtual_rows {
                        reset_rows.insert(id.clone());
                        row_edits.retain(|(node_id, _), _| node_id != &id);
                    }
                    let node = staged_node(&self.nodes, &mut staged, &id)?;
                    patch.apply(node);
                    validate_node(node)?;
                    if let Some(data) = &node.virtual_rows {
                        row_limits
                            .entry(id.clone())
                            .and_modify(|v| *v = (*v).min(data.row_count))
                            .or_insert(data.row_count);
                        row_edits.retain(|(node_id, index), _| {
                            node_id != &id || *index < data.row_count
                        });
                    } else {
                        reset_rows.insert(id.clone());
                        row_edits.retain(|(node_id, _), _| node_id != &id);
                    }
                }
                Edit::Remove { id } => {
                    structural_change = true;
                    if id == self.root {
                        return Err(EditError::RootRemoval);
                    }
                    if lookup(&self.nodes, &staged, &id).is_none() {
                        return Err(EditError::Missing(id));
                    }
                    let parent = parent_edits
                        .get(&id)
                        .cloned()
                        .flatten()
                        .or_else(|| self.parents.get(&id).cloned())
                        .ok_or_else(|| EditError::Missing(id.clone()))?;
                    staged_node(&self.nodes, &mut staged, &parent)?
                        .children
                        .retain(|child| child != &id);
                    let mut pending = vec![id];
                    while let Some(id) = pending.pop() {
                        if let Some(node) = lookup(&self.nodes, &staged, &id) {
                            pending.extend(node.children.iter().cloned());
                        }
                        if self.nodes.contains_key(&id) {
                            retired.insert(id.clone());
                        }
                        row_edits.retain(|(node_id, _), _| node_id != &id);
                        reset_rows.insert(id.clone());
                        parent_edits.insert(id.clone(), None);
                        staged.insert(id, None);
                    }
                }
                Edit::Move { id, parent, index } => {
                    structural_change = true;
                    if id == self.root {
                        return Err(EditError::RootRemoval);
                    }
                    let _ = staged_node(&self.nodes, &mut staged, &id)?;
                    let old_parent = parent_edits
                        .get(&id)
                        .cloned()
                        .flatten()
                        .or_else(|| self.parents.get(&id).cloned())
                        .ok_or_else(|| EditError::Missing(id.clone()))?;
                    // Reject cycles before editing parent vectors.
                    let mut ancestor = Some(parent.as_str());
                    while let Some(current) = ancestor {
                        if current == id {
                            return Err(EditError::Invalid("move would create a cycle".into()));
                        }
                        ancestor = parent_edits
                            .get(current)
                            .and_then(|v| v.as_deref())
                            .or_else(|| self.parents.get(current).map(String::as_str));
                    }
                    staged_node(&self.nodes, &mut staged, &old_parent)?
                        .children
                        .retain(|child| child != &id);
                    let destination = staged_node(&self.nodes, &mut staged, &parent)?;
                    let index = index.unwrap_or(destination.children.len());
                    if index > destination.children.len() {
                        return Err(EditError::Invalid("child index out of bounds".into()));
                    }
                    destination.children.insert(index, id.clone());
                    parent_edits.insert(id, Some(parent));
                }
                Edit::SetRows { id, rows } => {
                    let node = lookup(&self.nodes, &staged, &id)
                        .ok_or_else(|| EditError::Missing(id.clone()))?;
                    let data = node
                        .virtual_rows
                        .as_ref()
                        .ok_or_else(|| EditError::Invalid(format!("{id} has no virtual rows")))?;
                    for row in rows {
                        if row.index >= data.row_count {
                            return Err(EditError::Invalid("row index out of bounds".into()));
                        }
                        let value = row
                            .value
                            .map(|value| row_cost(&value).map(|bytes| CachedRow { value, bytes }))
                            .transpose()?;
                        row_edits.insert((id.clone(), row.index), value);
                    }
                }
                Edit::ResizeRows { id, row_count } => {
                    let node = staged_node(&self.nodes, &mut staged, &id)?;
                    node.virtual_rows
                        .as_mut()
                        .ok_or_else(|| EditError::Invalid(format!("{id} has no virtual rows")))?
                        .row_count = row_count;
                    row_limits
                        .entry(id.clone())
                        .and_modify(|v| *v = (*v).min(row_count))
                        .or_insert(row_count);
                    row_edits.retain(|(node_id, index), _| node_id != &id || *index < row_count);
                }
            }
        }
        let node_count = self.nodes.len() as i64
            + staged
                .iter()
                .map(
                    |(id, node)| match (self.nodes.contains_key(id), node.is_some()) {
                        (false, true) => 1,
                        (true, false) => -1,
                        _ => 0,
                    },
                )
                .sum::<i64>();
        if node_count > MAX_DOCUMENT_NODES as i64 {
            return Err(EditError::Invalid("document node limit exceeded".into()));
        }
        if structural_change {
            let mut seen = BTreeSet::new();
            let mut pending = vec![(self.root.as_str(), 0usize)];
            while let Some((id, depth)) = pending.pop() {
                if depth > MAX_TREE_DEPTH || !seen.insert(id) {
                    return Err(EditError::Invalid(
                        "invalid tree depth or duplicate child".into(),
                    ));
                }
                let node = lookup(&self.nodes, &staged, id)
                    .ok_or_else(|| EditError::Missing(id.to_owned()))?;
                pending.extend(node.children.iter().map(|id| (id.as_str(), depth + 1)));
            }
            if seen.len() != node_count as usize {
                return Err(EditError::Invalid("unreachable node".into()));
            }
        }
        // Validate staged row values against the final descriptor before any mutation.
        for ((id, index), value) in &row_edits {
            if value.is_some()
                && lookup(&self.nodes, &staged, id)
                    .and_then(|n| n.virtual_rows.as_ref())
                    .is_none_or(|v| *index >= v.row_count)
            {
                return Err(EditError::Invalid(format!(
                    "row edit invalid after structural changes: {id}/{index}"
                )));
            }
        }
        // Account only touched nodes and rows which are replaced or discarded.
        // A single-row update never scans the full model or cached source.
        let mut retained_bytes = self.retained_bytes as i128;
        let mut cached_rows = self.cached_rows as i128;
        let mut new_node_bytes = BTreeMap::new();
        for (id, node) in &staged {
            retained_bytes -= self.node_bytes.get(id).copied().unwrap_or(0) as i128;
            if let Some(node) = node {
                let bytes = node_cost(node)?;
                retained_bytes += bytes as i128;
                new_node_bytes.insert(id.clone(), bytes);
            }
        }
        for id in &reset_rows {
            if let Some(rows) = self.rows.get(id) {
                cached_rows -= rows.len() as i128;
                retained_bytes -= rows.values().map(|row| row.bytes as i128).sum::<i128>();
            }
        }
        for (id, limit) in &row_limits {
            if !reset_rows.contains(id)
                && let Some(rows) = self.rows.get(id)
            {
                for (_, row) in rows.range(*limit..) {
                    cached_rows -= 1;
                    retained_bytes -= row.bytes as i128;
                }
            }
        }
        for ((id, index), value) in &row_edits {
            if !reset_rows.contains(id)
                && row_limits.get(id).is_none_or(|limit| index < limit)
                && let Some(old) = self.rows.get(id).and_then(|rows| rows.get(index))
            {
                cached_rows -= 1;
                retained_bytes -= old.bytes as i128;
            }
            if let Some(row) = value {
                cached_rows += 1;
                retained_bytes += row.bytes as i128;
            }
        }
        if !(0..=MAX_CACHED_ROWS as i128).contains(&cached_rows)
            || !(0..=MAX_RETAINED_BYTES as i128).contains(&retained_bytes)
        {
            return Err(EditError::Invalid(
                "retained row/data budget exceeded; evict cached rows or use a host row provider"
                    .into(),
            ));
        }
        let mut changed: BTreeSet<String> = staged
            .iter()
            .filter(|(_, n)| n.is_some())
            .map(|(id, _)| id.clone())
            .collect();
        changed.extend(row_edits.keys().map(|(id, _)| id.clone()));
        let removed = staged
            .iter()
            .filter(|(_, n)| n.is_none())
            .map(|(id, _)| id.clone())
            .collect();
        for id in reset_rows {
            self.rows.remove(&id);
        }
        for (id, limit) in row_limits {
            if let Some(rows) = self.rows.get_mut(&id) {
                let _ = rows.split_off(&limit);
            }
        }
        for (id, node) in staged {
            if let Some(node) = node {
                if let Some(rows) = self.rows.get_mut(&id) {
                    if let Some(data) = &node.virtual_rows {
                        let _ = rows.split_off(&data.row_count);
                    } else {
                        rows.clear();
                    }
                }
                self.nodes.insert(id, node);
            } else {
                self.nodes.remove(&id);
                self.node_bytes.remove(&id);
            }
        }
        self.node_bytes.extend(new_node_bytes);
        for (id, parent) in parent_edits {
            if let Some(parent) = parent {
                self.parents.insert(id, parent);
            } else {
                self.parents.remove(&id);
            }
        }
        for ((id, index), value) in row_edits {
            if let Some(value) = value {
                self.rows.entry(id).or_default().insert(index, value);
            } else if let Some(rows) = self.rows.get_mut(&id) {
                rows.remove(&index);
            }
        }
        self.retained_bytes = retained_bytes as usize;
        self.cached_rows = cached_rows as usize;
        self.revision = revision;
        Ok(ChangeSet {
            revision,
            changed: changed.into_iter().collect(),
            removed,
            retired: retired.into_iter().collect(),
        })
    }
}

fn lookup<'a>(
    base: &'a BTreeMap<String, Node>,
    staged: &'a BTreeMap<String, Option<Node>>,
    id: &str,
) -> Option<&'a Node> {
    match staged.get(id) {
        Some(node) => node.as_ref(),
        None => base.get(id),
    }
}
fn staged_node<'a>(
    base: &BTreeMap<String, Node>,
    staged: &'a mut BTreeMap<String, Option<Node>>,
    id: &str,
) -> Result<&'a mut Node, EditError> {
    if !staged.contains_key(id) {
        staged.insert(
            id.to_owned(),
            Some(
                base.get(id)
                    .ok_or_else(|| EditError::Missing(id.to_owned()))?
                    .clone(),
            ),
        );
    }
    staged
        .get_mut(id)
        .and_then(Option::as_mut)
        .ok_or_else(|| EditError::Missing(id.to_owned()))
}
fn validate_node(node: &Node) -> Result<(), EditError> {
    if node.id.is_empty() || node.kind.is_empty() {
        return Err(EditError::Invalid(
            "node id and kind must be nonempty".into(),
        ));
    }
    let s = &node.style;
    if [Some(s.gap), Some(s.padding), s.width, s.height]
        .into_iter()
        .flatten()
        .any(|v| !v.is_finite() || v < 0.0 || v > 1.0e9)
        || !s.scroll_y.is_finite()
        || s.scroll_y < 0.0
        || s.scroll_y > 1.0e25
    {
        return Err(EditError::Invalid(
            "style dimensions must be finite and in 0..=1e9".into(),
        ));
    }
    if let Some(rows) = &node.virtual_rows {
        if !rows.row_height.is_finite()
            || rows.row_height < 1.0
            || rows.row_height > 1.0e6
            || rows.overscan > 256
        {
            return Err(EditError::Invalid(
                "row height must be in 1..=1e6 and overscan <= 256".into(),
            ));
        }
    }
    node_cost(node)?;
    Ok(())
}

fn node_cost(node: &Node) -> Result<usize, EditError> {
    if node.id.len() > MAX_ID_BYTES
        || node.kind.len() > MAX_ID_BYTES
        || node.events.len() > MAX_EVENT_HOOKS
    {
        return Err(EditError::Invalid(
            "node id/kind or event hook limit exceeded".into(),
        ));
    }
    let mut budget = JsonBudget::new(MAX_NODE_BYTES, MAX_NODE_CELLS, 512);
    budget.string(&node.id)?;
    budget.string(&node.kind)?;
    budget.string(&node.text)?;
    for (name, hook) in &node.events {
        if name.len() > MAX_ID_BYTES || hook.len() > MAX_ID_BYTES {
            return Err(EditError::Invalid(
                "event name/hook exceeds id byte limit".into(),
            ));
        }
        budget.string(name)?;
        budget.string(hook)?;
    }
    for id in &node.children {
        budget.string(id)?;
    }
    for (key, value) in &node.props {
        budget.string(key)?;
        budget.value(value, 0)?;
    }
    Ok(budget.bytes)
}
fn row_cost(value: &Value) -> Result<usize, EditError> {
    let mut budget = JsonBudget::new(MAX_ROW_BYTES, MAX_ROW_CELLS, 128);
    budget.value(value, 0)?;
    Ok(budget.bytes)
}
struct JsonBudget {
    bytes: usize,
    cells: usize,
    max_bytes: usize,
    max_cells: usize,
}
impl JsonBudget {
    fn new(max_bytes: usize, max_cells: usize, overhead: usize) -> Self {
        Self {
            bytes: overhead,
            cells: 0,
            max_bytes,
            max_cells,
        }
    }
    fn charge(&mut self, bytes: usize) -> Result<(), EditError> {
        self.bytes = self.bytes.saturating_add(bytes);
        self.cells += 1;
        if self.bytes > self.max_bytes || self.cells > self.max_cells {
            return Err(EditError::Invalid(
                "retained JSON byte/cell budget exceeded".into(),
            ));
        }
        Ok(())
    }
    fn string(&mut self, value: &str) -> Result<(), EditError> {
        self.charge(value.len().saturating_mul(6).saturating_add(64))
    }
    fn value(&mut self, value: &Value, depth: usize) -> Result<(), EditError> {
        if depth > MAX_JSON_DEPTH {
            return Err(EditError::Invalid(
                "retained JSON depth budget exceeded".into(),
            ));
        }
        match value {
            Value::String(value) => self.string(value)?,
            Value::Array(values) => {
                self.charge(64)?;
                for value in values {
                    self.value(value, depth + 1)?;
                }
            }
            Value::Object(values) => {
                self.charge(64)?;
                for (key, value) in values {
                    self.string(key)?;
                    self.value(value, depth + 1)?;
                }
            }
            _ => self.charge(64)?,
        }
        Ok(())
    }
}
