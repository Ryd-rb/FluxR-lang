//! Additive exact-revision control profile. Released control v1 is unchanged.
use super::*;

pub const PINNED_CONTROL_PROTOCOL: &str = "fluxr-pinned-control-v1";

/// The ModulePin vocabulary from game runtime contract v1. The revision is a
/// canonical decimal string on the wire, distinct from source content identity.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModulePin {
    pub name: String,
    #[serde(with = "counter")]
    pub revision: u64,
    pub source_sha256: String,
    #[serde(deserialize_with = "required_digest")]
    pub native_digest: Option<String>,
}
fn required_digest<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> std::result::Result<Option<String>, D::Error> {
    Option::<String>::deserialize(d)
}
mod counter {
    use super::*;
    pub fn serialize<S: serde::Serializer>(n: &u64, s: S) -> std::result::Result<S::Ok, S::Error> {
        s.serialize_str(&n.to_string())
    }
    pub fn deserialize<'de, D: serde::Deserializer<'de>>(
        d: D,
    ) -> std::result::Result<u64, D::Error> {
        let text = String::deserialize(d)?;
        if text.is_empty()
            || (text.len() > 1 && text.starts_with('0'))
            || !text.bytes().all(|b| b.is_ascii_digit())
        {
            return Err(serde::de::Error::custom(
                "revision must be a canonical decimal string",
            ));
        }
        text.parse().map_err(serde::de::Error::custom)
    }
}
impl ModulePin {
    fn validate(&self) -> Result<()> {
        fn digest(text: &str) -> bool {
            text.len() == 64
                && text
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        }
        if !valid_name(&self.name)
            || !digest(&self.source_sha256)
            || self.native_digest.as_deref().is_some_and(|s| !digest(s))
        {
            return Err(RuntimeError::new(
                "invalid_request",
                "invalid module pin name or digest",
            ));
        }
        Ok(())
    }
}
impl From<&ModuleInfo> for ModulePin {
    fn from(info: &ModuleInfo) -> Self {
        Self {
            name: info.name.clone(),
            revision: info.revision,
            source_sha256: info.source_sha256.clone(),
            native_digest: info.native_digest.clone(),
        }
    }
}
impl ModuleSnapshot {
    pub fn pin(&self) -> ModulePin {
        ModulePin {
            name: self.revision.name.clone(),
            revision: self.revision.number,
            source_sha256: self.revision.source_sha256.clone(),
            native_digest: self.revision.native_digest.clone(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PinnedCall {
    pub expected: ModulePin,
    pub export: String,
    #[serde(default)]
    pub inputs: Vec<Value>,
    #[serde(default)]
    pub arguments: Vec<Value>,
    #[serde(default)]
    pub limits: Limits,
}

/// Admission failures never prepare an export or enter checked/native code.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PinRejection {
    pub observed: Option<ModulePin>,
    pub error: RuntimeError,
}

/// Only Runtime::capture_pinned can construct this admitted, retained snapshot.
#[derive(Clone)]
pub struct PinnedSnapshot(pub(super) ModuleSnapshot);
impl PinnedSnapshot {
    pub fn pin(&self) -> ModulePin {
        self.0.pin()
    }
    pub fn snapshot(&self) -> &ModuleSnapshot {
        &self.0
    }
    pub fn call(
        &self,
        export: &str,
        inputs: &[Value],
        arguments: &[Value],
        limits: Limits,
    ) -> PinnedCallReceipt {
        let pin = self.pin();
        let mut receipt = PinnedCallReceipt {
            requested: pin.clone(),
            observed: Some(pin.clone()),
            executed: None,
            phase: "checking".into(),
            result: None,
            error: None,
        };
        let checked = self.0.config.admit_limits(limits).and_then(|_| {
            if self.0.module().export_signatures().contains_key(export) {
                Ok(())
            } else {
                Err(RuntimeError::new(
                    "not_found",
                    format!("unknown export {export}"),
                ))
            }
        });
        if let Err(error) = checked {
            receipt.error = Some(error);
            return receipt;
        }
        // This is the execution-attempt boundary. Argument validation, fuel and
        // first traps remain the checked evaluator's responsibility. The same
        // retained snapshot dispatches and labels success AND execution errors.
        receipt.executed = Some(pin);
        receipt.phase = "execution".into();
        match self.0.call(export, inputs, arguments, limits) {
            Ok(result) => {
                receipt.result = Some(PinnedCallResult {
                    value: result.value,
                    route: result.route,
                })
            }
            Err(error) => receipt.error = Some(error),
        }
        receipt
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PinnedCallResult {
    pub value: Value,
    pub route: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PinnedCallReceipt {
    pub requested: ModulePin,
    /// Captured registry identity, never a later name lookup.
    pub observed: Option<ModulePin>,
    /// Some only after handing this exact snapshot to the checked evaluator.
    /// Argument validation can still fail before the first body instruction.
    pub executed: Option<ModulePin>,
    pub phase: String,
    pub result: Option<PinnedCallResult>,
    pub error: Option<RuntimeError>,
}
impl Runtime {
    /// Capture under the registry read lock, release it, then compare every pin
    /// component. Successful capture is admission's linearization point. No
    /// historical lookup or fresh name resolution occurs after this boundary.
    pub fn capture_pinned(
        &self,
        expected: &ModulePin,
    ) -> std::result::Result<PinnedSnapshot, PinRejection> {
        let reject = |error| PinRejection {
            observed: None,
            error,
        };
        expected.validate().map_err(reject)?;
        let snapshot = self.snapshot(&expected.name).map_err(reject)?;
        let observed = snapshot.pin();
        if observed != *expected {
            return Err(PinRejection {
                observed: Some(observed),
                error: RuntimeError::new(
                    "conflict",
                    "admission: expected module identity is not active",
                ),
            });
        }
        Ok(PinnedSnapshot(snapshot))
    }
    pub fn call_pinned(&self, call: &PinnedCall) -> PinnedCallReceipt {
        match self.capture_pinned(&call.expected) {
            Ok(snapshot) => snapshot.call(&call.export, &call.inputs, &call.arguments, call.limits),
            Err(rejection) => PinnedCallReceipt {
                requested: call.expected.clone(),
                observed: rejection.observed,
                executed: None,
                phase: "admission".into(),
                result: None,
                error: Some(rejection.error),
            },
        }
    }
}

/// A separate negotiated synchronous profile; it does not claim world/task
/// provenance or the game coordinator's admission/idempotency guarantees.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PinnedControlRequest {
    pub protocol: String,
    pub token: String,
    pub call: PinnedCall,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PinnedControlResponse {
    pub protocol: String,
    pub receipt: PinnedCallReceipt,
}
pub fn handle_pinned_control_request(
    runtime: &Runtime,
    request: PinnedControlRequest,
    token: &str,
) -> PinnedControlResponse {
    let error = if request.protocol != PINNED_CONTROL_PROTOCOL {
        Some(RuntimeError::new(
            "version",
            "unsupported pinned control profile",
        ))
    } else if !token_equal(request.token.as_bytes(), token.as_bytes()) {
        Some(RuntimeError::new("authentication", "control token differs"))
    } else {
        None
    };
    let receipt = if let Some(error) = error {
        PinnedCallReceipt {
            requested: request.call.expected,
            observed: None,
            executed: None,
            phase: "admission".into(),
            result: None,
            error: Some(error),
        }
    } else {
        runtime.call_pinned(&request.call)
    };
    PinnedControlResponse {
        protocol: PINNED_CONTROL_PROTOCOL.into(),
        receipt,
    }
}

#[derive(Serialize)]
#[serde(untagged)]
pub enum ControlLineResponse {
    Legacy(ControlResponse),
    Pinned(PinnedControlResponse),
}
impl From<ControlResponse> for ControlLineResponse {
    fn from(response: ControlResponse) -> Self {
        Self::Legacy(response)
    }
}
/// Both transports use this strict decoder. Trying the additive profile never
/// broadens the released ControlRequest/Command decoder or retries execution.
pub fn handle_control_line(runtime: &Runtime, bytes: &[u8], token: &str) -> ControlLineResponse {
    if bytes.len() > MAX_CONTROL_BYTES {
        return ControlResponse::from_result(Err(RuntimeError::new(
            "input_limit",
            "control request exceeds byte limit",
        )))
        .into();
    }
    match serde_json::from_slice::<ControlRequest>(bytes) {
        Ok(request) => handle_control_request(runtime, request, token).into(),
        Err(legacy_error) => match serde_json::from_slice::<PinnedControlRequest>(bytes) {
            Ok(request) => {
                ControlLineResponse::Pinned(handle_pinned_control_request(runtime, request, token))
            }
            Err(_) => ControlResponse::from_result(Err(RuntimeError::new(
                "invalid_request",
                legacy_error.to_string(),
            )))
            .into(),
        },
    }
}
/// A bounded encoding failure preserves executed identity and never retries a
/// callback. Includes the newline in the same bound used by TCP and stdio.
pub fn encode_control_line(mut response: ControlLineResponse) -> Result<Vec<u8>> {
    let mut payload = match bounded_json(&response, MAX_CONTROL_BYTES - 1) {
        Ok(bytes) => bytes,
        Err(error) => {
            match &mut response {
                ControlLineResponse::Legacy(legacy) => {
                    *legacy = ControlResponse::from_result(Err(error))
                }
                ControlLineResponse::Pinned(pinned) => {
                    pinned.receipt.result = None;
                    pinned.receipt.error = Some(error);
                }
            }
            bounded_json(&response, MAX_CONTROL_BYTES - 1)?
        }
    };
    payload.push(b'\n');
    Ok(payload)
}
