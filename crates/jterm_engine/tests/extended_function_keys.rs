use jterm_engine::input::{
    kitty_extended_function_report, KeyboardLocks, KittyEventType, Modifiers,
};

#[test]
fn negotiated_function_keys_keep_canonical_identity_and_event_metadata() {
    for (number, press, repeat, release) in [
        (
            13,
            b"\x1b[57376u".as_slice(),
            b"\x1b[57376;5:2u".as_slice(),
            b"\x1b[57376;69:3u".as_slice(),
        ),
        (20, b"\x1b[57383u", b"\x1b[57383;5:2u", b"\x1b[57383;69:3u"),
        (35, b"\x1b[57398u", b"\x1b[57398;5:2u", b"\x1b[57398;69:3u"),
    ] {
        let report = kitty_extended_function_report(number, 3).unwrap();
        let ctrl = Modifiers {
            ctrl: true,
            ..Default::default()
        };
        assert_eq!(
            report
                .encode(
                    KittyEventType::Press,
                    Modifiers::default(),
                    KeyboardLocks::default(),
                    3,
                    None
                )
                .unwrap(),
            press
        );
        assert_eq!(
            report
                .encode(
                    KittyEventType::Repeat,
                    ctrl,
                    KeyboardLocks::default(),
                    3,
                    None
                )
                .unwrap(),
            repeat
        );
        assert_eq!(
            report
                .encode(
                    KittyEventType::Release,
                    ctrl,
                    KeyboardLocks {
                        caps_lock: true,
                        num_lock: false
                    },
                    3,
                    None
                )
                .unwrap(),
            release
        );
        assert_eq!(
            report.encode(
                KittyEventType::Release,
                ctrl,
                KeyboardLocks::default(),
                1,
                None
            ),
            None
        );
    }
}

#[test]
fn extended_keys_require_negotiation_and_valid_function_numbers() {
    for number in 13..=35 {
        assert!(kitty_extended_function_report(number, 0).is_none());
        assert!(kitty_extended_function_report(number, 16).is_none());
    }
    for number in [0, 1, 12, 36, 255] {
        assert!(kitty_extended_function_report(number, 31).is_none());
    }
}
