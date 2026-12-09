//! Normal playable-window input only. Tools/replay never collect these keys.
use crate::input::InputSnapshot;
use macroquad::prelude::KeyCode;
pub const KEY_NAMES: [&str; 8] = ["D", "A", "W", "S", "Right", "Left", "Space", "R"];
pub const KEY_CODES: [KeyCode; 8] = [
    KeyCode::D,
    KeyCode::A,
    KeyCode::W,
    KeyCode::S,
    KeyCode::Right,
    KeyCode::Left,
    KeyCode::Space,
    KeyCode::R,
];
/// Bits 0..7 match KEY_CODES. Opposite directions cancel their axis while
/// preserving both held bits. Edges refer to the prior committed held snapshot;
/// advance_realtime rechecks/recomputes them at each actual fixed-tick boundary.
pub fn snapshot(held: u8, previous_held: u64, pointer: [u32; 2]) -> InputSnapshot {
    let axis = |positive: u8, negative: u8| {
        (((held >> positive) & 1) as i32 - ((held >> negative) & 1) as i32) as f32
    };
    let held = u64::from(held);
    InputSnapshot {
        axes: [axis(0, 1), axis(2, 3), axis(4, 5), axis(6, 7)].map(f32::to_bits),
        held,
        pressed: held & !previous_held,
        released: previous_held & !held,
        pointer,
        ..Default::default()
    }
}
