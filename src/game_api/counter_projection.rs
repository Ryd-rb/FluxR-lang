//! Shape-compatible FLX-001 counter-map envelope. This deliberately excludes
//! transforms/assets/tickets; only the richer codec can restore a full game root.
use super::*;
use serde::{Deserialize, Serialize};

pub const COUNTER_PAYLOAD_VERSION: &str = "fluxr-memory-service-v1";
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CounterObject {
    pub logical_id: String,
    pub counter: i32,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CounterMapSnapshot {
    pub service_id: String,
    pub payload_version: String,
    pub abi_version: String,
    /// Validated FLX-001 Context supplied by the coordinator, preserved exactly.
    pub input: serde_json::Value,
    pub retained_bytes: String,
    pub in_flight_policy: String,
    pub objects: Vec<CounterObject>,
    pub events: Vec<String>,
    pub event_cursor: String,
    pub rng_state_hex: String,
}
fn id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value.as_bytes()[0].is_ascii_lowercase()
        && value
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-'))
}
fn counter(value: &str) -> Result<u64, ApiError> {
    if value.is_empty()
        || (value.len() > 1 && value.starts_with('0'))
        || !value.bytes().all(|b| b.is_ascii_digit())
    {
        return Err(ApiError::Shape);
    }
    value.parse().map_err(|_| ApiError::Shape)
}
impl CounterMapSnapshot {
    pub fn validate(&self) -> Result<(), ApiError> {
        if self.service_id != "memory"
            || self.payload_version != COUNTER_PAYLOAD_VERSION
            || self.abi_version != ABI_VERSION
            || self.in_flight_policy != "quiesce_and_drain"
        {
            return Err(ApiError::Incompatible);
        }
        if self.objects.len() > 256 || self.events.len() > 1024 {
            return Err(ApiError::Oversized);
        }
        if self.objects.iter().any(|o| !id(&o.logical_id))
            || self
                .objects
                .windows(2)
                .any(|p| p[0].logical_id >= p[1].logical_id)
            || self.events.iter().any(|e| !id(e))
        {
            return Err(ApiError::Shape);
        }
        counter(&self.retained_bytes)?;
        if counter(&self.event_cursor)? > self.events.len() as u64 {
            return Err(ApiError::Shape);
        }
        if self.rng_state_hex.len() != 16
            || !self
                .rng_state_hex
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            || u64::from_str_radix(&self.rng_state_hex, 16).map_err(|_| ApiError::Shape)? == 0
        {
            return Err(ApiError::Shape);
        }
        Ok(())
    }
    /// Context authentication/complete schema admission remains the host's job.
    pub fn decode(bytes: &[u8], budget: usize) -> Result<Self, ApiError> {
        if bytes.len() > budget.min(CHECKPOINT_MAX_BYTES) {
            return Err(ApiError::Oversized);
        }
        let value: Self = serde_json::from_slice(bytes).map_err(|_| ApiError::Shape)?;
        value.validate()?;
        Ok(value)
    }
    pub fn encode(&self, budget: usize) -> Result<Vec<u8>, ApiError> {
        self.validate()?;
        let bytes = serde_json::to_vec(self).map_err(|_| ApiError::Shape)?;
        if bytes.len() > budget.min(CHECKPOINT_MAX_BYTES) {
            return Err(ApiError::Oversized);
        }
        Ok(bytes)
    }
}
