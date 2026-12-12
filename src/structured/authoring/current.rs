//! Current-source body edits over AH1 and checked collaboration captures.
//! No operation here executes code or activates a candidate.
use super::*;
use crate::collaboration::{
    Change, CheckedChange, DeclarationKey, Edit, ProgramVersion, Rejection, Revision,
    VersionedCandidate, VersionedSnapshot,
};
use crate::structured::{SourceDocument, diagnostics::*};
use std::collections::BTreeMap;
mod completion;
pub use completion::CompletionRequest;

pub const PROFILE: &str = "fluxr-current-edits-v1";
pub const MAX_REPORT_BYTES: usize = 64 * 1024;
const MAX_PROPOSALS: usize = 1024;
type EditResult<T> = std::result::Result<T, EditFailure>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureKind {
    InvalidRequest,
    Syntax,
    Type,
    StaleIdentity,
    DependencyConflict,
    SourceConflict,
    UnsupportedEdit,
    PublicationConflict,
    Unresolved,
    Cancelled,
    OutputLimit,
    ResourceLimit,
}

/// Edit category plus the FLX-009 diagnostic schema. Conflict categories do not
/// pretend to be checked-language type errors. Missing locations remain absent.
#[derive(Clone, Debug, Serialize)]
pub struct EditFailure {
    pub kind: FailureKind,
    pub diagnostic: Diagnostic,
    pub required_operation: Option<&'static str>,
}
impl fmt::Display for EditFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}: {}", self.kind, self.diagnostic.render_human())
    }
}
impl std::error::Error for EditFailure {}
impl EditFailure {
    fn new(kind: FailureKind, message: impl fmt::Display) -> Self {
        let code = match kind {
            FailureKind::Syntax => DiagnosticCode::Syntax,
            FailureKind::ResourceLimit | FailureKind::OutputLimit => {
                DiagnosticCode::ResourceExhaustion
            }
            _ => DiagnosticCode::Check,
        };
        Self {
            kind,
            diagnostic: Diagnostic::new(code, &message.to_string()),
            required_operation: None,
        }
    }
    fn checked(error: crate::Error) -> Self {
        let diagnostic = error
            .diagnostic()
            .cloned()
            .unwrap_or_else(|| Diagnostic::new(DiagnosticCode::Check, &error.to_string()));
        let kind = if diagnostic.code() == DiagnosticCode::Syntax {
            FailureKind::Syntax
        } else {
            FailureKind::Type
        };
        Self {
            kind,
            diagnostic,
            required_operation: None,
        }
    }
    /// Translate a failed VersionedProgram activation at the host boundary.
    /// This does not retry, activate, rebase or confer publication authority.
    pub fn publication(error: &crate::Error) -> Self {
        Self::new(FailureKind::PublicationConflict, error)
    }
    fn unsupported() -> Self {
        Self {
            required_operation: Some("replace_declaration_or_rebuild_host"),
            ..Self::new(
                FailureKind::UnsupportedEdit,
                "edit must preserve signatures, schemas, native bytes, grants and its local-layout policy",
            )
        }
    }
    pub fn to_json_limited(&self, budget: usize) -> EditResult<String> {
        json_limited(self, budget)
    }
}
impl From<AuthoringError> for EditFailure {
    fn from(error: AuthoringError) -> Self {
        let kind = match error.kind {
            ErrorKind::Parse => FailureKind::Syntax,
            ErrorKind::Type => FailureKind::Type,
            ErrorKind::Stale | ErrorKind::AlreadyFilled => FailureKind::StaleIdentity,
            ErrorKind::Unresolved => FailureKind::Unresolved,
            ErrorKind::Cancelled => FailureKind::Cancelled,
            ErrorKind::OutputLimit => FailureKind::OutputLimit,
            ErrorKind::ResourceLimit => FailureKind::ResourceLimit,
            _ => FailureKind::InvalidRequest,
        };
        Self::new(kind, error.detail())
    }
}

fn check(cancel: &Cancellation) -> EditResult<()> {
    cancel.check().map_err(Into::into)
}
fn json_limited(value: &impl Serialize, budget: usize) -> EditResult<String> {
    if budget == 0 || budget > MAX_REPORT_BYTES {
        return Err(EditFailure::new(
            FailureKind::OutputLimit,
            "report budget outside 1..=65536",
        ));
    }
    struct Writer {
        bytes: Vec<u8>,
        budget: usize,
    }
    impl std::io::Write for Writer {
        fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
            if self.bytes.len().saturating_add(data.len()) > self.budget {
                return Err(std::io::Error::other("edit report exceeds byte budget"));
            }
            self.bytes.extend_from_slice(data);
            Ok(data.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut writer = Writer {
        bytes: vec![],
        budget,
    };
    serde_json::to_writer(&mut writer, value).map_err(|_| {
        EditFailure::new(FailureKind::OutputLimit, "edit report exceeds byte budget")
    })?;
    Ok(String::from_utf8(writer.bytes).expect("JSON is UTF-8"))
}
fn hex(hash: [u8; 32]) -> String {
    format!("{}", Hex(&hash))
}

#[derive(Clone)]
pub struct CurrentSource {
    capture: VersionedSnapshot,
    text: Arc<str>,
    document: Arc<SourceDocument>,
    buffer_version: u64,
    compiler: [u8; 32],
    label: String,
    // Source-order declaration identity maps to the existing host target ID.
    targets: Vec<Option<String>>,
}
/// Pins from the trusted host's admitted source, never inferred from an edit
/// request. Reuses FLX-009 byte identity and the existing native digest domain.
#[derive(Clone, Debug, Serialize)]
pub struct SourcePins {
    pub source: SourceIdentity,
    pub native_digest: String,
    pub buffer_version: u64,
    pub compiler_sha256: [u8; 32],
}
impl SourcePins {
    pub fn from_document(
        document: &SourceDocument,
        buffer_version: u64,
        compiler_sha256: [u8; 32],
    ) -> EditResult<Self> {
        let source = document
            .source_map()
            .identities()
            .first()
            .cloned()
            .ok_or_else(|| {
                EditFailure::new(
                    FailureKind::InvalidRequest,
                    "document source identity unavailable",
                )
            })?;
        Ok(Self {
            source: (*source).clone(),
            native_digest: document.native_digest.clone(),
            buffer_version,
            compiler_sha256,
        })
    }
}
impl CurrentSource {
    /// The trusted host supplies the compiler identity and already captured
    /// program. Exact source bytes are separate from the checked snapshot ID.
    pub fn open(
        capture: VersionedSnapshot,
        text: &str,
        pins: &SourcePins,
        cancel: &Cancellation,
    ) -> EditResult<Self> {
        check(cancel)?;
        let compiler = pins.compiler_sha256;
        let buffer_version = pins.buffer_version;
        if compiler == [0; 32] {
            return Err(EditFailure::new(
                FailureKind::InvalidRequest,
                "compiler identity required",
            ));
        }
        let parsed = SourceDocument::parse_named(&pins.source.document, text)
            .map_err(EditFailure::checked)?;
        if SourceIdentity::new(Some(&pins.source.document), text) != pins.source
            || parsed.native_digest != pins.native_digest
        {
            return Err(EditFailure::new(
                FailureKind::StaleIdentity,
                "source bytes or compiled native pin differs",
            ));
        }
        let checked = parsed.compile().map_err(EditFailure::checked)?;
        if checked.canonical_source() != capture.snapshot().module().canonical_source() {
            return Err(EditFailure::new(
                FailureKind::StaleIdentity,
                "source does not match captured checked program",
            ));
        }
        let manifest = capture
            .snapshot()
            .dependency_manifest()
            .map_err(EditFailure::checked)?;
        let targets = parsed
            .source
            .functions
            .iter()
            .map(|f| {
                manifest
                    .declarations
                    .iter()
                    .find(|d| d.declaration.receiver == f.receiver && d.declaration.name == f.name)
                    .and_then(|d| d.target.clone())
            })
            .collect();
        check(cancel)?;
        Ok(Self {
            capture,
            text: Arc::from(text),
            document: Arc::new(parsed),
            buffer_version,
            compiler,
            targets,
            label: pins.source.document.clone(),
        })
    }
    pub fn original_source(&self) -> &str {
        &self.text
    }
    pub(crate) fn checked_document(&self) -> &SourceDocument {
        &self.document
    }
    pub fn version(&self) -> ProgramVersion {
        self.capture.version()
    }
    pub fn source_identity(&self) -> SourceIdentity {
        SourceIdentity::new(Some(self.label()), &self.text)
    }
    fn label(&self) -> &str {
        &self.label
    }
    fn index(&self, key: &DeclarationKey) -> EditResult<usize> {
        locate(
            &self.document.source,
            &BodyTarget {
                receiver: key.receiver.clone(),
                name: key.name.clone(),
            },
        )
        .map_err(Into::into)
    }
    fn target(&self, index: usize) -> EditResult<&str> {
        let target = self.targets[index]
            .as_deref()
            .ok_or_else(EditFailure::unsupported)?;
        // This operation is exclusive replacement, never a reducer operation.
        if self.capture.snapshot().edit_revision(target) != self.capture.snapshot().revision(target)
        {
            return Err(EditFailure::unsupported());
        }
        Ok(target)
    }
    fn same_base(&self, other: &Self) -> bool {
        self.capture.same_capture(&other.capture)
            && self.text == other.text
            && self.compiler == other.compiler
            && self.buffer_version == other.buffer_version
    }
    // Both context reads and edited bodies can reach a registered declaration
    // through immutable helpers. Pin those callees even if their summaries
    // were omitted. The caller supplies the graph for the exact checked body.
    fn retain_reads(
        &self,
        module: &Module,
        mut pending: Vec<usize>,
        reads: &mut BTreeMap<String, Revision>,
        cancel: &Cancellation,
    ) -> EditResult<()> {
        if pending.is_empty() {
            return check(cancel);
        }
        let graph = module.call_dependencies();
        let mut seen = BTreeSet::new();
        while let Some(index) = pending.pop() {
            check(cancel)?;
            if seen.insert(index) {
                pending.extend(graph[index].iter().copied());
                if let Some(target) = &self.targets[index] {
                    reads.extend(
                        self.capture
                            .snapshot()
                            .behavior_read_set([target.as_str()])
                            .map_err(EditFailure::checked)?,
                    );
                }
            }
        }
        check(cancel)
    }

    fn check_capabilities(&self, module: &Module) -> EditResult<()> {
        let granted = self
            .capture
            .snapshot()
            .module()
            .host_requirements()
            .map_err(EditFailure::checked)?;
        for (name, signature) in module.host_requirements().map_err(EditFailure::checked)? {
            if granted.get(&name) != Some(&signature) {
                return Err(EditFailure::unsupported());
            }
        }
        Ok(())
    }
    /// Bounded inventory for selection; truncation never implies missing nodes
    /// are unchanged. Pins are generated separately from the retained snapshot.
    pub fn inspect(&self, limits: QueryLimits, cancel: &Cancellation) -> EditResult<String> {
        check(cancel)?;
        if limits.max_items > MAX_ITEMS {
            return Err(EditFailure::new(
                FailureKind::InvalidRequest,
                "invalid inventory item limit",
            ));
        }
        let functions = &self.document.source.functions;
        let mut items: Vec<_> = functions.iter().enumerate().take(limits.max_items).map(|(i,f)| {
            serde_json::json!({"declaration": DeclarationKey { receiver: f.receiver.clone(), name: f.name.clone() },
                "target": self.targets[i], "span": self.document.source_map().functions()[i].span(),
                "body_span": self.document.source_map().functions()[i].body_span() })
        }).collect();
        loop {
            check(cancel)?;
            let report = serde_json::json!({"profile": PROFILE, "source": self.source_identity(),
                "base_snapshot": self.version().snapshot.to_string(), "base_epoch": self.version().epoch.to_string(),
                "total_items": functions.len(), "truncated": items.len() != functions.len(), "declarations": items});
            match json_limited(&report, limits.max_bytes) {
                Ok(json) => return Ok(json),
                Err(e) if items.is_empty() => return Err(e),
                Err(_) => {
                    items.pop();
                }
            }
        }
    }
    pub fn begin(
        &self,
        holes: &[DeclarationKey],
        cancel: &Cancellation,
    ) -> EditResult<CurrentDraft> {
        check(cancel)?;
        if holes.is_empty() || holes.len() > MAX_HOLES {
            return Err(EditFailure::new(
                FailureKind::InvalidRequest,
                "select 1..=512 bodies",
            ));
        }
        let mut targets = Vec::new();
        for key in holes {
            self.target(self.index(key)?)?;
            targets.push(BodyTarget {
                receiver: key.receiver.clone(),
                name: key.name.clone(),
            });
        }
        let draft = AuthoringDraft::open_checked(
            &self.text,
            self.document.source.clone(),
            self.capture.snapshot().module(),
            self.buffer_version,
            self.compiler,
            &targets,
            cancel,
        )?;
        Ok(CurrentDraft {
            base: self.clone(),
            draft,
            replacements: BTreeMap::new(),
            reads: BTreeMap::new(),
        })
    }
    /// Prepare a same-base batch off the publication lock. Existing checked
    /// composition owns identities, atomic proposals and conflict decisions.
    pub fn prepare(
        &self,
        proposals: &[CurrentProposal],
        cancel: &Cancellation,
    ) -> EditResult<PreparedEdit> {
        check(cancel)?;
        if proposals.is_empty() || proposals.len() > MAX_PROPOSALS {
            return Err(EditFailure::new(
                FailureKind::ResourceLimit,
                "select 1..=1024 proposals",
            ));
        }
        let mut total = 0usize;
        for proposal in proposals {
            if !self.same_base(&proposal.base) {
                return Err(EditFailure::new(
                    FailureKind::StaleIdentity,
                    "proposal source/compiler/buffer/program/epoch differs",
                ));
            }
            for tail in proposal.replacements.values() {
                total = total.saturating_add(tail.len());
            }
        }
        if total > super::super::unified_source::MAX_SOURCE_BYTES {
            return Err(EditFailure::new(
                FailureKind::ResourceLimit,
                "aggregate replacement byte limit",
            ));
        }
        let changes: Vec<_> = proposals.iter().map(|p| p.checked.clone()).collect();
        let candidate = self
            .capture
            .prepare_checked(&changes)
            .map_err(EditFailure::checked)?;
        check(cancel)?;
        let mut replacements: BTreeMap<usize, String> = BTreeMap::new();
        for proposal in proposals {
            if candidate.candidate().accepted.contains(&proposal.id) {
                for (&index, tail) in &proposal.replacements {
                    // Identical semantic writes can share an acceptance. Retain
                    // a deterministic spelling; competing semantics are rejected
                    // by collaboration rather than choosing an agent winner.
                    replacements
                        .entry(index)
                        .and_modify(|old| {
                            if tail < old {
                                *old = tail.clone();
                            }
                        })
                        .or_insert_with(|| tail.clone());
                }
            }
        }
        let text = self.replace(&replacements)?;
        let parsed =
            SourceDocument::parse_named(self.label(), &text).map_err(EditFailure::checked)?;
        let module = parsed.compile().map_err(EditFailure::checked)?;
        self.check_capabilities(&module)?;
        if module.canonical_source() != candidate.snapshot().module().canonical_source()
            || parsed.native_digest != self.document.native_digest
        {
            return Err(EditFailure::new(
                FailureKind::Type,
                "source round trip differs from checked composition",
            ));
        }
        let rejected = candidate
            .candidate()
            .rejected
            .iter()
            .map(|(id, reason)| {
                let kind = match reason {
                    Rejection::Stale(_) => FailureKind::StaleIdentity,
                    Rejection::Invalid(_) => FailureKind::Type,
                    Rejection::Conflict(_) => FailureKind::SourceConflict,
                    Rejection::DependencyChanged(_) => FailureKind::DependencyConflict,
                };
                ProposalRejection {
                    proposal: id.to_string(),
                    failure: EditFailure::new(kind, format!("{reason:?}")),
                }
            })
            .collect();
        let report = PreparationReport {
            profile: PROFILE,
            base_snapshot: self.version().snapshot.to_string(),
            base_epoch: self.version().epoch.to_string(),
            base_source: self.source_identity(),
            source: SourceIdentity::new(Some(self.label()), &text),
            native_digest: parsed.native_digest,
            compiler_sha256: hex(self.compiler),
            candidate_snapshot: candidate.snapshot().id().to_string(),
            accepted: candidate
                .candidate()
                .accepted
                .iter()
                .map(ToString::to_string)
                .collect(),
            rejected,
            behavior_requires: proposals
                .iter()
                .map(|p| {
                    (
                        p.id.to_string(),
                        p.checked
                            .behavior_requires
                            .iter()
                            .map(|(key, revision)| (key.clone(), revision.to_string()))
                            .collect(),
                    )
                })
                .collect(),
        };
        // The entire report, including ALL conflict decisions, must fit. Never
        // return a partial candidate report that implies omitted acceptance.
        report.to_json_limited(MAX_REPORT_BYTES)?;
        check(cancel)?;
        Ok(PreparedEdit {
            candidate,
            source: Arc::from(text),
            report,
        })
    }
    fn replace(&self, replacements: &BTreeMap<usize, String>) -> EditResult<String> {
        let mut size = self.text.len();
        for (&index, tail) in replacements {
            let span = self.document.source_map().functions()[index].body_span();
            size = size
                .saturating_sub(span.end - span.start)
                .saturating_add(tail.len());
        }
        if size > super::super::unified_source::MAX_SOURCE_BYTES {
            return Err(EditFailure::new(
                FailureKind::ResourceLimit,
                "edited source byte limit",
            ));
        }
        let mut text = String::with_capacity(size);
        let mut cursor = 0;
        for (&index, tail) in replacements {
            let span = self.document.source_map().functions()[index].body_span();
            text.push_str(&self.text[cursor..span.start]);
            text.push_str(tail);
            cursor = span.end;
        }
        text.push_str(&self.text[cursor..]);
        Ok(text)
    }
}

#[derive(Clone)]
pub struct CurrentDraft {
    base: CurrentSource,
    draft: AuthoringDraft,
    replacements: BTreeMap<usize, String>,
    reads: BTreeMap<String, Revision>,
}
/// A retained AH1 context plus complete, host-derived behavioral read pins.
/// Reports cannot be deserialized into this ticket or an activatable candidate.
#[derive(Clone)]
pub struct CurrentContext {
    ticket: BodyContext,
    base: ProgramVersion,
    source: SourceIdentity,
    target: String,
    revision: Revision,
    reads: BTreeMap<String, Revision>,
    body_span: ByteSpan,
    capture: VersionedSnapshot,
    original_body: Option<String>,
}

/// Optional analysis retrieval against a retained current-source ticket.
/// Selectors confer no edit authority; use the returned ticket to retain reads.
#[derive(Clone, Debug, Default, serde::Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct ContextSelection {
    pub callables: Vec<DeclarationKey>,
    pub receivers: Vec<String>,
    pub records: Vec<String>,
    pub enums: Vec<String>,
    pub local_types: bool,
    pub surrounding: Option<DeclarationKey>,
}
impl fmt::Debug for CurrentContext {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CurrentContext")
            .field("binding", self.binding())
            .field("target", &self.target)
            .finish()
    }
}
impl CurrentContext {
    pub fn binding(&self) -> &DraftBinding {
        self.ticket.binding()
    }
    pub fn to_json_limited(&self, budget: usize) -> EditResult<String> {
        let mut binding = serde_json::to_value(self.binding()).expect("fixed binding");
        // FLX-001 wire counters use canonical decimal strings. The legacy AH1
        // serializer and all canonical artifacts remain unchanged.
        binding["buffer_version"] = self.binding().buffer_version.to_string().into();
        binding["generation"] = self.binding().generation.to_string().into();
        json_limited(
            &serde_json::json!({"profile": PROFILE, "binding": binding,
            "source": self.source, "base_snapshot": self.base.snapshot.to_string(), "base_epoch": self.base.epoch.to_string(),
            "target": self.target, "target_revision": self.revision.to_string(), "body_span": self.body_span,
            "behavior_requires": self.reads.iter().map(|(k,v)| (k, v.to_string())).collect::<BTreeMap<_,_>>(),
            "context": self.ticket.packet(), "original_body": self.original_body,
            "body_truncated": self.original_body.is_none(),
            "truncated": self.ticket.truncated(), "analysis_only": true}),
            budget,
        )
    }
}
enum TailCheck {
    Body,
    Implementation,
    Node(usize, ByteSpan),
    Block {
        block: usize,
        count: usize,
        position: usize,
        inserted: Vec<ByteSpan>,
    },
}

impl CurrentDraft {
    pub fn binding(&self) -> &DraftBinding {
        self.draft.binding()
    }
    pub fn unresolved_count(&self) -> usize {
        self.draft.unresolved_count()
    }
    pub fn context(
        &self,
        expected: &DraftBinding,
        key: &DeclarationKey,
        additional_reads: &[DeclarationKey],
        limits: QueryLimits,
        cancel: &Cancellation,
    ) -> EditResult<CurrentContext> {
        check(cancel)?;
        if additional_reads.len() > MAX_HOLES {
            return Err(EditFailure::new(
                FailureKind::ResourceLimit,
                "read root limit",
            ));
        }
        let index = self.base.index(key)?;
        let target = self.base.target(index)?;
        let mut roots = vec![target];
        for key in additional_reads {
            roots.push(self.base.target(self.base.index(key)?)?);
        }
        let reads = self
            .base
            .capture
            .snapshot()
            .behavior_read_set(roots)
            .map_err(EditFailure::checked)?;
        let ticket = self.draft.query(
            expected,
            &BodyTarget {
                receiver: key.receiver.clone(),
                name: key.name.clone(),
            },
            limits,
            cancel,
        )?;
        Ok(CurrentContext {
            ticket,
            base: self.base.version(),
            source: self.base.source_identity(),
            target: target.into(),
            revision: self
                .base
                .capture
                .snapshot()
                .edit_revision(target)
                .expect("registered target"),
            reads,
            body_span: self.base.document.source_map().functions()[index].body_span(),
            capture: self.base.capture.clone(),
            original_body: {
                let span = self.base.document.source_map().functions()[index].body_span();
                (span.end - span.start <= limits.max_bytes / 2)
                    .then(|| self.base.text[span.start..span.end].to_owned())
            },
        })
    }
    fn validate_context(
        &self,
        context: &CurrentContext,
        cancel: &Cancellation,
    ) -> EditResult<usize> {
        check(cancel)?;
        self.draft.check_binding(context.binding())?;
        if !context.capture.same_capture(&self.base.capture)
            || context.base != self.base.version()
            || context.source != self.base.source_identity()
        {
            return Err(EditFailure::new(
                FailureKind::StaleIdentity,
                "context source or epoch differs",
            ));
        }
        let index = context.ticket.index;
        if !self.draft.holes.contains(&index) {
            return Err(EditFailure::new(
                FailureKind::StaleIdentity,
                "body already filled",
            ));
        }
        Ok(index)
    }

    /// Bounded analysis view for a worker that needs only the target text.
    /// Keep the full context on the host for reads and authorization. Refuse
    /// output over budget instead of returning a partial declaration.
    pub fn brief_context_json(
        &self,
        context: &CurrentContext,
        budget: usize,
        cancel: &Cancellation,
    ) -> EditResult<String> {
        let index = self.validate_context(context, cancel)?;
        let span = self.base.document.source_map().functions()[index].span();
        #[derive(Serialize)]
        struct Brief<'a> {
            analysis_only: bool,
            source: &'a SourceIdentity,
            declaration: &'a str,
        }
        let brief = Brief {
            analysis_only: true,
            source: &context.source,
            declaration: &self.base.text[span.start..span.end],
        };
        json_limited(&brief, budget)
    }

    /// Fetch selected signatures and at most one exact source declaration.
    /// The returned ticket retains every selected callable's transitive reads,
    /// including summaries omitted by output limits. Apply edits with that ticket.
    pub fn expand_context_json(
        &self,
        context: &CurrentContext,
        selection: &ContextSelection,
        limits: QueryLimits,
        cancel: &Cancellation,
    ) -> EditResult<(CurrentContext, String)> {
        let index = self.validate_context(context, cancel)?;
        if limits.max_bytes == 0
            || limits.max_bytes > MAX_REPORT_BYTES
            || limits.max_items > MAX_ITEMS
        {
            return Err(EditFailure::new(
                FailureKind::InvalidRequest,
                "invalid expansion limits",
            ));
        }
        let count = selection
            .callables
            .len()
            .saturating_add(selection.receivers.len())
            .saturating_add(selection.records.len())
            .saturating_add(selection.enums.len())
            .saturating_add(usize::from(selection.surrounding.is_some()));
        if count > MAX_ITEMS {
            return Err(EditFailure::new(
                FailureKind::ResourceLimit,
                "expansion selector limit",
            ));
        }
        for key in selection
            .callables
            .iter()
            .chain(selection.surrounding.iter())
        {
            if !valid_name(&key.name) || key.receiver.as_deref().is_some_and(|r| !valid_name(r)) {
                return Err(EditFailure::new(
                    FailureKind::InvalidRequest,
                    "invalid declaration selector",
                ));
            }
        }
        let source = &self.draft.sketch;
        let mut callables = Vec::new();
        for key in &selection.callables {
            check(cancel)?;
            let target = BodyTarget {
                receiver: key.receiver.clone(),
                name: key.name.clone(),
            };
            locate(source, &target)?;
            if callables.contains(&target) {
                return Err(EditFailure::new(
                    FailureKind::InvalidRequest,
                    "duplicate callable selector",
                ));
            }
            callables.push(target);
        }
        for (i, receiver) in selection.receivers.iter().enumerate() {
            check(cancel)?;
            if !valid_name(receiver) || selection.receivers[..i].contains(receiver) {
                return Err(EditFailure::new(
                    FailureKind::InvalidRequest,
                    "invalid or duplicate receiver selector",
                ));
            }
            let mut found = false;
            for f in &source.functions {
                if f.receiver.as_ref() == Some(receiver) {
                    found = true;
                    let target = BodyTarget {
                        receiver: f.receiver.clone(),
                        name: f.name.clone(),
                    };
                    if !callables.contains(&target) {
                        callables.push(target);
                    }
                }
            }
            if !found {
                return Err(EditFailure::new(
                    FailureKind::InvalidRequest,
                    "unknown receiver selector",
                ));
            }
        }
        let mut records: Vec<_> = selection.records.iter().map(String::as_str).collect();
        let mut enums: Vec<_> = selection.enums.iter().map(String::as_str).collect();
        // Validate explicit requests before adding inferred, possibly overlapping types.
        SignatureSelection::Explicit {
            records: &records,
            enums: &enums,
            callables: &callables,
        }
        .validate(source, cancel)?;
        fn nominal<'a>(ty: &'a Type, records: &mut Vec<&'a str>, enums: &mut Vec<&'a str>) {
            match ty {
                Type::Record(name) if !records.contains(&name.as_str()) => records.push(name),
                Type::Enum(name) if !enums.contains(&name.as_str()) => enums.push(name),
                Type::List(inner) => nominal(inner, records, enums),
                _ => {}
            }
        }
        if selection.local_types {
            let f = &source.functions[index];
            for b in f.params.iter().chain(&f.locals).chain(&source.inputs) {
                nominal(&b.ty, &mut records, &mut enums);
            }
            nominal(&f.result, &mut records, &mut enums);
            // Include the bounded nominal closure, so nested field types are usable.
            let (mut next_record, mut next_enum) = (0, 0);
            while next_record < records.len() || next_enum < enums.len() {
                check(cancel)?;
                if let Some(&name) = records.get(next_record) {
                    next_record += 1;
                    if let Some(record) = source.records.iter().find(|r| r.name == name) {
                        for field in &record.fields {
                            nominal(&field.ty, &mut records, &mut enums);
                        }
                    }
                }
                if let Some(&name) = enums.get(next_enum) {
                    next_enum += 1;
                    if let Some(enumeration) = source.enums.iter().find(|e| e.name == name) {
                        for variant in &enumeration.variants {
                            if let Some(ty) = &variant.payload {
                                nominal(ty, &mut records, &mut enums);
                            }
                        }
                    }
                }
            }
        }
        let surrounding = selection
            .surrounding
            .as_ref()
            .map(|key| self.base.index(key))
            .transpose()?;
        let declaration = surrounding.map(|i| {
            let span = self.base.document.source_map().functions()[i].span();
            &self.base.text[span.start..span.end]
        });
        if declaration.is_some_and(|text| text.len() > limits.max_bytes) {
            return Err(EditFailure::new(
                FailureKind::OutputLimit,
                "surrounding declaration exceeds byte budget",
            ));
        }
        let mut expanded = context.clone();
        let mut pending = Vec::new();
        for target in &callables {
            pending.push(locate(source, target)?);
        }
        if let Some(i) = surrounding {
            pending.push(i);
        }
        self.base.retain_reads(
            self.base.capture.snapshot().module(),
            pending,
            &mut expanded.reads,
            cancel,
        )?;
        let mut packet_budget = limits.max_bytes;
        for _ in 0..16 {
            check(cancel)?;
            let ticket = self.draft.query_compact(
                context.binding(),
                context.ticket.target(),
                SignatureSelection::Explicit {
                    records: &records,
                    enums: &enums,
                    callables: &callables,
                },
                QueryLimits {
                    max_bytes: packet_budget,
                    max_items: limits.max_items,
                },
                cancel,
            )?;
            let mut report = serde_json::json!({"analysis_only": true, "source": context.source,
                "signatures": ticket.packet(), "visible_items": ticket.visible_items(),
                "selected_items": ticket.selected_items(), "unselected_items": ticket.unselected_items(),
                "truncated": ticket.truncated()});
            if let Some(declaration) = declaration {
                report["declaration"] = declaration.into();
            }
            // Both the AC1 packet and optional declaration are independently bounded
            // by admitted source/output limits; JSON escaping also counts as bytes.
            let json = serde_json::to_string(&report).expect("fixed report");
            let size = json.len();
            if size <= limits.max_bytes {
                check(cancel)?;
                return Ok((expanded, json));
            }
            packet_budget = packet_budget
                .checked_sub(size - limits.max_bytes)
                .ok_or_else(|| {
                    EditFailure::new(
                        FailureKind::OutputLimit,
                        "expansion envelope exceeds byte budget",
                    )
                })?;
        }
        Err(EditFailure::new(
            FailureKind::OutputLimit,
            "expansion envelope retry bound",
        ))
    }

    fn unique_node(
        &self,
        index: usize,
        before: &str,
        cancel: &Cancellation,
    ) -> EditResult<(usize, ByteSpan)> {
        let function = &self.base.document.source_map().functions()[index];
        let text = &self.base.text;
        let mut found = None;
        let mut previous = None;
        for (ordinal, &span) in function.nodes().iter().enumerate() {
            check(cancel)?;
            // Synthesized children share their parent's span. Select the outer
            // authored node once and avoid rescanning long byte literals.
            if previous.replace(span) == Some(span) {
                continue;
            }
            if span.end - span.start == before.len() && &text[span.start..span.end] == before {
                if found.is_some() {
                    return Err(EditFailure::new(
                        FailureKind::SourceConflict,
                        "ambiguous node, select a larger enclosing node",
                    ));
                }
                found = Some((ordinal, span));
            }
        }
        found.ok_or_else(|| {
            EditFailure::new(
                FailureKind::SourceConflict,
                "no complete node matches the pinned text",
            )
        })
    }

    /// Replace a unique authored expression or statement in the pinned body.
    /// Both strings include exactly one node, with no surrounding whitespace.
    /// Only whole sugar constructs and their explicitly authored operands can
    /// match. A match never grants authority outside this context's target.
    pub fn replace_node(
        &self,
        context: &CurrentContext,
        before: &str,
        after: &str,
        cancel: &Cancellation,
    ) -> EditResult<Self> {
        let index = self.validate_context(context, cancel)?;
        let body = context.body_span;
        if before.is_empty() || after.is_empty() {
            return Err(EditFailure::new(
                FailureKind::InvalidRequest,
                "expected nonempty node text",
            ));
        }
        let length = body.end - body.start;
        if length > MAX_SOURCE_BYTES
            || before.len() > MAX_SOURCE_BYTES
            || after.len() > MAX_SOURCE_BYTES
        {
            return Err(EditFailure::new(
                FailureKind::ResourceLimit,
                "node or body byte limit",
            ));
        }
        let text = &self.base.text;
        let (ordinal, span) = self.unique_node(index, before, cancel)?;
        let size = length - before.len() + after.len();
        if size > MAX_SOURCE_BYTES {
            return Err(EditFailure::new(
                FailureKind::ResourceLimit,
                "body byte limit",
            ));
        }
        let mut tail = String::with_capacity(size);
        tail.push_str(&text[body.start..span.start]);
        tail.push_str(after);
        tail.push_str(&text[span.end..body.end]);
        let replacement = ByteSpan {
            start: span.start,
            end: span.start + after.len(),
        };
        self.fill_tail(
            context,
            index,
            &tail,
            TailCheck::Node(ordinal, replacement),
            cancel,
        )
    }

    /// Replace a `ret EXPR` or `do LOCALS COUNT STMT...` tail. Parse with the
    /// authoritative whole-document reader, then require an unchanged declaration
    /// environment. Local declarations must be repeated exactly for a do body.
    pub fn replace_body(
        &self,
        context: &CurrentContext,
        tail: &str,
        cancel: &Cancellation,
    ) -> EditResult<Self> {
        let index = self.validate_context(context, cancel)?;
        self.fill_tail(context, index, tail, TailCheck::Body, cancel)
    }

    /// Replace locals and body together, retaining every declaration and grant.
    pub fn replace_implementation(
        &self,
        context: &CurrentContext,
        tail: &str,
        cancel: &Cancellation,
    ) -> EditResult<Self> {
        let index = self.validate_context(context, cancel)?;
        self.fill_tail(context, index, tail, TailCheck::Implementation, cancel)
    }

    /// Insert one authored statement at a direct parsed block boundary.
    pub fn insert_statement(
        &self,
        context: &CurrentContext,
        block: usize,
        position: usize,
        statement: &str,
        cancel: &Cancellation,
    ) -> EditResult<Self> {
        self.validate_context(context, cancel)?;
        if statement.len() > MAX_SOURCE_BYTES {
            return Err(EditFailure::new(
                FailureKind::ResourceLimit,
                "statement byte limit",
            ));
        }
        self.splice_statements(context, block, position, 0, &[statement.to_owned()], cancel)
    }

    /// Delete one direct authored statement, recomputing its containing count.
    pub fn delete_statement(
        &self,
        context: &CurrentContext,
        block: usize,
        position: usize,
        cancel: &Cancellation,
    ) -> EditResult<Self> {
        self.splice_statements(context, block, position, 1, &[], cancel)
    }

    /// Coherently replace a parsed block with independently bounded statements.
    /// Indices are preorder within the pinned declaration; root is always zero.
    pub fn replace_block(
        &self,
        context: &CurrentContext,
        block: usize,
        statements: &[String],
        cancel: &Cancellation,
    ) -> EditResult<Self> {
        let index = self.validate_context(context, cancel)?;
        let count = self.base.document.source_map().functions()[index]
            .blocks()
            .get(block)
            .ok_or_else(|| EditFailure::new(FailureKind::InvalidRequest, "unknown block"))?
            .statements()
            .len();
        self.splice_statements(context, block, 0, count, statements, cancel)
    }

    fn splice_statements(
        &self,
        context: &CurrentContext,
        block: usize,
        position: usize,
        remove: usize,
        statements: &[String],
        cancel: &Cancellation,
    ) -> EditResult<Self> {
        let index = self.validate_context(context, cancel)?;
        let source = &self.base.text;
        let body = context.body_span;
        let selected = self.base.document.source_map().functions()[index]
            .blocks()
            .get(block)
            .ok_or_else(|| EditFailure::new(FailureKind::InvalidRequest, "unknown block"))?;
        let old = selected.statements();
        if position > old.len() || remove > old.len() - position {
            return Err(EditFailure::new(
                FailureKind::InvalidRequest,
                "invalid statement boundary",
            ));
        }
        let count = (old.len() - remove)
            .checked_add(statements.len())
            .filter(|&n| n <= super::super::agent::MAX_ITEMS)
            .ok_or_else(|| EditFailure::new(FailureKind::ResourceLimit, "statement count limit"))?;
        let total = statements
            .iter()
            .fold(0usize, |n, s| n.saturating_add(s.len()));
        if total > MAX_SOURCE_BYTES {
            return Err(EditFailure::new(
                FailureKind::ResourceLimit,
                "statement byte limit",
            ));
        }
        if statements.iter().any(|s| s.is_empty() || s.trim() != s) {
            return Err(EditFailure::new(
                FailureKind::InvalidRequest,
                "expected complete statements without surrounding whitespace",
            ));
        }
        let mut tail;
        let suffix;
        if let Some(token) = selected.count_span() {
            let start = old
                .get(position)
                .map(|s| s.start)
                .unwrap_or(selected.span().end);
            let end = if remove == 0 {
                start
            } else {
                old[position + remove - 1].end
            };
            tail = format!(
                "{}{}{}",
                &source[body.start..token.start],
                count,
                &source[token.end..start]
            );
            suffix = &source[end..body.end];
        } else {
            // A direct return is a virtual one-statement root block. Materialize
            // only its body seam when an operation needs a counted block.
            tail = format!("do 0 {count}");
            for span in &old[..position] {
                tail.push(' ');
                tail.push_str(&source[span.start..span.end]);
            }
            suffix = if position + remove < old.len() {
                &source[old[position + remove].start..body.end]
            } else {
                ""
            };
        }
        let separated = |a: Option<&u8>, b: Option<&u8>| {
            a.zip(b)
                .is_some_and(|(a, b)| !a.is_ascii_whitespace() && !b.is_ascii_whitespace())
        };
        let before = usize::from(separated(
            tail.as_bytes().last(),
            statements.first().and_then(|s| s.as_bytes().first()),
        ));
        let last = statements
            .last()
            .and_then(|s| s.as_bytes().last())
            .or_else(|| tail.as_bytes().last());
        let after = usize::from(separated(last, suffix.as_bytes().first()));
        let size = tail
            .len()
            .checked_add(total)
            .and_then(|n| n.checked_add(statements.len().saturating_sub(1)))
            .and_then(|n| n.checked_add(before + after))
            .and_then(|n| n.checked_add(suffix.len()));
        if size.is_none_or(|n| n > MAX_SOURCE_BYTES) {
            return Err(EditFailure::new(
                FailureKind::ResourceLimit,
                "body byte limit",
            ));
        }
        let mut inserted = Vec::new();
        for statement in statements {
            check(cancel)?;
            if separated(tail.as_bytes().last(), statement.as_bytes().first()) {
                tail.push(' ');
            }
            let start = body.start + tail.len();
            tail.push_str(statement);
            inserted.push(ByteSpan {
                start,
                end: body.start + tail.len(),
            });
        }
        if after != 0 {
            tail.push(' ');
        }
        tail.push_str(suffix);
        self.fill_tail(
            context,
            index,
            &tail,
            TailCheck::Block {
                block,
                count,
                position,
                inserted,
            },
            cancel,
        )
    }

    fn fill_tail(
        &self,
        context: &CurrentContext,
        index: usize,
        tail: &str,
        shape: TailCheck,
        cancel: &Cancellation,
    ) -> EditResult<Self> {
        if tail.len() > MAX_SOURCE_BYTES {
            return Err(EditFailure::new(
                FailureKind::ResourceLimit,
                "body byte limit",
            ));
        }
        // A whole declaration is an unsupported broader operation, not a way
        // to smuggle a new signature or native item through the body seam.
        let tag = tail.split_ascii_whitespace().next();
        if matches!(
            tag,
            Some("pub" | "fn" | "method" | "inputs" | "rec" | "enum")
        ) || tag.is_some_and(super::super::unified_source::is_native_tag)
        {
            return Err(EditFailure::unsupported());
        }
        let replacements = BTreeMap::from([(index, tail.to_owned())]);
        let text = self.base.replace(&replacements)?;
        let parsed =
            SourceDocument::parse_named(self.base.label(), &text).map_err(EditFailure::checked)?;
        let mut expected = self.base.document.source.clone();
        if parsed.source.functions.len() != expected.functions.len() {
            return Err(EditFailure::unsupported());
        }
        // The unchanged prefix fixes the parser position and preorder index.
        // A new count or operator must not consume any neighboring tokens.
        if let TailCheck::Node(ordinal, span) = &shape
            && parsed.source_map().functions()[index].nodes().get(*ordinal) != Some(span)
        {
            return Err(EditFailure::new(
                FailureKind::InvalidRequest,
                "replacement must be exactly one complete node",
            ));
        }
        if let TailCheck::Block {
            block,
            count,
            position,
            inserted,
        } = &shape
        {
            let valid = parsed.source_map().functions()[index]
                .blocks()
                .get(*block)
                .is_some_and(|b| {
                    b.statements().len() == *count
                        && b.statements().get(*position..position + inserted.len())
                            == Some(inserted.as_slice())
                });
            if !valid {
                return Err(EditFailure::new(
                    FailureKind::InvalidRequest,
                    "replacement must contain exactly the requested complete statements",
                ));
            }
        }
        expected.functions[index].body = parsed.source.functions[index].body.clone();
        if matches!(shape, TailCheck::Implementation) {
            expected.functions[index].locals = parsed.source.functions[index].locals.clone();
        }
        if parsed.source != expected || parsed.native_digest != self.base.document.native_digest {
            return Err(EditFailure::unsupported());
        }
        // Full admission supplies FLX-009 source-located errors; AH1 still runs
        // the shared BodyChecker and records hole/generation transitions.
        let checked = parsed.compile().map_err(EditFailure::checked)?;
        self.base.check_capabilities(&checked)?;
        check(cancel)?;
        let draft = self.draft.fill_parsed_implementation(
            &context.ticket,
            matches!(shape, TailCheck::Implementation)
                .then(|| parsed.source.functions[index].locals.clone()),
            parsed.source.functions[index].body.clone(),
            cancel,
        )?;
        let mut next = self.clone();
        next.draft = draft;
        next.replacements.insert(index, tail.to_owned());
        next.reads.extend(context.reads.clone());
        // Include newly introduced calls. No missing/truncated displayed
        // dependency can silently become an unprotected assumption.
        self.base
            .retain_reads(&checked, vec![index], &mut next.reads, cancel)?;
        Ok(next)
    }
    pub fn finish(&self, author: &str, cancel: &Cancellation) -> EditResult<CurrentProposal> {
        check(cancel)?;
        if author.is_empty() || author.len() > 256 {
            return Err(EditFailure::new(
                FailureKind::InvalidRequest,
                "author must be 1..=256 bytes",
            ));
        }
        self.draft.admit(self.draft.binding(), cancel)?;
        let mut edits = Vec::new();
        for &index in self.replacements.keys() {
            let target = self.base.target(index)?;
            let expected = self
                .base
                .capture
                .snapshot()
                .edit_revision(target)
                .expect("registered target");
            let function = &self.draft.sketch.functions[index];
            edits.push(
                if function.locals != self.base.document.source.functions[index].locals {
                    Edit::ReplaceImplementation {
                        target: target.into(),
                        expected,
                        locals: function.locals.clone(),
                        body: function.body.clone(),
                    }
                } else {
                    Edit::ReplaceBody {
                        target: target.into(),
                        expected,
                        body: function.body.clone(),
                    }
                },
            );
        }
        let checked = CheckedChange {
            change: Change {
                author: author.into(),
                requires: BTreeMap::new(),
                edits,
            },
            behavior_requires: self.reads.clone(),
        };
        let id = checked.id().map_err(EditFailure::checked)?;
        check(cancel)?;
        Ok(CurrentProposal {
            base: self.base.clone(),
            checked,
            id,
            replacements: self.replacements.clone(),
        })
    }
}

#[derive(Clone)]
pub struct CurrentProposal {
    base: CurrentSource,
    checked: CheckedChange,
    id: Revision,
    replacements: BTreeMap<usize, String>,
}
impl CurrentProposal {
    pub fn id(&self) -> Revision {
        self.id
    }
    pub fn checked_change(&self) -> &CheckedChange {
        &self.checked
    }
}
#[derive(Clone, Debug, Serialize)]
pub struct ProposalRejection {
    pub proposal: String,
    pub failure: EditFailure,
}
#[derive(Clone, Debug, Serialize)]
pub struct PreparationReport {
    pub profile: &'static str,
    pub base_snapshot: String,
    pub base_epoch: String,
    pub base_source: SourceIdentity,
    pub source: SourceIdentity,
    pub native_digest: String,
    pub compiler_sha256: String,
    pub candidate_snapshot: String,
    pub accepted: Vec<String>,
    pub rejected: Vec<ProposalRejection>,
    pub behavior_requires: BTreeMap<String, BTreeMap<String, String>>,
}
impl PreparationReport {
    pub fn to_json_limited(&self, budget: usize) -> EditResult<String> {
        json_limited(self, budget)
    }
}
pub struct PreparedEdit {
    candidate: VersionedCandidate,
    source: Arc<str>,
    report: PreparationReport,
}
impl PreparedEdit {
    pub fn candidate(&self) -> &VersionedCandidate {
        &self.candidate
    }
    pub fn source(&self) -> &str {
        &self.source
    }
    pub fn report(&self) -> &PreparationReport {
        &self.report
    }
    /// FLX-018 retains these together, then applies its world/state policy and
    /// VersionedProgram activation check. Reports alone are never authority.
    pub fn into_parts(self) -> (VersionedCandidate, Arc<str>, PreparationReport) {
        (self.candidate, self.source, self.report)
    }
}
