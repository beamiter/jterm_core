use jterm_engine::{history_reflow::HistoryAnchor, terminal::Terminal};
use std::{hint::black_box, time::Instant};

fn fixture(mode: &str, rows: usize) -> (Vec<(String, usize)>, Vec<String>) {
    let mut chunks = Vec::new();
    let mut expected = Vec::new();
    let mut chunk = String::new();
    let mut count = 0;
    for row in 0..rows {
        let mut line = String::new();
        for col in 0..96 {
            let ascii = char::from(b'a' + ((row * 7 + col * 3) % 26) as u8);
            line.push(if mode == "control" && col % 2 == 1 { 'α' } else { ascii });
            line.push(if (row + col) % 2 == 0 { '\u{301}' } else { '\u{308}' });
            line.push('\u{323}');
        }
        expected.push(line.clone());
        chunk.push_str(&line);
        chunk.push_str("\r\n");
        count += 1;
        if count == 16 {
            chunks.push((std::mem::take(&mut chunk), count));
            count = 0;
        }
    }
    if count != 0 { chunks.push((chunk, count)); }
    (chunks, expected)
}
fn ns(values: &mut [u128]) -> (u128, u128) {
    values.sort_unstable();
    let n = values.len();
    (values[(n * 50).div_ceil(100) - 1], values[(n * 95).div_ceil(100) - 1])
}
fn main() {
    let mode = std::env::args().nth(1).unwrap();
    assert!(matches!(mode.as_str(), "marked" | "control"));
    let (chunks, expected) = fixture(&mode, 4096);
    let mut t = Terminal::new(40, 96).unwrap();
    t.enable_grapheme_clusters();
    t.set_history_row_limit(8192);
    let mut elapsed = Vec::new();
    for (i, (input, count)) in chunks.iter().enumerate() {
        assert_eq!(*count, 16);
        let start = Instant::now();
        let result = black_box(t.feed(black_box(input.as_bytes()))).unwrap();
        let duration = start.elapsed().as_nanos();
        assert!(result.is_empty());
        if i >= 16 { elapsed.push(duration); }
    }
    let extent = t.history_extent();
    assert_eq!(extent.end, 4096 - 39);
    assert!(extent.end - extent.start >= 512, "short archive {extent:?}");
    for index in [extent.start as usize, (extent.start + 17) as usize,
                  (extent.start + 99) as usize, (extent.end - 200) as usize,
                  (extent.end - 57) as usize, (extent.end - 1) as usize] {
        let page = t.history_page((extent.end - index as u64 - 1) as usize, 1).unwrap();
        assert_eq!(page.selection_text(0, 0, 0, 96).unwrap(), expected[index]);
    }
    let copy_start = extent.end - 170;
    let copy_end = copy_start + 127;
    let before = t.primary_text_range(
        HistoryAnchor {row: copy_start, column:0},
        HistoryAnchor {row: copy_end, column:96},
    ).unwrap();
    assert_eq!(before, expected[copy_start as usize..=copy_end as usize].join("\n"));
    let (p50, p95) = ns(&mut elapsed);
    println!("{mode},{},{p50},{p95},{},{},{}",elapsed.len(),extent.start,extent.end,t.history_retained_bytes());
}
