#[derive(Debug, PartialEq, Eq)]
pub(super) enum Hotkey {
    Press,
    Consume,
    Pass,
}

/// Keep ordinary Ctrl/Shift-modified keydown behavior. Windows delivers F10
/// as a system key; Alt-modified system shortcuts belong to the window.
pub(super) fn hotkey(message: u32, key: usize, bits: isize, configured: usize) -> Hotkey {
    const F10: usize = 0x79;
    if key != configured || bits as usize & (1 << 29) != 0 {
        return Hotkey::Pass;
    }
    match message {
        0x0100 | 0x0104 if message == 0x0100 || key == F10 => {
            if bits as usize & (1 << 30) == 0 {
                Hotkey::Press
            } else {
                Hotkey::Consume
            }
        }
        0x0101 => Hotkey::Consume,
        0x0105 if key == F10 => Hotkey::Consume,
        _ => Hotkey::Pass,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn configured_function_hotkey_toggles_once_and_leaves_alt_shortcuts_alone() {
        for key in 0x70..=0x7b {
            assert_eq!(hotkey(0x100, key, 0, key), Hotkey::Press);
            assert_eq!(hotkey(0x100, key, 1 << 30, key), Hotkey::Consume);
            assert_eq!(hotkey(0x101, key, 0, key), Hotkey::Consume);
            assert_eq!(hotkey(0x104, key, 1 << 29, key), Hotkey::Pass);
            assert_eq!(hotkey(0x104, key + 1, 0, key), Hotkey::Pass);
            let sys = if key == 0x79 {
                Hotkey::Press
            } else {
                Hotkey::Pass
            };
            assert_eq!(hotkey(0x104, key, 0, key), sys);
        }
        assert_eq!(hotkey(0x104, 0x79, 1 << 30, 0x79), Hotkey::Consume);
        assert_eq!(hotkey(0x105, 0x79, 0, 0x79), Hotkey::Consume);
        assert_eq!(hotkey(0x105, 0x79, 1 << 29, 0x79), Hotkey::Pass);
    }
}
