//! Complete tick snapshots, independent of any window or device. Binary32
//! values are encoded as bits so trace JSON never loses signed zero.
use crate::{Fault, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BoundaryEvent {
    pub sequence: u64,
    pub kind: String,
    pub value: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InputSnapshot {
    pub axes: [u32; 4],
    pub held: u64,
    pub pressed: u64,
    pub released: u64,
    pub pointer: [u32; 2],
    pub motion: [u32; 2],
    #[serde(deserialize_with = "unique_actions")]
    pub actions: BTreeMap<String, i32>,
    pub events: Vec<BoundaryEvent>,
}

fn unique_actions<'de, D: serde::Deserializer<'de>>(
    decoder: D,
) -> std::result::Result<BTreeMap<String, i32>, D::Error> {
    struct Unique;
    impl<'de> serde::de::Visitor<'de> for Unique {
        type Value = BTreeMap<String, i32>;
        fn expecting(&self, out: &mut std::fmt::Formatter) -> std::fmt::Result {
            out.write_str("unique bounded actions")
        }
        fn visit_map<M: serde::de::MapAccess<'de>>(
            self,
            mut map: M,
        ) -> std::result::Result<Self::Value, M::Error> {
            let mut result = BTreeMap::new();
            while let Some((key, value)) = map.next_entry::<String, i32>()? {
                if !name(&key) || result.len() >= 64 || result.insert(key, value).is_some() {
                    return Err(serde::de::Error::custom(
                        "duplicate/invalid action or action capacity",
                    ));
                }
            }
            Ok(result)
        }
    }
    decoder.deserialize_map(Unique)
}

/// A replay adapter must not even collect physical input. The lazy collector
/// makes that boundary testable without OS key injection or UI automation.
pub fn authoritative(
    recorded: &InputSnapshot,
    _physical: impl FnOnce() -> InputSnapshot,
) -> InputSnapshot {
    recorded.clone()
}

fn name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

impl InputSnapshot {
    pub fn validate(&self, previous_held: u64, cursor: u64) -> Result<u64> {
        if self
            .axes
            .iter()
            .chain(&self.pointer)
            .chain(&self.motion)
            .any(|b| !f32::from_bits(*b).is_finite())
            || self.pressed != self.held & !previous_held
            || self.released != previous_held & !self.held
            || self.actions.len() > 64
            || self.actions.keys().any(|k| !name(k))
            || self.events.len() > 64
        {
            return Err(Fault::new(
                "input",
                "admission",
                "invalid finite input, complete edges or action bounds",
            ));
        }
        let mut last = cursor;
        for event in &self.events {
            if event.sequence <= last || !name(&event.kind) {
                return Err(Fault::new(
                    "input",
                    "admission",
                    "events must have increasing nonzero sequence IDs and bounded names",
                ));
            }
            last = event.sequence;
        }
        Ok(last)
    }

    /// Catch-up ticks retain held/absolute/action state; edges, relative motion
    /// and externally recorded events are delivered only on the first tick.
    pub fn held_only(&self) -> Self {
        Self {
            pressed: 0,
            released: 0,
            motion: [0; 2],
            events: vec![],
            ..self.clone()
        }
    }
}

/// Projection into FLX-013's existing four-channel `game_input_snapshot` ABI.
/// Bindings are pinned replay configuration, never a second checked ABI.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Channel {
    Axis(u8),
    Held(u8),
    Pressed(u8),
    Released(u8),
    Pointer(u8),
    Motion(u8),
    Action(String),
    Tick,
    Seconds,
    Delta,
}

pub fn validate_bindings(bindings: &[Channel; 4]) -> Result<()> {
    for channel in bindings {
        let valid = match channel {
            Channel::Axis(n) => *n < 4,
            Channel::Held(n) | Channel::Pressed(n) | Channel::Released(n) => *n < 64,
            Channel::Pointer(n) | Channel::Motion(n) => *n < 2,
            Channel::Action(s) => name(s),
            _ => true,
        };
        if !valid {
            return Err(Fault::new(
                "configuration",
                "admission",
                "invalid input binding",
            ));
        }
    }
    Ok(())
}

pub fn project(input: &InputSnapshot, bindings: &[Channel; 4], tick: u64) -> Result<[f32; 4]> {
    validate_bindings(bindings)?;
    Ok(bindings.each_ref().map(|channel| match channel {
        Channel::Axis(n) => f32::from_bits(input.axes[*n as usize]),
        Channel::Held(n) => ((input.held >> n) & 1) as f32,
        Channel::Pressed(n) => ((input.pressed >> n) & 1) as f32,
        Channel::Released(n) => ((input.released >> n) & 1) as f32,
        Channel::Pointer(n) => f32::from_bits(input.pointer[*n as usize]),
        Channel::Motion(n) => f32::from_bits(input.motion[*n as usize]),
        Channel::Action(s) => *input.actions.get(s).unwrap_or(&0) as f32,
        Channel::Tick => tick as f32,
        Channel::Seconds => (tick as f64 / 60.) as f32,
        Channel::Delta => 1. / 60.,
    }))
}
