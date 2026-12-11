use jterm_engine::{
    colors::{ColorState, DynamicColorState, TerminalDefaultColors},
    semantics::{Effect, Effects},
    terminal::Terminal,
};

fn wire(effects: Effects) -> Vec<u8> {
    effects
        .into_iter()
        .flat_map(|effect| match effect {
            Effect::Reply(bytes) => bytes,
            _ => panic!("unexpected color effect"),
        })
        .collect()
}

const EXPECTED: &[u8] =
    b"\x1b]10;rgb:1111/2222/3333\x07\x1b]11;rgb:4444/5555/6666\x07\x1b]12;rgb:7777/8888/9999\x07";

#[test]
fn hosted_dynamic_lists_survive_every_feed_split() {
    let packet = b"\x1b]10;#112233;#445566;#778899\x07\x1b]10;?;?;?\x07";
    for split in 0..=packet.len() {
        let mut terminal = Terminal::new(3, 12).unwrap();
        terminal.set_color_defaults(TerminalDefaultColors::default());
        let frame = terminal.frame().unwrap();
        let mut reply = terminal.feed(&packet[..split]).unwrap();
        reply.extend(terminal.feed(&packet[split..]).unwrap());
        assert_eq!(reply, EXPECTED);
        let after = terminal.frame().unwrap();
        assert_eq!(after.rows(), frame.rows());
        assert_eq!(after.cursor(), frame.cursor());
    }
}

#[test]
fn hosted_x11_hash_formats_publish_exact_dynamic_colors_at_every_split() {
    let packet = b"\x1b]10;#123;#123456789;#123456789abc\x07\x1b]10;?;?;?\x07";
    let expected = b"\x1b]10;rgb:1010/2020/3030\x07\x1b]11;rgb:1212/4545/7878\x07\x1b]12;rgb:1212/5656/9a9a\x07";
    for split in 0..=packet.len() {
        let mut terminal = Terminal::new(3, 12).unwrap();
        terminal.set_color_defaults(TerminalDefaultColors::default());
        terminal.feed(b"A").unwrap();
        let before = terminal.frame().unwrap();
        let mut replies = terminal.feed(&packet[..split]).unwrap();
        replies.extend(terminal.feed(&packet[split..]).unwrap());
        assert_eq!(replies, expected, "split {split}");
        let after = terminal.frame().unwrap();
        let paint = after.paint_colors().unwrap();
        assert_eq!(paint.effective_foreground(), (0x10, 0x20, 0x30));
        assert_eq!(paint.effective_background(), (0x12, 0x45, 0x78));
        assert_eq!(paint.effective_cursor(), (0x12, 0x56, 0x9a));
        assert_eq!(before.paint_colors().unwrap().background_override(), None);
        assert_eq!(after.rows(), before.rows());
        assert_eq!(after.cursor(), before.cursor());
    }
}

#[test]
fn hosted_x11_rgb_components_have_independent_precision_at_every_split() {
    let packet =
        b"\x1b]4;23;RGB:7/80/ffff;24;rgb:008/009/00f;25;rgb:ff00/0081/ff80;26;rgb:1/22/333\x1b\\\
                   \x1b]4;23;?;24;?;25;?;26;?\x1b\\";
    let expected = b"\x1b]4;23;rgb:7777/8080/ffff\x1b\\\x1b]4;24;rgb:0000/0000/0000\x1b\\\
                     \x1b]4;25;rgb:ffff/0000/ffff\x1b\\\x1b]4;26;rgb:1111/2222/3333\x1b\\";
    for split in 0..=packet.len() {
        let mut terminal = Terminal::new(3, 12).unwrap();
        terminal.set_color_defaults(TerminalDefaultColors::default());
        let mut replies = terminal.feed(&packet[..split]).unwrap();
        replies.extend(terminal.feed(&packet[split..]).unwrap());
        assert_eq!(replies, expected, "split {split}");
        let (_, paint) = terminal.paint_colors().unwrap();
        assert_eq!(paint.palette_color(23), (0x77, 0x80, 0xff));
        assert_eq!(paint.palette_color(24), (0, 0, 0));
        assert_eq!(paint.palette_color(25), (0xff, 0, 0xff));
        assert_eq!(paint.palette_color(26), (0x11, 0x22, 0x33));
    }
}

#[test]
fn rejected_x11_color_forms_preserve_publication_and_following_queries() {
    let mut terminal = Terminal::new(3, 12).unwrap();
    terminal.set_color_defaults(TerminalDefaultColors::default());
    terminal.feed(b"\x1b]10;#123456\x07").unwrap();
    let (revision, paint) = terminal.paint_colors().unwrap();
    for invalid in [
        "#1234",
        "#ff000080",
        "#123456789abcdef",
        "#123４５６",
        "rgb:+1/+2/+3",
        "rgb: ff/00/00",
        "rgb:1/2/3 ",
        "rgb:1/2/3/",
        "rgb:1/2/3/4",
        "rgb:1/2/",
        "rgb:00000/2/3",
    ] {
        let packet = format!("\x1b]10;{invalid}\x07\x1b]10;?\x07");
        let mut replies = Vec::new();
        for byte in packet.bytes() {
            replies.extend(terminal.feed(&[byte]).unwrap());
        }
        assert_eq!(replies, b"\x1b]10;rgb:1212/3434/5656\x07", "{invalid}");
        let (after_revision, after_paint) = terminal.paint_colors().unwrap();
        assert_eq!(after_revision, revision);
        assert!(std::sync::Arc::ptr_eq(&after_paint, &paint));
    }
}

#[test]
fn both_color_profiles_apply_successive_slots_and_preserve_reset_semantics() {
    let defaults = TerminalDefaultColors::default();
    let mut ember = ColorState::new(defaults);
    let mut frost = DynamicColorState::default();
    for profile in 0..2 {
        let mut apply = |command, value, terminator: &[u8]| {
            if profile == 0 {
                wire(ember.apply_ember_osc(command, value, terminator))
            } else {
                wire(frost.apply_frost_osc(command, value, terminator, defaults))
            }
        };
        assert!(apply("10", "#112233;#445566;#778899", b"\x07").is_empty());
        assert_eq!(apply("10", "?;?;?;?", b"\x07"), EXPECTED);
        assert!(apply("10", "invalid;;#aabbcc", b"\x07").is_empty());
        assert_eq!(
            apply("11", "?;?", b"\x1b\\"),
            b"\x1b]11;rgb:4444/5555/6666\x1b\\\x1b]12;rgb:aaaa/bbbb/cccc\x1b\\"
        );
        assert_eq!(
            apply("10", "#010203;?;#040506", b"\x07"),
            b"\x1b]11;rgb:4444/5555/6666\x07"
        );
        apply("110", "", b"\x07");
        assert_eq!(apply("10", "?", b"\x07"), b"\x1b]10;rgb:ffff/ffff/ffff\x07");
        assert_eq!(apply("11", "?", b"\x07"), b"\x1b]11;rgb:4444/5555/6666\x07");
    }
}
