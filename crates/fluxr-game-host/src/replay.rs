//! Strict, bounded traces and a domain-separated semantic hash. This codec is
//! separate from released FluxR artifact readers and the game transport schema.
use crate::{
    CodeRevision, Fault, Game, Result, WorldGeneration, digest, input::InputSnapshot,
    simulation::Configuration,
};
use fluxr::structured::Value;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, path::Path, sync::Arc};

pub const TRACE_SCHEMA: &str = "fluxr-tick-trace-v1";
pub const STATE_SCHEMA: &str = "fluxr-semantic-state-v2";
pub const RNG: &str = "fluxr-game-xorshift64-13-7-17-v1";
pub const MAX_TRACE_TICKS: usize = crate::simulation::MAX_STEP_TICKS;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Provenance {
    pub runtime_identity: String,
    pub target: String,
    pub numeric: String,
    pub physics: String,
    pub host_profile: String,
    pub abi_version: String,
    pub native_identity: String,
    pub code_revision: CodeRevision,
    pub asset_revision: String,
    pub state_schema_id: String,
    pub state_descriptor: String,
    pub state_entities: Vec<Vec<usize>>,
    pub semantic_state_schema: String,
    pub configuration: Configuration,
    pub frame_instructions: u64,
    pub frame_cells: usize,
    pub frame_frames: usize,
    pub native_calls_per_tick: usize,
    pub seed: u64,
    pub rng: String,
}
impl Provenance {
    pub fn for_game(game: &Game, configuration: Configuration) -> Self {
        Self {
            runtime_identity: env!("FLUXR_RUNTIME_ID").into(),
            target: env!("FLUXR_BUILD_TARGET").into(),
            numeric: "checked-binary32-bits-v1".into(),
            physics: crate::physics::PROFILE.into(),
            host_profile: crate::HOST_PROFILE.into(),
            abi_version: fluxr::game_api::ABI_VERSION.into(),
            native_identity: crate::native_identity(),
            code_revision: game.world.pin.code_revision.clone(),
            asset_revision: game.world.pin.asset_revision.clone(),
            state_schema_id: game.world.pin.state_schema_id.clone(),
            state_descriptor: digest(&game.code.state_descriptor),
            state_entities: game.world.state_entities.as_ref().clone(),
            semantic_state_schema: STATE_SCHEMA.into(),
            configuration,
            frame_instructions: game.limits.instructions,
            frame_cells: game.limits.cells,
            frame_frames: game.limits.frames,
            native_calls_per_tick: 256,
            seed: game.world.seed,
            rng: RNG.into(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Trace {
    pub schema: String,
    pub provenance: Provenance,
    pub inputs: Vec<InputSnapshot>,
}
impl Trace {
    pub fn read(path: &Path) -> Result<Self> {
        let bytes = crate::manifest::read(path, 2 * 1024 * 1024)?;
        let trace: Self = serde_json::from_slice(&bytes)
            .map_err(|e| Fault::new("replay", "decode", e.to_string()))?;
        trace.provenance.configuration.validate()?;
        trace.validate_shape()?;
        Ok(trace)
    }
    pub fn validate_shape(&self) -> Result<()> {
        self.provenance.configuration.validate()?;
        if self.schema != TRACE_SCHEMA || self.inputs.len() > MAX_TRACE_TICKS {
            return Err(Fault::new(
                "replay",
                "admission",
                "unsupported trace schema or tick bound",
            ));
        }
        let n = self.inputs.len() as u64;
        if n.checked_mul(self.provenance.frame_instructions)
            .is_none_or(|v| v > crate::simulation::MAX_REQUEST_WORK)
            || n.checked_mul(self.provenance.frame_cells as u64)
                .is_none_or(|v| v > crate::simulation::MAX_REQUEST_WORK)
        {
            return Err(Fault::new(
                "busy",
                "admission",
                "replay aggregate request budget exceeded",
            ));
        }
        let (mut held, mut cursor) = (0, 0);
        for input in &self.inputs {
            cursor = input.validate(held, cursor)?;
            held = input.held;
        }
        Ok(())
    }
    pub fn validate(&self, expected: &Provenance) -> Result<()> {
        self.validate_shape()?;
        if self.provenance != *expected {
            return Err(Fault::new(
                "replay_provenance",
                "admission",
                "runtime/platform/numeric/physics/source/assets/configuration/seed provenance mismatch",
            ));
        }
        Ok(())
    }
}

fn framed(hash: &mut Sha256, bytes: &[u8]) {
    hash.update((bytes.len() as u64).to_le_bytes());
    hash.update(bytes);
}
fn value(hash: &mut Sha256, v: &Value) {
    match v {
        Value::Unit => hash.update([0]),
        Value::Bool(v) => hash.update([1, *v as u8]),
        Value::I64(v) => {
            hash.update([2]);
            hash.update(v.to_le_bytes());
        }
        Value::U64(v) => {
            hash.update([3]);
            hash.update(v.to_le_bytes());
        }
        Value::F32(bits) => {
            hash.update([4]);
            hash.update(bits.to_le_bytes());
        }
        Value::Record(fields) => {
            hash.update([5]);
            hash.update((fields.len() as u64).to_le_bytes());
            for v in fields.iter() {
                value(hash, v);
            }
        }
        Value::Variant(tag, payload) => {
            hash.update([6]);
            hash.update((*tag as u64).to_le_bytes());
            hash.update([payload.is_some() as u8]);
            if let Some(v) = payload {
                value(hash, v);
            }
        }
        Value::List(items) => {
            hash.update([7]);
            hash.update((items.len() as u64).to_le_bytes());
            for v in items.iter() {
                value(hash, v);
            }
        }
    }
}

/// Hash authored state, logical tick/input/event cursor/RNG/close, pinned
/// configuration and the primitive logical asset binding. Receipt freshness and
/// device presentation state are deliberately absent. Floats retain all bits,
/// including signed zero and checked NaN payloads, rather than JSON numbers.
pub fn semantic_hash(world: &WorldGeneration, provenance: &Provenance) -> String {
    let mut hash = Sha256::new();
    framed(&mut hash, STATE_SCHEMA.as_bytes());
    framed(
        &mut hash,
        &serde_json::to_vec(provenance).expect("fixed provenance"),
    );
    hash.update(world.tick.to_le_bytes());
    hash.update(world.rng.to_le_bytes());
    hash.update(world.event_cursor.to_le_bytes());
    hash.update([world.closed as u8]);
    let assets = world
        .resource_schema
        .as_ref()
        .map(|schema| {
            schema
                .project_assets(&world.state, &world.asset_logicals)
                .expect("committed asset references validated")
        })
        .unwrap_or_else(|| world.state.clone());
    let logical = project_state(
        &assets,
        &world.state_entities,
        &world.physics.logical_resources,
    )
    .expect("committed state resource paths validated before publication");
    value(&mut hash, &logical);
    framed(&mut hash, &world.physics.semantic);
    framed(
        &mut hash,
        &serde_json::to_vec(&world.input).expect("ordered bounded input"),
    );
    framed(&mut hash, b"unit-box");
    framed(&mut hash, provenance.asset_revision.as_bytes());
    format!("{:x}", hash.finalize())
}

/// Explicit logical-ID translation for this host profile. Entity reference
/// fields are declared by the manifest; arbitrary uints are never guessed.
pub fn logical_resources(game: &Game) -> BTreeMap<String, u64> {
    let mut resources = BTreeMap::from([("unit-box".into(), game.resource_handle().to_wire())]);
    resources.extend(
        game.world
            .physics
            .logical_resources
            .iter()
            .map(|(id, token)| (format!("entity-{id}"), *token)),
    );
    resources
}

/// Apply only explicit manifest-declared resource paths. A zero token denotes
/// an empty reference; every nonzero reference must be present in translation.
/// This visitor is shared by logical hashing and restore/fork state remapping.
pub fn remap_state(
    state: &mut Value,
    paths: &[Vec<usize>],
    translation: &BTreeMap<u64, u64>,
) -> Result<()> {
    fn cell<'a>(value: &'a mut Value, path: &[usize]) -> Result<&'a mut Value> {
        if let Some((index, rest)) = path.split_first() {
            let child = match value {
                Value::Record(v) => Arc::make_mut(v).get_mut(*index),
                Value::List(v) => Arc::make_mut(v).get_mut(*index),
                _ => {
                    return Err(Fault::new(
                        "state_resources",
                        "state",
                        "resource path traverses a scalar",
                    ));
                }
            };
            let child = child.ok_or_else(|| {
                Fault::new(
                    "state_resources",
                    "state",
                    "resource path index out of bounds",
                )
            })?;
            cell(child, rest)
        } else {
            Ok(value)
        }
    }
    let mut staged = state.clone();
    for path in paths {
        let value = cell(&mut staged, path)?;
        let Value::U64(token) = value else {
            return Err(Fault::new(
                "state_resources",
                "state",
                "resource cell must be a uint",
            ));
        };
        if *token != 0 {
            *token = *translation.get(token).ok_or_else(|| {
                Fault::new(
                    "game_stale_handle",
                    "state",
                    "entity state reference is not live in this world",
                )
            })?;
        }
    }
    *state = staged;
    Ok(())
}
pub fn project_state(
    state: &Value,
    paths: &[Vec<usize>],
    resources: &BTreeMap<u64, u64>,
) -> Result<Value> {
    let translation = resources.iter().map(|(id, token)| (*token, *id)).collect();
    let mut projected = state.clone();
    remap_state(&mut projected, paths, &translation)?;
    Ok(projected)
}
