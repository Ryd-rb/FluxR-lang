//! `fluxr-task-step-v1`: a fixed-width signed-cell state codec, separate from
//! source, semantic, artifact and control-protocol versions. See task-steps-v1.md.
use super::{Failure, Result};
use crate::structured::Value;
use std::sync::Arc;

pub const STEP_CODEC: &str = "fluxr-task-step-v1";
pub const MAX_BYTES: usize = 65_536;
pub const MAX_COMMANDS: usize = 256;

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StateSchema {
    pub id: String,
    pub tag: u64,
    pub cells: usize,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct State {
    pub schema_id: String,
    pub cells: Vec<i64>,
}
impl StateSchema {
    /// Validate the shared versioned identity and bounded continuation width.
    pub fn validate(&self) -> Result<()> {
        let valid = self.id.rsplit_once("@v").is_some_and(|(name, version)| {
            !name.is_empty()
                && name.len() <= 64
                && name.as_bytes()[0].is_ascii_lowercase()
                && name
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
                && !version.starts_with('0')
                && (1..=4).contains(&version.len())
                && version.bytes().all(|b| b.is_ascii_digit())
        });
        if !valid || self.cells > MAX_BYTES / 8 {
            return Err(Failure::Invalid("invalid state descriptor"));
        }
        Ok(())
    }
    pub fn check(&self, state: &State, max_bytes: usize) -> Result<()> {
        if state.schema_id != self.id || state.cells.len() != self.cells {
            return Err(Failure::Invalid("incompatible_schema"));
        }
        if state.cells.len().saturating_mul(8) > max_bytes {
            return Err(Failure::Limit("state bytes"));
        }
        Ok(())
    }
    pub fn value(&self, state: &State) -> Result<Value> {
        self.check(state, MAX_BYTES)?;
        Ok(record(vec![
            Value::U64(self.tag),
            Value::List(Arc::new(
                state.cells.iter().copied().map(Value::I64).collect(),
            )),
        ]))
    }
    fn decode(&self, value: &Value, max_bytes: usize) -> Result<State> {
        let fields = fields(value, 2)?;
        if uint(&fields[0])? != self.tag {
            return Err(Failure::Invalid("incompatible_schema"));
        }
        let values = list(&fields[1])?;
        if values.len() != self.cells {
            return Err(Failure::Invalid("incompatible_schema"));
        }
        if values.len().saturating_mul(8) > max_bytes {
            return Err(Failure::Limit("state bytes"));
        }
        let cells = values
            .iter()
            .map(|v| match v {
                Value::I64(n) => Ok(*n),
                _ => Err(Failure::Invalid("state cell type")),
            })
            .collect::<Result<_>>()?;
        Ok(State {
            schema_id: self.id.clone(),
            cells,
        })
    }
}
impl State {
    /// Opaque StateBlob payload: signed cells in little-endian order. The
    /// transport adapter supplies schema_id and lowercase bytes_hex separately.
    pub fn bytes(&self) -> Vec<u8> {
        self.cells.iter().flat_map(|n| n.to_le_bytes()).collect()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CommandOp {
    MemoryAdd,
    EventEmit,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Command {
    pub command_index: u64,
    pub op: CommandOp,
    pub logical_id: String,
    pub value: i32,
}
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WakeCondition {
    pub selector: String,
    #[serde(with = "super::control::optional_counter")]
    pub deadline_tick: Option<u64>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StepResult {
    Continue {
        next_state: State,
        commands: Vec<Command>,
    },
    Waiting {
        next_state: State,
        event: WakeCondition,
        commands: Vec<Command>,
    },
    Done {
        result: State,
        commands: Vec<Command>,
    },
}
impl StepResult {
    pub fn state(&self) -> &State {
        match self {
            Self::Continue { next_state, .. } | Self::Waiting { next_state, .. } => next_state,
            Self::Done { result, .. } => result,
        }
    }
    pub fn commands(&self) -> &[Command] {
        match self {
            Self::Continue { commands, .. }
            | Self::Waiting { commands, .. }
            | Self::Done { commands, .. } => commands,
        }
    }
    pub(crate) fn output_bytes(&self) -> usize {
        self.state().cells.len() * 8
            + self
                .commands()
                .iter()
                .map(|c| 20 + c.logical_id.len())
                .sum::<usize>()
            + match self {
                Self::Waiting { event, .. } => 8 + event.selector.len(),
                _ => 0,
            }
    }
}

/// Decode all returned state and commands before any continuation can commit.
pub fn decode(value: &Value, schema: &StateSchema, max_bytes: usize) -> Result<StepResult> {
    let Value::Variant(kind, Some(payload)) = value else {
        return Err(Failure::Invalid("step outcome"));
    };
    let f = fields(payload, if *kind == 1 { 4 } else { 2 })?;
    let state = schema.decode(&f[0], max_bytes)?;
    let raw = list(&f[1])?;
    if raw.len() > MAX_COMMANDS {
        return Err(Failure::Limit("command count"));
    }
    let commands = raw
        .iter()
        .enumerate()
        .map(|(index, v)| {
            let c = fields(v, 3)?;
            let op = match uint(&c[0])? {
                0 => CommandOp::MemoryAdd,
                1 => CommandOp::EventEmit,
                _ => return Err(Failure::Invalid("command opcode")),
            };
            let value = match c[2] {
                Value::I64(n) => i32::try_from(n).map_err(|_| Failure::Invalid("command value"))?,
                _ => return Err(Failure::Invalid("command value")),
            };
            Ok(Command {
                command_index: index as u64,
                op,
                logical_id: identifier(&c[1])?,
                value,
            })
        })
        .collect::<Result<Vec<_>>>()?;
    match kind {
        0 => Ok(StepResult::Continue {
            next_state: state,
            commands,
        }),
        1 => {
            let deadline = list(&f[3])?;
            let deadline_tick = match deadline.as_slice() {
                [] => None,
                [v] => Some(uint(v)?),
                _ => return Err(Failure::Invalid("wake deadline")),
            };
            Ok(StepResult::Waiting {
                next_state: state,
                event: WakeCondition {
                    selector: identifier(&f[2])?,
                    deadline_tick,
                },
                commands,
            })
        }
        2 => Ok(StepResult::Done {
            result: state,
            commands,
        }),
        _ => Err(Failure::Invalid("step outcome")),
    }
}
pub(crate) fn valid_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.as_bytes()[0].is_ascii_lowercase()
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
}
fn identifier(value: &Value) -> Result<String> {
    let values = list(value)?;
    if values.len() > 64 {
        return Err(Failure::Invalid("identifier"));
    }
    let bytes = values
        .iter()
        .map(|v| u8::try_from(uint(v)?).map_err(|_| Failure::Invalid("identifier")))
        .collect::<Result<Vec<_>>>()?;
    let s = String::from_utf8(bytes).map_err(|_| Failure::Invalid("identifier"))?;
    if !valid_id(&s) {
        return Err(Failure::Invalid("identifier"));
    }
    Ok(s)
}
fn fields(value: &Value, count: usize) -> Result<&[Value]> {
    match value {
        Value::Record(f) if f.len() == count => Ok(f),
        _ => Err(Failure::Invalid("step record")),
    }
}
fn list(value: &Value) -> Result<&Vec<Value>> {
    match value {
        Value::List(v) => Ok(v),
        _ => Err(Failure::Invalid("step list")),
    }
}
fn uint(value: &Value) -> Result<u64> {
    match value {
        Value::U64(n) => Ok(*n),
        _ => Err(Failure::Invalid("step integer")),
    }
}
pub(crate) fn record(fields: Vec<Value>) -> Value {
    Value::Record(fields.into())
}
