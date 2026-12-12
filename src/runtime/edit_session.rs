//! Opt-in, local, checked-only editing. Transport owners are opaque host values.
//! Publication changes this session's in-memory source; it never runs or saves it.
use super::RuntimeError;
use crate::{
    collaboration::{
        BehaviorCursor, BehaviorIndex, BehaviorLimits, BehaviorQuery, BehaviorVisibility,
        DeclarationKey, Mode, Snapshot, Target, VersionedProgram,
    },
    structured::{
        SourceDocument,
        authoring::{
            Cancellation, QueryLimits,
            current::{
                CompletionRequest, ContextSelection, CurrentContext, CurrentDraft, CurrentSource,
                EditFailure, MAX_REPORT_BYTES, PreparedEdit, SourcePins,
            },
        },
    },
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, hash_map::RandomState},
    hash::BuildHasher,
    sync::Arc,
};

mod speculative;
pub use speculative::{
    MAX_SPECULATIVE_SESSIONS, MAX_SPECULATIVE_TICKS, SpeculativeReader, SpeculativeSession,
};
mod handles;
mod wire;
pub use handles::{MAX_HANDLE_REQUESTS, MAX_HANDLES};
pub use wire::{Base, Counter, StructureEdit};
use wire::{Command, Request};

pub const PROTOCOL: &str = "fluxr-edit-session-v1";
// Reuse the frontend's response cap. The current-edit adapter admits 256 KiB
// sources; six-byte JSON escaping plus the envelope fits this request cap.
pub const MAX_SOURCE_BYTES: usize = 256 * 1024;
pub const MAX_REQUEST_BYTES: usize = 6 * MAX_SOURCE_BYTES + 128 * 1024;
pub const MAX_RESPONSE_BYTES: usize = crate::structured::frontend::MAX_RESPONSE_BYTES;
pub const MAX_CLIENTS: usize = 8;
pub const MAX_IDLE_REQUESTS: u64 = 256;

/// A transport's authority, constructed only by `connect`. JSON cannot create it.
/// Hosts must retain it privately and disconnect it when the transport closes.
pub struct EditClient {
    authority: Arc<()>,
    id: u64,
}
struct ClientState {
    last_request: u64,
    draft: Option<DraftState>,
}
struct DraftState {
    id: String,
    declaration: DeclarationKey,
    touched: u64,
    current: CurrentDraft,
    context: CurrentContext,
    prepared: Option<PreparedEdit>,
}

/// One bounded, serial owner of the existing current-source/check/publication
/// pipeline. At most eight clients retain one draft/context/candidate each.
/// Publication drops parent drafts. Up to eight detached speculative branches
/// can retain older immutable source pins until cancellation or disposal.
pub struct EditSession {
    authority: Arc<()>,
    instance: String,
    label: String,
    compiler: [u8; 32],
    program: VersionedProgram,
    source: Arc<CurrentSource>,
    base: Base,
    speculative: Vec<std::sync::Weak<speculative::Lease>>,
    speculative_tick: u64,
    behavior: Option<(BehaviorIndex, BehaviorVisibility)>,
    clients: BTreeMap<u64, ClientState>,
    next_client: u64,
    next_draft: u64,
    requests: u64,
    handles: handles::Handles,
}

type Result<T> = std::result::Result<T, RuntimeError>;
fn error(code: &str, message: impl Into<String>) -> RuntimeError {
    RuntimeError::new(code, message)
}
fn checked(failure: EditFailure) -> RuntimeError {
    // Keep the bounded existing diagnostic, including its edit category.
    error(
        "checked",
        failure
            .to_json_limited(MAX_REPORT_BYTES)
            .unwrap_or_else(|_| "checked edit rejected".into()),
    )
}
fn report(text: String) -> Result<Value> {
    serde_json::from_str(&text).map_err(|_| error("internal", "invalid checked report"))
}
fn prepare_draft(
    source: &CurrentSource,
    draft: &CurrentDraft,
    cancel: &Cancellation,
) -> Result<PreparedEdit> {
    let proposal = draft
        .finish("local-edit-session", cancel)
        .map_err(checked)?;
    let prepared = source.prepare(&[proposal], cancel).map_err(checked)?;
    if prepared.report().accepted.len() != 1 || !prepared.report().rejected.is_empty() {
        return Err(error("checked", "candidate was not accepted"));
    }
    if prepared.source().len() > MAX_SOURCE_BYTES {
        return Err(error(
            "resource_limit",
            "candidate source exceeds edit-session limit",
        ));
    }
    Ok(prepared)
}
impl EditSession {
    fn publish_prepared(
        &mut self,
        prepared: PreparedEdit,
        tick: u64,
        cancel: &Cancellation,
    ) -> Result<()> {
        // Admit the exact next source before activating. A failure leaves both
        // active source and active program intact. Activation rechecks the epoch.
        let capture = self.program.capture_candidate(prepared.candidate())?;
        let document = SourceDocument::parse_named(&self.label, prepared.source())?;
        let pins = SourcePins::from_document(&document, capture.version().epoch, self.compiler)
            .map_err(checked)?;
        let next_source =
            CurrentSource::open(capture, prepared.source(), &pins, cancel).map_err(checked)?;
        let next_base = Base {
            source_sha256: next_source.source_identity().revision,
            epoch: Counter(next_source.version().epoch),
        };
        if cancel.is_cancelled() {
            return Err(error("cancelled", "publication cancelled"));
        }
        let (candidate, _, _) = prepared.into_parts();
        self.program.activate(candidate, tick)?;
        self.source = Arc::new(next_source);
        self.base = next_base;
        self.behavior = None;
        for state in self.clients.values_mut() {
            state.draft = None;
        }
        self.handles.entries.clear();
        Ok(())
    }
    pub fn open(label: &str, text: &str, compiler: [u8; 32]) -> Result<Self> {
        if label.is_empty() || label.len() > 256 || text.len() > MAX_SOURCE_BYTES {
            return Err(error(
                "resource_limit",
                "label or source exceeds edit-session limits",
            ));
        }
        let document = SourceDocument::parse_named(label, text)?;
        if document.has_native_items() {
            return Err(error(
                "unsupported",
                "edit-session requires checked-only source",
            ));
        }
        document.compile()?;
        let pins = SourcePins::from_document(&document, 0, compiler).map_err(checked)?;
        let targets = document
            .source
            .functions
            .iter()
            .map(|f| {
                let key = DeclarationKey {
                    receiver: f.receiver.clone(),
                    name: f.name.clone(),
                };
                Target {
                    id: serde_json::to_string(&key).expect("declaration key"),
                    function: f.name.clone(),
                    receiver: f.receiver.clone(),
                    mode: Mode::Exclusive,
                }
            })
            .collect();
        let program = VersionedProgram::new(Snapshot::new(document.source, targets)?);
        let source = CurrentSource::open(program.capture(), text, &pins, &Cancellation::default())
            .map_err(checked)?;
        // Per-instance randomized names prevent accidental cross-process draft
        // aliases. This is not authentication: the opaque client is authority.
        let random = RandomState::new();
        let instance = format!("{:016x}{:016x}", random.hash_one(0u8), random.hash_one(1u8));
        let handles = handles::Handles::new(&instance)?;
        Ok(Self {
            authority: Arc::new(()),
            instance,
            label: label.into(),
            compiler,
            program,
            base: Base {
                source_sha256: source.source_identity().revision,
                epoch: Counter(0),
            },
            source: Arc::new(source),
            speculative: Vec::new(),
            speculative_tick: 0,
            behavior: None,
            clients: BTreeMap::new(),
            next_client: 0,
            next_draft: 0,
            requests: 0,
            handles,
        })
    }

    pub fn base(&self) -> Base {
        self.base.clone()
    }
    pub fn connect(&mut self) -> Result<EditClient> {
        if self.clients.len() >= MAX_CLIENTS {
            return Err(error("resource_limit", "edit-session client limit reached"));
        }
        self.next_client = self
            .next_client
            .checked_add(1)
            .ok_or_else(|| error("resource_limit", "client counter exhausted"))?;
        self.clients.insert(
            self.next_client,
            ClientState {
                last_request: 0,
                draft: None,
            },
        );
        Ok(EditClient {
            authority: self.authority.clone(),
            id: self.next_client,
        })
    }
    fn owns(&self, client: &EditClient) -> bool {
        Arc::ptr_eq(&self.authority, &client.authority) && self.clients.contains_key(&client.id)
    }
    /// Reclaims the owner's retained draft and all of its prepared state.
    pub fn disconnect(&mut self, client: &EditClient) {
        if self.owns(client) {
            self.clients.remove(&client.id);
            self.handles
                .entries
                .retain(|_, entry| entry.owner != client.id);
            for lease in self.speculative.iter().filter_map(std::sync::Weak::upgrade) {
                if lease.owner == client.id {
                    lease.cancel.cancel();
                }
            }
        }
    }
    pub fn ready(&self) -> Vec<u8> {
        let compiler = self
            .compiler
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        self.encode(
            None,
            Ok(json!({"status":"ready", "compiler_sha256":compiler,
            "limits":{"source_bytes":MAX_SOURCE_BYTES,"request_bytes":MAX_REQUEST_BYTES,
                "response_bytes":MAX_RESPONSE_BYTES,"clients":MAX_CLIENTS,
                "drafts_per_client":1,"contexts_per_draft":1,"candidates_per_draft":1,
                "idle_requests":MAX_IDLE_REQUESTS},"publication":"in_memory"})),
        )
    }
    /// Framing failures do not consume a request ID or mutate checked state.
    pub fn framing_error(&self, message: &str) -> Vec<u8> {
        self.encode(None, Err(error("invalid_request", message)))
    }
    /// Accept exactly one JSON value, without its transport newline. No I/O,
    /// code execution, worker thread, Cargo invocation or implicit publication.
    pub fn handle_line(&mut self, client: &EditClient, bytes: &[u8]) -> Vec<u8> {
        if !self.owns(client) {
            return self.encode(
                None,
                Err(error(
                    "ownership",
                    "client belongs to another or closed session",
                )),
            );
        }
        if bytes.len() > MAX_REQUEST_BYTES {
            return self.framing_error("edit-session request exceeds byte limit");
        }
        let request = match serde_json::from_slice::<Request>(bytes) {
            Ok(request) => request,
            Err(_) => {
                return self.framing_error("invalid JSON, fields, operation or canonical counter");
            }
        };
        let id = request.id;
        let compact = matches!(request.command, Command::Handle { .. });
        if request.base.is_none() && !compact {
            return self.framing_error("full selectors require an explicit base");
        }
        let receipt = matches!(
            request.command,
            Command::Handle {
                action: wire::HandleAction::Publish {},
                ..
            }
        );
        let result = self.evaluate(client.id, request);
        self.encode_mode(Some(id), result, !compact || receipt)
    }
    fn encode(&self, id: Option<Counter>, result: Result<Value>) -> Vec<u8> {
        self.encode_mode(id, result, true)
    }
    fn encode_mode(
        &self,
        id: Option<Counter>,
        result: Result<Value>,
        include_base: bool,
    ) -> Vec<u8> {
        let (value, failure) = match result {
            Ok(value) => (Some(value), None),
            Err(e) => (None, Some(e)),
        };
        let mut response = json!({"protocol":PROTOCOL,"id":id,"ok":failure.is_none(),
            "result":value,"error":failure});
        if include_base || failure.is_some() {
            response["base"] = json!(self.base());
        }
        super::bounded_json(&response, MAX_RESPONSE_BYTES).unwrap_or_else(|_| {
            serde_json::to_vec(&json!({"protocol":PROTOCOL,"id":id,"ok":false,
                "base":self.base(),"result":null,
                "error":{"code":"output_limit","message":"edit-session response exceeds byte limit"}}))
                .expect("fixed response")
        })
    }

    fn evaluate(&mut self, owner: u64, request: Request) -> Result<Value> {
        if request.protocol != PROTOCOL {
            return Err(error(
                "invalid_request",
                "unsupported edit-session protocol",
            ));
        }
        let client = self.clients.get_mut(&owner).expect("owned client");
        if request.id.0 <= client.last_request {
            return Err(error(
                "duplicate_id",
                "request IDs must increase from 1 without replay",
            ));
        }
        client.last_request = request.id.0;
        self.requests = self
            .requests
            .checked_add(1)
            .ok_or_else(|| error("resource_limit", "session request counter exhausted"))?;
        for (owner, state) in self.clients.iter_mut() {
            if state
                .draft
                .as_ref()
                .is_some_and(|d| self.requests - d.touched > MAX_IDLE_REQUESTS)
            {
                state.draft = None;
                self.handles
                    .entries
                    .retain(|_, entry| entry.owner != *owner);
            }
        }
        if request
            .base
            .as_ref()
            .is_some_and(|base| *base != self.base())
        {
            return Err(error(
                "stale_base",
                "source digest or publication epoch changed",
            ));
        }
        let cancel = Cancellation::default();
        let fused_handle = matches!(&request.command, Command::DraftHandle { .. });
        match request.command {
            Command::Handle {
                handle,
                action,
                advance,
            } => self.handle_operation(owner, &handle, action, advance, &cancel),
            Command::BindHandle { draft, generation } => {
                self.bind_handle(owner, &draft, generation, None)
            }
            Command::RefreshHandle {
                draft,
                generation,
                handle,
            } => self.bind_handle(owner, &draft, generation, Some(&handle)),
            Command::Behavior {
                query,
                cursor,
                limits,
                brief,
            } => self.behavior_page(&query, cursor.as_ref(), limits, brief),
            Command::Inspect { declaration, brief } => {
                if let Some(key) = declaration {
                    let draft = self
                        .source
                        .begin(&[key.clone()], &cancel)
                        .map_err(checked)?;
                    let context = draft
                        .context(draft.binding(), &key, &[], QueryLimits::default(), &cancel)
                        .map_err(checked)?;
                    report(
                        if brief {
                            draft.brief_context_json(&context, MAX_REPORT_BYTES, &cancel)
                        } else {
                            context.to_json_limited(MAX_REPORT_BYTES)
                        }
                        .map_err(checked)?,
                    )
                } else {
                    report(
                        self.source
                            .inspect(QueryLimits::default(), &cancel)
                            .map_err(checked)?,
                    )
                }
            }
            Command::Draft { declaration } | Command::DraftHandle { declaration } => {
                if fused_handle {
                    self.handles.preflight(self.requests)?;
                }
                if self.clients[&owner].draft.is_some() {
                    return Err(error(
                        "resource_limit",
                        "drop the retained draft before opening another",
                    ));
                }
                let current = self
                    .source
                    .begin(&[declaration.clone()], &cancel)
                    .map_err(checked)?;
                let context = current
                    .context(
                        current.binding(),
                        &declaration,
                        &[],
                        QueryLimits::default(),
                        &cancel,
                    )
                    .map_err(checked)?;
                let view = report(
                    current
                        .brief_context_json(&context, MAX_REPORT_BYTES, &cancel)
                        .map_err(checked)?,
                )?;
                self.next_draft = self
                    .next_draft
                    .checked_add(1)
                    .ok_or_else(|| error("resource_limit", "draft counter exhausted"))?;
                let id = format!("{}-{}", self.instance, self.next_draft);
                let generation = Counter(current.binding().generation);
                self.clients.get_mut(&owner).expect("client").draft = Some(DraftState {
                    id: id.clone(),
                    declaration,
                    touched: self.requests,
                    current,
                    context,
                    prepared: None,
                });
                let mut result = json!({"draft":id,"generation":generation,"context":view});
                if fused_handle {
                    let handle = self.bind_handle(owner, &id, generation, None)?;
                    result["handle"] = handle["handle"].clone();
                    result["expires_at"] = handle["expires_at"].clone();
                }
                Ok(result)
            }
            command => self.draft_operation(owner, command, &cancel),
        }
    }

    fn behavior_page(
        &mut self,
        query: &BehaviorQuery,
        cursor: Option<&BehaviorCursor>,
        limits: BehaviorLimits,
        brief: bool,
    ) -> Result<Value> {
        // The local session already exposes every checked declaration through
        // inspect. Service visibility follows the admitted edit contracts.
        // Neither the request nor its cursor can define the host's policy.
        if self.behavior.is_none() {
            let snapshot = self.program.snapshot();
            let document = self.source.checked_document();
            let index =
                BehaviorIndex::new_at_epoch(snapshot, document, self.program.version().epoch)?;
            let visibility = BehaviorVisibility {
                declarations: document
                    .source
                    .functions
                    .iter()
                    .map(|f| DeclarationKey {
                        receiver: f.receiver.clone(),
                        name: f.name.clone(),
                    })
                    .collect(),
                service_names: snapshot.module().host_requirements()?.into_keys().collect(),
            };
            self.behavior = Some((index, visibility));
        }
        let (index, visibility) = self.behavior.as_ref().expect("index built above");
        let page = index
            .query(query, visibility, cursor, limits)
            .map_err(|e| error("invalid_query", e.to_string()))?;
        if brief {
            // The session envelope already identifies the exact source and
            // epoch. Preserve membership, uncertainty and pagination verbatim.
            let rows: Vec<_> = page
                .rows
                .iter()
                .map(|r| {
                    json!({
                        "declaration": r.declaration, "span": r.location.span,
                        "matched": r.matched, "unknown_effects": r.unknown_effects,
                    })
                })
                .collect();
            return Ok(json!({
                "schema": "fluxr-behavior-brief-v1", "analysis_only": true,
                "static_observations": true, "allocation_evidence": page.allocation_evidence,
                "rows": rows, "next": page.next
            }));
        }
        serde_json::to_value(page).map_err(|e| error("internal", e.to_string()))
    }

    fn draft_operation(
        &mut self,
        owner: u64,
        command: Command,
        cancel: &Cancellation,
    ) -> Result<Value> {
        let (id, generation) = command.draft_pin().expect("draft operation");
        let state = self.clients.get_mut(&owner).expect("client");
        let draft = state.draft.as_mut().filter(|d| d.id == id).ok_or_else(|| {
            error(
                "ownership",
                "draft is absent, expired, foreign or already released",
            )
        })?;
        if draft.current.binding().generation != generation.0 {
            return Err(error("stale_generation", "draft generation changed"));
        }
        draft.touched = self.requests;
        if draft.current.unresolved_count() == 0
            && matches!(
                &command,
                Command::Context { .. }
                    | Command::Expand { .. }
                    | Command::Complete { .. }
                    | Command::Suggest { .. }
                    | Command::Edit { .. }
            )
        {
            return Err(error(
                "stale_generation",
                "filled draft context is no longer editable",
            ));
        }
        let suggest = matches!(&command, Command::Suggest { .. });
        match command {
            Command::Drop { .. } => {
                self.handles.entries.retain(|_, entry| entry.owner != owner);
                state.draft = None;
                Ok(json!({"status":"dropped"}))
            }
            Command::Context { brief, .. } => report(
                if brief {
                    draft
                        .current
                        .brief_context_json(&draft.context, MAX_REPORT_BYTES, cancel)
                } else {
                    draft.context.to_json_limited(MAX_REPORT_BYTES)
                }
                .map_err(checked)?,
            ),
            Command::Expand { selection, .. } => {
                let (context, view) = draft
                    .current
                    .expand_context_json(&draft.context, &selection, QueryLimits::default(), cancel)
                    .map_err(checked)?;
                let view = report(view)?;
                draft.context = context;
                Ok(view)
            }
            Command::Complete { request, .. } | Command::Suggest { request, .. } => {
                let (context, view) = if suggest {
                    draft.current.suggest_context_json(
                        &draft.context,
                        &request,
                        QueryLimits::default(),
                        cancel,
                    )
                } else {
                    draft.current.complete_context_json(
                        &draft.context,
                        &request,
                        QueryLimits::default(),
                        cancel,
                    )
                }
                .map_err(checked)?;
                let view = report(view)?;
                draft.context = context;
                Ok(view)
            }
            Command::Edit { edit, .. } => {
                let next = edit
                    .apply(&draft.current, &draft.context, cancel)
                    .map_err(checked)?;
                let generation = Counter(next.binding().generation);
                draft.current = next;
                draft.prepared = None;
                self.handles.entries.retain(|_, entry| entry.owner != owner);
                Ok(
                    json!({"status":"edited","draft":draft.id,"generation":generation,
                    "unresolved":draft.current.unresolved_count()}),
                )
            }
            Command::Check { .. } | Command::Preview { .. } => {
                let preview = matches!(command, Command::Preview { .. });
                if draft.prepared.is_none() {
                    let prepared = prepare_draft(&self.source, &draft.current, cancel)?;
                    draft.prepared = Some(prepared);
                }
                let prepared = draft.prepared.as_ref().expect("prepared");
                if preview {
                    Ok(
                        json!({"analysis_only":true,"publication":"none","source":prepared.source(),"report":prepared.report()}),
                    )
                } else {
                    Ok(json!({"status":"checked","report":prepared.report()}))
                }
            }
            Command::Publish { .. } => {
                // Require a previously checked or previewed retained candidate.
                let prepared = draft.prepared.take().ok_or_else(|| {
                    error(
                        "unchecked",
                        "check or preview the candidate before explicit publication",
                    )
                })?;
                self.publish_prepared(prepared, self.requests, cancel)?;
                Ok(json!({"status":"published","publication":"in_memory"}))
            }
            Command::Inspect { .. }
            | Command::Draft { .. }
            | Command::DraftHandle { .. }
            | Command::BindHandle { .. }
            | Command::RefreshHandle { .. }
            | Command::Handle { .. }
            | Command::Behavior { .. } => {
                unreachable!()
            }
        }
    }
}
