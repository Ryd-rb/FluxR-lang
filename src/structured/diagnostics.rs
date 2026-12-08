//! Additive checked diagnostics. UTF-8 bytes, not scalar or UTF-16 columns,
//! are authoritative. All spans are half open; `[len,len)` represents EOF.
use super::{Expr, Source, Stmt, Type};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, sync::Arc};

pub const SCHEMA_VERSION: u16 = 1;
pub const MAX_MESSAGE_BYTES: usize = 1024;
pub const MAX_FRAMES: usize = 32;
pub const MAX_RELATED: usize = 8;
pub const MAX_JSON_BYTES: usize = 64 * 1024;
pub const MIN_JSON_BYTES: usize = 80;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum DiagnosticCode {
    #[serde(rename = "FLX-SYNTAX")]
    Syntax,
    #[serde(rename = "FLX-UNKNOWN-SYMBOL")]
    UnknownSymbol,
    #[serde(rename = "FLX-TYPE-MISMATCH")]
    TypeMismatch,
    #[serde(rename = "FLX-INITIALIZATION")]
    Initialization,
    #[serde(rename = "FLX-ARITHMETIC")]
    Arithmetic,
    #[serde(rename = "FLX-BOUNDS")]
    Bounds,
    #[serde(rename = "FLX-RESOURCE")]
    ResourceExhaustion,
    #[serde(rename = "FLX-HOST")]
    HostFailure,
    #[serde(rename = "FLX-CHECK")]
    Check,
}

impl DiagnosticCode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Syntax => "FLX-SYNTAX",
            Self::UnknownSymbol => "FLX-UNKNOWN-SYMBOL",
            Self::TypeMismatch => "FLX-TYPE-MISMATCH",
            Self::Initialization => "FLX-INITIALIZATION",
            Self::Arithmetic => "FLX-ARITHMETIC",
            Self::Bounds => "FLX-BOUNDS",
            Self::ResourceExhaustion => "FLX-RESOURCE",
            Self::HostFailure => "FLX-HOST",
            Self::Check => "FLX-CHECK",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Error,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SourceIdentity {
    /// Caller label (at most 256 bytes), or `sha256:<revision>` if unnamed.
    pub document: String,
    /// SHA-256 of exact original bytes, including native items and whitespace.
    pub revision: String,
}
impl SourceIdentity {
    pub(crate) fn new(document: Option<&str>, text: &str) -> Self {
        let revision = format!("{:x}", Sha256::digest(text.as_bytes()));
        Self {
            document: document
                .map(|s| bounded(s, 256).0)
                .unwrap_or_else(|| format!("sha256:{revision}")),
            revision,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct ByteSpan {
    pub start: usize,
    pub end: usize,
}
impl ByteSpan {
    pub fn new(source: &str, start: usize, end: usize) -> Option<Self> {
        (start <= end
            && end <= source.len()
            && source.is_char_boundary(start)
            && source.is_char_boundary(end))
        .then_some(Self { start, end })
    }
    /// One-based line and UTF-8 byte column. Invalid boundaries return None.
    pub fn line_column(self, source: &str) -> Option<(usize, usize)> {
        Self::new(source, self.start, self.end)?;
        let prefix = &source[..self.start];
        Some((
            prefix.bytes().filter(|b| *b == b'\n').count() + 1,
            prefix
                .rfind('\n')
                .map_or(self.start + 1, |i| self.start - i),
        ))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SourceLocation {
    pub source: Arc<SourceIdentity>,
    pub span: ByteSpan,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct CheckedFrame {
    pub function: String,
    pub function_index: usize,
    pub location: Option<SourceLocation>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Diagnostic {
    pub(crate) schema_version: u16,
    pub(crate) code: DiagnosticCode,
    pub(crate) severity: Severity,
    pub(crate) message: String,
    /// None means unavailable provenance; never a guessed zero span.
    pub(crate) primary: Option<SourceLocation>,
    pub(crate) related: Vec<SourceLocation>,
    /// Innermost frame first. No native arguments, secrets or machine PCs.
    pub(crate) frames: Vec<CheckedFrame>,
    pub(crate) truncated: bool,
}
impl Diagnostic {
    pub fn code(&self) -> DiagnosticCode {
        self.code
    }
    /// Reuse AH1's existing parse/type/resource categories at authoring seams.
    /// Runtime-only traps have no AH1 category; never invent a parallel one.
    pub fn authoring_kind(&self) -> Option<super::authoring::ErrorKind> {
        use super::authoring::ErrorKind;
        match self.code {
            DiagnosticCode::Syntax => Some(ErrorKind::Parse),
            DiagnosticCode::UnknownSymbol
            | DiagnosticCode::TypeMismatch
            | DiagnosticCode::Check => Some(ErrorKind::Type),
            DiagnosticCode::ResourceExhaustion => Some(ErrorKind::ResourceLimit),
            _ => None,
        }
    }
    pub fn severity(&self) -> Severity {
        self.severity
    }
    pub fn message(&self) -> &str {
        &self.message
    }
    pub fn primary(&self) -> Option<&SourceLocation> {
        self.primary.as_ref()
    }
    pub fn frames(&self) -> &[CheckedFrame] {
        &self.frames
    }
    pub fn related(&self) -> &[SourceLocation] {
        &self.related
    }
    pub fn is_truncated(&self) -> bool {
        self.truncated
    }
    pub(crate) fn new(code: DiagnosticCode, message: &str) -> Self {
        let (message, truncated) = if code == DiagnosticCode::HostFailure {
            ("host service failed".to_owned(), false)
        } else {
            bounded(message, MAX_MESSAGE_BYTES)
        };
        Self {
            schema_version: SCHEMA_VERSION,
            code,
            severity: Severity::Error,
            message,
            primary: None,
            related: vec![],
            frames: vec![],
            truncated,
        }
    }
    /// Valid JSON within the requested budget (80..=65536), or an explicit
    /// budget error. Rendering never replaces an execution result.
    pub fn to_json_limited(&self, budget: usize) -> Result<String, &'static str> {
        if !(MIN_JSON_BYTES..=MAX_JSON_BYTES).contains(&budget) {
            return Err("diagnostic output budget outside 80..=65536");
        }
        let mut value = self.clone();
        loop {
            let json = serde_json::to_string(&value).map_err(|_| "diagnostic encoding failed")?;
            if json.len() <= budget {
                return Ok(json);
            }
            value.truncated = true;
            if value.frames.pop().is_some() || value.related.pop().is_some() {
                continue;
            }
            if !value.message.is_empty() {
                value.message.clear();
                continue;
            }
            if value.primary.take().is_some() {
                continue;
            }
            return serde_json::to_string(&serde_json::json!({"schema_version": SCHEMA_VERSION, "code": self.code, "truncated": true})).map_err(|_| "diagnostic encoding failed");
        }
    }
    pub fn render_human(&self) -> String {
        let mut text = format!("{}: {}", self.code.as_str(), self.message);
        if let Some(at) = &self.primary {
            text.push_str(&format!(
                " ({}:{}..{})",
                at.source.document, at.span.start, at.span.end
            ));
        }
        if self.truncated {
            text.push_str(" [truncated]");
        }
        text
    }
}
fn bounded(text: &str, maximum: usize) -> (String, bool) {
    let mut end = text.len().min(maximum);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    (text[..end].to_owned(), end != text.len())
}

#[derive(Clone, Debug)]
pub struct FunctionSource {
    pub(crate) identity: Arc<SourceIdentity>,
    pub(crate) span: ByteSpan,
    pub(crate) body: ByteSpan,
    pub(crate) nodes: Vec<ByteSpan>,
}
impl FunctionSource {
    pub fn identity(&self) -> &SourceIdentity {
        &self.identity
    }
    pub fn span(&self) -> ByteSpan {
        self.span
    }
    /// Exact `ret ...` or `do LOCALS BLOCK` tail in the original document.
    /// Locals remain part of the declaration environment, even inside this span.
    pub fn body_span(&self) -> ByteSpan {
        self.body
    }
    /// Statement/expression spans in preorder; synthetic entries use the
    /// documented sugar policy. Function order matches Source::functions.
    pub fn nodes(&self) -> &[ByteSpan] {
        &self.nodes
    }
}

/// Immutable sidecar, deliberately excluded from released AST/artifact bytes.
/// At most 65536 source nodes per document; linked input is bounded to 8 MiB.
#[derive(Clone, Debug)]
pub struct SourceMap {
    pub(crate) origin: Option<Arc<SourceIdentity>>,
    pub(crate) fingerprint: [u8; 32],
    pub(crate) functions: Vec<FunctionSource>,
    pub(crate) inputs: Vec<SourceLocation>,
    pub(crate) records: Vec<SourceLocation>,
    pub(crate) enums: Vec<SourceLocation>,
}
impl SourceMap {
    pub fn functions(&self) -> &[FunctionSource] {
        &self.functions
    }
    pub fn identities(&self) -> Vec<Arc<SourceIdentity>> {
        let mut identities: Vec<_> = self.origin.iter().cloned().collect();
        for identity in self.functions.iter().map(|f| &f.identity).chain(
            self.inputs
                .iter()
                .chain(&self.records)
                .chain(&self.enums)
                .map(|p| &p.source),
        ) {
            if !identities.contains(identity) {
                identities.push(identity.clone());
            }
        }
        identities
    }
    pub(crate) fn bind(source: &Source, functions: Vec<FunctionSource>) -> Self {
        Self {
            origin: None,
            fingerprint: super::compile::source_fingerprint(source),
            functions,
            inputs: Vec::new(),
            records: Vec::new(),
            enums: Vec::new(),
        }
    }
    pub(crate) fn function_location(&self, index: usize) -> Option<SourceLocation> {
        self.functions.get(index).map(|f| SourceLocation {
            source: f.identity.clone(),
            span: f.span,
        })
    }
    pub(crate) fn matches(&self, source: &Source) -> bool {
        // Public SourceDocument::source can be replaced by an unchecked AST.
        // Bound traversal before hashing it; rejection still belongs to the
        // existing checker, with its original ordering and error text.
        bounded_source(source)
            && self.fingerprint == super::compile::source_fingerprint(source)
            && self.functions.len() == source.functions.len()
    }
    pub(crate) fn locations(&self, source: &Source) -> BTreeMap<NodeKey, SourceLocation> {
        let mut result = BTreeMap::new();
        if !self.matches(source) {
            return result;
        }
        for (f, provenance) in source.functions.iter().zip(&self.functions) {
            let mut pointers = Vec::new();
            for stmt in &f.body {
                if !walk_stmt(stmt, &mut pointers, 0) {
                    pointers.clear();
                    break;
                }
            }
            // A mismatch degrades the whole function rather than shifting spans.
            if pointers.len() != provenance.nodes.len() {
                continue;
            }
            for (pointer, span) in pointers.into_iter().zip(&provenance.nodes) {
                result.insert(
                    pointer,
                    SourceLocation {
                        source: provenance.identity.clone(),
                        span: *span,
                    },
                );
            }
        }
        result
    }
}
pub(crate) type NodeKey = (bool, usize);
pub(crate) fn expr_key(expr: &Expr) -> NodeKey {
    (false, expr as *const Expr as usize)
}
pub(crate) fn stmt_key(stmt: &Stmt) -> NodeKey {
    (true, stmt as *const Stmt as usize)
}
fn bounded_type(ty: &Type, depth: usize) -> bool {
    if depth >= 32 {
        return false;
    }
    match ty {
        Type::List(element) => bounded_type(element, depth + 1),
        _ => true,
    }
}
fn bounded_source(source: &Source) -> bool {
    if source.functions.len() > 512
        || source.records.len() + source.enums.len() > 512
        || source.inputs.len() > 256
    {
        return false;
    }
    let mut pointers = Vec::new();
    let binding = |b: &super::Binding| bounded_type(&b.ty, 0);
    if !source.inputs.iter().all(binding) {
        return false;
    }
    for r in &source.records {
        if r.fields.len() > 256 || !r.fields.iter().all(binding) {
            return false;
        }
    }
    for e in &source.enums {
        if e.variants.len() > 256
            || !e
                .variants
                .iter()
                .all(|v| v.payload.as_ref().is_none_or(|t| bounded_type(t, 0)))
        {
            return false;
        }
    }
    for f in &source.functions {
        if f.params.len() + f.locals.len() > 256
            || !f.params.iter().chain(&f.locals).all(binding)
            || !bounded_type(&f.result, 0)
        {
            return false;
        }
        if !f.body.iter().all(|s| walk_stmt(s, &mut pointers, 0)) {
            return false;
        }
    }
    true
}
fn walk_stmt(stmt: &Stmt, out: &mut Vec<NodeKey>, depth: usize) -> bool {
    if depth >= 96 || out.len() >= 131_072 {
        return false;
    }
    out.push(stmt_key(stmt));
    match stmt {
        Stmt::Set { value, .. }
        | Stmt::SetField { value, .. }
        | Stmt::Push { value, .. }
        | Stmt::Return { value } => walk_expr(value, out, depth + 1),
        Stmt::If {
            test,
            then,
            otherwise,
        } => {
            walk_expr(test, out, depth + 1)
                && then
                    .iter()
                    .chain(otherwise)
                    .all(|s| walk_stmt(s, out, depth + 1))
        }
        Stmt::While { test, body } => {
            walk_expr(test, out, depth + 1) && body.iter().all(|s| walk_stmt(s, out, depth + 1))
        }
        _ => true,
    }
}
fn walk_expr(expr: &Expr, out: &mut Vec<NodeKey>, depth: usize) -> bool {
    if depth >= 96 || out.len() >= 131_072 {
        return false;
    }
    out.push(expr_key(expr));
    match expr {
        Expr::Binary { left, right, .. }
        | Expr::Index {
            list: left,
            index: right,
        } => walk_expr(left, out, depth + 1) && walk_expr(right, out, depth + 1),
        Expr::Unary { value, .. }
        | Expr::Field { record: value, .. }
        | Expr::IsVariant { value, .. }
        | Expr::Payload { value, .. }
        | Expr::Empty { list: value }
        | Expr::Last { list: value }
        | Expr::ArgMinF32 { list: value } => walk_expr(value, out, depth + 1),
        Expr::Variant {
            payload: Some(value),
            ..
        } => walk_expr(value, out, depth + 1),
        Expr::Record { fields: args, .. } | Expr::Call { args, .. } => {
            args.iter().all(|a| walk_expr(a, out, depth + 1))
        }
        Expr::List { element, items } => {
            bounded_type(element, 0) && items.iter().all(|a| walk_expr(a, out, depth + 1))
        }
        Expr::HostCall {
            params,
            result,
            args,
            ..
        } => {
            params.len() <= 256
                && params.iter().all(|t| bounded_type(t, 0))
                && bounded_type(result, 0)
                && args.iter().all(|a| walk_expr(a, out, depth + 1))
        }
        Expr::Method { receiver, args, .. } => {
            walk_expr(receiver, out, depth + 1) && args.iter().all(|a| walk_expr(a, out, depth + 1))
        }
        _ => true,
    }
}

#[derive(Clone, Debug)]
pub(crate) struct OperationSource {
    pub primary: SourceLocation,
    pub operands: [Option<SourceLocation>; 2],
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn message_and_every_json_budget_preserve_utf8_and_stable_code() {
        let diagnostic = Diagnostic::new(DiagnosticCode::UnknownSymbol, &"雪".repeat(2048));
        assert!(diagnostic.is_truncated());
        assert!(diagnostic.message().len() <= MAX_MESSAGE_BYTES);
        assert_eq!(
            diagnostic.authoring_kind(),
            Some(super::super::authoring::ErrorKind::Type)
        );
        for budget in MIN_JSON_BYTES..=2048 {
            let json = diagnostic.to_json_limited(budget).unwrap();
            assert!(json.len() <= budget);
            let value: serde_json::Value = serde_json::from_str(&json).unwrap();
            assert_eq!(value["code"], "FLX-UNKNOWN-SYMBOL");
            assert_eq!(value["truncated"], true);
        }
    }
}
