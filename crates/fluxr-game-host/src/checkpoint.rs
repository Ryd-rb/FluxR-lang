//! Canonical bounded checkpoint envelope. Retained code/asset capabilities are
//! local pins; deserialized bytes alone never authorize executable activation.
use crate::{Fault, Result, input::InputSnapshot, simulation::Configuration, state_schema::Schema};
use fluxr::{
    game_api::{Owner, conformance::MemoryService},
    structured::Value,
    tasks,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const FORMAT: &str = "fluxr-world-checkpoint-v1";
pub const MAX_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_JSON_DEPTH: usize = 96;
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorldImage {
    pub pin: tasks::WorldPin,
    pub state: Value,
    pub seed: u64,
    pub rng: u64,
    pub input: InputSnapshot,
    pub event_cursor: u64,
    pub closed: bool,
    pub configuration: Option<Configuration>,
    /// Historical v1 field name; carries the complete pinned physics payload.
    /// Local retained asset capabilities bind the asset revision separately.
    pub empty_native: Vec<u8>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderImage {
    pub provider: String,
    pub payload_version: String,
    pub sha256: String,
    pub bytes: Vec<u8>,
}
impl ProviderImage {
    pub fn conformance(service: &MemoryService) -> Result<Self> {
        let bytes = service.snapshot(MAX_BYTES).map_err(Fault::api)?;
        Ok(Self {
            provider: "flx-013-conformance".into(),
            payload_version: fluxr::game_api::conformance::PAYLOAD_VERSION.into(),
            sha256: crate::digest(&bytes),
            bytes,
        })
    }
    pub fn restore(&self, owner: Owner) -> Result<fluxr::game_api::conformance::StagedRestore> {
        if self.provider != "flx-013-conformance"
            || self.payload_version != fluxr::game_api::conformance::PAYLOAD_VERSION
        {
            return Err(unsupported(&self.provider));
        }
        if self.sha256 != crate::digest(&self.bytes) {
            return Err(corrupt());
        }
        MemoryService::stage_restore(&self.bytes, owner, MAX_BYTES, None).map_err(Fault::api)
    }
}
pub fn unsupported(provider: &str) -> Fault {
    Fault::new(
        "unsupported_checkpoint_capability",
        "checkpoint",
        format!("production provider {provider} requires its own FLX-027/025 qualification"),
    )
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Data {
    pub format: String,
    pub native_identity: String,
    pub schema: Schema,
    pub schema_sha256: String,
    pub world: WorldImage,
    pub tasks: BTreeMap<String, tasks::checkpoint::Image>,
    pub task_shapes: BTreeMap<String, Schema>,
    pub memory: BTreeMap<String, i64>,
    pub events: Vec<(String, i32)>,
    pub providers: Vec<ProviderImage>,
    pub effect_watermark: u64,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    sha256: String,
    data: Data,
}
fn corrupt() -> Fault {
    Fault::new(
        "corrupt_checkpoint",
        "checkpoint",
        "noncanonical, corrupt or incompatible checkpoint",
    )
}
fn depth_bound(bytes: &[u8]) -> Result<()> {
    if bytes.len() > MAX_BYTES {
        return Err(corrupt());
    }
    let (mut depth, mut quoted, mut escaped) = (0usize, false, false);
    for b in bytes {
        if quoted {
            if escaped {
                escaped = false;
            } else if *b == b'\\' {
                escaped = true;
            } else if *b == b'"' {
                quoted = false;
            }
        } else {
            match b {
                b'"' => quoted = true,
                b'[' | b'{' => {
                    depth += 1;
                    if depth > MAX_JSON_DEPTH {
                        return Err(corrupt());
                    }
                }
                b']' | b'}' => depth = depth.checked_sub(1).ok_or_else(corrupt)?,
                _ => (),
            }
        }
    }
    if depth != 0 || quoted {
        return Err(corrupt());
    }
    Ok(())
}
impl Data {
    pub fn validate(&self) -> Result<()> {
        if self.format != FORMAT
            || self.native_identity != crate::native_identity()
            || self.world.pin.abi_version != fluxr::game_api::ABI_VERSION
            || self.schema_sha256 != self.schema.fingerprint()?
            || self.schema.id != self.world.pin.state_schema_id
            || self.tasks.len() > 1024
            || self.memory.len() > 1024
            || self.events.len() > 1024
            || self.providers.len() > 1
            || self.world.seed == 0
            || self.world.rng == 0
        {
            return Err(corrupt());
        }
        if let Some(c) = &self.world.configuration {
            c.validate()?;
        }
        // Validate the captured complete input itself; its edges refer to the
        // prior held state, reconstructed from the complete edge snapshot.
        let previous =
            (self.world.input.held & !self.world.input.pressed) | self.world.input.released;
        self.world.input.validate(
            previous,
            self.world
                .input
                .events
                .first()
                .map_or(self.world.event_cursor, |e| e.sequence.saturating_sub(1)),
        )?;
        if self
            .world
            .input
            .events
            .last()
            .is_some_and(|e| e.sequence != self.world.event_cursor)
        {
            return Err(corrupt());
        }
        self.schema.validate(&self.world.state)?;
        if self.tasks.len() != self.task_shapes.len() {
            return Err(corrupt());
        }
        for (id, t) in &self.tasks {
            if id != &t.pin.task_id || t.schema.id != self.schema.id {
                return Err(corrupt());
            }
            let shape = self.task_shapes.get(id).ok_or_else(corrupt)?;
            t.schema.validate().map_err(|_| corrupt())?;
            if shape.id != t.schema.id
                || t.cells.len() != t.schema.cells
                || t.terminal
                    .as_ref()
                    .is_some_and(|s| s.len() != t.schema.cells)
            {
                return Err(corrupt());
            }
            shape.validate(&task_value(&t.cells))?;
            if let Some(cells) = &t.terminal {
                shape.validate(&task_value(cells))?;
            }
        }
        for p in &self.providers {
            if p.sha256 != crate::digest(&p.bytes) || p.bytes.len() > MAX_BYTES {
                return Err(corrupt());
            }
            if p.provider != "flx-013-conformance" {
                return Err(unsupported(&p.provider));
            }
        }
        Ok(())
    }
    pub fn encode(&self) -> Result<Vec<u8>> {
        self.validate()?;
        let payload = serde_json::to_vec(self).map_err(|_| corrupt())?;
        let bytes = serde_json::to_vec(&Envelope {
            sha256: crate::digest(&payload),
            data: self.clone(),
        })
        .map_err(|_| corrupt())?;
        depth_bound(&bytes)?;
        Ok(bytes)
    }
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        depth_bound(bytes)?;
        let envelope: Envelope = serde_json::from_slice(bytes).map_err(|_| corrupt())?;
        // Reject duplicates, alternate number representations and unknown keys.
        if serde_json::to_vec(&envelope).map_err(|_| corrupt())? != bytes
            || envelope.sha256
                != crate::digest(&serde_json::to_vec(&envelope.data).map_err(|_| corrupt())?)
        {
            return Err(corrupt());
        }
        envelope.data.validate()?;
        Ok(envelope.data)
    }
}
pub fn task_value(cells: &[i64]) -> Value {
    Value::Record(
        cells
            .iter()
            .copied()
            .map(Value::I64)
            .collect::<Vec<_>>()
            .into(),
    )
}
pub fn task_cells(value: Value) -> Result<Vec<i64>> {
    let Value::Record(fields) = value else {
        return Err(corrupt());
    };
    fields
        .iter()
        .map(|v| {
            if let Value::I64(n) = v {
                Ok(*n)
            } else {
                Err(corrupt())
            }
        })
        .collect()
}

#[derive(Clone, Copy, Debug)]
pub enum RollbackMode {
    LogicalState,
    RequireReversible,
}
#[derive(Clone, Debug, Serialize)]
pub struct RestoreReceipt {
    pub publication_epoch: String,
    pub restored_tick: u64,
    pub handles_reissued: usize,
    /// External effects already emitted stay emitted. IDs are never rewound.
    pub irreversible_effects_since_checkpoint: Vec<u64>,
}
