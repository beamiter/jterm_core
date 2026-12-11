use jterm_engine::input::{
    kitty_text_release_report, KeyboardLocks, KittyEventType, KittyTextKey, Modifiers,
};
#[test]
fn physical_text_release_has_bounded_identity_and_event_time_modifiers() {
    let key = KittyTextKey {
        base: 'α',
        shifted: Some('Α'),
        base_layout: Some('a'),
    };
    for flags in [0, 1, 4, 8, 16] {
        assert!(kitty_text_release_report(key, flags).is_none());
    }
    let report = kitty_text_release_report(key, 6).unwrap();
    assert_eq!(
        report
            .encode(
                KittyEventType::Release,
                Modifiers {
                    shift: true,
                    ..Default::default()
                },
                KeyboardLocks {
                    caps_lock: true,
                    num_lock: false
                },
                6,
                None
            )
            .unwrap(),
        b"\x1b[945:913:97;66:3u"
    );
    assert!(kitty_text_release_report(KittyTextKey { base: '\n', ..key }, 2).is_none());
}
