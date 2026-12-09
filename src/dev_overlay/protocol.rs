//! Development transport only. Authorization and publication stay with the
//! host that owns the admitted program and the current session.
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

pub const MAX_WIRE: usize = 8 * 1024 * 1024;
pub const MAX_PAYLOAD: usize = 1024 * 1024;
pub const RETAIN: usize = 64;
pub const MAX_COUNTER: u64 = (1 << 53) - 1;

pub fn sha256(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
pub fn next_counter(n: u64) -> Result<u64, String> {
    if n < MAX_COUNTER {
        Ok(n + 1)
    } else {
        Err("Development counter exhausted".into())
    }
}

fn nullable<'de, D: Deserializer<'de>, T: Deserialize<'de>>(d: D) -> Result<Option<T>, D::Error> {
    Option::deserialize(d)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CodePin {
    pub generation: u64,
    pub source_sha256: String,
    pub native_digest: String,
    pub compiler_sha256: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "policy", rename_all = "snake_case", deny_unknown_fields)]
pub enum StatePolicy {
    CodeIndependent {},
    ExactState { state_revision: String },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PayloadFormat {
    ModuleSource,
    GameEdit,
    SceneSource,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub session: String,
    pub report: u64,
    pub attempt: u64,
    pub candidate: String,
    #[serde(deserialize_with = "nullable")]
    pub module: Option<String>,
    pub expected_code: CodePin,
    pub state: StatePolicy,
    pub payload_format: PayloadFormat,
    pub payload: String,
    pub payload_sha256: String,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Report {
    pub session: String,
    pub report: u64,
    pub host: String,
    #[serde(deserialize_with = "nullable")]
    pub module: Option<String>,
    pub code: CodePin,
    #[serde(deserialize_with = "nullable")]
    pub state_revision: Option<String>,
    #[serde(deserialize_with = "nullable")]
    pub presentation: Option<String>,
    pub annotation: Value,
}

impl Request {
    /// Compare client assertions with a retained host report and the live
    /// owner's pins. This check grants no authority to install a candidate.
    pub fn check_base(
        &self,
        report: &Report,
        live: &CodePin,
        state_revision: Option<&str>,
    ) -> Result<(), Problem> {
        if self.session != report.session
            || self.report != report.report
            || self.module != report.module
        {
            return Err(Problem::new(
                ErrorCode::Conflict,
                "Request does not identify the retained report and module",
            ));
        }
        if self.expected_code != report.code || self.expected_code != *live {
            return Err(Problem::new(
                ErrorCode::StaleCode,
                "Report code revision is no longer current",
            ));
        }
        if let StatePolicy::ExactState {
            state_revision: expected,
        } = &self.state
        {
            if report.state_revision.is_none() {
                return Err(Problem::new(
                    ErrorCode::Unsupported,
                    "Host has no exact state revision for this report",
                ));
            }
            if report.state_revision.as_ref() != Some(expected)
                || state_revision != Some(expected.as_str())
            {
                return Err(Problem::new(
                    ErrorCode::StaleState,
                    "Report state revision is no longer current",
                ));
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Prepared,
    Activated,
    Presented,
    Rejected,
    Cancelled,
    Expired,
    Unknown,
}
impl Phase {
    pub fn activated(self) -> bool {
        matches!(self, Self::Activated | Self::Presented)
    }
    fn failed(self) -> bool {
        matches!(
            self,
            Self::Rejected | Self::Cancelled | Self::Expired | Self::Unknown
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    InvalidRequest,
    Validation,
    StaleCode,
    StaleState,
    Conflict,
    ResourceLimit,
    Cancelled,
    Expired,
    Unsupported,
    Observation,
    Delivery,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Problem {
    pub code: ErrorCode,
    pub message: String,
}
impl Problem {
    pub fn new(code: ErrorCode, message: &str) -> Self {
        let text = if message.trim().is_empty() {
            "No diagnostic supplied"
        } else {
            message
        };
        let message = if text.len() > 2048 {
            format!("{}…", &text[..text.floor_char_boundary(2045)])
        } else {
            text.into()
        };
        Self { code, message }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Receipt {
    pub session: String,
    pub report: u64,
    pub attempt: u64,
    pub candidate: String,
    pub payload_sha256: String,
    pub phase: Phase,
    pub accepted: bool,
    #[serde(deserialize_with = "nullable")]
    pub code: Option<CodePin>,
    #[serde(deserialize_with = "nullable")]
    pub presentation: Option<String>,
    #[serde(deserialize_with = "nullable")]
    pub error: Option<Problem>,
    pub warnings: Vec<Problem>,
    pub duplicate: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Capabilities {
    pub host: String,
    pub versions: Vec<u8>,
    pub payload_formats: Vec<PayloadFormat>,
    pub source_inspection: bool,
    pub state_observation: bool,
    pub stepping: bool,
    pub replay: bool,
    pub checkpoints: bool,
    pub restore_code: bool,
    pub restore_state: bool,
    pub cancellation: bool,
    pub max_payload_bytes: usize,
    pub max_reports: usize,
    pub max_receipts: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "schema")]
pub enum Message {
    #[serde(rename = "fluxr-development-request-v2")]
    Request(Request),
    #[serde(rename = "fluxr-development-report-v2")]
    Report(Report),
    #[serde(rename = "fluxr-development-receipt-v2")]
    Receipt(Receipt),
    #[serde(rename = "fluxr-development-capabilities-v2")]
    Capabilities(Capabilities),
}

fn id(s: &str) -> bool {
    !s.is_empty() && s.len() <= 256
}
fn optional_id(s: &Option<String>) -> bool {
    s.as_deref().is_none_or(id)
}
fn counter(n: u64) -> bool {
    (1..=MAX_COUNTER).contains(&n)
}
fn digest(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}
fn pin(p: &CodePin) -> bool {
    counter(p.generation)
        && digest(&p.source_sha256)
        && digest(&p.native_digest)
        && digest(&p.compiler_sha256)
}
fn problem(p: &Problem) -> bool {
    !p.message.is_empty() && p.message.len() <= 2048
}
fn annotation(v: &Value) -> bool {
    v["schema"] == "fluxr-development-report-v1"
        && serde_json::from_value::<super::Region>(v["area"].clone()).is_ok_and(|r| r.valid())
        && v["request"]
            .as_str()
            .is_some_and(|s| !s.trim().is_empty() && s.len() <= 16384)
        && matches!(v["target"].as_str(), Some("app" | "overlay"))
        && v["components"].as_array().is_some_and(|cs| {
            cs.len() <= super::MAX_COMPONENTS
                && cs.iter().all(|c| {
                    c["id"].as_str().is_some_and(id)
                        && c["kind"].as_str().is_some_and(id)
                        && serde_json::from_value::<super::Region>(c["bounds"].clone())
                            .is_ok_and(|r| r.valid())
                })
        })
        && v["events"].as_array().is_some_and(|events| {
            events.len() <= 512
                && events.iter().all(|e| {
                    e["id"].as_str().is_some_and(id)
                        && e["action"]
                            .as_str()
                            .is_some_and(|s| !s.is_empty() && s.len() <= 2048)
                        && e["sequence"].as_u64().is_some_and(counter)
                })
        })
}

impl Message {
    pub fn validate(&self) -> Result<(), String> {
        let valid = match self {
            Self::Request(r) => {
                id(&r.session)
                    && counter(r.report)
                    && counter(r.attempt)
                    && id(&r.candidate)
                    && optional_id(&r.module)
                    && (r.payload_format == PayloadFormat::ModuleSource || r.module.is_none())
                    && pin(&r.expected_code)
                    && match &r.state {
                        StatePolicy::CodeIndependent {} => true,
                        StatePolicy::ExactState { state_revision } => id(state_revision),
                    }
                    && !r.payload.is_empty()
                    && r.payload.len() <= MAX_PAYLOAD
                    && r.payload_sha256 == sha256(r.payload.as_bytes())
            }
            Self::Report(r) => {
                id(&r.session)
                    && counter(r.report)
                    && id(&r.host)
                    && optional_id(&r.module)
                    && pin(&r.code)
                    && optional_id(&r.state_revision)
                    && optional_id(&r.presentation)
                    && annotation(&r.annotation)
            }
            Self::Receipt(r) => {
                id(&r.session)
                    && counter(r.report)
                    && counter(r.attempt)
                    && id(&r.candidate)
                    && digest(&r.payload_sha256)
                    && r.accepted == r.phase.activated()
                    && r.code.as_ref().is_none_or(pin)
                    && (!r.accepted || r.code.is_some())
                    && ((r.phase == Phase::Presented) == r.presentation.is_some())
                    && optional_id(&r.presentation)
                    && r.error.is_some() == r.phase.failed()
                    && r.error.as_ref().is_none_or(problem)
                    && r.warnings.len() <= 8
                    && r.warnings.iter().all(problem)
            }
            Self::Capabilities(c) => {
                id(&c.host)
                    && c.versions == [1, 2]
                    && c.payload_formats.len() <= 3
                    && c.payload_formats
                        .iter()
                        .enumerate()
                        .all(|(i, f)| !c.payload_formats[..i].contains(f))
                    && c.max_payload_bytes == MAX_PAYLOAD
                    && c.max_reports == RETAIN
                    && c.max_receipts == RETAIN
            }
        };
        valid.then_some(()).ok_or_else(|| {
            "Invalid development v2 message: identity, digest, bounds or phase".into()
        })
    }
    pub fn decode(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() > MAX_WIRE {
            return Err("Development message exceeds wire limit".into());
        }
        let message: Self = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
        message.validate()?;
        Ok(message)
    }
    pub fn encode(&self) -> Result<Vec<u8>, String> {
        self.validate()?;
        struct Writer(Vec<u8>);
        impl std::io::Write for Writer {
            fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
                if data.len() > MAX_WIRE - self.0.len() {
                    return Err(std::io::Error::other(
                        "Development message exceeds wire limit",
                    ));
                }
                self.0.extend_from_slice(data);
                Ok(data.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let mut out = Writer(Vec::new());
        serde_json::to_writer(&mut out, self).map_err(|e| e.to_string())?;
        Ok(out.0)
    }
}

/// v1 stays unpinned; a schema-bearing message cannot enter the unversioned
/// receipt reader. Newer versions require explicit agreement by both peers.
pub fn negotiate(requested: Option<u8>, versions: &[u8]) -> Result<u8, String> {
    let version = requested.unwrap_or(1);
    if matches!(version, 1 | 2) && versions.contains(&version) {
        Ok(version)
    } else {
        Err("Unsupported development protocol".into())
    }
}
pub fn legacy_receipt(value: &Value) -> Result<bool, String> {
    if value.get("schema").is_some() || !value["next_file"].is_string() {
        return Err("Expected v1 receipt".into());
    }
    value["accepted"]
        .as_bool()
        .ok_or_else(|| "Expected v1 acceptance".into())
}
pub fn legacy_report(value: &Value) -> Result<&Value, String> {
    if value["schema"] == "fluxr-development-report-v1" {
        Ok(value)
    } else {
        Err("Expected v1 report".into())
    }
}

#[cfg(test)]
#[path = "protocol_tests.rs"]
mod tests;
