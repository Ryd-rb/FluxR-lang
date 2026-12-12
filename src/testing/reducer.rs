//! Deterministic, bounded reduction of checked, host-authorized local replays.
//!
//! Events are ordered independent checked invocations, not external deliveries.
//! `callbacks` counts invocation boundaries; a trusted local comparator may model
//! an injected callback defect. No native spans or host services are admitted.
//! The comparator is trusted Rust supplied by the host, never replay data. It
//! must be deterministic and cooperative: deadlines are checked between calls
//! and cannot preempt arbitrary Rust, blocking I/O, or a stuck comparator.
use super::{Generator, HarnessError, UniqueJson, error, scalar_candidates};
use crate::structured::{
    Invocation, Limits, Module, SourceDocument, Value, Workspace,
    diagnostics::{DiagnosticRequest, MAX_JSON_BYTES, diagnose_source},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    io::Write,
    sync::Arc,
    time::{Duration, Instant},
};

pub const FORMAT: &str = "fluxr-counterexample-v1";
pub const MAX_REPLAY_BYTES: usize = 1024 * 1024;
const MAX_EVENTS: usize = 256;
const MAX_CELLS: usize = 65_536;
const MAX_REPLAYS: usize = 4096;
const MAX_FUEL_WORK: u128 = 1_000_000_000;
const MAX_CELL_WORK: u128 = 268_435_456;

fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn encode_bounded(value: &impl Serialize) -> Result<String, HarnessError> {
    struct Bounded(Vec<u8>);
    impl Write for Bounded {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            if self.0.len().saturating_add(bytes.len()) > MAX_REPLAY_BYTES {
                return Err(std::io::Error::other("replay output byte cap"));
            }
            self.0.extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut output = Bounded(Vec::new());
    serde_json::to_writer(&mut output, value).map_err(|e| error(e.to_string()))?;
    String::from_utf8(output.0).map_err(|e| error(e.to_string()))
}

fn value_cells<'a>(
    values: impl Iterator<Item = &'a Value>,
    cells: &mut usize,
) -> Result<(), HarnessError> {
    let mut pending = Vec::new();
    for value in values {
        if cells.saturating_add(pending.len()) >= MAX_CELLS {
            return Err(error("replay depth/cell cap"));
        }
        pending.push((value, 0));
    }
    while let Some((v, depth)) = pending.pop() {
        *cells += 1;
        if *cells > MAX_CELLS || depth > 16 {
            return Err(error("replay depth/cell cap"));
        }
        let children = match v {
            Value::List(v) => v.len(),
            Value::Record(v) => v.len(),
            Value::Variant(_, Some(_)) => 1,
            _ => 0,
        };
        if cells.saturating_add(pending.len()).saturating_add(children) > MAX_CELLS {
            return Err(error("replay depth/cell cap"));
        }
        match v {
            Value::List(v) => pending.extend(v.iter().map(|v| (v, depth + 1))),
            Value::Record(v) => pending.extend(v.iter().map(|v| (v, depth + 1))),
            Value::Variant(_, Some(v)) => pending.push((v, depth + 1)),
            _ => {}
        }
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReplaySource {
    pub document: String,
    pub source: String,
    pub sha256: String,
}
impl ReplaySource {
    pub fn new(document: impl Into<String>, source: impl Into<String>) -> Self {
        let source = source.into();
        Self {
            document: document.into(),
            sha256: digest(source.as_bytes()),
            source,
        }
    }
}

/// This first replay format executes only the portable checked interpreter.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReplayTarget {
    pub host: String,
    pub route: ReplayRoute,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReplayRoute {
    Portable,
}
impl ReplayTarget {
    pub fn current() -> Self {
        Self {
            host: format!("{}-{}", std::env::consts::ARCH, std::env::consts::OS),
            route: ReplayRoute::Portable,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureCategory {
    Value,
    FailureOrder,
    CallbackCount,
    EventOrder,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReplayEvent {
    pub arguments: Vec<Value>,
    pub inputs: Vec<Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReplayCase {
    pub format: String,
    pub source: ReplaySource,
    pub target: ReplayTarget,
    /// Host-defined implementation/defect version, checked against a separate grant.
    pub comparator: String,
    pub export: String,
    pub arguments: Vec<Value>,
    pub inputs: Vec<Value>,
    pub events: Vec<ReplayEvent>,
    pub limits: Limits,
    pub failure: FailureCategory,
}
impl ReplayCase {
    pub fn to_json(&self) -> Result<String, HarnessError> {
        self.validate()?;
        encode_bounded(self)
    }
    /// Strict bounded JSON, including duplicate-key rejection at every level.
    /// A digest is an exact byte reference, not authorization or authentication.
    pub fn from_json(json: &str, expected_sha256: &str) -> Result<Self, HarnessError> {
        if json.len() > MAX_REPLAY_BYTES || digest(json.as_bytes()) != expected_sha256 {
            return Err(error("replay byte cap or digest mismatch"));
        }
        let mut decoder = serde_json::Deserializer::from_str(json);
        let json = UniqueJson::deserialize(&mut decoder).map_err(|e| error(e.to_string()))?;
        decoder.end().map_err(|e| error(e.to_string()))?;
        let case: Self = serde_json::from_value(json.0).map_err(|e| error(e.to_string()))?;
        case.validate()?;
        Ok(case)
    }
    fn validate(&self) -> Result<(), HarnessError> {
        if self.format != FORMAT
            || self.source.source.len() > 262_144
            || self.source.document.len() > 256
            || digest(self.source.source.as_bytes()) != self.source.sha256
            || !super::text_valid(&self.export, 256)
            || !super::text_valid(&self.comparator, 256)
            || self.target.host.len() > 256
            || self.events.len() > MAX_EVENTS
            || self.limits.instructions > 1_000_000
            || self.limits.cells > 262_144
            || self.limits.frames > 256
        {
            return Err(error("invalid replay identity, shape, or limits"));
        }
        let mut cells = 0;
        for event in std::iter::once((&self.arguments, &self.inputs))
            .chain(self.events.iter().map(|e| (&e.arguments, &e.inputs)))
        {
            if event.0.len() > 64 || event.1.len() > 64 {
                return Err(error("replay argument cap"));
            }
            value_cells(event.0.iter().chain(event.1), &mut cells)?;
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Outcome {
    Value { value: Value },
    Error { code: String, message: String },
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Observation {
    pub outcomes: Vec<Outcome>,
    pub callbacks: u64,
}
fn admit_outcome(outcome: &Outcome, cells: &mut usize) -> Result<(), HarnessError> {
    match outcome {
        Outcome::Value { value } => value_cells(std::iter::once(value), cells),
        Outcome::Error { code, message } if code.len() <= 64 && message.len() <= 4096 => Ok(()),
        _ => Err(error("observation error byte cap")),
    }
}
fn admit_observation(observation: &Observation) -> Result<(), HarnessError> {
    if observation.outcomes.len() > MAX_EVENTS + 1 {
        return Err(error("observation outcome cap"));
    }
    let mut cells = 0;
    for outcome in &observation.outcomes {
        admit_outcome(outcome, &mut cells)?;
    }
    encode_bounded(observation)?;
    Ok(())
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Comparison {
    pub reference: Observation,
    pub candidate: Observation,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SandboxStop {
    Timeout,
    Budget,
}

/// Grant identity is supplied separately from replay data. Native code and host
/// services are never connected. The closure is a deterministic local test
/// double; this is not containment for arbitrary native code or hostile hosts.
pub struct CheckedSandbox<F> {
    module: Module,
    source: ReplaySource,
    target: ReplayTarget,
    comparator: String,
    export: String,
    ceiling: Limits,
    failure: FailureCategory,
    compare: F,
}
impl<F> CheckedSandbox<F>
where
    F: FnMut(&ReplayCase, &Observation) -> Result<Observation, SandboxStop>,
{
    pub fn authorize(
        case: &ReplayCase,
        target_grant: &ReplayTarget,
        comparator_grant: &str,
        compare: F,
    ) -> Result<Self, HarnessError> {
        case.to_json()?;
        if &case.target != target_grant
            || *target_grant != ReplayTarget::current()
            || case.comparator != comparator_grant
        {
            return Err(error("replay target/comparator is not host-authorized"));
        }
        let report = diagnose_source(DiagnosticRequest {
            document: &case.source.document,
            source: &case.source.source,
            expected_revision: Some(&case.source.sha256),
            max_json_bytes: MAX_JSON_BYTES,
        })
        .map_err(error)?;
        if report.status != "checked" {
            return Err(error("replay source was not checked"));
        }
        let document = SourceDocument::parse_named(&case.source.document, &case.source.source)
            .map_err(|e| error(e.to_string()))?;
        if document.has_native_items() {
            return Err(error("replay cannot execute native source spans"));
        }
        let module = document.compile().map_err(|e| error(e.to_string()))?;
        if !module
            .host_requirements()
            .map_err(|e| error(e.to_string()))?
            .is_empty()
        {
            return Err(error("replay cannot supply native host services"));
        }
        if !module.export_signatures().contains_key(&case.export) {
            return Err(error("unknown replay export"));
        }
        Ok(Self {
            module,
            source: case.source.clone(),
            target: target_grant.clone(),
            comparator: comparator_grant.into(),
            export: case.export.clone(),
            ceiling: case.limits,
            failure: case.failure,
            compare,
        })
    }
    fn admit(&self, case: &ReplayCase) -> Result<(), HarnessError> {
        case.to_json()?;
        if case.source != self.source
            || case.target != self.target
            || case.comparator != self.comparator
            || case.export != self.export
            || case.failure != self.failure
            || case.limits.instructions > self.ceiling.instructions
            || case.limits.cells > self.ceiling.cells
            || case.limits.frames > self.ceiling.frames
        {
            return Err(error("replay differs from checked sandbox grant"));
        }
        Ok(())
    }
    /// One exact comparison. Callers must bound the number of repeated calls.
    pub fn replay(
        &mut self,
        case: &ReplayCase,
    ) -> Result<Result<Comparison, SandboxStop>, HarnessError> {
        self.admit(case)?;
        if work(case, 1).0 > MAX_FUEL_WORK || work(case, 1).1 > MAX_CELL_WORK {
            return Err(error("replay aggregate resource cap"));
        }
        let mut reference = Observation {
            outcomes: Vec::new(),
            callbacks: 0,
        };
        let mut reference_cells = 0;
        let mut workspace = Workspace::default();
        for (arguments, inputs) in std::iter::once((&case.arguments, &case.inputs))
            .chain(case.events.iter().map(|e| (&e.arguments, &e.inputs)))
        {
            let result = self.module.run_portable_with(
                Invocation {
                    export: &case.export,
                    arguments,
                    inputs,
                    limits: case.limits,
                },
                &mut workspace,
            );
            reference.callbacks += 1;
            let outcome = match result {
                Ok(value) => Outcome::Value { value },
                Err(e) => Outcome::Error {
                    code: e
                        .diagnostic()
                        .map_or("checked", |d| d.code().as_str())
                        .into(),
                    message: e.to_string(),
                },
            };
            admit_outcome(&outcome, &mut reference_cells)?;
            reference.outcomes.push(outcome);
        }
        admit_observation(&reference)?;
        let candidate = match (self.compare)(case, &reference) {
            Ok(c) => c,
            Err(stop) => return Ok(Err(stop)),
        };
        // Bound trusted comparator output too, before retaining it or cloning.
        admit_observation(&candidate)?;
        Ok(Ok(Comparison {
            reference,
            candidate,
        }))
    }
}

fn work(case: &ReplayCase, replays: usize) -> (u128, u128) {
    let calls = (1 + case.events.len()) as u128 * replays as u128;
    (
        calls * case.limits.instructions as u128,
        calls * case.limits.cells as u128,
    )
}

#[derive(Clone, Debug)]
pub struct ReductionOptions {
    /// Includes both baseline confirmations and two observations per proposal.
    pub max_replays: usize,
    pub max_duration: Duration,
}
impl Default for ReductionOptions {
    fn default() -> Self {
        Self {
            max_replays: 256,
            max_duration: Duration::from_secs(2),
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StopReason {
    LocalMinimum,
    ReplayBudget,
    Deadline,
    Flaky,
    ComparatorTimeout,
    ComparatorBudget,
    NoMismatch,
}
#[derive(Clone, Debug, Serialize)]
pub struct ReplayReference {
    pub sha256: String,
    pub json: String,
}
#[derive(Clone, Debug, Serialize)]
pub struct CompactMismatch {
    pub category: FailureCategory,
    pub index: Option<usize>,
    pub reference: Option<OutcomeSummary>,
    pub candidate: Option<OutcomeSummary>,
    pub reference_callbacks: u64,
    pub candidate_callbacks: u64,
}
#[derive(Clone, Debug, Serialize)]
pub struct OutcomeSummary {
    pub sha256: String,
    pub bytes: usize,
    /// UTF-8 prefix of canonical JSON, at most 192 bytes; may be incomplete JSON.
    pub excerpt: String,
}
fn summarize(outcome: &Outcome) -> OutcomeSummary {
    let json = encode_bounded(outcome).expect("observation already admitted");
    let mut end = json.len().min(192);
    while !json.is_char_boundary(end) {
        end -= 1;
    }
    OutcomeSummary {
        sha256: digest(json.as_bytes()),
        bytes: json.len(),
        excerpt: json[..end].into(),
    }
}
#[derive(Clone, Debug, Serialize)]
pub struct ReductionReport {
    pub minimized: ReplayCase,
    pub replay: ReplayReference,
    pub mismatch: Option<CompactMismatch>,
    pub original_bytes: usize,
    pub reduced_bytes: usize,
    pub replays: usize,
    pub duration_micros: u64,
    pub stop: StopReason,
    /// Only a fixed point of the documented single-step reductions, never a
    /// global minimum or proof of determinism beyond the sampled confirmations.
    pub locally_minimal: bool,
}

fn mismatch(c: &Comparison) -> Option<CompactMismatch> {
    let index = c
        .reference
        .outcomes
        .iter()
        .zip(&c.candidate.outcomes)
        .position(|(a, b)| a != b);
    let category = if c.reference.callbacks != c.candidate.callbacks {
        FailureCategory::CallbackCount
    } else if let Some(i) = index {
        if matches!(
            (&c.reference.outcomes[i], &c.candidate.outcomes[i]),
            (Outcome::Value { .. }, Outcome::Value { .. })
        ) {
            FailureCategory::Value
        } else {
            FailureCategory::FailureOrder
        }
    } else if c.reference.outcomes.len() != c.candidate.outcomes.len() {
        FailureCategory::EventOrder
    } else {
        return None;
    };
    Some(CompactMismatch {
        category,
        index,
        reference: index.map(|i| summarize(&c.reference.outcomes[i])),
        candidate: index.map(|i| summarize(&c.candidate.outcomes[i])),
        reference_callbacks: c.reference.callbacks,
        candidate_callbacks: c.candidate.callbacks,
    })
}

/// Trap pairs and existing resource failures are frozen, so shrinking cannot
/// substitute an unrelated trap or manufacture a resource mismatch.
#[derive(PartialEq, Eq)]
struct Signature {
    category: FailureCategory,
    callback_delta: i128,
    first_sides: (Option<TrapKind>, Option<TrapKind>),
    reference_traps: Vec<TrapKind>,
    candidate_traps: Vec<TrapKind>,
}
#[derive(PartialEq, Eq)]
enum TrapKind {
    Value,
    Error(String, String),
}
fn trap(outcome: &Outcome) -> TrapKind {
    match outcome {
        Outcome::Value { .. } => TrapKind::Value,
        Outcome::Error { code, message } => TrapKind::Error(code.clone(), message.clone()),
    }
}
fn signature(c: &Comparison) -> Option<Signature> {
    let m = mismatch(c)?;
    let errors = |o: &Observation| {
        o.outcomes
            .iter()
            .filter(|o| matches!(o, Outcome::Error { .. }))
            .map(trap)
            .collect()
    };
    Some(Signature {
        category: m.category,
        callback_delta: c.candidate.callbacks as i128 - c.reference.callbacks as i128,
        first_sides: (
            m.index.map(|i| trap(&c.reference.outcomes[i])),
            m.index.map(|i| trap(&c.candidate.outcomes[i])),
        ),
        reference_traps: errors(&c.reference),
        candidate_traps: errors(&c.candidate),
    })
}

struct Runner<'a, F> {
    sandbox: &'a mut CheckedSandbox<F>,
    options: &'a ReductionOptions,
    start: Instant,
    replays: usize,
}
impl<F> Runner<'_, F>
where
    F: FnMut(&ReplayCase, &Observation) -> Result<Observation, SandboxStop>,
{
    fn stable(
        &mut self,
        case: &ReplayCase,
    ) -> Result<Result<Comparison, StopReason>, HarnessError> {
        let mut first = None;
        for _ in 0..2 {
            if self.start.elapsed() >= self.options.max_duration {
                return Ok(Err(StopReason::Deadline));
            }
            if self.replays >= self.options.max_replays {
                return Ok(Err(StopReason::ReplayBudget));
            }
            self.replays += 1;
            let current = match self.sandbox.replay(case)? {
                Ok(c) => c,
                Err(SandboxStop::Timeout) => return Ok(Err(StopReason::ComparatorTimeout)),
                Err(SandboxStop::Budget) => return Ok(Err(StopReason::ComparatorBudget)),
            };
            if self.start.elapsed() >= self.options.max_duration {
                return Ok(Err(StopReason::Deadline));
            }
            if let Some(previous) = &first {
                if previous != &current {
                    return Ok(Err(StopReason::Flaky));
                }
            } else {
                first = Some(current);
            }
        }
        Ok(Ok(first.expect("two confirmations")))
    }
}

/// Restart after every accepted step. Order: contiguous event deletion (largest
/// chunk, left to right, then halving); root arguments/inputs and event values
/// in order (flat-list chunk deletion, then scalar zero/midpoint); instruction,
/// cell and frame budgets (zero, midpoint). Scalars reuse the property shrinker.
/// F32 words, records and variants are opaque and keep their exact bits.
/// Source, host target, export and comparator pins never shrink. A proposal is
/// retained only after two byte-exact observations with the original category
/// and trap signature. On interruption the last confirmed case is returned.
pub fn reduce<F>(
    sandbox: &mut CheckedSandbox<F>,
    original: &ReplayCase,
    options: &ReductionOptions,
) -> Result<ReductionReport, HarnessError>
where
    F: FnMut(&ReplayCase, &Observation) -> Result<Observation, SandboxStop>,
{
    let start = Instant::now();
    let original_bytes = original.to_json()?.len();
    sandbox.admit(original)?;
    let (fuel, cells) = work(original, options.max_replays);
    if options.max_replays > MAX_REPLAYS
        || options.max_duration > Duration::from_secs(60)
        || fuel > MAX_FUEL_WORK
        || cells > MAX_CELL_WORK
        || (1 + original.events.len()) * options.max_replays > 65_536
    {
        return Err(error("reduction aggregate work or duration cap"));
    }
    let mut runner = Runner {
        sandbox,
        options,
        start,
        replays: 0,
    };
    let mut current = original.clone();
    let mut observed = None;
    let stop = match runner.stable(&current)? {
        Err(stop) => stop,
        Ok(baseline) => {
            let wanted = signature(&baseline);
            if wanted
                .as_ref()
                .is_none_or(|s| s.category != original.failure)
            {
                StopReason::NoMismatch
            } else {
                observed = Some(baseline);
                'search: loop {
                    let mut accepted = false;
                    let mut stopped = None;
                    let origin = current.clone();
                    visit_candidates(&origin, &mut |proposal| match runner.stable(&proposal)? {
                        Err(reason) => {
                            stopped = Some(reason);
                            Ok(true)
                        }
                        Ok(comparison) if signature(&comparison) == wanted => {
                            observed = Some(comparison);
                            current = proposal;
                            accepted = true;
                            Ok(true)
                        }
                        Ok(_) => Ok(false),
                    })?;
                    if let Some(reason) = stopped {
                        break 'search reason;
                    }
                    if !accepted {
                        break 'search StopReason::LocalMinimum;
                    }
                }
            }
        }
    };
    let json = current.to_json()?;
    Ok(ReductionReport {
        reduced_bytes: json.len(),
        replay: ReplayReference {
            sha256: digest(json.as_bytes()),
            json,
        },
        mismatch: observed.as_ref().and_then(mismatch),
        minimized: current,
        original_bytes,
        replays: runner.replays,
        duration_micros: start.elapsed().as_micros().min(u64::MAX as u128) as u64,
        stop,
        locally_minimal: stop == StopReason::LocalMinimum,
    })
}

fn chunks(
    length: usize,
    mut visit: impl FnMut(usize, usize) -> Result<bool, HarnessError>,
) -> Result<bool, HarnessError> {
    let mut chunk = length;
    while chunk > 0 {
        for offset in 0..=length - chunk {
            if visit(offset, chunk)? {
                return Ok(true);
            }
        }
        chunk /= 2;
    }
    Ok(false)
}
fn scalars(value: &Value) -> Vec<Value> {
    let generator = match value {
        Value::Bool(_) => Generator::Bool {},
        Value::I64(_) => Generator::I64 {
            min: i64::MIN,
            max: i64::MAX,
        },
        Value::U64(_) => Generator::U64 {
            min: 0,
            max: u64::MAX,
        },
        _ => return vec![],
    };
    scalar_candidates(value, &generator)
        .into_iter()
        .filter(|v| v != value)
        .collect()
}
fn values(
    value: &Value,
    mut visit: impl FnMut(Value) -> Result<bool, HarnessError>,
) -> Result<bool, HarnessError> {
    if let Value::List(items) = value {
        if chunks(items.len(), |offset, chunk| {
            let mut v = items.as_ref().clone();
            v.drain(offset..offset + chunk);
            visit(Value::List(Arc::new(v)))
        })? {
            return Ok(true);
        }
        for (index, item) in items.iter().enumerate() {
            for candidate in scalars(item) {
                let mut v = items.as_ref().clone();
                v[index] = candidate;
                if visit(Value::List(Arc::new(v)))? {
                    return Ok(true);
                }
            }
        }
    } else {
        for candidate in scalars(value) {
            if visit(candidate)? {
                return Ok(true);
            }
        }
    }
    Ok(false)
}
fn visit_candidates(
    case: &ReplayCase,
    visit: &mut impl FnMut(ReplayCase) -> Result<bool, HarnessError>,
) -> Result<(), HarnessError> {
    if chunks(case.events.len(), |offset, chunk| {
        let mut proposal = case.clone();
        proposal.events.drain(offset..offset + chunk);
        visit(proposal)
    })? {
        return Ok(());
    }
    for event in 0..=case.events.len() {
        for inputs in [false, true] {
            let group = if event == 0 {
                if inputs {
                    &case.inputs
                } else {
                    &case.arguments
                }
            } else if inputs {
                &case.events[event - 1].inputs
            } else {
                &case.events[event - 1].arguments
            };
            for (index, value) in group.iter().enumerate() {
                if values(value, |value| {
                    let mut proposal = case.clone();
                    let group = if event == 0 {
                        if inputs {
                            &mut proposal.inputs
                        } else {
                            &mut proposal.arguments
                        }
                    } else if inputs {
                        &mut proposal.events[event - 1].inputs
                    } else {
                        &mut proposal.events[event - 1].arguments
                    };
                    group[index] = value;
                    visit(proposal)
                })? {
                    return Ok(());
                }
            }
        }
    }
    for index in 0..3 {
        let value = match index {
            0 => case.limits.instructions,
            1 => case.limits.cells as u64,
            _ => case.limits.frames as u64,
        };
        for candidate in [0, value / 2] {
            if candidate == value {
                continue;
            }
            let mut proposal = case.clone();
            match index {
                0 => proposal.limits.instructions = candidate,
                1 => proposal.limits.cells = candidate as usize,
                _ => proposal.limits.frames = candidate as usize,
            }
            if visit(proposal)? {
                return Ok(());
            }
        }
    }
    Ok(())
}
