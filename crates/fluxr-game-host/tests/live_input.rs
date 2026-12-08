use fluxr_game_host::{input, live_input};
#[test]
fn all_eight_key_masks_and_transitions_make_bounded_four_axis_snapshots() {
    for previous in 0..=255u64 {
        for held in 0..=255u16 {
            let s = live_input::snapshot(held as u8, previous, [0; 2]);
            assert!(s.validate(previous, 0).is_ok());
            assert!(s.held <= 255 && s.pressed <= 255 && s.released <= 255);
            for (channel, bits) in [(0, (0, 1)), (1, (2, 3)), (2, (4, 5)), (3, (6, 7))] {
                let expected =
                    (((held >> bits.0) & 1) as i32 - ((held >> bits.1) & 1) as i32) as f32;
                assert_eq!(f32::from_bits(s.axes[channel]), expected);
            }
        }
    }
}
#[test]
fn exact_keys_and_action_edges_preserve_wasd_and_add_aim_and_signed_action() {
    use macroquad::prelude::KeyCode;
    assert_eq!(
        live_input::KEY_CODES,
        [
            KeyCode::D,
            KeyCode::A,
            KeyCode::W,
            KeyCode::S,
            KeyCode::Right,
            KeyCode::Left,
            KeyCode::Space,
            KeyCode::R
        ]
    );
    let s = live_input::snapshot(1 << 6, 0, [0; 2]);
    assert_eq!(s.pressed, 1 << 6);
    assert_eq!(f32::from_bits(s.axes[3]), 1.);
    let held = live_input::snapshot(1 << 6, s.held, [0; 2]);
    assert_eq!(held.pressed, 0);
    assert_eq!(held.released, 0);
    let r = live_input::snapshot(1 << 7, held.held, [0; 2]);
    assert_eq!(r.pressed, 1 << 7);
    assert_eq!(r.released, 1 << 6);
    assert_eq!(f32::from_bits(r.axes[3]), -1.);
    assert_eq!(
        f32::from_bits(live_input::snapshot((1 << 6) | (1 << 7), r.held, [0; 2]).axes[3]),
        0.
    );
}
#[test]
fn replay_input_is_lazy_and_live_pointer_rejection_uses_existing_contract() {
    let recorded = live_input::snapshot(1 << 4, 0, [0; 2]);
    assert_eq!(
        input::authoritative(&recorded, || panic!(
            "recorded replay must not collect live input"
        )),
        recorded
    );
    let bad = live_input::snapshot(0, 0, [f32::NAN.to_bits(), 0]);
    assert!(bad.validate(0, 0).is_err());
}
