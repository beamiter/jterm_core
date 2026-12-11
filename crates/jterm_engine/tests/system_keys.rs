use jterm_engine::input::{
    kitty_system_report, KeyboardLocks, KittyEventType, KittySystemKey, Modifiers,
};

#[test]
fn negotiated_system_keys_preserve_canonical_events_and_legacy_menu_encoding() {
    for (key, press, release) in [
        (
            KittySystemKey::PrintScreen,
            b"\x1b[57361u".as_slice(),
            b"\x1b[57361;69:3u".as_slice(),
        ),
        (KittySystemKey::Pause, b"\x1b[57362u", b"\x1b[57362;69:3u"),
        (KittySystemKey::Menu, b"\x1b[57363u", b"\x1b[57363;69:3u"),
    ] {
        let report = kitty_system_report(key, 3).unwrap();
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
                    KittyEventType::Release,
                    Modifiers {
                        ctrl: true,
                        ..Default::default()
                    },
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
        assert!(kitty_system_report(key, 0).is_none());
        assert!(kitty_system_report(key, 16).is_none());
    }
    let ctrl = Modifiers {
        ctrl: true,
        ..Default::default()
    };
    assert_eq!(
        kitty_system_report(KittySystemKey::Menu, 4)
            .unwrap()
            .encode(
                KittyEventType::Press,
                ctrl,
                KeyboardLocks::default(),
                4,
                None
            )
            .unwrap(),
        b"\x1b[29;5~"
    );
    assert_eq!(
        kitty_system_report(KittySystemKey::Menu, 6)
            .unwrap()
            .encode(
                KittyEventType::Repeat,
                ctrl,
                KeyboardLocks::default(),
                6,
                None
            )
            .unwrap(),
        b"\x1b[57363;5:2u"
    );
}
