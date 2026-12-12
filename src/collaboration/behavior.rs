//! Bounded static retrieval, distinct from profiling or execution authority.
use super::*;
use crate::structured::{SourceDocument, diagnostics::SourceLocation};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum BehaviorQuery {
    Callers {
        declaration: DeclarationKey,
    },
    InputRead {
        name: String,
    },
    LocalWrite {
        declaration: DeclarationKey,
        local: String,
    },
    Service {
        name: String,
    },
    UnknownEffects,
}

/// Supplied by the host, never accepted as authority from a worker request.
/// Service names describe permitted analysis contracts, not execution grants.
#[derive(Clone, Debug, Default, Serialize)]
pub struct BehaviorVisibility {
    pub declarations: BTreeSet<DeclarationKey>,
    pub service_names: BTreeSet<String>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BehaviorLimits {
    pub max_items: usize,
    pub max_bytes: usize,
}
impl Default for BehaviorLimits {
    fn default() -> Self {
        Self {
            max_items: 32,
            max_bytes: 16_384,
        }
    }
}

/// Opaque analysis continuation; it confers no source or edit authority.
/// The host must supply its own visibility and epoch on every continuation.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BehaviorCursor {
    binding: String,
    offset: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct LocalWrite {
    pub declaration: DeclarationKey,
    pub local: String,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum UnknownEffect {
    HostService,
    HiddenDependency,
    UndisclosedService,
    NativeItems,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BehaviorMatch {
    Proven,
    PossibleUnknown,
}

#[derive(Clone, Debug, Serialize)]
pub struct BehaviorRow {
    pub declaration: DeclarationKey,
    #[serde(serialize_with = "revision_hex")]
    pub revision: Revision,
    /// Declaration span in exact original UTF-8 bytes, not a call-site span.
    pub location: SourceLocation,
    pub matched: BehaviorMatch,
    pub input_reads: BTreeSet<String>,
    /// Local mutation is declaration-qualified; inputs themselves are read-only.
    pub local_writes: BTreeSet<LocalWrite>,
    pub services: BTreeSet<String>,
    /// Nonempty means the observation cannot establish an absence of effects.
    pub unknown_effects: BTreeSet<UnknownEffect>,
}

#[derive(Clone, Debug, Serialize)]
pub struct BehaviorPage {
    pub schema: &'static str,
    #[serde(serialize_with = "revision_hex")]
    pub snapshot: Revision,
    #[serde(serialize_with = "epoch_decimal")]
    pub epoch: u64,
    pub analysis_only: bool,
    pub static_observations: bool,
    /// This API makes no allocation, allocation-size or hotness claims.
    pub allocation_evidence: &'static str,
    pub rows: Vec<BehaviorRow>,
    pub next: Option<BehaviorCursor>,
}

#[derive(Clone, Default)]
pub(super) struct Facts {
    pub(super) reads: BTreeSet<String>,
    pub(super) writes: BTreeSet<String>,
    pub(super) services: BTreeSet<String>,
}

/// Immutable checked graph and exact source locations. No source body text is
/// returned. Traversal uses compiler-resolved edges, including typed receivers.
pub struct BehaviorIndex {
    snapshot: Snapshot,
    epoch: u64,
    source_binding: Revision,
    locations: Vec<SourceLocation>,
    facts: Vec<Facts>,
    native: bool,
}

impl BehaviorIndex {
    pub fn new(snapshot: &Snapshot, document: &SourceDocument) -> Result<Self, Error> {
        Self::new_at_epoch(snapshot, document, 0)
    }

    pub fn new_at_epoch(
        snapshot: &Snapshot,
        document: &SourceDocument,
        epoch: u64,
    ) -> Result<Self, Error> {
        if !document.source_map().matches(&document.source)
            || document
                .source_map()
                .native_metadata
                .as_ref()
                .is_none_or(|(spans, digest)| {
                    spans != &document.native_spans || digest != &document.native_digest
                })
            || document.compile()?.canonical_source() != snapshot.module.canonical_source()
            || document.source != *snapshot.source
            || document.source_map().functions().len() != snapshot.source.functions.len()
        {
            return Err(Error(
                "behavior source differs from checked snapshot".into(),
            ));
        }
        let locations: Vec<_> = document
            .source_map()
            .functions()
            .iter()
            .map(|f| SourceLocation {
                source: Arc::new(f.identity().clone()),
                span: f.span(),
            })
            .collect();
        let source_binding = behavior_digest(&(
            "fluxr-behavior-source-v1",
            document.source_map().identities(),
            &locations,
            &document.native_digest,
        ))?;
        let facts = snapshot
            .source
            .functions
            .iter()
            .map(|f| {
                let mut facts = Facts::default();
                statements(&f.body, &mut facts);
                facts
            })
            .collect();
        Ok(Self {
            snapshot: snapshot.clone(),
            epoch,
            source_binding,
            locations,
            facts,
            native: document.has_native_items(),
        })
    }

    pub fn query(
        &self,
        query: &BehaviorQuery,
        visibility: &BehaviorVisibility,
        cursor: Option<&BehaviorCursor>,
        limits: BehaviorLimits,
    ) -> Result<BehaviorPage, Error> {
        if !(1..=256).contains(&limits.max_items) || !(512..=65_536).contains(&limits.max_bytes) {
            return Err(Error(
                "behavior limits outside items 1..=256, bytes 512..=65536".into(),
            ));
        }
        let valid_key = |key: &DeclarationKey| {
            key.name.len() <= 256 && key.receiver.as_ref().is_none_or(|r| r.len() <= 256)
        };
        if visibility.declarations.len() > 512
            || visibility.service_names.len() > 512
            || visibility.declarations.iter().any(|k| !valid_key(k))
            || visibility.service_names.iter().any(|n| n.len() > 256)
            || match query {
                BehaviorQuery::Callers { declaration } => !valid_key(declaration),
                BehaviorQuery::LocalWrite { declaration, local } => {
                    !valid_key(declaration) || local.len() > 256
                }
                BehaviorQuery::InputRead { name } | BehaviorQuery::Service { name } => {
                    name.len() > 256
                }
                BehaviorQuery::UnknownEffects => false,
            }
        {
            return Err(Error("behavior selector exceeds limits".into()));
        }
        let keys: Vec<_> = (0..self.facts.len())
            .map(|i| self.snapshot.declaration_key(i))
            .collect();
        let selected = match query {
            BehaviorQuery::Callers { declaration }
            | BehaviorQuery::LocalWrite { declaration, .. } => {
                if !visibility.declarations.contains(declaration) {
                    return Err(Error("behavior selector unavailable".into()));
                }
                Some(
                    keys.iter()
                        .position(|k| k == declaration)
                        .ok_or_else(|| Error("behavior selector unavailable".into()))?,
                )
            }
            BehaviorQuery::InputRead { name } => {
                if !self.snapshot.source.inputs.iter().any(|b| &b.name == name) {
                    return Err(Error("behavior selector unavailable".into()));
                }
                None
            }
            BehaviorQuery::Service { name } => {
                if !visibility.service_names.contains(name) {
                    return Err(Error("behavior selector unavailable".into()));
                }
                None
            }
            _ => None,
        };
        if let BehaviorQuery::LocalWrite { local, .. } = query {
            let f = &self.snapshot.source.functions[selected.unwrap()];
            if !f.params.iter().chain(&f.locals).any(|b| &b.name == local) {
                return Err(Error("behavior selector unavailable".into()));
            }
        }
        let binding = behavior_digest(&(
            "fluxr-behavior-cursor-v1",
            self.snapshot.id,
            self.epoch,
            self.source_binding,
            query,
            visibility,
            limits,
        ))?;
        let cursor_binding = |offset: usize| {
            behavior_digest(&("fluxr-behavior-offset-v1", binding, offset)).map(|r| r.to_string())
        };
        if let Some(c) = cursor {
            if c.offset == 0
                || c.offset > self.facts.len()
                || c.binding != cursor_binding(c.offset)?
            {
                return Err(Error("stale or invalid behavior cursor".into()));
            }
        }
        let offset = cursor.map_or(0, |c| c.offset);
        let mut matched_count = 0;
        let mut page = BehaviorPage {
            schema: "fluxr-behavior-query-v1",
            snapshot: self.snapshot.id,
            epoch: self.epoch,
            analysis_only: true,
            static_observations: true,
            allocation_evidence: "not_collected",
            rows: Vec::new(),
            next: None,
        };
        let mut roots: Vec<_> = keys.iter().enumerate().collect();
        roots.sort_by(|a, b| a.1.cmp(b.1));
        for (root, key) in roots {
            if !visibility.declarations.contains(key) {
                continue;
            }
            let mut row = BehaviorRow {
                declaration: key.clone(),
                revision: self.snapshot.declaration_revisions[root],
                location: self.locations[root].clone(),
                matched: BehaviorMatch::Proven,
                input_reads: BTreeSet::new(),
                local_writes: BTreeSet::new(),
                services: BTreeSet::new(),
                unknown_effects: BTreeSet::new(),
            };
            if self.native {
                row.unknown_effects.insert(UnknownEffect::NativeItems);
            }
            let mut seen = BTreeSet::new();
            let mut caller_match = false;
            let mut pending = vec![root];
            while let Some(i) = pending.pop() {
                if !seen.insert(i) {
                    continue;
                }
                if selected.is_some_and(|s| self.snapshot.dependencies[i].contains(&s)) {
                    caller_match = true;
                }
                pending.extend(self.snapshot.dependencies[i].iter().copied());
                if !visibility.declarations.contains(&keys[i]) {
                    row.unknown_effects.insert(UnknownEffect::HiddenDependency);
                    continue;
                }
                row.input_reads.extend(self.facts[i].reads.iter().cloned());
                row.local_writes
                    .extend(self.facts[i].writes.iter().map(|local| LocalWrite {
                        declaration: keys[i].clone(),
                        local: local.clone(),
                    }));
                for name in &self.facts[i].services {
                    row.unknown_effects.insert(UnknownEffect::HostService);
                    if visibility.service_names.contains(name) {
                        row.services.insert(name.clone());
                    } else {
                        row.unknown_effects
                            .insert(UnknownEffect::UndisclosedService);
                    }
                }
            }
            let proven = match query {
                BehaviorQuery::Callers { .. } => caller_match,
                BehaviorQuery::InputRead { name } => row.input_reads.contains(name),
                BehaviorQuery::LocalWrite { declaration, local } => {
                    row.local_writes.contains(&LocalWrite {
                        declaration: declaration.clone(),
                        local: local.clone(),
                    })
                }
                BehaviorQuery::Service { name } => row.services.contains(name),
                BehaviorQuery::UnknownEffects => !row.unknown_effects.is_empty(),
            };
            // A hidden or native/host boundary may touch any host state. Never
            // silently turn missing evidence into a proof of non-interference.
            if !proven {
                if matches!(query, BehaviorQuery::Callers { .. }) || row.unknown_effects.is_empty()
                {
                    continue;
                }
                row.matched = BehaviorMatch::PossibleUnknown;
            }
            matched_count += 1;
            if matched_count <= offset {
                continue;
            }
            let next_offset = offset + page.rows.len();
            if page.rows.len() == limits.max_items {
                page.next = Some(BehaviorCursor {
                    binding: cursor_binding(next_offset)?,
                    offset: next_offset,
                });
                break;
            }
            page.rows.push(row);
            // Reserve a continuation while measuring; this bounds the actual
            // final envelope even if another matching declaration follows.
            let next_offset = offset + page.rows.len();
            page.next = Some(BehaviorCursor {
                binding: cursor_binding(next_offset)?,
                offset: next_offset,
            });
            if serde_json::to_vec(&page)
                .map_err(|e| Error(e.to_string()))?
                .len()
                > limits.max_bytes
            {
                page.rows.pop();
                if page.rows.is_empty() {
                    return Err(Error("behavior item exceeds output byte limit".into()));
                }
                let next_offset = offset + page.rows.len();
                page.next = Some(BehaviorCursor {
                    binding: cursor_binding(next_offset)?,
                    offset: next_offset,
                });
                break;
            }
            page.next = None;
        }
        if cursor.is_some() && page.rows.is_empty() {
            return Err(Error("invalid exhausted behavior cursor".into()));
        }
        Ok(page)
    }
}

fn epoch_decimal<S: serde::Serializer>(epoch: &u64, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.collect_str(epoch)
}

fn revision_hex<S: serde::Serializer>(
    revision: &Revision,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(&revision.to_string())
}

pub(super) fn statements(body: &[Stmt], facts: &mut Facts) {
    for stmt in body {
        match stmt {
            Stmt::Set { local, value }
            | Stmt::SetField { local, value, .. }
            | Stmt::Push { local, value } => {
                facts.writes.insert(local.clone());
                expression(value, facts);
            }
            Stmt::Pop { local } => {
                facts.writes.insert(local.clone());
            }
            Stmt::If {
                test,
                then,
                otherwise,
            } => {
                expression(test, facts);
                statements(then, facts);
                statements(otherwise, facts);
            }
            Stmt::While { test, body } => {
                expression(test, facts);
                statements(body, facts);
            }
            Stmt::Return { value } => expression(value, facts),
            Stmt::Break | Stmt::Continue => {}
        }
    }
}
fn expression(expr: &Expr, facts: &mut Facts) {
    match expr {
        Expr::Input { name } => {
            facts.reads.insert(name.clone());
        }
        Expr::HostCall { name, args, .. } => {
            facts.services.insert(name.clone());
            for arg in args {
                expression(arg, facts);
            }
        }
        Expr::Binary { left, right, .. } => {
            expression(left, facts);
            expression(right, facts);
        }
        Expr::Index { list, index } => {
            expression(list, facts);
            expression(index, facts);
        }
        Expr::Unary { value, .. } | Expr::IsVariant { value, .. } | Expr::Payload { value, .. } => {
            expression(value, facts)
        }
        Expr::Field { record, .. } => expression(record, facts),
        Expr::Empty { list } | Expr::Last { list } | Expr::ArgMinF32 { list } => {
            expression(list, facts)
        }
        Expr::Record { fields, .. } => {
            for field in fields {
                expression(field, facts);
            }
        }
        Expr::List { items, .. } => {
            for item in items {
                expression(item, facts);
            }
        }
        Expr::Variant { payload, .. } => {
            if let Some(value) = payload {
                expression(value, facts);
            }
        }
        Expr::Call { args, .. } => {
            for arg in args {
                expression(arg, facts);
            }
        }
        Expr::Method { receiver, args, .. } => {
            expression(receiver, facts);
            for arg in args {
                expression(arg, facts);
            }
        }
        Expr::Unit
        | Expr::Bool { .. }
        | Expr::I64 { .. }
        | Expr::U64 { .. }
        | Expr::F32 { .. }
        | Expr::Local { .. } => {}
    }
}
