//! A small engine-only receipt for the real Wayland event-only punctuation failure.
use jterm_engine::input::{
    kitty_text_report, KeyboardLocks, KittyEventType, KittyTextKey, Modifiers,
};

fn main() {
    let arm = std::env::args().nth(1).expect("pinned arm");
    for (id, base, shifted) in [
        ("ctrl-comma", ',', None),
        ("ctrl-period", '.', None),
        ("ctrl-shift-comma", ',', Some('<')),
    ] {
        let modifiers = Modifiers {
            ctrl: true,
            shift: shifted.is_some(),
            ..Modifiers::default()
        };
        let key = KittyTextKey {
            base,
            shifted,
            base_layout: Some(base),
        };
        for flags in [1, 2, 3] {
            let report = kitty_text_report(key, modifiers, flags).unwrap();
            let emit = |event| report.encode(event, modifiers, KeyboardLocks::default(), flags, None);
            let press = emit(KittyEventType::Press).unwrap();
            let release = emit(KittyEventType::Release);
            let ctrl_parameter = if modifiers.shift { 6 } else { 5 };
            let traditional = vec![shifted.unwrap_or(base) as u8];
            let encoded = format!("\u{1b}[{};{}u", u32::from(base), ctrl_parameter);
            let expected = if flags == 2 && arm == "current" {
                traditional.as_slice()
            } else {
                encoded.as_bytes()
            };
            assert_eq!(press, expected, "{arm}/{id}/{flags} press");
            if flags & 2 == 0 {
                assert!(release.is_none(), "{arm}/{id}/{flags} release");
            } else {
                let expected_release = format!("\u{1b}[{};{}:3u", u32::from(base), ctrl_parameter);
                assert_eq!(release.as_deref(), Some(expected_release.as_bytes()));
            }
            let hex = |bytes: &[u8]| bytes.iter().map(|b| format!("{b:02x}")).collect::<String>();
            println!("{arm},{id},{flags},{},{}", hex(&press), release.as_deref().map(hex).unwrap_or_default());
        }
    }
}
