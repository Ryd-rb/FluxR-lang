//! Windows playable window only. Map XInput to the same eight held bits as
//! live_input::KEY_CODES before overlay filtering and fixed-tick edge detection.
use std::time::{Duration, Instant};
use windows_sys::Win32::UI::{
    Input::{KeyboardAndMouse::GetActiveWindow, XboxController::*},
    WindowsAndMessaging::GetForegroundWindow,
};

const RETRY: Duration = Duration::from_secs(2);
const ACTIONS: u8 = 0xf0;
const THRESHOLD: u16 = 12_000;

fn mask(buttons: u16, x: i16, y: i16) -> u8 {
    let mut keys = 0;
    for (bit, button) in [
        XINPUT_GAMEPAD_DPAD_RIGHT,
        XINPUT_GAMEPAD_DPAD_LEFT,
        XINPUT_GAMEPAD_DPAD_UP,
        XINPUT_GAMEPAD_DPAD_DOWN,
        XINPUT_GAMEPAD_RIGHT_SHOULDER,
        XINPUT_GAMEPAD_LEFT_SHOULDER,
        XINPUT_GAMEPAD_A,
        XINPUT_GAMEPAD_START,
    ]
    .into_iter()
    .enumerate()
    {
        if buttons & button != 0 {
            keys |= 1 << bit;
        }
    }
    // Let deliberate D-pad input override the stick. A digital stick uses
    // only its stronger axis to avoid unintended turns near a diagonal.
    if keys & 0x0f == 0 && x.unsigned_abs().max(y.unsigned_abs()) >= THRESHOLD {
        keys |= if x.unsigned_abs() >= y.unsigned_abs() {
            if x > 0 { 1 } else { 2 }
        } else if y > 0 {
            4
        } else {
            8
        };
    }
    keys
}

#[derive(Default)]
struct Slot {
    retry: Option<Instant>,
    suppressed: Option<u8>,
}

#[derive(Default)]
pub(super) struct Pads([Slot; 4]);

impl Pads {
    pub(super) fn sample(&mut self) -> u8 {
        // The game thread owns one window. XInput itself is global.
        let foreground = unsafe { GetForegroundWindow() };
        let focused = foreground != 0 && foreground == unsafe { GetActiveWindow() };
        self.collect(focused, Instant::now(), |index| {
            // SAFETY: XINPUT_STATE is plain integer data. Only read on success.
            let mut state: XINPUT_STATE = unsafe { std::mem::zeroed() };
            (unsafe { XInputGetState(index, &mut state) } == 0).then(|| {
                let p = state.Gamepad;
                mask(p.wButtons, p.sThumbLX, p.sThumbLY)
            })
        })
    }

    fn collect(
        &mut self,
        focused: bool,
        now: Instant,
        mut read: impl FnMut(u32) -> Option<u8>,
    ) -> u8 {
        if !focused {
            *self = Self::default();
            return 0;
        }
        let mut held = 0;
        for (index, slot) in self.0.iter_mut().enumerate() {
            if slot.retry.is_some_and(|until| now < until) {
                continue;
            }
            if let Some(keys) = read(index as u32) {
                slot.retry = None;
                // A held action must not fire on connection or focus regain.
                let blocked = slot.suppressed.get_or_insert(ACTIONS);
                *blocked &= keys;
                held |= keys & !*blocked;
            } else {
                slot.retry = Some(now + RETRY);
                slot.suppressed = None;
            }
        }
        held
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fluxr_game_host::live_input::snapshot;

    fn axes(held: u8) -> [f32; 4] {
        snapshot(held, 0, [0; 2]).axes.map(f32::from_bits)
    }

    #[test]
    fn dpad_and_stick_match_the_four_digital_movement_keys() {
        for (button, x, y, expected) in [
            (XINPUT_GAMEPAD_DPAD_RIGHT, i16::MAX, 0, [1., 0.]),
            (XINPUT_GAMEPAD_DPAD_LEFT, i16::MIN, 0, [-1., 0.]),
            (XINPUT_GAMEPAD_DPAD_UP, 0, i16::MAX, [0., 1.]),
            (XINPUT_GAMEPAD_DPAD_DOWN, 0, i16::MIN, [0., -1.]),
        ] {
            assert_eq!(axes(mask(button, 0, 0))[..2], expected);
            assert_eq!(axes(mask(0, x, y))[..2], expected);
            assert_eq!(axes(mask(button, y, x))[..2], expected);
        }
        assert_eq!(mask(0, 11999, -11999), 0);
        assert_eq!(mask(0, 12000, 0), 1);
        assert_eq!(mask(0, -18000, 25000), 4);
        assert_eq!(mask(0, i16::MIN, i16::MIN), 2);
        assert_eq!(mask(XINPUT_GAMEPAD_B, 0, 0), 0);
    }

    #[test]
    fn action_and_keyboard_bits_share_one_edge_history() {
        let reset = mask(XINPUT_GAMEPAD_START, 0, 0);
        let action = mask(XINPUT_GAMEPAD_A, 0, 0);
        assert_eq!(reset, 1 << 7);
        assert_eq!(action, 1 << 6);
        assert_eq!(axes(reset)[3], -1.);
        assert_eq!(axes(action | reset)[3], 0.);
        assert_eq!(axes(mask(XINPUT_GAMEPAD_RIGHT_SHOULDER, 0, 0))[2], 1.);
        assert_eq!(axes(mask(XINPUT_GAMEPAD_LEFT_SHOULDER, 0, 0))[2], -1.);
        let right = mask(XINPUT_GAMEPAD_DPAD_RIGHT, 0, 0);
        let both = snapshot(right | 2, 1, [0; 2]);
        assert_eq!(both.axes[0], 0f32.to_bits());
        assert_eq!((both.pressed, both.released), (2, 0));
        let keyboard = snapshot(1, both.held, [0; 2]);
        assert_eq!((keyboard.pressed, keyboard.released), (0, 2));
    }

    #[test]
    fn unfocused_slots_disconnect_and_reconnect_without_spurious_restart() {
        let mut pads = Pads::default();
        let t = Instant::now();
        let start = 1 << 7;
        let sample = |value| move |slot| (slot == 3).then_some(value);
        assert_eq!(pads.collect(true, t, sample(start | 4)), 4);
        assert_eq!(pads.collect(true, t, sample(0)), 0);
        assert_eq!(pads.collect(true, t, sample(start)), start);
        assert_eq!(pads.collect(false, t, |_| panic!("background poll")), 0);
        assert_eq!(pads.collect(true, t, sample(start)), 0);
        assert_eq!(pads.collect(true, t, sample(0)), 0);
        assert_eq!(pads.collect(true, t, |_| None), 0);
        assert_eq!(pads.collect(true, t, |_| panic!("early retry")), 0);
        assert_eq!(pads.collect(true, t + RETRY, sample(start)), 0);
        assert_eq!(pads.collect(true, t + RETRY, sample(0)), 0);
        assert_eq!(pads.collect(true, t + RETRY, sample(start)), start);
    }

    #[test]
    #[ignore = "requires a connected Windows XInput device"]
    fn physical_xinput_available() {
        assert!(
            (0..4).any(|slot| {
                let mut state = std::mem::MaybeUninit::<XINPUT_STATE>::uninit();
                // SAFETY: the OS writes to a valid buffer. No input values are logged.
                unsafe { XInputGetState(slot, state.as_mut_ptr()) == 0 }
            }),
            "No XInput device. Select Gamepad mode and enable the embedded controller."
        );
    }
}
