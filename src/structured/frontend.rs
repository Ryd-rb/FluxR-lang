//! Bounded, stateless frontend contract. No code generation or execution.
use super::{SourceDocument, Type, diagnostics::Diagnostic};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, io::Write};

pub const PROTOCOL: u16 = 1;
pub const COMPILER_CONTRACT: &str = "fluxr-checked-frontend-v1";
pub const MAX_DOCUMENTS: usize = 256;
pub const MAX_SOURCE_BYTES: usize = super::unified_source::MAX_SOURCE_BYTES;
// JSON can spell every original byte as a six-byte escape.
pub const MAX_REQUEST_BYTES: usize = 6 * MAX_SOURCE_BYTES + 128 * 1024;
pub const MAX_RESPONSE_BYTES: usize = 2 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Operation {
    Contract,
    Parse,
    Check,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DocumentInput {
    pub document: String,
    pub source: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub protocol: u16,
    pub operation: Operation,
    pub documents: Vec<DocumentInput>,
}

#[derive(Debug, Serialize)]
pub struct Metadata {
    pub source: super::diagnostics::SourceIdentity,
    pub semantic_version: u16,
    pub has_checked: bool,
    pub exports: BTreeMap<String, (Vec<Type>, Type)>,
    pub native_spans: Vec<super::diagnostics::ByteSpan>,
    pub native_digest: String,
}

#[derive(Debug, Serialize)]
pub struct Response {
    pub protocol: u16,
    pub compiler_contract: &'static str,
    pub language_version: u16,
    pub diagnostic_schema: u16,
    pub limits: Limits,
    pub ok: bool,
    pub status: &'static str,
    pub documents: Vec<Metadata>,
    pub diagnostic: Option<Diagnostic>,
    pub error: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct Limits {
    pub documents: usize,
    pub source_bytes: usize,
    pub request_bytes: usize,
    pub response_bytes: usize,
    pub diagnostics: usize,
}

fn response() -> Response {
    Response {
        protocol: PROTOCOL,
        compiler_contract: COMPILER_CONTRACT,
        language_version: 1,
        diagnostic_schema: super::diagnostics::SCHEMA_VERSION,
        limits: Limits {
            documents: MAX_DOCUMENTS,
            source_bytes: MAX_SOURCE_BYTES,
            request_bytes: MAX_REQUEST_BYTES,
            response_bytes: MAX_RESPONSE_BYTES,
            diagnostics: 1,
        },
        ok: true,
        status: "contract",
        documents: vec![],
        diagnostic: None,
        error: None,
    }
}

fn tooling(message: &str) -> Response {
    Response {
        ok: false,
        status: "error",
        error: Some(message.into()),
        ..response()
    }
}

/// Same reader/checker as runtime installation. A failure discards all metadata.
/// The byte-oriented entry point additionally bounds JSON framing and output.
pub fn evaluate(request: Request) -> Response {
    if request.protocol != PROTOCOL {
        return tooling("unsupported frontend protocol");
    }
    if request.operation == Operation::Contract {
        return if request.documents.is_empty() {
            response()
        } else {
            tooling("contract operation requires no documents")
        };
    }
    if request.documents.is_empty() || request.documents.len() > MAX_DOCUMENTS {
        return tooling("frontend document count outside 1..=256");
    }
    let mut total = 0usize;
    let mut names = std::collections::BTreeSet::new();
    for input in &request.documents {
        total = total.saturating_add(input.source.len());
        if total > MAX_SOURCE_BYTES {
            return tooling("aggregate frontend source exceeds byte limit");
        }
        if input.document.len() > 256 || !names.insert(&input.document) {
            return tooling("frontend document labels must be unique and at most 256 bytes");
        }
    }
    let mut result = response();
    result.status = if request.operation == Operation::Check {
        "checked"
    } else {
        "unchecked"
    };
    for input in request.documents {
        let admitted = (|| {
            let document = SourceDocument::parse_named(&input.document, &input.source)?;
            let exports = if request.operation == Operation::Check {
                document.compile()?.export_signatures().clone()
            } else {
                BTreeMap::new()
            };
            Ok::<_, crate::Error>(Metadata {
                source: super::diagnostics::SourceIdentity::new(
                    Some(&input.document),
                    &input.source,
                ),
                semantic_version: document.source.version,
                has_checked: !document.checked_text["fluxr 1\n".len()..].trim().is_empty(),
                exports,
                native_spans: document
                    .native_spans
                    .iter()
                    .map(|span| super::diagnostics::ByteSpan {
                        start: span.start,
                        end: span.end,
                    })
                    .collect(),
                native_digest: document.native_digest,
            })
        })();
        match admitted {
            Ok(metadata) => result.documents.push(metadata),
            Err(error) => {
                return Response {
                    ok: false,
                    status: "rejected",
                    diagnostic: error.diagnostic().cloned(),
                    ..response()
                };
            }
        }
    }
    result
}

struct BoundedBytes(Vec<u8>);
impl Write for BoundedBytes {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if self.0.len().saturating_add(bytes.len()) > MAX_RESPONSE_BYTES {
            return Err(std::io::Error::other(
                "frontend response exceeds byte limit",
            ));
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// One complete JSON request, one complete JSON response; no stream/daemon.
pub fn handle_json(bytes: &[u8]) -> Vec<u8> {
    let result = if bytes.len() > MAX_REQUEST_BYTES {
        tooling("frontend request exceeds byte limit")
    } else {
        match serde_json::from_slice::<Request>(bytes) {
            Ok(request) => evaluate(request),
            Err(_) => tooling(
                "invalid frontend request: unknown/duplicate fields, operation or JSON framing",
            ),
        }
    };
    let mut output = BoundedBytes(Vec::new());
    if serde_json::to_writer(&mut output, &result).is_err() {
        return serde_json::to_vec(&tooling("frontend response exceeds byte limit"))
            .expect("fixed response");
    }
    output.0
}
