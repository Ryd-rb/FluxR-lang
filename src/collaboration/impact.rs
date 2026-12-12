//! Conservative, shadow-only impact analysis. A receipt never permits omission.
use super::*;

const MAX_CHECKS: usize = 4096;
const MAX_DEPENDENCIES: usize = 16_384;
const MAX_CAUSE_ROWS: usize = 32_768;
const MAX_GRAPH_WORK: usize = 2_000_000;

fn valid_key(key: &DeclarationKey) -> bool {
    !key.name.is_empty()
        && key.name.len() <= 256
        && key
            .receiver
            .as_ref()
            .is_none_or(|r| !r.is_empty() && r.len() <= 256)
}
fn valid_resource(resource: &SemanticResource) -> bool {
    match resource {
        SemanticResource::Declaration(k)
        | SemanticResource::Body(k)
        | SemanticResource::Signature(k) => valid_key(k),
        SemanticResource::Input(s)
        | SemanticResource::Record(s)
        | SemanticResource::Enum(s)
        | SemanticResource::TargetContract(s)
        | SemanticResource::Effect(s) => !s.is_empty() && s.len() <= 256,
        SemanticResource::Language | SemanticResource::Environment => true,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ImpactCheckKind {
    Test,
    Obligation,
    Preparation,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct ImpactCheckKey {
    pub kind: ImpactCheckKind,
    pub id: String,
}

/// Host-authored applicable check. Roots imply their complete compiler-derived
/// dependencies; callers must not supply a hand-pruned transitive closure.
#[derive(Clone, Debug)]
pub struct ImpactCheck {
    pub id: String,
    pub kind: ImpactCheckKind,
    pub mandatory: bool,
    pub roots: BTreeSet<DeclarationKey>,
    /// Exact resource identities, without a transitive behavior assertion.
    /// Use roots when a check executes a declaration and depends on its callees.
    pub resources: BTreeSet<SemanticResource>,
    pub unknown: BTreeSet<ImpactUnknown>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ImpactUnknown {
    MissingDependency,
    UntrustedDependency,
    IndirectCall,
    Alias,
    Effect,
    NativeItems,
}

/// No deserializer: completeness is an assertion made by the trusted host,
/// including fixtures, external aliases, effects and preparation dependencies.
/// Worker-provided lists cannot establish completeness. The host must retain
/// its full applicable catalog and run it even when a shadow query selects less.
pub struct ImpactCatalog {
    before: Revision,
    after: Revision,
    checks: Vec<ImpactCheck>,
    host_changes: BTreeSet<SemanticResource>,
    unknown: BTreeSet<ImpactUnknown>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "reason", content = "detail", rename_all = "snake_case")]
pub enum ImpactRefusal {
    FullSuiteRequiredMissingCatalog,
    FullSuiteRequiredStaleCatalog,
    FullSuiteRequiredInvalidCatalog(String),
}
impl std::fmt::Display for ImpactRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "full applicable suite required: {self:?}")
    }
}
impl std::error::Error for ImpactRefusal {}

impl ImpactCatalog {
    /// Assert that `checks` is the complete, currently applicable host catalog.
    /// Snapshot pins cannot establish that assertion on behalf of the host.
    /// Runtime state/effect changes must be supplied even without source edits.
    pub fn trusted_complete(
        before: &Snapshot,
        after: &Snapshot,
        mut checks: Vec<ImpactCheck>,
        host_changes: BTreeSet<SemanticResource>,
        unknown: BTreeSet<ImpactUnknown>,
    ) -> Result<Self, ImpactRefusal> {
        let invalid =
            |message: &str| ImpactRefusal::FullSuiteRequiredInvalidCatalog(message.into());
        let mut ids = BTreeSet::new();
        if checks.len() > MAX_CHECKS
            || checks
                .iter()
                .map(|c| c.roots.len().saturating_add(c.resources.len()))
                .fold(host_changes.len(), usize::saturating_add)
                > MAX_DEPENDENCIES
        {
            return Err(invalid("catalog exceeds bounds"));
        }
        for check in &checks {
            if check.id.is_empty() || check.id.len() > 256 || !ids.insert(&check.id) {
                return Err(invalid("empty, duplicate or oversized check identity"));
            }
            if check.roots.iter().any(|k| !valid_key(k))
                || check.resources.iter().any(|r| !valid_resource(r))
            {
                return Err(invalid("dependency identifier exceeds bounds"));
            }
        }
        if host_changes.iter().any(|r| !valid_resource(r)) {
            return Err(invalid("change identifier exceeds bounds"));
        }
        checks.sort_by_key(|c| (c.kind, c.id.clone()));
        Ok(Self {
            before: before.id(),
            after: after.id(),
            checks,
            host_changes,
            unknown,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ImpactChangeKind {
    Interface,
    Implementation,
    State,
    Effect,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct ImpactCause {
    pub change: ImpactChangeKind,
    pub resource: SemanticResource,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(tag = "reason", content = "detail", rename_all = "snake_case")]
pub enum ImpactFallback {
    MissingGraph,
    StaleOrIncompleteGraph,
    Unknown(ImpactUnknown),
    MissingRoot(DeclarationKey),
    MissingResource(SemanticResource),
    MissingCheckDependencies(ImpactCheckKey),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ImpactInvalidation<T> {
    pub item: T,
    pub causes: Vec<ImpactCause>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ImpactSelection {
    pub check: ImpactCheckKey,
    pub mandatory: bool,
    pub causes: Vec<ImpactCause>,
    pub full_fallback: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ImpactReceipt {
    pub schema: &'static str,
    pub before: Revision,
    pub after: Revision,
    pub shadow_only: bool,
    pub omission_authorized: bool,
    pub invalidated_symbols: Vec<ImpactInvalidation<DeclarationKey>>,
    pub invalidated_resources: Vec<ImpactInvalidation<SemanticResource>>,
    pub applicable_checks: Vec<ImpactCheckKey>,
    pub mandatory_checks: Vec<ImpactCheckKey>,
    pub selected_checks: Vec<ImpactSelection>,
    pub fallback: Vec<ImpactFallback>,
}
impl ImpactReceipt {
    /// Execution must keep the entire applicable set during shadow operation.
    pub fn required_checks(&self) -> &[ImpactCheckKey] {
        &self.applicable_checks
    }
}

/// Built only from real admitted snapshots. Imported/cached manifests are
/// compared against both complete compiler graphs before being trusted.
pub struct ImpactIndex {
    before: Snapshot,
    after: Snapshot,
    fallback: BTreeSet<ImpactFallback>,
}
impl ImpactIndex {
    pub fn new(before: &Snapshot, after: &Snapshot) -> Self {
        Self {
            before: before.clone(),
            after: after.clone(),
            fallback: BTreeSet::new(),
        }
    }

    pub fn with_cached_manifests(
        before: &Snapshot,
        after: &Snapshot,
        cached_before: Option<&DependencyManifest>,
        cached_after: Option<&DependencyManifest>,
    ) -> Result<Self, Error> {
        let mut index = Self::new(before, after);
        for (snapshot, cache) in [(before, cached_before), (after, cached_after)] {
            match cache {
                None => {
                    index.fallback.insert(ImpactFallback::MissingGraph);
                }
                Some(cache) if *cache != snapshot.dependency_manifest()? => {
                    index
                        .fallback
                        .insert(ImpactFallback::StaleOrIncompleteGraph);
                }
                Some(_) => {}
            }
        }
        Ok(index)
    }

    pub fn query(&self, catalog: Option<&ImpactCatalog>) -> Result<ImpactReceipt, ImpactRefusal> {
        let catalog = catalog.ok_or(ImpactRefusal::FullSuiteRequiredMissingCatalog)?;
        if catalog.before != self.before.id() || catalog.after != self.after.id() {
            return Err(ImpactRefusal::FullSuiteRequiredStaleCatalog);
        }
        self.query_complete(catalog)
            .map_err(|error| ImpactRefusal::FullSuiteRequiredInvalidCatalog(error.to_string()))
    }

    fn query_complete(&self, catalog: &ImpactCatalog) -> Result<ImpactReceipt, Error> {
        let snapshots = [&self.before, &self.after];
        let mut fallback = self.fallback.clone();
        fallback.extend(catalog.unknown.iter().copied().map(ImpactFallback::Unknown));
        let mut known = BTreeSet::new();
        let mut keys = BTreeSet::new();
        let mut effects = BTreeSet::new();
        let before_versions = self.before.semantic_versions()?;
        let after_versions = self.after.semantic_versions()?;
        known.extend(before_versions.keys().chain(after_versions.keys()).cloned());
        for snapshot in snapshots {
            for (i, function) in snapshot.source.functions.iter().enumerate() {
                let key = snapshot.declaration_key(i);
                keys.insert(key.clone());
                known.extend([
                    SemanticResource::Declaration(key.clone()),
                    SemanticResource::Body(key.clone()),
                    SemanticResource::Signature(key),
                ]);
                let mut facts = behavior::Facts::default();
                behavior::statements(&function.body, &mut facts);
                if !facts.services.is_empty() {
                    fallback.insert(ImpactFallback::Unknown(ImpactUnknown::Effect));
                }
                effects.extend(facts.services.into_iter().map(SemanticResource::Effect));
            }
            known.extend(
                snapshot
                    .contracts
                    .keys()
                    .cloned()
                    .map(SemanticResource::TargetContract),
            );
        }
        known.extend(effects.iter().cloned());
        if known.len() > MAX_DEPENDENCIES || known.iter().any(|r| !valid_resource(r)) {
            return Err(Error("impact snapshot resources exceed bounds".into()));
        }
        let mut changes: BTreeSet<_> = known
            .iter()
            .filter(|r| before_versions.get(*r) != after_versions.get(*r))
            .cloned()
            .collect();
        // The declaration digest includes both signature and implementation.
        // Attribute each actual change to its narrower semantic resource.
        changes.retain(|r| !matches!(r, SemanticResource::Declaration(_)));
        // A service has no admitted external-state version. Mark its resource
        // invalid even without source edits, explaining the full fallback.
        changes.extend(effects);
        changes.extend(catalog.host_changes.iter().cloned());
        // Bound worst-case output fanout and traversal before materializing any
        // cause matrix. Refusal requires the full suite, never a partial report.
        let graph_size = snapshots
            .iter()
            .map(|s| {
                s.dependencies
                    .iter()
                    .map(BTreeSet::len)
                    .sum::<usize>()
                    .saturating_add(s.source.functions.len())
            })
            .fold(0usize, usize::saturating_add);
        if changes.len().saturating_mul(
            keys.len()
                .saturating_mul(2)
                .saturating_add(catalog.checks.len())
                .saturating_add(1),
        ) > MAX_CAUSE_ROWS
            || changes.len().saturating_mul(graph_size) > MAX_GRAPH_WORK
        {
            return Err(Error("impact cause fanout exceeds bounds".into()));
        }
        let mut symbols: BTreeMap<DeclarationKey, BTreeSet<ImpactCause>> = BTreeMap::new();
        let mut resources: BTreeMap<SemanticResource, BTreeSet<ImpactCause>> = BTreeMap::new();
        for resource in changes {
            let change = match &resource {
                SemanticResource::Body(_) | SemanticResource::Declaration(_) => {
                    ImpactChangeKind::Implementation
                }
                SemanticResource::Signature(_)
                | SemanticResource::TargetContract(_)
                | SemanticResource::Language => ImpactChangeKind::Interface,
                SemanticResource::Effect(_) => ImpactChangeKind::Effect,
                _ => ImpactChangeKind::State,
            };
            let cause = ImpactCause {
                change,
                resource: resource.clone(),
            };
            resources
                .entry(resource.clone())
                .or_default()
                .insert(cause.clone());
            if !known.contains(&resource) {
                fallback.insert(ImpactFallback::MissingResource(resource.clone()));
            }
            let mut seeds = BTreeSet::new();
            match &resource {
                SemanticResource::Declaration(key)
                | SemanticResource::Body(key)
                | SemanticResource::Signature(key) => {
                    seeds.insert(key.clone());
                }
                SemanticResource::TargetContract(target) => {
                    for snapshot in snapshots {
                        if let Some(&(i, _)) = snapshot.targets.get(target) {
                            seeds.insert(snapshot.declaration_key(i));
                        }
                    }
                }
                SemanticResource::Effect(_) => {
                    fallback.insert(ImpactFallback::Unknown(ImpactUnknown::Effect));
                    seeds.extend(keys.iter().cloned());
                }
                _ => {
                    seeds.extend(keys.iter().cloned());
                }
            }
            for snapshot in snapshots {
                let changed = (0..snapshot.source.functions.len())
                    .filter(|&i| seeds.contains(&snapshot.declaration_key(i)))
                    .collect();
                for i in snapshot.reverse_closure(&changed) {
                    let key = snapshot.declaration_key(i);
                    symbols
                        .entry(key.clone())
                        .or_default()
                        .insert(cause.clone());
                    resources
                        .entry(SemanticResource::Declaration(key))
                        .or_default()
                        .insert(cause.clone());
                }
            }
        }
        let key_for = |check: &ImpactCheck| ImpactCheckKey {
            kind: check.kind,
            id: check.id.clone(),
        };
        for check in &catalog.checks {
            fallback.extend(check.unknown.iter().copied().map(ImpactFallback::Unknown));
            if check.roots.is_empty() && check.resources.is_empty() && !check.mandatory {
                fallback.insert(ImpactFallback::MissingCheckDependencies(key_for(check)));
            }
            for root in &check.roots {
                if !keys.contains(root) {
                    fallback.insert(ImpactFallback::MissingRoot(root.clone()));
                }
            }
            for resource in &check.resources {
                if !known.contains(resource) {
                    fallback.insert(ImpactFallback::MissingResource(resource.clone()));
                }
            }
        }
        let mut selected_checks = Vec::new();
        for check in &catalog.checks {
            let mut causes = BTreeSet::new();
            for root in &check.roots {
                if let Some(changed) = symbols.get(root) {
                    causes.extend(changed.iter().cloned());
                }
            }
            for resource in &check.resources {
                if let Some(changed) = resources.get(resource) {
                    causes.extend(changed.iter().cloned());
                }
            }
            if check.mandatory || !causes.is_empty() || !fallback.is_empty() {
                selected_checks.push(ImpactSelection {
                    check: key_for(check),
                    mandatory: check.mandatory,
                    causes: causes.into_iter().collect(),
                    full_fallback: !fallback.is_empty(),
                });
            }
        }
        Ok(ImpactReceipt {
            schema: "fluxr-shadow-impact-v1",
            before: self.before.id(),
            after: self.after.id(),
            shadow_only: true,
            omission_authorized: false,
            invalidated_symbols: symbols
                .into_iter()
                .map(|(item, causes)| ImpactInvalidation {
                    item,
                    causes: causes.into_iter().collect(),
                })
                .collect(),
            invalidated_resources: resources
                .into_iter()
                .map(|(item, causes)| ImpactInvalidation {
                    item,
                    causes: causes.into_iter().collect(),
                })
                .collect(),
            applicable_checks: catalog.checks.iter().map(key_for).collect(),
            mandatory_checks: catalog
                .checks
                .iter()
                .filter(|c| c.mandatory)
                .map(key_for)
                .collect(),
            selected_checks,
            fallback: fallback.into_iter().collect(),
        })
    }
}
