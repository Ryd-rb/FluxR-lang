use super::*;
use protocol::{ErrorCode, Phase, Receipt, Report};
use sha2::{Digest, Sha256};
use std::sync::OnceLock;

/// Identity sampled from the host that owns the running code.
#[derive(Clone, Debug)]
pub struct HostSnapshot {
    pub code: CodePin,
    pub module: Option<String>,
    pub state_revision: Option<String>,
    pub presentation: Option<String>,
    pub format: PayloadFormat,
}

pub fn executable_digest() -> Result<String, String> {
    static ID: OnceLock<Result<String, String>> = OnceLock::new();
    ID.get_or_init(|| {
        let mut file = fs::File::open(std::env::current_exe().map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
        let mut hash = Sha256::new();
        io::copy(&mut file, &mut hash).map_err(|e| e.to_string())?;
        Ok(format!("{:x}", hash.finalize()))
    })
    .clone()
}

#[derive(Default)]
pub(super) struct Ledger {
    pub current: Option<HostSnapshot>,
    pub game_controls: Option<bool>,
    reports: VecDeque<(Report, PayloadFormat)>,
    receipts: VecDeque<(String, Receipt)>,
    high_water: u64,
    awaiting_presentation: Option<Receipt>,
    pub last_attempt: Option<u64>,
}

fn retain<T>(items: &mut VecDeque<T>, value: T) {
    if items.len() == protocol::RETAIN {
        items.pop_front();
    }
    items.push_back(value);
}

impl Ledger {
    pub fn report(
        &mut self,
        dir: &Path,
        sequence: u64,
        host: &str,
        delivery: u64,
        mut annotation: serde_json::Value,
        captured: Option<&HostSnapshot>,
    ) -> Result<PathBuf, String> {
        let snapshot = captured
            .or(self.current.as_ref())
            .ok_or("Host has no admitted source identity")?;
        let session = dir
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or("Invalid session directory")?
            .to_owned();
        annotation["preview"] = serde_json::json!({"directory":dir,"next_file":format!("preview-{delivery}.json"),
            "payload_format":snapshot.format,"delivery":"Atomically rename a version 2 request envelope to preview-N.json. Read receipt-N.json, or receipt-N.error.json for an uncorrelatable input. Delivery numbers are sequential and independent of logical attempt IDs."});
        annotation["capabilities"] =
            serde_json::to_value(Message::Capabilities(protocol::Capabilities {
                host: host.into(),
                versions: vec![1, 2],
                payload_formats: vec![snapshot.format],
                source_inspection: annotation["components"]
                    .as_array()
                    .is_some_and(|rows| rows.iter().any(|r| r["metadata"]["source"].is_object())),
                state_observation: snapshot.state_revision.is_some(),
                stepping: self.game_controls.is_some(),
                replay: self.game_controls == Some(true),
                checkpoints: self.game_controls == Some(true),
                restore_code: self.game_controls.is_some(),
                restore_state: self.game_controls == Some(true),
                cancellation: self.game_controls.is_some(),
                max_payload_bytes: protocol::MAX_PAYLOAD,
                max_reports: protocol::RETAIN,
                max_receipts: protocol::RETAIN,
            }))
            .map_err(|e| e.to_string())?;
        let mut report = Report {
            session,
            report: sequence,
            host: host.into(),
            module: snapshot.module.clone(),
            code: snapshot.code.clone(),
            state_revision: snapshot.state_revision.clone(),
            presentation: snapshot.presentation.clone(),
            annotation,
        };
        let message = Message::Report(report.clone());
        let bytes = message.encode()?;
        let path = dir.join(format!("report-{sequence}.json"));
        super::publish_bytes(&path, &bytes).map_err(|e| e.to_string())?;
        report.annotation = serde_json::Value::Null;
        retain(&mut self.reports, (report, snapshot.format));
        Ok(path)
    }

    fn admit(
        &mut self,
        r: &Request,
        fingerprint: String,
        current: impl FnOnce(&Request) -> Result<HostSnapshot, String>,
    ) -> Result<Receipt, Receipt> {
        let mut receipt = Receipt {
            session: r.session.clone(),
            report: r.report,
            attempt: r.attempt,
            candidate: r.candidate.clone(),
            payload_sha256: r.payload_sha256.clone(),
            phase: Phase::Rejected,
            accepted: false,
            code: None,
            presentation: None,
            error: None,
            warnings: vec![],
            duplicate: false,
        };
        // A foreign session cannot reserve a slot or reveal another session's receipt.
        if self
            .reports
            .back()
            .is_none_or(|(report, _)| report.session != r.session)
        {
            receipt.phase = Phase::Expired;
            receipt.error = Some(Problem::new(ErrorCode::Expired, "Unknown session"));
            return Err(receipt);
        }
        self.last_attempt = Some(r.attempt);
        if let Some((previous, outcome)) =
            self.receipts.iter().find(|(_, x)| x.attempt == r.attempt)
        {
            if previous == &fingerprint {
                let mut replay = outcome.clone();
                replay.duplicate = true;
                return Err(replay);
            }
            receipt.error = Some(Problem::new(
                ErrorCode::Conflict,
                "Attempt already identifies another request",
            ));
            return Err(receipt);
        }
        if r.attempt <= self.high_water {
            receipt.phase = Phase::Expired;
            receipt.error = Some(Problem::new(
                ErrorCode::Expired,
                "Attempt is no longer retained",
            ));
            return Err(receipt);
        }
        self.high_water = r.attempt;
        let result = (|| {
            let (report, format) = self
                .reports
                .iter()
                .find(|(report, _)| report.report == r.report)
                .ok_or_else(|| Problem::new(ErrorCode::Expired, "Report is no longer retained"))?;
            if *format != r.payload_format || r.module != report.module {
                return Err(Problem::new(
                    ErrorCode::InvalidRequest,
                    "Payload or module differs from the report",
                ));
            }
            let live = current(r).map_err(|e| Problem::new(ErrorCode::Unsupported, &e))?;
            receipt.code = Some(live.code.clone());
            if live.module != report.module || live.format != *format {
                return Err(Problem::new(
                    ErrorCode::Conflict,
                    "Host module differs from report",
                ));
            }
            r.check_base(report, &live.code, live.state_revision.as_deref())
        })();
        match result {
            Ok(()) => Ok(receipt),
            Err(error) => Err(self.finish(receipt, fingerprint, Err(error))),
        }
    }

    fn finish(
        &mut self,
        mut receipt: Receipt,
        fingerprint: String,
        result: Result<CodePin, Problem>,
    ) -> Receipt {
        match result {
            Ok(code) => {
                receipt.phase = Phase::Activated;
                receipt.accepted = true;
                receipt.code = Some(code);
                self.awaiting_presentation = Some(receipt.clone());
            }
            Err(error) => {
                if error.code == ErrorCode::Expired {
                    receipt.phase = Phase::Expired;
                } else if error.code == ErrorCode::Cancelled {
                    receipt.phase = Phase::Cancelled;
                }
                receipt.error = Some(error);
            }
        }
        retain(&mut self.receipts, (fingerprint, receipt.clone()));
        receipt
    }
}

/// A single immutable, bounded delivery held while an owner prepares a candidate.
pub struct Delivery {
    prepared: std::cell::Cell<bool>,
    path: PathBuf,
    number: u64,
    body: Body,
}
enum Body {
    Legacy(String),
    Bound {
        request: Request,
        receipt: Receipt,
        fingerprint: String,
    },
}
impl Delivery {
    /// Check again at the actual owner-lane safe point after off-thread preparation.
    pub fn recheck(&self, live: &HostSnapshot) -> Result<(), Problem> {
        let Some(r) = self.request() else {
            return Ok(());
        };
        if r.module != live.module
            || r.payload_format != live.format
            || r.expected_code != live.code
        {
            return Err(Problem::new(
                ErrorCode::StaleCode,
                "Code changed during preview preparation",
            ));
        }
        if let protocol::StatePolicy::ExactState { state_revision } = &r.state
            && live.state_revision.as_ref() != Some(state_revision)
        {
            return Err(Problem::new(
                ErrorCode::StaleState,
                "State changed during preview preparation",
            ));
        }
        Ok(())
    }
    pub fn mark_prepared(&self) -> Result<(), String> {
        if let Body::Bound { receipt, .. } = &self.body {
            let mut receipt = receipt.clone();
            receipt.phase = Phase::Prepared;
            let path = self
                .path
                .with_file_name(format!("prepared-{}.json", receipt.attempt));
            publish_bytes(&path, &Message::Receipt(receipt).encode()?)
                .map_err(|e| e.to_string())?;
            self.prepared.set(true);
        }
        Ok(())
    }
    pub fn payload(&self) -> &str {
        match &self.body {
            Body::Legacy(s) => s,
            Body::Bound { request, .. } => &request.payload,
        }
    }
    pub fn request(&self) -> Option<&Request> {
        match &self.body {
            Body::Legacy(_) => None,
            Body::Bound { request, .. } => Some(request),
        }
    }
}

impl Session {
    /// Publish an independent milestone after the rendering owner actually presents this code.
    /// Receipt delivery failure and observation failure never change the recorded activation.
    pub(super) fn observe_snapshot(&mut self, snapshot: &HostSnapshot) {
        let Some((receipt, id)) = self
            .bound
            .awaiting_presentation
            .as_ref()
            .zip(snapshot.presentation.as_ref())
        else {
            return;
        };
        if receipt.code.as_ref() != Some(&snapshot.code) {
            return;
        }
        let Some(dir) = &self.dir else {
            return;
        };
        let path = dir.join(format!("presentation-{}.json", receipt.attempt));
        let mut observed = receipt.clone();
        observed.phase = Phase::Presented;
        observed.presentation = Some(id.clone());
        let published = Message::Receipt(observed)
            .encode()
            .and_then(|bytes| publish_bytes(&path, &bytes).map_err(|e| e.to_string()));
        if published.is_ok() {
            let phase = format!("Attempt {} presented ({})", receipt.attempt, id);
            self.bound.awaiting_presentation = None;
            self.phase_notice(phase);
        }
    }
    /// Called only on the interactive owner's thread at its checked publication point.
    pub fn apply_candidate(
        &mut self,
        current: impl FnOnce(&Request) -> Result<HostSnapshot, String>,
        apply: impl FnOnce(&str, Option<&Request>) -> Result<Option<CodePin>, String>,
    ) -> Result<(), String> {
        let Some(delivery) = self.begin_candidate(current)? else {
            return Ok(());
        };
        let result = apply(delivery.payload(), delivery.request())
            .map_err(|e| Problem::new(ErrorCode::Validation, &e));
        self.finish_candidate(delivery, result)
    }

    fn save_outcome(&mut self, path: PathBuf, value: serde_json::Value) {
        if let Err(e) = publish(&path, &value) {
            eprintln!("FluxR preview evaluated. Retrying receipt delivery: {e}");
            self.pending_receipt = Some((path, value));
        }
    }
    fn save_bound(&mut self, path: PathBuf, receipt: Receipt) -> Result<(), String> {
        let outcome = receipt
            .error
            .as_ref()
            .map_or(Ok(()), |p| Err(p.message.clone()));
        let detail = format!(
            "Attempt {} {:?}{}",
            receipt.attempt,
            receipt.phase,
            receipt
                .error
                .as_ref()
                .map(|p| format!(": {}", p.message))
                .unwrap_or_default()
        );
        let message = Message::Receipt(receipt);
        message.validate()?;
        self.phase_notice(detail);
        self.save_outcome(
            path,
            serde_json::to_value(message).map_err(|e| e.to_string())?,
        );
        outcome
    }
    pub fn begin_candidate(
        &mut self,
        current: impl FnOnce(&Request) -> Result<HostSnapshot, String>,
    ) -> Result<Option<Delivery>, String> {
        if self.in_flight.is_some() || self.pending_receipt.is_some() {
            return Err("Previous preview is still pending".into());
        }
        let dir = self.dir.clone().ok_or("Submit a report first")?;
        let n = self.attempt;
        self.attempt = protocol::next_counter(n)?;
        let path = dir.join(format!("receipt-{n}.json"));
        let body = if self.config.preview_protocol == 1 {
            match read_text(
                &dir.join(format!("preview-{n}.fluxr")),
                protocol::MAX_PAYLOAD as u64,
            ) {
                Ok(s) => Body::Legacy(s.strip_prefix('\u{feff}').map(str::to_owned).unwrap_or(s)),
                Err(error) => {
                    self.save_outcome(path,serde_json::json!({"accepted":false,"error":error,"next_file":format!("preview-{}.fluxr",self.attempt)}));
                    return Err(error);
                }
            }
        } else {
            let decoded = read_text(
                &dir.join(format!("preview-{n}.json")),
                protocol::MAX_WIRE as u64,
            )
            .and_then(|text| Message::decode(text.as_bytes()))
            .and_then(|m| {
                if let Message::Request(r) = m {
                    Ok(r)
                } else {
                    Err("Expected development version 2 request".into())
                }
            });
            let r = match decoded {
                Ok(request) => request,
                Err(error) => {
                    self.save_outcome(dir.join(format!("receipt-{n}.error.json")),serde_json::json!({"error":Problem::new(ErrorCode::InvalidRequest,&error),"delivery":n}));
                    return Err(error);
                }
            };
            let fingerprint = protocol::sha256(&serde_json::to_vec(&r).map_err(|e| e.to_string())?);
            match self.bound.admit(&r, fingerprint.clone(), current) {
                Err(receipt) => {
                    self.save_bound(path, receipt)?;
                    return Ok(None);
                }
                Ok(receipt) => Body::Bound {
                    request: r,
                    receipt,
                    fingerprint,
                },
            }
        };
        self.in_flight = Some(n);
        Ok(Some(Delivery {
            prepared: Default::default(),
            path,
            number: n,
            body,
        }))
    }

    pub fn finish_candidate(
        &mut self,
        delivery: Delivery,
        result: Result<Option<CodePin>, Problem>,
    ) -> Result<(), String> {
        if self.in_flight != Some(delivery.number) || delivery.path.parent() != self.dir.as_deref()
        {
            return Err("Delivery is not owned by this session".into());
        }
        self.in_flight = None;
        if delivery.prepared.get()
            && let Some(r) = delivery.request()
        {
            self.phase_notice(format!("Attempt {} prepared", r.attempt));
        }
        match delivery.body {
            Body::Legacy(_) => {
                let outcome = result.map(|_| ()).map_err(|e| e.message);
                self.save_outcome(delivery.path,serde_json::json!({"accepted":outcome.is_ok(),"error":outcome.as_ref().err(),"next_file":format!("preview-{}.fluxr",self.attempt)}));
                outcome
            }
            Body::Bound {
                receipt,
                fingerprint,
                ..
            } => {
                let receipt = self.bound.finish(
                    receipt,
                    fingerprint,
                    result.and_then(|code| {
                        code.ok_or_else(|| {
                            Problem::new(ErrorCode::Unknown, "Host supplied no activation identity")
                        })
                    }),
                );
                self.save_bound(delivery.path, receipt)
            }
        }
    }
}

#[cfg(test)]
#[path = "bound_tests.rs"]
mod tests;
