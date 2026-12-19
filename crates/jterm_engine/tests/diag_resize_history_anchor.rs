use jterm_engine::history_reflow::{HistoryAnchor, HistoryLayout};
use jterm_engine::terminal::{HistoryPage, Terminal};

fn at(t: &Terminal, id: u64) -> HistoryPage {
    let extent = t.history_extent();
    assert!(extent.contains(&id), "raw id {id} outside {extent:?}");
    t.history_page((extent.end - id - 1) as usize, 1).unwrap()
}


// Read-only prototype. It deliberately rejects partial raw rows, a continuation
// into live content, and plans whose source coverage cannot be proven. It does
// not restore anything or claim that the archived metadata is complete.
fn bounded_restore_suffix(
    t: &Terminal,
    layout: &HistoryLayout,
    rows: usize,
    room: usize,
) -> Option<(std::ops::Range<u64>, usize)> {
    const MAX_ROWS: usize = 32;
    const MAX_CELLS: usize = 4096;
    if rows == 0 || rows > room || rows > MAX_ROWS {
        return None;
    }
    let columns = usize::from(t.frame().ok()?.cols());
    if rows.checked_mul(columns)? > MAX_CELLS {
        return None;
    }
    let start = layout.len().checked_sub(rows)?;
    let seam = layout.anchor_at(start)?;
    let extent = t.history_extent();
    if seam.column != 0 || !extent.contains(&seam.row) {
        return None;
    }
    let page = t.projected_history_page(layout, start, rows).ok()?;
    let tail = extent.end.checked_sub(1)?;
    if at(t, tail).row(0)?.wrapped {
        return None;
    }

    let mut previous: Option<HistoryAnchor> = None;
    let mut mapped = 0;
    for i in 0..rows {
        let row = page.row(i)?;
        if row.cells.len() > columns {
            return None;
        }
        let mut row_is_represented = false;
        for col in 0..row.cells.len() {
            let Some(source) = t.projected_history_source(layout, start + i, col) else {
                continue;
            };
            if source.row < seam.row || source.row > tail {
                return None;
            }
            match previous {
                None if source != seam => return None,
                Some(last)
                    if (source.row, source.column) <= (last.row, last.column)
                        || source.row.saturating_sub(last.row) > 1 =>
                {
                    return None;
                }
                _ => {}
            }
            mapped += 1;
            row_is_represented = true;
            previous = Some(source);
        }
        if !row_is_represented {
            return None;
        }
    }
    (previous?.row == tail).then_some((seam.row..extent.end, mapped))
}

fn selection(p: &HistoryPage) -> String {
    p.selection_text(0, 0, 0, 6).unwrap()
}

#[test]
fn archived_coordinates_keep_exact_copy_bytes_across_column_resize() {
    let mut t = Terminal::new(40, 120).unwrap();
    t.enable_primary_reflow();
    t.set_history_row_limit(1024);
    t.track_transcript_rows();
    let mut payload = String::new();
    for i in 0..48 {
        let width = if i % 2 == 0 { 103 } else { 45 };
        payload.push_str(&format!("\x1b[1;38;2;18;91;143m{i:05}|{}  \x1b[0m\r\n", "x".repeat(width - 8)));
    }
    t.feed(payload.as_bytes()).unwrap();
    let before = t.history_extent();
    assert!(before.end - before.start >= 2);
    let old = before.start + 1;
    let old_point = HistoryAnchor { row: old, column: 3 };
    let old_source = t.transcript_source_at(old_point).expect("old source tracked");
    let live = t.transcript_cursor().expect("initial cursor tracked");
    let old_page = at(&t, old);
    let old_text = selection(&old_page);
    assert_eq!(old_text, "00001|");
    let old_row_width = old_page.row(0).unwrap().cells.len();

    t.resize(40, 80).unwrap();
    let narrow = t.history_extent();
    let obsolete_layout = t.history_layout().unwrap();
    assert!(t.locate_transcript_source(live).is_none());
    assert_eq!(t.locate_transcript_source(old_source), Some(old_point));
    let narrow_live = t.transcript_cursor().expect("narrow cursor tracked");
    assert_eq!(before.start, narrow.start);
    assert_eq!(selection(&at(&t, old)), old_text);
    assert_eq!(at(&t, old).row(0).unwrap().cells.len(), old_row_width);
    let transferred = (before.end..narrow.end)
        .find(|&id| selection(&at(&t, id)) == "00012|")
        .expect("row 12 must have moved to history");
    let transferred_point = HistoryAnchor { row: transferred, column: 3 };
    let transferred_source = t.transcript_source_at(transferred_point).expect("transferred source tracked");
    let transferred_page = at(&t, transferred);
    let transferred_text = selection(&transferred_page);
    let transferred_width = transferred_page.row(0).unwrap().cells.len();

    t.resize(40, 120).unwrap();
    let wide = t.history_extent();
    let layout = t.history_layout().unwrap();
    let recoverable = 13;
    assert_eq!(layout.len(), 9 + recoverable);
    let start = layout.len() - recoverable;
    let seam = layout.anchor_at(start).unwrap();
    assert_eq!(seam, HistoryAnchor { row: before.end, column: 0 });
    let projected = t.projected_history_page(&layout, start, recoverable).unwrap();
    for i in 0..recoverable {
        let row = projected.row(i).unwrap();
        assert!(!row.wrapped);
        let text: String = row.cells.iter().take(6).map(|c| c.character).collect();
        assert_eq!(text, format!("{:05}|", 9 + i));
        assert!(row.cells[0].flags.bold());
    }
    let frame = t.frame().unwrap();
    let cursor = frame.cursor();
    assert!(cursor.row > 0 && cursor.row + recoverable == 39);
    let stamp = frame.stamp();
    let room = 39 - cursor.row;
    let (raw_range, mapped) = bounded_restore_suffix(&t, &layout, recoverable, room)
        .expect("whole-row, bounded projected archive suffix");
    assert_eq!(raw_range, before.end..wide.end);
    assert!(mapped >= 13 * 45 && mapped <= recoverable * 120);
    assert!(bounded_restore_suffix(&t, &layout, 0, room).is_none());
    assert!(bounded_restore_suffix(&t, &layout, recoverable, room - 1).is_none());
    assert!(bounded_restore_suffix(&t, &layout, 33, 40).is_none());
    assert!(bounded_restore_suffix(&t, &obsolete_layout, recoverable, room).is_none());
    assert_eq!(t.frame().unwrap().stamp(), stamp);
    assert_eq!(t.history_extent(), wide);
    println!("bounded read-only plan: projected={recoverable} raw={raw_range:?} mapped_cells={mapped}; frame and archive unchanged");
    println!("projected suffix proof: raw seam {seam:?}, 13 complete styled rows 00009..00021, cursor current={}", cursor.row);
    assert!(t.locate_transcript_source(live).is_none());
    assert!(t.locate_transcript_source(narrow_live).is_none());
    assert_ne!(t.transcript_cursor().expect("wide cursor tracked").row, narrow_live.row);
    assert_eq!(t.locate_transcript_source(old_source), Some(old_point));
    assert_eq!(t.locate_transcript_source(transferred_source), Some(transferred_point));
    println!("tracked transcript proof: old and newly archived source IDs retained, both earlier live cursor IDs retired");
    assert_eq!(selection(&at(&t, old)), old_text);
    assert_eq!(selection(&at(&t, transferred)), transferred_text);
    assert_eq!(at(&t, old).row(0).unwrap().cells.len(), old_row_width);
    assert_eq!(at(&t, transferred).row(0).unwrap().cells.len(), transferred_width);
    assert_eq!(selection(&old_page), old_text);
    assert_eq!(selection(&transferred_page), transferred_text);
    println!("raw anchor proof initial={before:?} narrow={narrow:?} wide={wide:?}; old={old}:{old_text}:{old_row_width} transferred={transferred}:{transferred_text}:{transferred_width}");
}

#[test]
fn narrow_epoch_distinguishes_failed_resize_cursor_query_and_output() {
    let mut t = Terminal::new(40, 120).unwrap();
    t.enable_primary_reflow();
    t.set_history_row_limit(1024);
    for _ in 0..48 {
        t.feed(format!("{}\r\n", "a".repeat(103)).as_bytes()).unwrap();
    }
    t.resize(40, 80).unwrap();
    let narrow = t.frame().unwrap();
    let stamp = narrow.stamp();
    let extent = t.history_extent();
    let rejected = t.resize_with(40, 120, || Err("synthetic PTY rejected resize".into()));
    assert!(rejected.is_err());
    assert_eq!(t.frame().unwrap().stamp(), stamp);
    assert_eq!(t.frame().unwrap().cols(), 80);
    assert_eq!(t.history_extent(), extent);

    let mut same_callback = false;
    t.resize_with(40, 80, || { same_callback = true; Ok(()) }).unwrap();
    assert!(same_callback);
    assert_eq!(t.frame().unwrap().stamp(), stamp);
    let reply = t.feed(b"\x1b[6n").unwrap();
    assert_eq!(reply, b"\x1b[40;1R");
    assert_eq!(t.frame().unwrap().stamp(), stamp);
    assert_eq!(t.history_extent(), extent);
    t.feed(b"unique-redraw-marker").unwrap();
    assert_ne!(t.frame().unwrap().stamp(), stamp);
    assert!(t.visible_text().contains("unique-redraw-marker"));
    println!("epoch witnesses: rejected PTY and same-size notification leave frame geometry unchanged; DSR replies row 40 col 1 without changing paint stamp; output changes paint stamp");
}

#[test]
fn inspect_styled_unicode_projection_at_archive_seam() {
    const LINK: &str = "https://example.test/resize";
    let mut t = Terminal::new(40, 120).unwrap();
    t.enable_primary_reflow();
    t.enable_grapheme_clusters();
    t.enable_hyperlinks(|_, target| target == LINK);
    t.set_history_row_limit(1024);
    let mut data = String::new();
    for i in 0..48 {
        let width = if i % 2 == 0 { 103 } else { 45 };
        data.push_str(&format!("\x1b[1;4;38;2;18;91;143m{i:05}|\x1b[1\"q\x1b]8;;{LINK}\x07界e\u{301}\x1b]8;;\x07\x1b[0\"q{}  \x1b[0m\r\n", "x".repeat(width - 11)));
    }
    t.feed(data.as_bytes()).unwrap();
    let seam = t.history_extent().end;
    let initial = t.frame().unwrap();
    let check_prefix = |cells: &[jterm_engine::grid::TerminalCell]| -> String {
        cells.iter().take(6).map(|c| c.character).collect()
    };
    let protected = |cells: &[jterm_engine::grid::TerminalCell]| {
        cells[6..9].iter().map(|c| c.flags.protected()).collect::<Vec<_>>()
    };
    let old_line = initial.rows().iter().find(|r| check_prefix(&r.cells) == "00012|").unwrap();
    let live_flags = protected(&old_line.cells);
    assert_eq!(live_flags, vec![true; 3]);
    t.resize(40, 80).unwrap();
    let narrow = t.history_extent();
    let raw_id = (seam..narrow.end).find(|&id| selection(&at(&t, id)) == "00012|").unwrap();
    let raw_narrow = at(&t, raw_id);
    let raw_narrow_flags = protected(&raw_narrow.row(0).unwrap().cells);
    t.resize(40, 120).unwrap();
    let raw_wide = at(&t, raw_id);
    let raw_wide_flags = protected(&raw_wide.row(0).unwrap().cells);
    assert_eq!(raw_narrow_flags, raw_wide_flags);
    println!("protection seam: live={live_flags:?}, raw after narrow={raw_narrow_flags:?}, raw after widening={raw_wide_flags:?}, source id={raw_id}");
    let layout = t.history_layout().unwrap();
    let start = layout.len() - 13;
    assert_eq!(layout.anchor_at(start), Some(HistoryAnchor { row: seam, column: 0 }));
    let page = t.projected_history_page(&layout, start, 13).unwrap();
    let mut observed = Vec::new();
    let mut mapped = Vec::new();
    for i in 0..13 {
        let row = page.row(i).unwrap();
        assert!(!row.wrapped);
        let cells = &row.cells;
        assert_eq!(cells[6].character, '界');
        assert!(cells[6].flags.wide() && cells[7].flags.wide_continuation());
        assert_eq!(page.cluster_text(i, 8), Some("e\u{301}"));
        assert_eq!(page.selection_text(i, 0, i, 9).unwrap(), format!("{:05}|界e\u{301}", 9+i));
        assert!(cells[6].flags.bold());
        assert_eq!(cells[6].foreground, jterm_engine::Color::Rgb(18, 91, 143));
        let flags = cells[6..9].iter().all(|c| c.flags.protected());
        let link = page.hyperlink_target(cells[6].hyperlink_id) == Some(LINK);
        observed.push((flags,link));
        // Model a bounded 3-cell preservation sidecar for the one live
        // witness only. The engine's immutable archive is not mutated.
        for column in 0..cells.len() {
            if let Some(raw) = t.projected_history_source(&layout, start + i, column) {
                if raw.row == raw_id && (6..=8).contains(&raw.column) {
                    mapped.push((i, column, raw.column));
                }
            }
        }
    }
    assert_eq!(mapped, vec![(3,6,6), (3,7,7), (3,8,8)]);
    println!("bounded sidecar mapping: row 00012 retains its exact three protected source columns, projected coordinates={mapped:?}");
    println!("unicode suffix: 13 exact wide and combining copy strings, styled; observed (protected, hyperlink)={observed:?}");
}


#[test]
fn protected_wide_cluster_maps_across_the_skipped_wrap_column() {
    let mut t = Terminal::new(40, 120).unwrap();
    t.enable_primary_reflow();
    t.enable_grapheme_clusters();
    t.set_history_row_limit(1024);
    let mut payload = String::new();
    for i in 0..48 {
        let width = if i % 2 == 0 { 103 } else { 45 };
        if i == 12 {
            payload.push_str(&format!("{i:05}|{}\x1b[1\"q界e\u{301}\x1b[0\"q{}\r\n", "x".repeat(73), "z".repeat(width - 82)));
        } else {
            payload.push_str(&format!("{i:05}|{}\r\n", "x".repeat(width - 6)));
        }
    }
    t.feed(payload.as_bytes()).unwrap();
    let initial = t.frame().unwrap();
    let original = initial.rows().iter().find(|r| {
        r.cells.iter().take(6).map(|c| c.character).collect::<String>() == "00012|"
    }).unwrap();
    assert_eq!(original.cells[79].character, '界');
    assert!(original.cells[79..82].iter().all(|c| c.flags.protected()));
    let base = t.history_extent().end;

    t.resize(40, 80).unwrap();
    let extent = t.history_extent();
    let left_id = (base..extent.end).find(|&id| selection(&at(&t, id)) == "00012|").unwrap();
    let left = at(&t, left_id);
    let left_row = left.row(0).unwrap();
    assert!(left_row.wrapped);
    let blank = &left_row.cells[79];
    assert_eq!(blank.character, ' ');
    assert!(!blank.flags.protected());
    let right_id = left_id + 1;
    let right = at(&t, right_id);
    let right_row = right.row(0).unwrap();
    assert_eq!(right_row.cells[0].character, '界');
    assert!(right_row.cells[0].flags.wide());
    assert!(right_row.cells[1].flags.wide_continuation());
    assert_eq!(right.cluster_text(0, 2), Some("e\u{301}"));

    t.resize(40, 120).unwrap();
    let layout = t.history_layout().unwrap();
    let start = layout.len() - 13;
    let page = t.projected_history_page(&layout, start, 13).unwrap();
    let row = (0..13).find(|&i| page.selection_text(i, 0, i, 6).as_deref() == Ok("00012|")).unwrap();
    let cells = &page.row(row).unwrap().cells;
    assert_eq!(cells[79].character, '界');
    assert!(cells[79].flags.wide() && cells[80].flags.wide_continuation());
    assert_eq!(page.cluster_text(row, 81), Some("e\u{301}"));
    assert_eq!(page.selection_text(row, 78, row, 83).as_deref(), Ok("x界e\u{301}z"));
    let mut mapped = Vec::new();
    for i in 0..13 {
        for col in 0..page.row(i).unwrap().cells.len() {
            if let Some(src) = t.projected_history_source(&layout, start + i, col) {
                assert_ne!(src, HistoryAnchor { row: left_id, column: 79 }, "synthetic wrap padding must not claim any widened source");
                if src.row == right_id && src.column <= 2 {
                    mapped.push((i, col, src.column));
                }
            }
        }
    }
    assert_eq!(mapped, vec![(row, 79, 0), (row, 80, 1), (row, 81, 2)]);
    println!("wide boundary: source rows {left_id}/{right_id}, skipped blank unmapped; exact glyph/continuation/cluster destinations={mapped:?}");
}


#[test]
fn measure_bounded_recovery_plan_cost_without_mutating_terminal() {
    use std::hint::black_box;
    use std::time::Instant;
    const N: usize = 96;
    let mut payload = String::new();
    for i in 0..48 {
        let width = if i % 2 == 0 { 103 } else { 45 };
        payload.push_str(&format!("\x1b[1;38;2;18;91;143m{i:05}|{}  \x1b[0m\r\n", "x".repeat(width - 8)));
    }
    let mut resize = Vec::with_capacity(N);
    let mut layout_build = Vec::with_capacity(N);
    let mut proof = Vec::with_capacity(N);
    for sample in 0..N + 16 {
        let mut t = Terminal::new(40, 120).unwrap();
        t.enable_primary_reflow();
        t.set_history_row_limit(1024);
        t.feed(payload.as_bytes()).unwrap();
        t.resize(40, 80).unwrap();
        let tick = Instant::now();
        t.resize(40, 120).unwrap();
        let resize_ns = tick.elapsed().as_nanos();
        let tick = Instant::now();
        let layout = t.history_layout().unwrap();
        let layout_ns = tick.elapsed().as_nanos();
        let tick = Instant::now();
        let plan = black_box(bounded_restore_suffix(black_box(&t), &layout, 13, 13));
        let proof_ns = tick.elapsed().as_nanos();
        let (range, cells) = plan.unwrap();
        assert_eq!(range, 9..28);
        assert_eq!(cells, 933);
        if sample >= 16 {
            resize.push(resize_ns);
            layout_build.push(layout_ns);
            proof.push(proof_ns);
        }
    }
    let summary = |mut data: Vec<u128>| {
        data.sort_unstable();
        (data[(50 * N).div_ceil(100) - 1], data[(95 * N).div_ceil(100) - 1])
    };
    println!(
        "recovery-planner stage time ns N={N} P50/P95: existing_width_resize={:?} cold_history_layout={:?} bounded_proof_with_materialization={:?}; 13 rows/933 mapped; no application or GUI",
        summary(resize), summary(layout_build), summary(proof)
    );
}
