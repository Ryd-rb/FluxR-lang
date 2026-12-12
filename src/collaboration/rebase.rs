//! Explicit, deliberately narrow three-way recovery. This is exact structural
//! matching, not equivalence, a fuzzy merge, or authority to publish.
use super::*;

const MAX_STATEMENTS: usize = 128;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "reason", content = "detail", rename_all = "snake_case")]
pub enum RebaseConflict {
    Authority,
    NotAdjacent,
    Unsupported,
    TargetChanged,
    Ambiguous,
    Overlap,
    ReadChanged(Revision),
    Admission,
    Policy,
    /// The publisher's separately installed composition policy.
    InstalledPolicy(CompositionWitness),
    /// Rebase checks use task 0 for retained examples and 1 for proposed ones.
    Composition(CompositionWitness),
}
impl std::fmt::Display for RebaseConflict {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "rebase {self:?}")
    }
}
impl std::error::Error for RebaseConflict {}

/// Host-derived preview. Its checked change is ordinary data, not a capability.
/// Legacy trusted-host APIs retain their existing contract. Only prepare_rebase
/// creates the fresh-policy, fresh-lease publication path described here.
pub struct RebaseRequest {
    current: VersionedSnapshot,
    original_candidate: Snapshot,
    original_id: Revision,
    effective: CheckedChange,
    original_footprint: SemanticFootprint,
    rebased_footprint: SemanticFootprint,
    identity: Arc<()>,
}
impl RebaseRequest {
    pub fn checked_change(&self) -> &CheckedChange {
        &self.effective
    }
    pub fn original_change_id(&self) -> Revision {
        self.original_id
    }
    pub fn original_footprint(&self) -> &SemanticFootprint {
        &self.original_footprint
    }
    pub fn rebased_footprint(&self) -> &SemanticFootprint {
        &self.rebased_footprint
    }
}

/// Fresh, host-owned examples. Retained examples must describe the concurrent
/// work to preserve; proposed examples describe the original author's work.
/// Both lists are required. The host, not a worker, owns these expectations.
/// Their union uses the existing composition bounds (64 examples, 65,536 cells,
/// 1M instructions/call, 100M reserved instructions). This one-task reservation
/// covers two executions of every example; the installed composition policy has
/// its own independent existing reservation and is also always enforced.
pub struct RebasePolicy {
    current: VersionedSnapshot,
    request: Arc<()>,
    retained: CompositionTask,
    proposed: CompositionTask,
    composition: Option<Arc<CompositionPolicy>>,
}
impl RebasePolicy {
    pub fn new(
        current: &VersionedSnapshot,
        request: &RebaseRequest,
        retained: Vec<CompositionObligation>,
        proposed: Vec<CompositionObligation>,
    ) -> Result<Self, RebaseConflict> {
        if !current.same_capture(&request.current) || retained.is_empty() || proposed.is_empty() {
            return Err(RebaseConflict::Policy);
        }
        if retained.len().saturating_add(proposed.len()) > composition::MAX_OBLIGATIONS {
            return Err(RebaseConflict::Policy);
        }
        let id = request
            .effective
            .id()
            .map_err(|_| RebaseConflict::Admission)?;
        let task = |obligations| CompositionTask {
            change: id,
            author: request.effective.change.author.clone(),
            obligations,
        };
        let tasks = [task(retained), task(proposed)];
        // Validate the union as one task so its two-pass reservation is shared.
        // Move vectors; never clone unvalidated host value trees.
        let [mut retained_task, proposed_task] = tasks;
        let split = retained_task.obligations.len();
        retained_task.obligations.extend(proposed_task.obligations);
        composition::validate_tasks(std::slice::from_ref(&retained_task))
            .map_err(RebaseConflict::Composition)?;
        let proposed = retained_task.obligations.split_off(split);
        Ok(Self {
            current: current.clone(),
            request: request.identity.clone(),
            retained: retained_task,
            proposed: task(proposed),
            composition: current.composition.clone(),
        })
    }
}

impl VersionedSnapshot {
    /// Replace one unique, same-slot top-level Set or Return in an exclusive
    /// declaration, across exactly one intervening publication. Concurrent
    /// changes may only replace disjoint same-function sibling Sets/Returns.
    /// At most 128 top-level statements are admitted; the prefix through the
    /// last changed slot must be straight-line Sets and an optional final Return.
    /// Set destinations, local layouts, signatures, schemas and call selectors
    /// must stay fixed. All explicit CheckedChange read pins are kept verbatim.
    pub fn rebase_statement(
        &self,
        original: &VersionedSnapshot,
        change: &CheckedChange,
    ) -> Result<RebaseRequest, RebaseConflict> {
        use RebaseConflict as R;
        if !Arc::ptr_eq(&self.authority, &original.authority) {
            return Err(R::Authority);
        }
        if original.version().epoch.checked_add(1) != Some(self.version().epoch)
            || original.version().snapshot == self.version().snapshot
        {
            return Err(R::NotAdjacent);
        }
        if change.change.edits.len() != 1 {
            return Err(R::Unsupported);
        }
        let edit = &change.change.edits[0];
        let target = edit.target();
        let before = original.snapshot();
        let current = self.snapshot();
        let Some(&(index, Mode::Exclusive)) = before.targets.get(target) else {
            return Err(R::Unsupported);
        };
        if before.environment != current.environment
            || before.contracts != current.contracts
            || digest(&*before.targets).map_err(|_| R::Admission)?
                != digest(&*current.targets).map_err(|_| R::Admission)?
            || before.source.functions.len() != current.source.functions.len()
        {
            return Err(R::TargetChanged);
        }
        // Identity, source order and every local/signature layout stay fixed.
        for (old, new) in before
            .source
            .functions
            .iter()
            .zip(&current.source.functions)
        {
            let mut shape = old.clone();
            shape.body.clone_from(&new.body);
            if shape != *new {
                return Err(R::TargetChanged);
            }
        }
        let old = &before.source.functions[index];
        let now = &current.source.functions[index];
        let proposed = match edit {
            Edit::ReplaceBody { body, .. } => body,
            Edit::ReplaceImplementation { locals, body, .. } if locals == &old.locals => body,
            _ => return Err(R::Unsupported),
        };
        let original_candidate = admit(before, change)?;
        if old.body.len() > MAX_STATEMENTS {
            return Err(R::Unsupported);
        }
        if old.body.len() != proposed.len() || old.body.len() != now.body.len() {
            return Err(R::TargetChanged);
        }
        let changed: Vec<_> = old
            .body
            .iter()
            .zip(proposed)
            .enumerate()
            .filter_map(|(i, (a, b))| (a != b).then_some(i))
            .collect();
        if changed.len() != 1 {
            return Err(R::Unsupported);
        }
        let slot = changed[0];
        let siblings: Vec<_> = old
            .body
            .iter()
            .zip(&now.body)
            .enumerate()
            .filter_map(|(i, (a, b))| (a != b).then_some(i))
            .collect();
        if siblings.is_empty() || siblings.contains(&slot) {
            return Err(R::Overlap);
        }
        // Reject intervening control flow rather than treating an incomplete
        // local data graph as a proof about early returns, loop exits or paths.
        let last = siblings
            .iter()
            .copied()
            .chain(std::iter::once(slot))
            .max()
            .unwrap();
        let mut graph = BTreeMap::new();
        for body in [&old.body, proposed, &now.body] {
            let prefix = &body[..=last];
            if prefix.iter().enumerate().any(|(i, stmt)| {
                !matches!(stmt, Stmt::Set { .. })
                    && !(i == last && matches!(stmt, Stmt::Return { .. }))
            }) {
                return Err(R::Unsupported);
            }
            local_dependencies(prefix, &mut graph)?;
        }
        let mut proposed_access = replacement(&old.body[slot], &proposed[slot])?;
        expand_reads(&mut proposed_access, &graph);
        for &i in std::iter::once(&slot).chain(siblings.iter()) {
            // Refuse duplicated and moved old or new statements, even when a
            // positional heuristic could pick one apparently plausible match.
            let new = if i == slot {
                &proposed[i]
            } else {
                &now.body[i]
            };
            for body in [&old.body, proposed, &now.body] {
                if body.iter().filter(|s| *s == &old.body[i]).count() > 1
                    || body.iter().filter(|s| *s == new).count() > 1
                    || body
                        .iter()
                        .enumerate()
                        .any(|(j, s)| j != i && (s == &old.body[i] || s == new))
                {
                    return Err(R::Ambiguous);
                }
            }
        }
        for &i in &siblings {
            let mut access = replacement(&old.body[i], &now.body[i])?;
            expand_reads(&mut access, &graph);
            if !proposed_access.writes.is_disjoint(&access.writes)
                || !proposed_access.writes.is_disjoint(&access.reads)
                || !access.writes.is_disjoint(&proposed_access.reads)
            {
                return Err(R::Overlap);
            }
        }
        let mut body = now.body.clone();
        body[slot] = proposed[slot].clone();
        let mut effective = change.clone();
        match &mut effective.change.edits[0] {
            Edit::ReplaceBody {
                expected,
                body: value,
                ..
            }
            | Edit::ReplaceImplementation {
                expected,
                body: value,
                ..
            } => {
                *expected = current.edit_revision(target).ok_or(R::TargetChanged)?;
                *value = body;
            }
            _ => return Err(R::Unsupported),
        }
        // No read pin is refreshed, removed or weakened. A self read or a root
        // that transitively reads the changed declaration therefore rejects.
        let rebased = admit(current, &effective)?;
        let original_footprint = before
            .ownership_footprint_with_reads(
                original_candidate.snapshot(),
                &original_candidate.read_targets,
            )
            .map_err(|_| R::Admission)?;
        let rebased_footprint = current
            .ownership_footprint_with_reads(rebased.snapshot(), &rebased.read_targets)
            .map_err(|_| R::Admission)?;
        let key = before.declaration_key(index);
        let own = |resource: &SemanticResource| {
            matches!(resource,
            SemanticResource::Declaration(k) | SemanticResource::Body(k) if k == &key)
        };
        if !original_footprint.unknown_effects.is_empty()
            || !rebased_footprint.unknown_effects.is_empty()
            || original_footprint.writes != rebased_footprint.writes
            || original_footprint.writes.iter().any(|r| !own(r))
        {
            return Err(R::Unsupported);
        }
        let left: BTreeMap<_, _> = original_footprint
            .reads
            .iter()
            .map(|r| (&r.resource, r.revision))
            .collect();
        let right: BTreeMap<_, _> = rebased_footprint
            .reads
            .iter()
            .map(|r| (&r.resource, r.revision))
            .collect();
        for resource in left.keys().chain(right.keys()) {
            if !own(resource) && left.get(resource) != right.get(resource) {
                return Err(R::ReadChanged(digest(resource).map_err(|_| R::Admission)?));
            }
        }
        // A recursive callee also reads the changed root; the root-version
        // exception above cannot stand in for proving recursive equivalence.
        if before.dependencies[index]
            .iter()
            .any(|&i| before.dependency_closure(i).contains(&index))
            || current.dependencies[index]
                .iter()
                .any(|&i| current.dependency_closure(i).contains(&index))
        {
            return Err(R::Unsupported);
        }
        Ok(RebaseRequest {
            current: self.clone(),
            original_candidate: original_candidate.snapshot().clone(),
            original_id: change.id().map_err(|_| R::Admission)?,
            effective,
            original_footprint,
            rebased_footprint,
            identity: Arc::new(()),
        })
    }

    /// Re-run host examples with fresh workspaces and retain the current policy
    /// receipt. Publication additionally requires a fresh exact-candidate grant.
    pub fn prepare_rebase(
        &self,
        request: &RebaseRequest,
        policy: &RebasePolicy,
    ) -> Result<VersionedCandidate, RebaseConflict> {
        if !self.same_capture(&request.current)
            || !self.same_capture(&policy.current)
            || !Arc::ptr_eq(&request.identity, &policy.request)
        {
            return Err(RebaseConflict::Policy);
        }
        let same_policy = match (&self.composition, &policy.composition) {
            (None, None) => true,
            (Some(current), Some(bound)) => Arc::ptr_eq(current, bound),
            _ => false,
        };
        if !same_policy || (self.composition_required && self.composition.is_none()) {
            return Err(RebaseConflict::Policy);
        }
        let mut candidate = if self.composition.is_some() {
            self.prepare_composition(std::slice::from_ref(&request.effective))
                .map_err(RebaseConflict::InstalledPolicy)?
        } else {
            self.bind(admit(self.snapshot(), &request.effective)?)
                .map_err(|_| RebaseConflict::Admission)?
        };
        let mut report = CompositionReport::default();
        let context = |phase| CompositionWitness {
            phase,
            task: None,
            other_task: None,
            obligation: None,
            reason: CompositionFailure::Admission,
            observed: None,
        };
        for (snapshot, task, index, phase) in [
            (
                &request.original_candidate,
                &policy.proposed,
                1,
                CompositionPhase::Isolated,
            ),
            (
                self.snapshot(),
                &policy.retained,
                0,
                CompositionPhase::Isolated,
            ),
            (
                candidate.snapshot(),
                &policy.retained,
                0,
                CompositionPhase::Combined,
            ),
            (
                candidate.snapshot(),
                &policy.proposed,
                1,
                CompositionPhase::Combined,
            ),
        ] {
            composition::check_task(snapshot, task, index, context(phase), &mut report)
                .map_err(RebaseConflict::Composition)?;
        }
        candidate.ownership_required = true;
        Ok(candidate)
    }
}

fn admit(base: &Snapshot, change: &CheckedChange) -> Result<Candidate, RebaseConflict> {
    let candidate = base
        .prepare_checked(std::slice::from_ref(change))
        .map_err(|_| RebaseConflict::Admission)?;
    if candidate.accepted != vec![change.id().map_err(|_| RebaseConflict::Admission)?]
        || !candidate.rejected.is_empty()
    {
        return Err(RebaseConflict::Admission);
    }
    Ok(candidate)
}

#[derive(Default)]
struct Access {
    reads: BTreeSet<String>,
    writes: BTreeSet<String>,
    calls: Vec<(Option<String>, String)>,
}
fn replacement(old: &Stmt, new: &Stmt) -> Result<Access, RebaseConflict> {
    let mut access = Access::default();
    let (a, b) = match (old, new) {
        (Stmt::Set { local: a, value: x }, Stmt::Set { local: b, value: y }) if a == b => {
            access.writes.insert(a.clone());
            (x, y)
        }
        (Stmt::Return { value: x }, Stmt::Return { value: y }) => (x, y),
        _ => return Err(RebaseConflict::Unsupported),
    };
    expression(a, &mut access)?;
    let calls = std::mem::take(&mut access.calls);
    expression(b, &mut access)?;
    if calls != access.calls {
        return Err(RebaseConflict::Unsupported);
    }
    Ok(access)
}
fn expression(expr: &Expr, access: &mut Access) -> Result<(), RebaseConflict> {
    match expr {
        Expr::Local { name } => {
            access.reads.insert(name.clone());
        }
        Expr::Binary { left, right, .. } => {
            expression(left, access)?;
            expression(right, access)?;
        }
        Expr::Index { list, index } => {
            expression(list, access)?;
            expression(index, access)?;
        }
        Expr::Unary { value, .. } | Expr::IsVariant { value, .. } | Expr::Payload { value, .. } => {
            expression(value, access)?
        }
        Expr::Field { record, .. } => expression(record, access)?,
        Expr::Empty { list } | Expr::Last { list } | Expr::ArgMinF32 { list } => {
            expression(list, access)?
        }
        Expr::Record { fields, .. } => {
            for value in fields {
                expression(value, access)?;
            }
        }
        Expr::List { items, .. } => {
            for value in items {
                expression(value, access)?;
            }
        }
        Expr::Variant { payload, .. } => {
            if let Some(value) = payload {
                expression(value, access)?;
            }
        }
        Expr::Call { name, args } => {
            access.calls.push((None, name.clone()));
            for value in args {
                expression(value, access)?;
            }
        }
        // Typed receiver resolution can change with an expression rewrite.
        Expr::Method { .. } | Expr::HostCall { .. } => return Err(RebaseConflict::Unsupported),
        Expr::Unit
        | Expr::Bool { .. }
        | Expr::I64 { .. }
        | Expr::U64 { .. }
        | Expr::F32 { .. }
        | Expr::Input { .. } => {}
    }
    Ok(())
}

// The admitted prefix is straight-line. Aggregate may-dependencies catch
// unchanged intermediates (x -> y -> changed return), including repeated writes.
// Untouched control-flow tails cannot change reachability of earlier edits.
fn local_dependencies(
    body: &[Stmt],
    graph: &mut BTreeMap<String, BTreeSet<String>>,
) -> Result<(), RebaseConflict> {
    for stmt in body {
        if let Stmt::Set { local, value } = stmt {
            let mut access = Access::default();
            expression(value, &mut access)?;
            graph.entry(local.clone()).or_default().extend(access.reads);
        }
    }
    Ok(())
}
fn expand_reads(access: &mut Access, graph: &BTreeMap<String, BTreeSet<String>>) {
    let mut pending: Vec<_> = access.reads.iter().cloned().collect();
    while let Some(local) = pending.pop() {
        if let Some(dependencies) = graph.get(&local) {
            for dependency in dependencies {
                if access.reads.insert(dependency.clone()) {
                    pending.push(dependency.clone());
                }
            }
        }
    }
}
