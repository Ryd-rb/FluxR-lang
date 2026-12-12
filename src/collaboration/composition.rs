//! Host-pinned, bounded differential admission. This checks supplied examples,
//! not universal equivalence or arbitrary execution histories. No native service
//! implementation, callback, filesystem or external state enters validation.
use super::*;
use crate::structured::diagnostics::DiagnosticCode;

const MAX_TASKS: usize = 16;
const MAX_OBLIGATIONS: usize = 64;
const MAX_VALUE_CELLS: usize = 65_536;
const MAX_RESERVED_INSTRUCTIONS: u64 = 100_000_000;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum CompositionOutcome {
    Value(Value),
    /// Exact portable runtime error text, including resource exhaustion at entry.
    /// Unknown exports and malformed host arguments never satisfy a trap.
    Trap(String),
}

/// A trusted host's example, with immutable input/state values and per-call
/// limits. Persistent state is explicit in arguments/inputs and returned values;
/// this validator does not stage or mutate a host's persistent state.
#[derive(Clone, Debug, Serialize)]
pub struct CompositionObligation {
    pub export: String,
    pub arguments: Vec<Value>,
    pub inputs: Vec<Value>,
    pub limits: Limits,
    pub expected: CompositionOutcome,
}

#[derive(Clone, Debug, Serialize)]
pub struct CompositionTask {
    /// The complete CheckedChange identity, including transitive read roots.
    pub change: Revision,
    pub author: String,
    pub obligations: Vec<CompositionObligation>,
}

/// Construct and install only from the host's independently maintained task
/// obligations. Worker-supplied expectations would merely test their own claim.
/// This opaque policy is bound to one publisher, exact epoch and snapshot.
pub struct CompositionPolicy {
    base: ProgramVersion,
    authority: Arc<()>,
    tasks: Vec<CompositionTask>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CompositionPhase {
    Policy,
    Isolated,
    Order,
    Combined,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CompositionFailure {
    UnboundPolicy,
    Bounds,
    TaskMismatch,
    Admission,
    UnknownEffects,
    Obligation,
    DivergentOrder,
}

/// One deterministic counterexample. Indices refer to the installed host policy;
/// the observed digest avoids returning arbitrarily large state or error text.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct CompositionWitness {
    pub phase: CompositionPhase,
    pub task: Option<usize>,
    pub other_task: Option<usize>,
    pub obligation: Option<usize>,
    pub reason: CompositionFailure,
    pub observed: Option<Revision>,
}
impl std::fmt::Display for CompositionWitness {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "composition {self:?}")
    }
}
impl std::error::Error for CompositionWitness {}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct CompositionReport {
    pub isolated_edits: usize,
    /// Each pair's two original-pin orders, when the second edit remains valid.
    pub permitted_orders: usize,
    pub blocked_orders: usize,
    pub obligation_checks: usize,
}

fn witness(phase: CompositionPhase, reason: CompositionFailure) -> CompositionWitness {
    CompositionWitness {
        phase,
        task: None,
        other_task: None,
        obligation: None,
        reason,
        observed: None,
    }
}

impl CompositionPolicy {
    pub fn new(
        capture: &VersionedSnapshot,
        tasks: Vec<CompositionTask>,
    ) -> Result<Self, CompositionWitness> {
        let fail = || witness(CompositionPhase::Policy, CompositionFailure::Bounds);
        if tasks.is_empty() || tasks.len() > MAX_TASKS {
            return Err(fail());
        }
        let mut ids = BTreeSet::new();
        let mut cells = 0;
        let mut obligations = 0;
        let mut instructions = 0u64;
        for task in &tasks {
            if task.author.is_empty()
                || task.author.len() > 256
                || !ids.insert(task.change)
                || task.obligations.is_empty()
            {
                return Err(fail());
            }
            for case in &task.obligations {
                obligations += 1;
                let limits = case.limits;
                if obligations > MAX_OBLIGATIONS
                    || case.export.is_empty()
                    || case.export.len() > 256
                    || limits.instructions > 1_000_000
                    || limits.cells > 4096
                    || limits.frames > 64
                    || case.arguments.len() > 256
                    || case.inputs.len() > 256
                {
                    return Err(fail());
                }
                instructions = instructions
                    .checked_add(limits.instructions)
                    .ok_or_else(fail)?;
                let mut pending: Vec<_> = case
                    .arguments
                    .iter()
                    .chain(&case.inputs)
                    .map(|value| (value, 0usize))
                    .collect();
                match &case.expected {
                    CompositionOutcome::Value(value) => pending.push((value, 0)),
                    CompositionOutcome::Trap(text) if text.is_empty() || text.len() > 256 => {
                        return Err(fail());
                    }
                    CompositionOutcome::Trap(_) => {}
                }
                while let Some((value, depth)) = pending.pop() {
                    cells += 1;
                    if cells > MAX_VALUE_CELLS || depth > 32 {
                        return Err(fail());
                    }
                    let children = match value {
                        Value::Record(values) => values.len(),
                        Value::List(values) => values.len(),
                        Value::Variant(_, Some(_)) => 1,
                        _ => 0,
                    };
                    if pending.len().saturating_add(children).saturating_add(cells)
                        > MAX_VALUE_CELLS
                    {
                        return Err(fail());
                    }
                    let mut add = |value| pending.push((value, depth + 1));
                    match value {
                        Value::Record(values) => values.iter().for_each(&mut add),
                        Value::List(values) => values.iter().for_each(&mut add),
                        Value::Variant(_, Some(value)) => add(value),
                        _ => {}
                    }
                }
            }
        }
        // Own isolate + both orders of every pair + final: 2*n executions of
        // every obligation at most. Reserve even for later blocked orders.
        if instructions
            .checked_mul(2 * tasks.len() as u64)
            .is_none_or(|work| work > MAX_RESERVED_INSTRUCTIONS)
        {
            return Err(fail());
        }
        Ok(Self {
            base: capture.version(),
            authority: capture.authority.clone(),
            tasks,
        })
    }
}

impl VersionedProgram {
    /// Permanently opt this publisher into checked composition. A policy may be
    /// replaced by the trusted host; replacement fences all earlier receipts.
    /// Successful activation consumes the policy. Install a fresh policy from
    /// the new capture before the next body-edit publication. Schema replacement
    /// is deliberately unavailable after opt-in: it has no CheckedChange proof.
    pub fn require_composition(&mut self, policy: CompositionPolicy) -> Result<(), Error> {
        if policy.base != self.version() || !Arc::ptr_eq(&policy.authority, &self.authority) {
            return Err(Error(
                "composition policy belongs to another capture".into(),
            ));
        }
        self.composition = Some(Arc::new(policy));
        self.composition_required = true;
        Ok(())
    }

    pub(super) fn check_composition(&self, candidate: &VersionedCandidate) -> Result<(), Error> {
        if self.composition_required
            && !self.composition.as_ref().is_some_and(|policy| {
                candidate.composition.as_ref().is_some_and(|(receipt, _)| {
                    Arc::ptr_eq(policy, receipt) && policy.base == self.version()
                })
            })
        {
            return Err(Error(
                "publication requires the current composition policy receipt".into(),
            ));
        }
        Ok(())
    }
}

impl VersionedCandidate {
    pub fn composition_report(&self) -> Option<&CompositionReport> {
        self.composition.as_ref().map(|(_, report)| report)
    }
}

impl VersionedSnapshot {
    /// Validate each author's own examples in isolation, each permitted ordered
    /// pair against both authors, then the combined candidate against all tasks.
    /// Original read/edit pins are never rebased to make an order pass. Pairwise
    /// checks plus final examples do not prove all n! histories or unseen inputs.
    pub fn prepare_composition(
        &self,
        changes: &[CheckedChange],
    ) -> Result<VersionedCandidate, CompositionWitness> {
        let policy = self
            .composition
            .as_ref()
            .ok_or_else(|| witness(CompositionPhase::Policy, CompositionFailure::UnboundPolicy))?;
        if policy.base != self.version() || !Arc::ptr_eq(&policy.authority, &self.authority) {
            return Err(witness(
                CompositionPhase::Policy,
                CompositionFailure::UnboundPolicy,
            ));
        }
        if changes.len() != policy.tasks.len() {
            return Err(witness(
                CompositionPhase::Policy,
                CompositionFailure::TaskMismatch,
            ));
        }
        let mut by_id = BTreeMap::new();
        for change in changes {
            let id = change
                .id()
                .map_err(|_| witness(CompositionPhase::Policy, CompositionFailure::Bounds))?;
            if by_id.insert(id, change).is_some() {
                return Err(witness(
                    CompositionPhase::Policy,
                    CompositionFailure::TaskMismatch,
                ));
            }
        }
        let mut ordered = Vec::new();
        for (index, task) in policy.tasks.iter().enumerate() {
            let change = by_id
                .get(&task.change)
                .filter(|c| c.change.author == task.author)
                .ok_or_else(|| {
                    let mut w = witness(CompositionPhase::Policy, CompositionFailure::TaskMismatch);
                    w.task = Some(index);
                    w
                })?;
            ordered.push(*change);
        }
        let mut report = CompositionReport::default();
        let mut isolated = Vec::new();
        for (index, change) in ordered.iter().enumerate() {
            let mut context = witness(CompositionPhase::Isolated, CompositionFailure::Admission);
            context.task = Some(index);
            let candidate = admit(
                self.snapshot(),
                std::slice::from_ref(*change),
                context.clone(),
            )?;
            check_effects(
                self.snapshot(),
                &candidate,
                &edit_roots(&[*change]),
                context.clone(),
            )?;
            check_task(
                candidate.snapshot(),
                &policy.tasks[index],
                index,
                context,
                &mut report,
            )?;
            report.isolated_edits += 1;
            isolated.push(candidate);
        }
        for left in 0..ordered.len() {
            for right in left + 1..ordered.len() {
                let mut pair_context =
                    witness(CompositionPhase::Order, CompositionFailure::Admission);
                pair_context.task = Some(left);
                pair_context.other_task = Some(right);
                let pair = admit(
                    self.snapshot(),
                    &[ordered[left].clone(), ordered[right].clone()],
                    pair_context.clone(),
                )?;
                let mut roots = edit_roots(&[ordered[left], ordered[right]]);
                roots.extend(pair.read_targets.iter().cloned());
                check_effects(self.snapshot(), &pair, &roots, pair_context)?;
                for (first, second) in [(left, right), (right, left)] {
                    let mut context =
                        witness(CompositionPhase::Order, CompositionFailure::Admission);
                    context.task = Some(first);
                    context.other_task = Some(second);
                    let candidate = isolated[first]
                        .snapshot()
                        .prepare_checked(std::slice::from_ref(ordered[second]))
                        .map_err(|_| context.clone())?;
                    if !candidate.rejected.is_empty()
                        || candidate.accepted != vec![policy.tasks[second].change]
                    {
                        report.blocked_orders += 1;
                        continue;
                    }
                    check_effects(self.snapshot(), &candidate, &roots, context.clone())?;
                    check_task(
                        candidate.snapshot(),
                        &policy.tasks[first],
                        first,
                        context.clone(),
                        &mut report,
                    )?;
                    check_task(
                        candidate.snapshot(),
                        &policy.tasks[second],
                        second,
                        context.clone(),
                        &mut report,
                    )?;
                    if pair.snapshot().id() != candidate.snapshot().id() {
                        context.reason = CompositionFailure::DivergentOrder;
                        return Err(context);
                    }
                    report.permitted_orders += 1;
                }
            }
        }
        let context = witness(CompositionPhase::Combined, CompositionFailure::Admission);
        let candidate = admit(self.snapshot(), changes, context.clone())?;
        check_effects(
            self.snapshot(),
            &candidate,
            &edit_roots(&ordered),
            context.clone(),
        )?;
        for (index, task) in policy.tasks.iter().enumerate() {
            check_task(
                candidate.snapshot(),
                task,
                index,
                context.clone(),
                &mut report,
            )?;
        }
        let mut bound = self.bind(candidate).map_err(|_| context)?;
        bound.composition = Some((policy.clone(), report));
        Ok(bound)
    }
}

fn admit(
    base: &Snapshot,
    changes: &[CheckedChange],
    context: CompositionWitness,
) -> Result<Candidate, CompositionWitness> {
    let candidate = base.prepare_checked(changes).map_err(|_| context.clone())?;
    if !candidate.rejected.is_empty() || candidate.accepted.len() != changes.len() {
        return Err(context);
    }
    Ok(candidate)
}

fn edit_roots(changes: &[&CheckedChange]) -> BTreeSet<String> {
    changes
        .iter()
        .flat_map(|change| {
            change
                .change
                .edits
                .iter()
                .map(|edit| edit.target().to_owned())
        })
        .collect()
}

fn check_effects(
    base: &Snapshot,
    candidate: &Candidate,
    extra: &BTreeSet<String>,
    mut context: CompositionWitness,
) -> Result<(), CompositionWitness> {
    let mut reads = candidate.read_targets.clone();
    reads.extend(extra.iter().cloned());
    let footprint = base
        .ownership_footprint_with_reads(candidate.snapshot(), &reads)
        .map_err(|_| context.clone())?;
    if !footprint.unknown_effects.is_empty() {
        context.reason = CompositionFailure::UnknownEffects;
        return Err(context);
    }
    Ok(())
}

fn check_task(
    snapshot: &Snapshot,
    task: &CompositionTask,
    index: usize,
    mut context: CompositionWitness,
    report: &mut CompositionReport,
) -> Result<(), CompositionWitness> {
    if context.other_task == Some(index) {
        context.other_task = context.task;
    }
    context.task = Some(index);
    for (case_index, case) in task.obligations.iter().enumerate() {
        context.obligation = Some(case_index);
        if snapshot
            .module()
            .export_signatures()
            .get(&case.export)
            .is_none_or(|(arguments, _)| arguments.len() != case.arguments.len())
            || snapshot.module().input_bindings().len() != case.inputs.len()
        {
            context.reason = CompositionFailure::Admission;
            return Err(context);
        }
        if snapshot.module().export_uses_host(&case.export) {
            context.reason = CompositionFailure::UnknownEffects;
            return Err(context);
        }
        // A fresh portable workspace per obligation prevents retained VM state
        // from making later examples depend on their execution order.
        let result = snapshot.module().run_portable_with(
            Invocation {
                export: &case.export,
                arguments: &case.arguments,
                inputs: &case.inputs,
                limits: case.limits,
            },
            &mut Workspace::default(),
        );
        report.obligation_checks += 1;
        let actual = match result {
            Ok(value) => CompositionOutcome::Value(value),
            Err(error) => {
                if error.diagnostic().is_none_or(|diagnostic| {
                    !matches!(
                        diagnostic.code(),
                        DiagnosticCode::Arithmetic
                            | DiagnosticCode::Bounds
                            | DiagnosticCode::Initialization
                            | DiagnosticCode::ResourceExhaustion
                    )
                }) {
                    context.reason = CompositionFailure::Admission;
                    return Err(context);
                }
                CompositionOutcome::Trap(error.to_string())
            }
        };
        if actual != case.expected {
            context.reason = CompositionFailure::Obligation;
            context.observed = digest(&actual).ok();
            return Err(context);
        }
    }
    Ok(())
}
