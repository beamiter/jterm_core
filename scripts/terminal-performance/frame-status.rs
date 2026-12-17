//! Hosted status capture benchmark. Build against the selected engine rlib.
use jterm_engine::{frame::Limits, terminal::Terminal};
use std::{hint::black_box, time::Instant};

fn percentile(values: &mut [u128], numerator: usize) -> u128 {
    values.sort_unstable();
    values[(values.len() * numerator).div_ceil(100) - 1]
}

fn main() {
    let samples = std::env::args()
        .nth(1)
        .map(|s| s.parse::<usize>().unwrap())
        .unwrap_or(240);
    assert!(samples >= 20);
    println!("case,rows,cols,samples,feed_p50_ns,feed_p95_ns,capture_p50_ns,capture_p95_ns,delta_p50_ns,delta_p95_ns,delivery_bytes,changed_rows");
    for (rows, cols) in [(55, 155), (128, 256)] {
        for case in [
            "status",
            "right_end",
            "tail_color",
            "moving_color",
            "recolor",
            "identical",
            "suffix",
            "scroll",
        ] {
            let narrow = cols - 8;
            let mut terminal =
                Terminal::new(rows, if case == "suffix" { narrow } else { cols }).unwrap();
            if case == "suffix" {
                terminal.feed(b"\x1b[?1049h").unwrap();
                terminal
                    .feed("a".repeat(narrow * (rows - 2) + 1).as_bytes())
                    .unwrap();
                terminal.resize(rows, cols).unwrap();
            } else {
                for row in 1..=rows {
                    terminal
                        .feed(format!("\x1b[{row};1H{}", "a".repeat(cols - 1)).as_bytes())
                        .unwrap();
                }
            }
            let mut before = terminal.frame().unwrap();
            if case == "suffix" {
                assert!(
                    (0..rows)
                        .filter(|&r| before.synthetic_copy_suffix_start(r).is_some())
                        .count()
                        > rows / 2
                );
            }
            let held = before.clone();
            let original = held
                .rows()
                .iter()
                .map(|row| row.cells.to_vec())
                .collect::<Vec<_>>();
            let mut timings: [Vec<u128>; 3] = std::array::from_fn(|_| Vec::with_capacity(samples));
            let mut changed = 0;
            for i in 0..samples + 20 {
                let packet = match case {
                    "status" => format!("\x1b7\x1b[2;1Hstatus {i:08}\x1b8"),
                    "right_end" => format!(
                        "\x1b7\x1b[2;{}H{}\x1b8",
                        cols - 2,
                        if i % 2 == 0 { 'x' } else { 'y' }
                    ),
                    "moving_color" => format!(
                        "\x1b7\x1b[2;{}H\x1b[{}ma\x1b[m\x1b8",
                        cols - 2 - (i % 16) * 4,
                        31 + (i / 16) % 2
                    ),
                    "tail_color" => {
                        format!("\x1b7\x1b[2;{}H\x1b[{}ma\x1b[m\x1b8", cols - 2, 31 + i % 2)
                    }
                    "recolor" => format!(
                        "\x1b7\x1b[2;1H\x1b[{}m{}\x1b[m\x1b8",
                        31 + i % 2,
                        "a".repeat(cols - 1)
                    ),
                    "identical" => format!("\x1b7\x1b[2;1H{}\x1b8", "a".repeat(cols - 1)),
                    "suffix" => format!("\x1b[{};1H{}", rows, if i % 2 == 0 { 'x' } else { 'y' }),
                    "scroll" => format!("\x1b[{rows};1H\r\nline {i:08}"),
                    _ => unreachable!(),
                };
                let start = Instant::now();
                terminal.feed(black_box(packet.as_bytes())).unwrap();
                let feed = start.elapsed().as_nanos();
                let start = Instant::now();
                let after = black_box(terminal.frame().unwrap());
                let capture = start.elapsed().as_nanos();
                let start = Instant::now();
                let delta = black_box(before.delta_to(&after).unwrap());
                let diff = start.elapsed().as_nanos();
                if i < 24 || i + 1 == samples + 20 {
                    assert_eq!(
                        before
                            .apply(
                                &delta,
                                Limits {
                                    max_rows: 128,
                                    max_cols: cols,
                                    max_cells: 128 * cols
                                }
                            )
                            .unwrap(),
                        after
                    );
                    assert_eq!(terminal.frame().unwrap(), after);
                    let indices: Vec<_> = before
                        .rows()
                        .iter()
                        .zip(after.rows())
                        .enumerate()
                        .filter_map(|(r, (a, b))| (a != b).then_some(r))
                        .collect();
                    assert_eq!(
                        delta.rows.iter().map(|(r, _)| *r).collect::<Vec<_>>(),
                        indices
                    );
                    assert_eq!(before.changed_row_indices(&after).unwrap(), indices);
                    match case {
                        "identical" => assert!(indices.is_empty()),
                        "scroll" => assert!(!indices.is_empty()),
                        "suffix" => assert_eq!(indices, [rows - 1]),
                        _ => assert_eq!(indices, [1]),
                    }
                    if case == "suffix" {
                        assert!(after.synthetic_copy_suffix_start(0).is_some());
                    }
                    assert!(held
                        .rows()
                        .iter()
                        .zip(&original)
                        .all(|(row, cells)| row.cells.as_ref() == cells.as_slice()));
                }
                if i >= 20 {
                    timings[0].push(feed);
                    timings[1].push(capture);
                    timings[2].push(diff);
                    changed += delta.rows.len();
                }
                before = after;
            }
            print!("{case},{rows},{cols},{samples}");
            for mut stage in timings {
                let p50 = percentile(&mut stage, 50);
                let p95 = percentile(&mut stage, 95);
                print!(",{p50},{p95}");
            }
            println!(
                ",{},{}",
                black_box(before.retained_delivery_bytes()),
                changed
            );
        }
    }
}
