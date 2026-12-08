//! Owner-local, bounded observation contract. Never authoritative runtime state.
use super::Context;
use crate::runtime::ModulePin;
use crate::structured::diagnostics::{DiagnosticCode, SourceLocation};
use crate::structured::{Attribution, ExecutionRoute, FallbackReason};
use serde::Serialize;
use std::{
    collections::VecDeque,
    io::{self, Write},
    sync::Arc,
};

pub const SCHEMA: &str = "fluxr-task-observability-v1";
pub const MAX_EVENTS: usize = 1024;
pub const MAX_IDENTITY_BYTES: usize = 64 * 1024;
pub const MAX_REPORT_BYTES: usize = 512 * 1024;
pub const LATENCY_UPPER_NS: [u64; 8] = [
    1_000, 5_000, 20_000, 100_000, 500_000, 2_000_000, 10_000_000, 50_000_000,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Admission,
    QueueWait,
    ParseCheck,
    Preparation,
    StepExecution,
    NativeServiceWait,
    Publication,
    FirstSimulationFrame,
    FirstRenderFrame,
}
impl Phase {
    pub const ALL: [Self; 9] = [
        Self::Admission,
        Self::QueueWait,
        Self::ParseCheck,
        Self::Preparation,
        Self::StepExecution,
        Self::NativeServiceWait,
        Self::Publication,
        Self::FirstSimulationFrame,
        Self::FirstRenderFrame,
    ];
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Success,
    Failure,
    Rejected,
    Cancelled,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Unavailable {
    Absent,
    Unsupported,
    ClockRegression,
    CrossClock,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "status", content = "value", rename_all = "snake_case")]
pub enum Measurement {
    Measured(#[serde(with = "super::control::counter")] u64),
    Unavailable(Unavailable),
}

/// One recorder owns one immutable clock domain. No API subtracts foreign stamps.
pub trait Clock: Send {
    fn domain(&self) -> &str;
    fn now_ns(&self) -> Option<u64>;
}
pub struct MonotonicClock {
    domain: String,
    #[cfg(not(target_arch = "wasm32"))]
    origin: std::time::Instant,
}
impl MonotonicClock {
    pub fn new(domain: String) -> Self {
        Self {
            domain,
            #[cfg(not(target_arch = "wasm32"))]
            origin: std::time::Instant::now(),
        }
    }
}
impl Clock for MonotonicClock {
    fn domain(&self) -> &str {
        &self.domain
    }
    fn now_ns(&self) -> Option<u64> {
        #[cfg(not(target_arch = "wasm32"))]
        {
            u64::try_from(self.origin.elapsed().as_nanos()).ok()
        }
        #[cfg(target_arch = "wasm32")]
        {
            None
        }
    }
}
#[derive(Clone, Debug, Serialize)]
pub struct Identity {
    pub module: Option<ModulePin>,
    pub source_sha256: Option<String>,
    pub export: String,
    pub interface_sha256: Option<String>,
    pub context: Option<Context>,
}
impl Identity {
    pub fn bounded(self) -> Result<Arc<Self>, &'static str> {
        bounded_json(&self, MAX_IDENTITY_BYTES)
            .map_err(|_| "telemetry identity exceeds byte limit")?;
        // Clone into compact owner storage: encoded length alone cannot bound
        // caller-controlled spare String/Vec capacity retained by an Arc.
        Ok(Arc::new(self.clone()))
    }
}
#[derive(Clone, Debug, Serialize)]
pub struct DiagnosticRef {
    pub code: DiagnosticCode,
    pub primary: Option<SourceLocation>,
}
impl DiagnosticRef {
    pub fn checked(error: &crate::Error) -> Option<Self> {
        error.diagnostic().map(|d| Self {
            code: d.code(),
            primary: d.primary().cloned(),
        })
    }
}
#[derive(Clone, Debug, Serialize)]
pub struct Event {
    #[serde(with = "super::control::counter")]
    pub sequence: u64,
    pub timestamp: Measurement,
    pub duration: Measurement,
    pub identity: Arc<Identity>,
    pub phase: Phase,
    pub outcome: Outcome,
    pub attribution: Option<Attribution>,
    pub diagnostic: Option<DiagnosticRef>,
}
#[derive(Clone, Debug, Default, Serialize)]
pub struct PhaseSummary {
    pub events: u64,
    pub failures: u64,
    pub duration_samples: u64,
    pub latency_histogram: [u64; 9],
}
#[derive(Serialize)]
pub struct Summary {
    /// Portable, AOT, scalar, typed JIT, precompiled scan; attempted tiers are
    /// excluded. These counters count final evaluator entries, including traps.
    pub producing_routes: [u64; 5],
    pub route_order: [ExecutionRoute; 5],
    pub fallback_counts: [u64; 6],
    pub fallback_order: [FallbackReason; 6],
    pub phases: [PhaseSummary; 9],
    pub phase_order: [Phase; 9],
    pub latency_upper_ns: [u64; 8],
    pub native_attempts: u64,
    pub native_attempt_duration_samples: u64,
    pub disabled: bool,
    pub sample_every: u32,
    pub sampled_out: u64,
    pub dropped: u64,
    pub oversize: u64,
}
#[derive(Serialize)]
pub struct Page<'a> {
    pub schema: &'static str,
    pub build_identity: &'a str,
    pub clock_domain: &'a str,
    pub native_attempt_clock: &'static str,
    pub timestamp_basis: &'static str,
    pub unit: &'static str,
    pub events: Vec<&'a Event>,
    #[serde(with = "super::control::counter")]
    pub next_cursor: u64,
    pub cursor_gap: bool,
    pub summary: &'a Summary,
}
#[derive(Clone, Copy)]
pub struct Stamp {
    owner: u64,
    ns: Option<u64>,
}
static NEXT_OWNER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
pub struct Recorder {
    owner: u64,
    clock: Box<dyn Clock>,
    build_identity: String,
    capacity: usize,
    sequence: u64,
    events: VecDeque<Event>,
    summary: Summary,
}
impl Recorder {
    pub fn new(
        clock: Box<dyn Clock>,
        build_identity: String,
        capacity: usize,
        sample_every: u32,
    ) -> Result<Self, &'static str> {
        if capacity > MAX_EVENTS || build_identity.len() > 256 || clock.domain().len() > 256 {
            return Err("telemetry configuration exceeds bounds");
        }
        let owner = NEXT_OWNER
            .try_update(
                std::sync::atomic::Ordering::Relaxed,
                std::sync::atomic::Ordering::Relaxed,
                |n| n.checked_add(1),
            )
            .map_err(|_| "clock owner IDs exhausted")?;
        Ok(Self {
            owner,
            clock,
            build_identity,
            capacity,
            sequence: 0,
            events: VecDeque::with_capacity(capacity),
            summary: Summary {
                producing_routes: [0; 5],
                route_order: [
                    ExecutionRoute::Portable,
                    ExecutionRoute::AheadOfTime,
                    ExecutionRoute::NativeScalar,
                    ExecutionRoute::TypedJit,
                    ExecutionRoute::PrecompiledScan,
                ],
                fallback_counts: [0; 6],
                fallback_order: [
                    FallbackReason::FeatureDisabled,
                    FallbackReason::PlatformUnsupported,
                    FallbackReason::PreparationUnavailableUnclassified,
                    FallbackReason::InvocationDeclinedUnclassified,
                    FallbackReason::HostEffectsForcedPortable,
                    FallbackReason::InvocationRejected,
                ],
                phases: std::array::from_fn(|_| PhaseSummary::default()),
                phase_order: Phase::ALL,
                latency_upper_ns: LATENCY_UPPER_NS,
                native_attempts: 0,
                native_attempt_duration_samples: 0,
                disabled: sample_every == 0,
                sample_every,
                sampled_out: 0,
                dropped: 0,
                oversize: 0,
            },
        })
    }
    pub fn enabled(&self) -> bool {
        !self.summary.disabled
    }
    pub fn stamp(&self) -> Option<Stamp> {
        self.enabled().then(|| Stamp {
            owner: self.owner,
            ns: self.clock.now_ns(),
        })
    }
    /// Losing a payload is observable but cannot reject gameplay execution.
    pub fn reject_payload(&mut self) {
        if !self.enabled() {
            return;
        }
        self.sequence = self.sequence.saturating_add(1);
        self.summary.oversize = self.summary.oversize.saturating_add(1);
        self.summary.dropped = self.summary.dropped.saturating_add(1);
    }
    /// Phase hook for publishers/renderers/services. Only subtract stamps from
    /// this recorder; foreign clocks must be reported with CrossClock instead.
    pub fn finish(
        &mut self,
        identity: Arc<Identity>,
        phase: Phase,
        start: Option<Stamp>,
        outcome: Outcome,
        attribution: Option<Attribution>,
        diagnostic: Option<DiagnosticRef>,
    ) {
        if !self.enabled() {
            return;
        }
        let end = self.clock.now_ns();
        let duration = match (start, end) {
            (None, _) => Measurement::Unavailable(Unavailable::Absent),
            (Some(start), _) if start.owner != self.owner => {
                Measurement::Unavailable(Unavailable::CrossClock)
            }
            (
                Some(Stamp {
                    ns: Some(start), ..
                }),
                Some(end),
            ) => end
                .checked_sub(start)
                .map(Measurement::Measured)
                .unwrap_or(Measurement::Unavailable(Unavailable::ClockRegression)),
            _ => Measurement::Unavailable(Unavailable::Unsupported),
        };
        self.record(
            identity,
            phase,
            end.map(Measurement::Measured)
                .unwrap_or(Measurement::Unavailable(Unavailable::Unsupported)),
            duration,
            outcome,
            attribution,
            diagnostic,
        );
    }
    #[allow(clippy::too_many_arguments)]
    pub fn record(
        &mut self,
        identity: Arc<Identity>,
        phase: Phase,
        timestamp: Measurement,
        duration: Measurement,
        outcome: Outcome,
        attribution: Option<Attribution>,
        diagnostic: Option<DiagnosticRef>,
    ) {
        if !self.enabled() {
            return;
        }
        // Saturation stops recording rather than reusing a cursor.
        let Some(sequence) = self.sequence.checked_add(1) else {
            self.summary.dropped = self.summary.dropped.saturating_add(1);
            return;
        };
        self.sequence = sequence;
        if (sequence - 1) % u64::from(self.summary.sample_every) != 0 {
            self.summary.sampled_out = self.summary.sampled_out.saturating_add(1);
            return;
        }
        let mut event = Event {
            sequence,
            timestamp,
            duration,
            identity,
            phase,
            outcome,
            attribution,
            diagnostic,
        };
        // Includes untrusted hook payloads, with bounded temporary allocation.
        if bounded_json(&event, MAX_IDENTITY_BYTES + 2048).is_err() {
            self.summary.oversize = self.summary.oversize.saturating_add(1);
            self.summary.dropped = self.summary.dropped.saturating_add(1);
            return;
        }
        // Hooks can construct Arc<Identity> directly, bypassing bounded().
        // Retain compact copies of all variable-size payloads, including the
        // source identity behind a diagnostic's otherwise shallow Arc clone.
        event.identity = Arc::new((*event.identity).clone());
        if let Some(location) = event.diagnostic.as_mut().and_then(|d| d.primary.as_mut()) {
            location.source = Arc::new((*location.source).clone());
        }
        let p = &mut self.summary.phases[phase as usize];
        p.events = p.events.saturating_add(1);
        p.failures = p
            .failures
            .saturating_add(u64::from(outcome != Outcome::Success));
        if let Measurement::Measured(ns) = duration {
            p.duration_samples = p.duration_samples.saturating_add(1);
            let bucket = LATENCY_UPPER_NS.partition_point(|upper| *upper < ns);
            p.latency_histogram[bucket] = p.latency_histogram[bucket].saturating_add(1);
        }
        if let Some(a) = attribution {
            if let Some(reason) = a.fallback {
                let index = self
                    .summary
                    .fallback_order
                    .iter()
                    .position(|r| *r == reason)
                    .expect("closed reason vocabulary");
                self.summary.fallback_counts[index] =
                    self.summary.fallback_counts[index].saturating_add(1);
            }
            if let Some(route) = a.route {
                let index = match route {
                    ExecutionRoute::Portable => 0,
                    ExecutionRoute::AheadOfTime => 1,
                    ExecutionRoute::NativeScalar => 2,
                    ExecutionRoute::TypedJit => 3,
                    ExecutionRoute::PrecompiledScan => 4,
                };
                self.summary.producing_routes[index] =
                    self.summary.producing_routes[index].saturating_add(1);
            }
            self.summary.native_attempts = self
                .summary
                .native_attempts
                .saturating_add(u64::from(a.native_attempts));
            self.summary.native_attempt_duration_samples = self
                .summary
                .native_attempt_duration_samples
                .saturating_add(u64::from(a.native_attempt_ns.is_some()));
        }
        if self.capacity == 0 {
            self.summary.dropped = self.summary.dropped.saturating_add(1);
            return;
        }
        if self.events.len() == self.capacity {
            self.events.pop_front();
            self.summary.dropped = self.summary.dropped.saturating_add(1);
        }
        self.events.push_back(event);
    }
    pub fn summary(&self) -> &Summary {
        &self.summary
    }
    /// At most 4 events (each bounded), leaving room for JSON escaping and
    /// summaries below the protocol's 512 KiB result ceiling.
    pub fn recent(&self, after: u64, limit: usize) -> Page<'_> {
        let events: Vec<_> = self
            .events
            .iter()
            .filter(|e| e.sequence > after)
            .take(limit.clamp(1, 4))
            .collect();
        let next_cursor = events
            .last()
            .map_or(self.sequence.max(after), |e| e.sequence);
        let mut expected = after.saturating_add(1);
        let mut gap = after > self.sequence;
        for event in &events {
            gap |= event.sequence != expected;
            expected = event.sequence.saturating_add(1);
        }
        if events.is_empty() {
            gap |= after < self.sequence;
        }
        Page {
            schema: SCHEMA,
            build_identity: &self.build_identity,
            clock_domain: self.clock.domain(),
            native_attempt_clock: "std_instant_elapsed",
            timestamp_basis: "owner_origin_monotonic",
            unit: "nanoseconds",
            events,
            next_cursor,
            cursor_gap: gap,
            summary: &self.summary,
        }
    }
    pub fn inspect_json(&self, after: u64, limit: usize) -> io::Result<Vec<u8>> {
        bounded_json(&self.recent(after, limit), MAX_REPORT_BYTES)
    }
}
fn bounded_json(value: &impl Serialize, limit: usize) -> io::Result<Vec<u8>> {
    struct Bounded {
        bytes: Vec<u8>,
        limit: usize,
    }
    impl Write for Bounded {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            if self.bytes.len().saturating_add(bytes.len()) > self.limit {
                return Err(io::Error::other("observation exceeds limit"));
            }
            self.bytes.extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let mut out = Bounded {
        bytes: Vec::new(),
        limit,
    };
    serde_json::to_writer(&mut out, value)?;
    Ok(out.bytes)
}

impl super::Task {
    fn observation_identity(&self, context: &Context) -> Result<Arc<Identity>, &'static str> {
        Identity {
            module: Some(self.code_pin()),
            source_sha256: None,
            export: self.export().into(),
            interface_sha256: Some(self.interface_sha256().into()),
            context: Some(context.clone()),
        }
        .bounded()
    }
    pub fn begin_observed(
        &mut self,
        context: Context,
        input: super::Input,
        quantum: crate::structured::Limits,
        recorder: &mut Recorder,
    ) -> super::Result<super::StepWork> {
        if !recorder.enabled() {
            return self.begin(context, input, quantum);
        }
        let identity = self.observation_identity(&context);
        let start = recorder.stamp();
        let result = self.begin(context, input, quantum);
        if let Ok(identity) = identity {
            recorder.finish(
                identity,
                Phase::Admission,
                start,
                if result.is_ok() {
                    Outcome::Success
                } else {
                    Outcome::Rejected
                },
                None,
                result.as_ref().err().and_then(failure_diagnostic),
            );
        } else {
            recorder.reject_payload();
        }
        result
    }
    pub fn publish_observed<T>(
        &mut self,
        commit: super::StepCommit<T>,
        observed: &Context,
        recorder: &mut Recorder,
    ) -> super::Result<super::StepReceipt<T>> {
        if !recorder.enabled() {
            return self.publish(commit, observed);
        }
        // Identity names the attempted input, including stale publication.
        let identity = self.observation_identity(&commit.context);
        let start = recorder.stamp();
        let result = self.publish(commit, observed);
        let failure = match &result {
            Ok(receipt) => receipt.failure.as_ref(),
            Err(e) => Some(e),
        };
        if let Ok(identity) = identity {
            recorder.finish(
                identity,
                Phase::Publication,
                start,
                if failure.is_none() {
                    Outcome::Success
                } else {
                    Outcome::Failure
                },
                None,
                failure.and_then(failure_diagnostic),
            );
        } else {
            recorder.reject_payload();
        }
        result
    }
}
fn failure_diagnostic(failure: &super::Failure) -> Option<DiagnosticRef> {
    if let super::Failure::Checked(error) = failure {
        DiagnosticRef::checked(error)
    } else {
        None
    }
}
