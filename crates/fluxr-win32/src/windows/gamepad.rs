//! XInput sampling and button edges; never inject global keyboard/mouse input.
use windows_sys::Win32::UI::Input::XboxController::*;

#[derive(Default)]
pub(super) struct Gamepad {
    previous: [Option<u16>; 4],
    next_probe: [u64; 4],
}
impl Gamepad {
    pub fn reset(&mut self) {
        self.previous = [None; 4];
        self.next_probe = [0; 4];
    }
    pub fn sample(&mut self, now: u64) -> u16 {
        let mut pressed = 0;
        for i in 0..4 {
            if now < self.next_probe[i] {
                continue;
            }
            let mut state: XINPUT_STATE = unsafe { std::mem::zeroed() };
            let buttons = (unsafe { XInputGetState(i as u32, &mut state) } == 0)
                .then_some(state.Gamepad.wButtons);
            pressed |= self.update(i, buttons);
            // Microsoft recommends spacing out probes of disconnected slots.
            self.next_probe[i] = now.saturating_add(if buttons.is_some() { 0 } else { 2000 });
        }
        pressed
    }
    fn update(&mut self, index: usize, buttons: Option<u16>) -> u16 {
        let previous = self.previous[index];
        self.previous[index] = buttons;
        match (previous, buttons) {
            (Some(old), Some(new)) => new & !old,
            // On connection/reactivation establish a baseline first. A held A
            // must not activate whichever action happens to have focus.
            _ => 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn handheld_gamepad_edges_ignore_holds_reconnection_and_other_controller_history() {
        let mut pad = Gamepad::default();
        assert_eq!(pad.update(0, Some(XINPUT_GAMEPAD_A)), 0);
        assert_eq!(pad.update(0, Some(XINPUT_GAMEPAD_A)), 0);
        assert_eq!(pad.update(0, Some(0)), 0);
        assert_eq!(pad.update(0, Some(XINPUT_GAMEPAD_A)), XINPUT_GAMEPAD_A);
        assert_eq!(pad.update(1, Some(XINPUT_GAMEPAD_A)), 0);
        assert_eq!(pad.update(0, None), 0);
        assert_eq!(pad.update(0, Some(XINPUT_GAMEPAD_A)), 0);
        pad.reset();
        assert_eq!(pad.update(0, Some(XINPUT_GAMEPAD_A)), 0);
        assert_eq!(pad.update(0, Some(0)), 0);
        assert_eq!(
            pad.update(0, Some(XINPUT_GAMEPAD_DPAD_DOWN)),
            XINPUT_GAMEPAD_DPAD_DOWN
        );
    }
}
