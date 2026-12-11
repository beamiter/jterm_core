use jterm_engine::{colors::TerminalDefaultColors, terminal::Terminal};
use std::io::{self, BufRead, Write};

fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02x}")).collect()
}
fn main() {
    let mut args = std::env::args().skip(1);
    let mut t = Terminal::new(
        args.next().unwrap().parse().unwrap(),
        args.next().unwrap().parse().unwrap(),
    )
    .unwrap();
    t.enable_grapheme_clusters();
    t.enable_device_answers();
    t.enable_window_updates();
    let mut physical = false;
    for option in args {
        if option == "--color-answers" {
            t.set_color_defaults(TerminalDefaultColors::default());
        } else if option == "--physical-history-backfill" {
            t.enable_physical_resize_history_backfill();
            physical = true;
        }
    }
    if !physical {
        t.enable_primary_reflow();
    }
    for line in io::stdin().lock().lines() {
        let s = line.unwrap();
        let mut it = s.split_whitespace();
        let command = it.next().unwrap();
        match command {
            "F" => {
                let a = it.next().unwrap();
                let input = (0..a.len())
                    .step_by(2)
                    .map(|i| u8::from_str_radix(&a[i..i + 2], 16).unwrap())
                    .collect::<Vec<_>>();
                println!("F {}", hex(&t.feed(&input).unwrap()));
            }
            "U" => println!("{:?}", t.unsupported_events()),
            "R" => {
                t.resize(
                    it.next().unwrap().parse().unwrap(),
                    it.next().unwrap().parse().unwrap(),
                )
                .unwrap();
                println!("R");
            }
            "S" => {
                let mut text = Vec::new();
                t.write_retained_text(&mut text).unwrap();
                let frame = t.frame().unwrap();
                println!(
                    "S {} {} {} {} {} {}",
                    t.alternate_screen_active(),
                    t.history_rows(),
                    frame.cursor().row,
                    frame.cursor().col,
                    t.unsupported_count(),
                    hex(&text)
                );
            }
            _ => panic!("unknown command"),
        }
        io::stdout().flush().unwrap();
    }
}
