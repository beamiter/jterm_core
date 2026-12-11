use jterm_engine::{frame::Row, terminal::Terminal, UnderlineColorRun};
use std::{
    collections::hash_map::DefaultHasher,
    env, fs,
    hash::{Hash, Hasher},
};

fn observe_row<'a>(
    digest: &mut DefaultHasher,
    row: &Row,
    underline: &[UnderlineColorRun],
    clusters: impl Fn(usize) -> Option<&'a str>,
) {
    row.wrapped.hash(digest);
    row.cells.len().hash(digest);
    for (column, cell) in row.cells.iter().enumerate() {
        cell.character.hash(digest);
        cell.foreground.hash(digest);
        cell.background.hash(digest);
        cell.hyperlink_id.hash(digest);
        let flags = cell.flags;
        [
            flags.bold(),
            flags.italic(),
            flags.dim(),
            flags.blink(),
            flags.inverse(),
            flags.strikethrough(),
            flags.overline(),
            flags.concealed(),
            flags.wide(),
            flags.wide_continuation(),
            flags.protected(),
        ]
        .hash(digest);
        (flags.underline() as u8).hash(digest);
        cell.is_written_space().hash(digest);
        clusters(column).hash(digest);
    }
    underline.len().hash(digest);
    for run in underline {
        (run.start, run.end, run.color).hash(digest);
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args = env::args().skip(1).collect::<Vec<_>>();
    let data = fs::read(&args[0])?;
    let repeats: usize = args[1].parse()?;
    let limit: usize = args[2].parse()?;
    let count: usize = args[3].parse()?;
    let mut terminal = Terminal::new(40, 120)?;
    terminal.enable_grapheme_clusters();
    terminal.set_history_row_limit(limit);
    for _ in 0..repeats {
        for chunk in data.chunks(4096) {
            terminal.feed(chunk)?;
        }
    }
    assert_eq!(terminal.unsupported_count(), 0);
    assert!(count <= terminal.history_rows());
    let mut digest = DefaultHasher::new();
    for width in [120, 64, 19, 1, 138] {
        terminal.resize(40, width)?;
        let layout = terminal.history_layout_for_viewport()?;
        (width, layout.len()).hash(&mut digest);
        for first in (0..layout.len()).step_by(40) {
            let length = 40.min(layout.len() - first);
            let page = terminal.projected_history_viewport_rows(&layout, first, length)?;
            let copy = terminal.projected_history_page(&layout, first, length)?;
            assert_eq!((page.row_count, copy.row_count), (length, length));
            copy.text.hash(&mut digest);
            page.reference_start_complete().hash(&mut digest);
            for index in 0..length {
                page.has_uncertain_reference_boundary(index)
                    .hash(&mut digest);
                page.synthetic_margin_gap(index).hash(&mut digest);
                page.synthetic_copy_suffix_start(index).hash(&mut digest);
                let row = page.row(index).ok_or("viewport row missing")?;
                assert_eq!(Some(row), copy.row(index));
                observe_row(
                    &mut digest,
                    row,
                    page.underline_color_runs(index),
                    |column| page.cluster_text(index, column),
                );
            }
        }
    }
    let frame = terminal.frame()?;
    let cursor = frame.cursor();
    (
        cursor.row,
        cursor.col,
        cursor.pending_wrap,
        cursor.visible,
        cursor.shape as u8,
    )
        .hash(&mut digest);
    for (index, row) in frame.rows().iter().enumerate() {
        observe_row(
            &mut digest,
            row,
            frame.underline_color_runs(index),
            |column| frame.cluster_text(index, column),
        );
    }
    println!(
        "{} {} {} {count} {:016x}",
        terminal.history_rows(),
        terminal.history_retained_bytes(),
        terminal.history_extent().end,
        digest.finish()
    );
    Ok(())
}
