//! Allocation checks for frame delta application and admission.
use jterm_engine::{
    frame::*,
    grid::{CursorShape, TerminalCell},
    terminal::Terminal,
};
use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
    sync::Arc,
};

struct CountingAllocator;
thread_local! {
    static COUNT: Cell<Option<usize>> = const { Cell::new(None) };
}
fn allocated() {
    let _ = COUNT.try_with(|count| {
        if let Some(n) = count.get() {
            count.set(Some(n + 1));
        }
    });
}
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        allocated();
        unsafe { System.alloc(layout) }
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        allocated();
        unsafe { System.alloc_zeroed(layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        allocated();
        unsafe { System.realloc(ptr, layout, size) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
}
#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

fn measured<T>(f: impl FnOnce() -> T) -> (T, usize) {
    COUNT.with(|count| count.set(Some(0)));
    let result = f();
    let count = COUNT.with(|count| count.replace(None).unwrap());
    (result, count)
}
const LIMITS: Limits = Limits {
    max_rows: 3,
    max_cols: 4,
    max_cells: 12,
};
fn base() -> CellFrame {
    CellFrame::new(
        Stamp {
            epoch: 1,
            revision: 1,
            layout: 1,
            screen: Screen::Primary,
        },
        4,
        vec![
            Row {
                cells: vec![TerminalCell::default(); 4].into(),
                wrapped: false
            };
            3
        ]
        .into(),
        Cursor {
            row: 0,
            col: 0,
            pending_wrap: false,
            visible: true,
            shape: CursorShape::Block,
        },
        LIMITS,
    )
    .unwrap()
}

#[test]
fn tightened_budgets_reject_without_allocating_or_advancing_receiver() {
    let base = base();
    let mut replacement = base.rows()[1].clone();
    replacement.cells = Arc::from(replacement.cells.as_ref());
    for (rows, expected_allocations) in [
        (vec![], 0),
        (vec![(1, base.rows()[1].clone())], 0),
        (vec![(1, replacement)], 1),
    ] {
        let delta = Delta::new(
            base.stamp(),
            Stamp {
                revision: 2,
                ..base.stamp()
            },
            Cursor {
                col: 3,
                pending_wrap: true,
                ..base.cursor()
            },
            rows,
        );
        // Replacing cells with an equal but separately owned allocation
        // must still publish the supplied Arc.
        let (accepted, allocations) = measured(|| base.apply(&delta, LIMITS));
        assert_eq!(allocations, expected_allocations);
        let accepted = accepted.unwrap();
        if let Some((index, row)) = delta.rows.first() {
            assert!(Arc::ptr_eq(&accepted.rows()[*index].cells, &row.cells));
        }
        assert_eq!(accepted.stamp(), delta.next);
        for limits in [
            Limits {
                max_rows: 2,
                ..LIMITS
            },
            Limits {
                max_cols: 3,
                ..LIMITS
            },
            Limits {
                max_cells: 11,
                ..LIMITS
            },
            Limits {
                max_rows: 0,
                max_cols: 0,
                max_cells: 0,
            },
        ] {
            let (result, allocations) = measured(|| base.apply(&delta, limits));
            assert_eq!(result, Err(Error::Bounds));
            assert_eq!(allocations, 0, "over-budget apply must not allocate");
            let mut receiver = Receiver::new(1);
            receiver.full(base.clone()).unwrap();
            let (result, allocations) = measured(|| receiver.delta(&delta, limits));
            assert_eq!(result, Err(Error::Bounds));
            assert_eq!(allocations, 0, "over-budget receiver must not allocate");
            assert_eq!(receiver.frame(), Some(&base));
            // The same revision is still admissible once the budget permits it.
            receiver.delta(&delta, LIMITS).unwrap();
            let next = receiver.frame().unwrap();
            assert_eq!(next.stamp(), delta.next);
            assert_eq!(next.cursor(), delta.cursor);
            assert_eq!(next.rows(), base.rows());
        }
    }
}

#[test]
fn decorated_deltas_allocate_only_the_published_row_tables() {
    let mut terminal = Terminal::new(LIMITS.max_rows, LIMITS.max_cols).unwrap();
    terminal.enable_grapheme_clusters();
    terminal.enable_underline_colors();
    let plain = terminal.frame().unwrap();
    terminal
        .feed("\x1b[4;58;5;1me\u{301}\x1b[2;1He\u{301}\x1b[3;1He\u{301}".as_bytes())
        .unwrap();
    let decorated = terminal.frame().unwrap();

    terminal
        .feed("\x1b[2;1H\x1b[58;5;2me\u{308}".as_bytes())
        .unwrap();
    let revised = terminal.frame().unwrap();

    for (before, after, changed_rows) in [(&plain, &decorated, 3), (&decorated, &revised, 1)] {
        let mut delta = before.delta_to(after).unwrap();
        assert_eq!(delta.rows.len(), changed_rows);
        delta.rows.reverse();

        let (applied, allocations) = measured(|| before.apply(&delta, LIMITS));
        assert_eq!(applied.as_ref(), Ok(after));
        assert_eq!(allocations, 2, "underline colors and annotations");
        assert!(Arc::ptr_eq(
            &decorated.shared_rows(),
            &applied.unwrap().shared_rows()
        ));
    }
}

#[test]
fn shared_cells_still_apply_wrap_and_clear_raw_decorations() {
    let mut terminal = Terminal::new(3, 4).unwrap();
    terminal.enable_grapheme_clusters();
    terminal.enable_underline_colors();
    terminal.feed("\x1b[4;58;5;1me\u{301}".as_bytes()).unwrap();
    let original = terminal.frame().unwrap();
    let mut next = original.stamp();
    next.revision += 1;
    let mut delta = Delta::new(
        original.stamp(),
        next,
        original.cursor(),
        vec![
            (0, original.rows()[0].clone()),
            (1, original.rows()[1].clone()),
        ],
    );
    let cleared = original.apply(&delta, LIMITS).unwrap();
    assert!(Arc::ptr_eq(&cleared.shared_rows(), &original.shared_rows()));
    assert_eq!(cleared.cluster_text(0, 0), None);
    assert!(cleared.underline_color_runs(0).is_empty());
    assert_eq!(original.cluster_text(0, 0), Some("e\u{301}"));
    assert!(!original.underline_color_runs(0).is_empty());

    // A later edit can change a wrap without changing either cell slice.
    delta.rows[1].1.wrapped = true;
    let wrapped = original.apply(&delta, LIMITS).unwrap();
    assert!(!Arc::ptr_eq(
        &wrapped.shared_rows(),
        &original.shared_rows()
    ));
    assert!(wrapped.rows()[1].wrapped);
    assert!(!original.rows()[1].wrapped);
    assert_eq!(wrapped.cluster_text(0, 0), None);
}

#[test]
fn receiver_reuses_private_rows_only_after_complete_validation() {
    let mut terminal = Terminal::new(3, 4).unwrap();
    terminal.enable_hyperlinks(|_, _| true);
    terminal.enable_grapheme_clusters();
    terminal.enable_underline_colors();
    let plain = terminal.frame().unwrap();
    terminal
        .feed("\x1b]8;;https://example.test/a\x07a\x1b]8;;\x07\x1b[3;1Hb".as_bytes())
        .unwrap();
    let linked = terminal.frame().unwrap();
    terminal
        .feed("\x1b[1;1H\x1b[4;58;5;1me\u{301}\x1b[0m".as_bytes())
        .unwrap();
    let decorated = terminal.frame().unwrap();

    let mut receiver = Receiver::new(plain.stamp().epoch);
    receiver.full(plain.clone()).unwrap();
    let mut delta = plain.delta_to(&linked).unwrap();
    delta.rows.reverse();
    assert_eq!(delta.rows.len(), 2);
    // The terminal and the test still hold the original table.
    let (result, allocations) = measured(|| receiver.delta(&delta, LIMITS));
    result.unwrap();
    assert!(allocations > 0);
    assert_eq!(plain.rows()[0].cells[0].character, ' ');
    assert_eq!(receiver.frame(), Some(&linked));

    // Only the receiver holds the reconstructed table. A late failure must
    // leave the earlier edits unapplied and the entire stamp reusable.
    let mut invalid = linked.delta_to(&decorated).unwrap();
    invalid.rows.push(invalid.rows[0].clone());
    assert_eq!(receiver.delta(&invalid, LIMITS), Err(Error::Duplicate));
    assert_eq!(receiver.frame(), Some(&linked));
    let valid = linked.delta_to(&decorated).unwrap();
    receiver.delta(&valid, LIMITS).unwrap();
    assert_eq!(receiver.frame(), Some(&decorated));

    terminal.feed(b"\x1b[2;1Hx").unwrap();
    let updated = terminal.frame().unwrap();
    let delta = decorated.delta_to(&updated).unwrap();
    let (result, allocations) = measured(|| receiver.delta(&delta, LIMITS));
    result.unwrap();
    assert_eq!(allocations, 0);
    assert_eq!(receiver.frame(), Some(&updated));

    let retained = receiver.frame().unwrap().shared_rows();
    terminal.feed(b"\x1b[2;1Hy").unwrap();
    let next = terminal.frame().unwrap();
    receiver
        .delta(&updated.delta_to(&next).unwrap(), LIMITS)
        .unwrap();
    assert_eq!(retained[1].cells[0].character, 'x');
    assert_eq!(receiver.frame(), Some(&next));
}

#[test]
fn scroll_reuses_only_the_validated_complete_row_table() {
    let mut terminal = Terminal::new(3, 4).unwrap();
    terminal.feed(b"a\r\nb\r\nc").unwrap();
    let before = terminal.frame().unwrap();
    terminal.feed(b"\r\nd").unwrap();
    let after = terminal.frame().unwrap();
    let mut delta = before.delta_to(&after).unwrap();
    assert_eq!(delta.rows.len(), 3);
    delta.rows.reverse();

    let mut receiver = Receiver::new(before.stamp().epoch);
    receiver.full(before.clone()).unwrap();
    let mut invalid = delta.clone();
    invalid.rows[2] = invalid.rows[0].clone();
    assert_eq!(receiver.delta(&invalid, LIMITS), Err(Error::Duplicate));
    assert_eq!(receiver.frame(), Some(&before));
    let (result, allocations) = measured(|| receiver.delta(&delta, LIMITS));
    result.unwrap();
    assert_eq!(allocations, 0);
    assert_eq!(receiver.frame(), Some(&after));
    assert!(Arc::ptr_eq(
        &receiver.frame().unwrap().shared_rows(),
        &after.shared_rows()
    ));

    // A public edit can invalidate the hint without making the patch invalid.
    let mut edited = delta.clone();
    edited.rows[2].1.wrapped = true;
    assert!(before.apply(&edited, LIMITS).unwrap().rows()[0].wrapped);
    let mut detached = delta.clone();
    let row = &mut detached.rows[2].1;
    row.cells = Arc::from(row.cells.as_ref());
    let applied = before.apply(&detached, LIMITS).unwrap();
    assert!(Arc::ptr_eq(
        &applied.rows()[0].cells,
        &detached.rows[2].1.cells
    ));
    let mut partial = delta.clone();
    partial.rows.pop();
    assert_eq!(
        before.apply(&partial, LIMITS).unwrap().rows()[0],
        before.rows()[0]
    );

    // Even a complete delta must stand alone after the publisher goes away.
    let weak = Arc::downgrade(&after.shared_rows());
    drop((receiver, after, terminal));
    assert!(weak.upgrade().is_none());
    let fallback = before.apply(&delta, LIMITS).unwrap();
    for (index, row) in &delta.rows {
        assert_eq!(&fallback.rows()[*index], row);
    }
}

#[test]
fn single_edit_on_a_tall_frame_needs_no_viewport_index() {
    // Taller than the inline scratch used for multiple edits.
    let height = 257;
    let limits = Limits {
        max_rows: height,
        max_cols: 4,
        max_cells: height * 4,
    };
    let initial = base();
    let frame = CellFrame::new(
        initial.stamp(),
        4,
        vec![initial.rows()[0].clone(); height].into(),
        initial.cursor(),
        limits,
    )
    .unwrap();
    let mut row = frame.rows()[0].clone();
    Arc::make_mut(&mut row.cells)[0].character = 'x';
    let mut next = frame.stamp();
    next.revision += 1;
    let mut delta = Delta::new(frame.stamp(), next, frame.cursor(), vec![(0, row)]);

    for i in [0, 128, height - 1] {
        delta.rows[0].0 = i;
        let (applied, allocations) = measured(|| frame.apply(&delta, limits));
        let applied = applied.unwrap();
        assert_eq!(allocations, 1, "only the published row table");
        assert_eq!(applied.rows()[i], delta.rows[0].1);
        assert_eq!(applied.rows()[..i], frame.rows()[..i]);
        assert_eq!(applied.rows()[i + 1..], frame.rows()[i + 1..]);
    }

    let mut receiver = Receiver::new(frame.stamp().epoch);
    receiver.full(frame).unwrap();
    // Row validation still wins over the invalid cursor.
    delta.cursor.row = height;
    delta.rows[0].0 = height;
    let (result, allocations) = measured(|| receiver.delta(&delta, limits));
    assert_eq!(result, Err(Error::Bounds));
    assert_eq!(allocations, 0);
    delta.rows[0].0 = height - 1;
    assert_eq!(receiver.delta(&delta, limits), Err(Error::Cursor));
    let held = receiver.frame().unwrap();
    assert_eq!(held.stamp(), delta.base);
    assert_eq!(held.rows()[height - 1].cells[0].character, ' ');
    delta.cursor = held.cursor();
    let (result, allocations) = measured(|| receiver.delta(&delta, limits));
    result.unwrap();
    assert_eq!(allocations, 0);
    assert_eq!(
        receiver.frame().unwrap().rows()[height - 1],
        delta.rows[0].1
    );
}

#[test]
fn a_single_decoration_patch_must_still_name_its_original_row() {
    let mut terminal = Terminal::new(3, 4).unwrap();
    terminal.enable_grapheme_clusters();
    terminal.enable_underline_colors();
    let before = terminal.frame().unwrap();
    terminal
        .feed("\x1b[2;1H\x1b[4;58;5;1me\u{301}".as_bytes())
        .unwrap();
    let after = terminal.frame().unwrap();
    let mut delta = before.delta_to(&after).unwrap();
    assert_eq!(delta.rows.len(), 1);
    delta.rows[0].0 = 2;
    let mut receiver = Receiver::new(before.stamp().epoch);
    receiver.full(before.clone()).unwrap();
    assert_eq!(receiver.delta(&delta, LIMITS), Err(Error::Bounds));
    assert_eq!(receiver.frame(), Some(&before));
    delta.rows[0].0 = 1;
    receiver.delta(&delta, LIMITS).unwrap();
    assert_eq!(receiver.frame(), Some(&after));
}

#[test]
fn complete_decorations_share_tables_and_validate_modified_public_rows() {
    let limits = Limits {
        max_rows: 12,
        max_cols: 8,
        max_cells: 96,
    };
    let mut terminal = Terminal::new(12, 8).unwrap();
    terminal.enable_underline_colors();
    terminal.enable_grapheme_clusters();
    for row in 1..=12 {
        terminal
            .feed(format!("\x1b[{row};1H\x1b[4;58;5;1mX\u{301}\x1b[m").as_bytes())
            .unwrap();
    }
    let before = terminal.frame().unwrap();
    for row in 1..=12 {
        terminal.feed(format!("\x1b[{row};1H").as_bytes()).unwrap();
        let value = if row == 5 {
            "z"
        } else {
            "\x1b[4;58;5;2mY\u{308}\x1b[m"
        };
        terminal.feed(value.as_bytes()).unwrap();
    }
    let after = terminal.frame().unwrap();
    let (delta, allocations) = measured(|| before.delta_to(&after));
    let mut delta = delta.unwrap();
    assert_eq!(delta.rows.len(), 12);
    assert_eq!(allocations, 1, "only the public rows");
    delta.rows.reverse();
    let (applied, allocations) = measured(|| before.apply(&delta, limits));
    assert_eq!(applied.as_ref(), Ok(&after));
    assert_eq!(allocations, 0);
    assert_eq!(before.cluster_text(4, 0), Some("X\u{301}"));
    assert_eq!(after.cluster_text(4, 0), None);

    let mut receiver = Receiver::new(before.stamp().epoch);
    receiver.full(before.clone()).unwrap();
    let mut invalid = delta.clone();
    invalid.rows.pop();
    assert_eq!(receiver.delta(&invalid, limits), Err(Error::Bounds));
    let mut incompatible = delta.clone();
    incompatible.rows[0].1 = after.rows()[4].clone();
    assert_eq!(receiver.delta(&incompatible, limits), Err(Error::Bounds));
    assert_eq!(receiver.frame(), Some(&before));

    // Omitting an undecorated replacement is valid. Keep the old row and
    // both of its decorations while still applying all other replacements.
    delta.rows.retain(|(index, _)| *index != 4);
    receiver.delta(&delta, limits).unwrap();
    let current = receiver.frame().unwrap();
    for i in 0..12 {
        let expected = if i == 4 { &before } else { &after };
        assert_eq!(current.rows()[i], expected.rows()[i]);
        assert_eq!(current.cluster_text(i, 0), expected.cluster_text(i, 0));
        assert_eq!(
            current.underline_color_runs(i),
            expected.underline_color_runs(i)
        );
    }
}

#[test]
fn alternating_redraws_reuse_only_private_decoration_tables() {
    let limits = Limits {
        max_rows: 12,
        max_cols: 8,
        max_cells: 96,
    };
    let mut terminal = Terminal::new(12, 8).unwrap();
    terminal.enable_underline_colors();
    terminal.enable_grapheme_clusters();
    let mut paint = |count, step: usize| {
        let mark = ['\u{301}', '\u{308}', '\u{302}'][step % 3];
        for row in 1..=count {
            terminal
                .feed(format!("\x1b[{row};1H\x1b[4;58;5;{step}mX{mark}\x1b[m").as_bytes())
                .unwrap();
        }
        terminal.frame().unwrap()
    };
    let mut previous = paint(12, 0);
    let mut receiver = Receiver::new(previous.stamp().epoch);
    receiver.full(previous.clone()).unwrap();

    // The first edit detaches both tables. The next full update reuses
    // them, so the following edit needs no detach. Two full updates in
    // succession restore sharing, as does a retained receiver snapshot.
    let sequence = [
        (1, 2),
        (12, 0),
        (1, 0),
        (12, 0),
        (12, 0),
        (1, 2),
        (12, 0),
        (1, 2),
    ];
    for (index, (count, expected)) in sequence.into_iter().enumerate() {
        let next = paint(count, index + 1);
        let mut delta = previous.delta_to(&next).unwrap();
        assert_eq!(delta.rows.len(), count);
        delta.rows.reverse();
        if index == 1 {
            let mut invalid = delta.clone();
            invalid.rows.pop();
            assert_eq!(receiver.delta(&invalid, limits), Err(Error::Bounds));
            assert_eq!(receiver.frame(), Some(&previous));
        }
        let retained = (index == 6).then(|| receiver.frame().unwrap().clone());
        let (applied, allocations) = measured(|| receiver.delta(&delta, limits));
        applied.unwrap();
        assert_eq!(allocations, expected, "update {index}");
        assert_eq!(receiver.frame(), Some(&next));
        if let Some(retained) = retained {
            assert_eq!(retained, previous);
        }
        previous = next;
    }
}

#[test]
fn scrolling_after_a_single_edit_moves_only_matching_decorations() {
    let limits = Limits {
        max_rows: 12,
        max_cols: 8,
        max_cells: 96,
    };
    let mut terminal = Terminal::new(12, 8).unwrap();
    terminal.enable_underline_colors();
    terminal.enable_grapheme_clusters();
    for row in 1..=12 {
        terminal
            .feed(format!("\x1b[{row};1H\x1b[4;58;5;{row}m{row:x}\u{301}\x1b[m").as_bytes())
            .unwrap();
    }
    let mut previous = terminal.frame().unwrap();
    let mut receiver = Receiver::new(previous.stamp().epoch);
    receiver.full(previous.clone()).unwrap();

    // First detach both decoration tables. The second scroll also changes
    // a middle decoration so a partial prefix match cannot prove a shift.
    for (index, input) in [
        "\x1b[12;1H\x1b[4;58;5;31mx\u{308}\x1b[m",
        "\r\n\x1b[4;58;5;32my\u{301}\x1b[m",
        "\x1b[12;1H\x1b[4;58;5;33mz\u{302}\x1b[m",
        "\r\n\x1b[6;1H\x1b[4;58;5;34mX\u{308}\x1b[m",
    ]
    .iter()
    .enumerate()
    {
        terminal.feed(input.as_bytes()).unwrap();
        let next = terminal.frame().unwrap();
        let mut delta = previous.delta_to(&next).unwrap();
        assert_eq!(delta.rows.len(), if index % 2 == 0 { 1 } else { 12 });
        if index == 3 {
            delta.rows.reverse();
        }
        let (result, allocations) = measured(|| receiver.delta(&delta, limits));
        result.unwrap();
        if index % 2 == 1 {
            assert_eq!(allocations, 0);
        }
        assert_eq!(receiver.frame(), Some(&next));
        previous = next;
    }
}

#[test]
fn ordered_full_height_edits_need_no_scratch_index() {
    let limits = Limits {
        max_rows: 257,
        max_cols: 4,
        max_cells: 257 * 4,
    };
    let initial = base();
    let frame = CellFrame::new(
        initial.stamp(),
        4,
        vec![initial.rows()[0].clone(); 257].into(),
        initial.cursor(),
        limits,
    )
    .unwrap();
    let mut replacement = frame.rows()[0].clone();
    Arc::make_mut(&mut replacement.cells)[0].character = 'x';
    let mut delta = Delta::new(
        frame.stamp(),
        Stamp {
            revision: 2,
            ..frame.stamp()
        },
        frame.cursor(),
        (0..257).map(|index| (index, replacement.clone())).collect(),
    );
    let (updated, allocations) = measured(|| frame.apply(&delta, limits));
    assert_eq!(allocations, 1, "only the published row table");
    assert!(updated
        .unwrap()
        .rows()
        .iter()
        .all(|row| row == &replacement));

    // An incorrect final index must still report the duplicate before
    // considering a malformed cursor.
    delta.rows[256].0 = 0;
    delta.cursor.row = 257;
    assert_eq!(frame.apply(&delta, limits), Err(Error::Duplicate));
}

#[test]
fn scrolling_cells_keeps_the_next_edit_private() {
    let mut terminal = Terminal::new(3, 4).unwrap();
    terminal.feed(b"a\r\nb\r\nc").unwrap();
    let initial = terminal.frame().unwrap();
    let mut receiver = Receiver::new(initial.stamp().epoch);
    receiver.full(initial.clone()).unwrap();
    terminal.feed(b"d").unwrap();
    let first = terminal.frame().unwrap();
    receiver
        .delta(&initial.delta_to(&first).unwrap(), LIMITS)
        .unwrap();

    // One packet both finishes the previous line and starts the next.
    terminal.feed(b"e\r\nf").unwrap();
    let scrolled = terminal.frame().unwrap();
    let delta = first.delta_to(&scrolled).unwrap();
    assert_eq!(delta.rows.len(), 3);
    let mut invalid = delta.clone();
    invalid.cursor.col = 4;
    assert_eq!(receiver.delta(&invalid, LIMITS), Err(Error::Cursor));
    assert_eq!(receiver.frame(), Some(&first));
    let (result, allocations) = measured(|| receiver.delta(&delta, LIMITS));
    result.unwrap();
    assert_eq!(allocations, 0);
    assert_eq!(receiver.frame(), Some(&scrolled));

    terminal.feed(b"g").unwrap();
    let next = terminal.frame().unwrap();
    let update = scrolled.delta_to(&next).unwrap();
    assert_eq!(update.rows.len(), 1);
    let (result, allocations) = measured(|| receiver.delta(&update, LIMITS));
    result.unwrap();
    assert_eq!(allocations, 0);
    assert_eq!(receiver.frame(), Some(&next));
    assert_eq!(scrolled.rows()[2].cells[1].character, ' ');

    // Holding a snapshot disables in-place rotation.
    let held = receiver.frame().unwrap().clone();
    terminal.feed(b"\r\nh").unwrap();
    let after = terminal.frame().unwrap();
    receiver
        .delta(&next.delta_to(&after).unwrap(), LIMITS)
        .unwrap();
    assert_eq!(held, next);
    assert_eq!(receiver.frame(), Some(&after));
}

#[test]
fn scroll_checks_both_wrap_bits_and_cell_identity_before_moving_rows() {
    for change_wrap in [false, true] {
        let frame = base();
        let mut receiver = Receiver::new(frame.stamp().epoch);
        let mut edited = frame.rows()[2].clone();
        Arc::make_mut(&mut edited.cells)[0].character = 'x';
        let stamp = frame.stamp();
        let cursor = frame.cursor();
        receiver.full(frame).unwrap();
        let next = Stamp {
            revision: 2,
            ..stamp
        };
        let single = Delta::new(stamp, next, cursor, vec![(2, edited)]);
        receiver.delta(&single, LIMITS).unwrap();

        let rows = receiver.frame().unwrap().rows();
        let mut moved = rows[1].clone();
        if change_wrap {
            moved.wrapped = !moved.wrapped;
        } else {
            moved.cells = Arc::from(moved.cells.as_ref());
        }
        let scroll = Delta::new(
            next,
            Stamp {
                revision: 3,
                ..next
            },
            cursor,
            vec![(0, moved), (1, rows[2].clone()), (2, rows[0].clone())],
        );
        receiver.delta(&scroll, LIMITS).unwrap();
        for (index, expected) in &scroll.rows {
            let actual = &receiver.frame().unwrap().rows()[*index];
            assert_eq!(actual.wrapped, expected.wrapped);
            assert!(Arc::ptr_eq(&actual.cells, &expected.cells));
        }
    }
}

#[test]
fn consecutive_scrolls_keep_private_cells_and_decorations_until_a_snapshot() {
    let limits = Limits {
        max_rows: 12,
        max_cols: 8,
        max_cells: 96,
    };
    let mut terminal = Terminal::new(12, 8).unwrap();
    terminal.enable_underline_colors();
    terminal.enable_grapheme_clusters();
    for row in 1..=12 {
        terminal
            .feed(format!("\x1b[{row};1H\x1b[4;58;5;{row}m{row:x}\u{301}\x1b[m").as_bytes())
            .unwrap();
    }
    let mut previous = terminal.frame().unwrap();
    let mut receiver = Receiver::new(previous.stamp().epoch);
    receiver.full(previous.clone()).unwrap();

    // Detach all three tables. Each scroll then finishes the previous
    // line and starts another, changing both trailing decorations.
    for (step, input) in [
        "\x1b[12;1H\x1b[4;58;5;21mA\u{308}",
        "B\u{302}\r\n\x1b[58;5;22mC\u{301}",
        "D\u{308}\r\n\x1b[58;5;23mE\u{302}",
        "F\u{301}",
        "G\u{302}\r\n\x1b[58;5;24mH\u{308}",
    ]
    .iter()
    .enumerate()
    {
        terminal.feed(input.as_bytes()).unwrap();
        let next = terminal.frame().unwrap();
        let delta = previous.delta_to(&next).unwrap();
        assert_eq!(delta.rows.len(), if matches!(step, 0 | 3) { 1 } else { 12 });
        if step == 2 {
            let mut invalid = delta.clone();
            invalid.rows[5].0 = 4;
            assert_eq!(receiver.delta(&invalid, limits), Err(Error::Duplicate));
            assert_eq!(receiver.frame(), Some(&previous));
        }
        let retained = (step == 4).then(|| receiver.frame().unwrap().clone());
        let (result, allocations) = measured(|| receiver.delta(&delta, limits));
        result.unwrap();
        assert_eq!(receiver.frame(), Some(&next));
        if step != 0 {
            assert_eq!(allocations, 0, "update {step}");
        }
        if let Some(held) = retained {
            assert_eq!(held, previous);
            assert!(Arc::ptr_eq(
                &receiver.frame().unwrap().shared_rows(),
                &next.shared_rows()
            ));
        }
        previous = next;
    }
}

#[test]
fn consecutive_shared_scrolls_validate_order_width_and_destination() {
    let narrow_rows = Terminal::new(3, 3).unwrap().frame().unwrap().shared_rows();
    let mut terminal = Terminal::new(3, 4).unwrap();
    terminal.feed(b"a\r\nb\r\nc").unwrap();
    let mut previous = terminal.frame().unwrap();
    let mut receiver = Receiver::new(previous.stamp().epoch);
    receiver.full(previous.clone()).unwrap();

    for ch in b"def" {
        terminal.feed(&[b'\r', b'\n', *ch]).unwrap();
        let next = terminal.frame().unwrap();
        let delta = previous.delta_to(&next).unwrap();
        assert_eq!(delta.rows.len(), 3);

        // The live destination can match every patch even when the base
        // with the same stamp expects a different row width.
        let narrow = CellFrame::new(
            previous.stamp(),
            3,
            narrow_rows.clone(),
            previous.cursor(),
            LIMITS,
        )
        .unwrap();
        assert_eq!(narrow.apply(&delta, LIMITS), Err(Error::Bounds));

        let mut invalid = delta.clone();
        invalid.cursor.col = 4;
        invalid.rows[2].0 = 1;
        assert_eq!(receiver.delta(&invalid, LIMITS), Err(Error::Duplicate));
        invalid.rows[2].0 = 2;
        assert_eq!(receiver.delta(&invalid, LIMITS), Err(Error::Cursor));
        assert_eq!(receiver.frame(), Some(&previous));

        // A late public edit overrides the hint even for equal cells.
        let mut changed = delta.clone();
        changed.rows[2].1.cells = Arc::from(changed.rows[2].1.cells.as_ref());
        let applied = previous.apply(&changed, LIMITS).unwrap();
        assert!(Arc::ptr_eq(
            &applied.rows()[2].cells,
            &changed.rows[2].1.cells
        ));
        let (result, allocations) = measured(|| receiver.delta(&delta, LIMITS));
        result.unwrap();
        assert_eq!(allocations, 0);
        assert_eq!(receiver.frame(), Some(&next));
        assert!(Arc::ptr_eq(
            &receiver.frame().unwrap().shared_rows(),
            &next.shared_rows()
        ));
        previous = next;
    }
}

#[test]
fn private_single_rows_preserve_unrelated_decorations_and_retire_links() {
    let mut terminal = Terminal::new(3, 4).unwrap();
    terminal.enable_underline_colors();
    terminal.enable_grapheme_clusters();
    terminal.enable_hyperlinks(|_, _| true);
    terminal
        .feed(
            "\x1b[4;58;5;1me\u{301}\x1b[m\r\n\x1b]8;;https://example.test/x\x07x\x1b]8;;\x07"
                .as_bytes(),
        )
        .unwrap();
    let first = terminal.frame().unwrap();
    let link = first.rows()[1].cells[0].hyperlink_id;
    let mut receiver = Receiver::new(first.stamp().epoch);
    receiver.full(first.clone()).unwrap();
    terminal.feed(b"\r\na").unwrap();
    let before = terminal.frame().unwrap();
    receiver
        .delta(&first.delta_to(&before).unwrap(), LIMITS)
        .unwrap();

    // The receiver now owns its rows. A plain row removes the last link
    // and changes the screen properties in the same publication.
    terminal.feed(b"\x1b[2;1Hy\x1b[?5h").unwrap();
    let after = terminal.frame().unwrap();
    let delta = before.delta_to(&after).unwrap();
    assert_eq!(delta.rows.len(), 1);
    let mut invalid = delta.clone();
    invalid.cursor.col = 4;
    invalid.rows[0].0 = 3;
    assert_eq!(receiver.delta(&invalid, LIMITS), Err(Error::Bounds));
    invalid.rows[0].0 = 1;
    assert_eq!(receiver.delta(&invalid, LIMITS), Err(Error::Cursor));
    assert_eq!(receiver.frame(), Some(&before));

    let (result, allocations) = measured(|| receiver.delta(&delta, LIMITS));
    result.unwrap();
    assert_eq!(allocations, 0);
    assert_eq!(receiver.frame(), Some(&after));
    assert!(after.reverse_video());
    assert_eq!(after.hyperlink_target(link), None);
    assert_eq!(
        before.hyperlink_target(link),
        Some("https://example.test/x")
    );
    assert_eq!(after.cluster_text(0, 0), Some("e\u{301}"));
    assert!(!after.underline_color_runs(0).is_empty());

    // Replacing the decorated row itself must clear both old tables.
    terminal.feed(b"\x1b[1;1Hz").unwrap();
    let plain = terminal.frame().unwrap();
    receiver
        .delta(&after.delta_to(&plain).unwrap(), LIMITS)
        .unwrap();
    assert_eq!(receiver.frame(), Some(&plain));
    assert_eq!(plain.cluster_text(0, 0), None);
    assert!(plain.underline_color_runs(0).is_empty());
}

#[test]
fn one_row_viewport_can_still_share_a_complete_capture() {
    let mut terminal = Terminal::new(1, 4).unwrap();
    let before = terminal.frame().unwrap();
    terminal.feed(b"x").unwrap();
    let after = terminal.frame().unwrap();
    let delta = before.delta_to(&after).unwrap();
    let mut receiver = Receiver::new(before.stamp().epoch);
    receiver.full(before).unwrap();
    receiver.delta(&delta, LIMITS).unwrap();
    assert!(Arc::ptr_eq(
        &receiver.frame().unwrap().shared_rows(),
        &after.shared_rows()
    ));
}

#[test]
fn immutable_full_capture_validates_rows_before_publishing_the_destination() {
    let limits = Limits {
        max_rows: 12,
        max_cols: 8,
        max_cells: 96,
    };
    let mut terminal = Terminal::new(12, 8).unwrap();
    terminal.enable_grapheme_clusters();
    terminal.enable_underline_colors();
    terminal.enable_hyperlinks(|_, _| true);
    terminal
        .feed(b"\x1b]8;;https://example.test/x\x07x\x1b]8;;\x07")
        .unwrap();
    let before = terminal.frame().unwrap();
    let id = before.rows()[0].cells[0].hyperlink_id;
    for i in 1..=12 {
        terminal
            .feed(format!("\x1b[{i};1H\x1b[4;58;5;{i}me\u{301}\x1b[m").as_bytes())
            .unwrap();
    }
    terminal.feed(b"\x1b[?5h").unwrap();
    let after = terminal.frame().unwrap();
    let delta = before.delta_to(&after).unwrap();
    assert_eq!(delta.rows.len(), 12);
    let (result, allocations) = measured(|| before.apply(&delta, limits));
    let result = result.unwrap();
    assert_eq!(allocations, 0);
    assert_eq!(result, after);
    assert!(Arc::ptr_eq(&result.shared_rows(), &after.shared_rows()));
    assert_eq!(result.hyperlink_target(id), None);
    assert_eq!(before.hyperlink_target(id), Some("https://example.test/x"));

    // Neither the row hint nor a complete metadata table can admit
    // malformed public edits. A late duplicate still outranks the cursor.
    let mut invalid = delta.clone();
    invalid.cursor.row = 12;
    assert_eq!(before.apply(&invalid, limits), Err(Error::Cursor));
    invalid.rows[11].0 = 10;
    assert_eq!(before.apply(&invalid, limits), Err(Error::Duplicate));
    invalid = delta.clone();
    Arc::make_mut(&mut invalid.rows[11].1.cells)[0].character = 'x';
    assert_eq!(before.apply(&invalid, limits), Err(Error::Bounds));
    assert_eq!(before.apply(&delta, limits), Ok(after));
}

#[test]
fn full_edits_can_reuse_unchanged_sparse_decorations() {
    let mut terminal = Terminal::new(3, 4).unwrap();
    terminal.enable_grapheme_clusters();
    terminal.enable_underline_colors();
    for i in 1..=3 {
        terminal
            .feed(format!("\x1b[{i};1H\x1b[4;58;5;1me\u{301}\x1b[m").as_bytes())
            .unwrap();
    }
    let before = terminal.frame().unwrap();
    terminal.feed(b"\x1b[1;4Hx\x1b[2;4Hy\x1b[3;4Hz").unwrap();
    let after = terminal.frame().unwrap();
    let delta = before.delta_to(&after).unwrap();
    assert_eq!(delta.rows.len(), 3);
    let (result, allocations) = measured(|| before.apply(&delta, LIMITS));
    assert_eq!(result, Ok(after));
    assert_eq!(allocations, 0);
}

#[test]
fn scrolled_annotations_require_both_the_original_cells_and_the_original_line() {
    let limits = Limits {
        max_rows: 12,
        max_cols: 8,
        max_cells: 96,
    };
    let mut terminal = Terminal::new(12, 8).unwrap();
    terminal.enable_grapheme_clusters();
    for (row, ch) in ('a'..='l').enumerate() {
        terminal
            .feed(format!("\x1b[{};1H{ch}\u{301}", row + 1).as_bytes())
            .unwrap();
    }
    let before = terminal.frame().unwrap();
    terminal.feed("\r\nZ\u{301}".as_bytes()).unwrap();
    let after = terminal.frame().unwrap();
    let delta = before.delta_to(&after).unwrap();
    assert_eq!(delta.rows.len(), 12);
    assert!(Arc::ptr_eq(&delta.rows[5].1.cells, &before.rows()[6].cells));

    // Keep the moved annotation but replace its cells.
    let mut changed_cells = delta.clone();
    Arc::make_mut(&mut changed_cells.rows[5].1.cells)[0].character = 'X';

    // Pair the original cells with a different annotation at that position.
    terminal.feed("\x1b[6;1HQ\u{308}".as_bytes()).unwrap();
    let rewritten = terminal.frame().unwrap();
    let mut changed_line = before.delta_to(&rewritten).unwrap();
    assert_eq!(changed_line.rows.len(), 12);
    changed_line.rows[5].1 = before.rows()[6].clone();
    changed_line.rows.reverse();

    let mut missing = delta.clone();
    missing.rows.remove(5);
    let mut receiver = Receiver::new(before.stamp().epoch);
    receiver.full(before.clone()).unwrap();
    for invalid in [&changed_cells, &changed_line, &missing] {
        assert_eq!(before.apply(invalid, limits), Err(Error::Bounds));
        assert_eq!(receiver.delta(invalid, limits), Err(Error::Bounds));
        assert_eq!(receiver.frame(), Some(&before));
    }
    let (accepted, allocations) = measured(|| receiver.delta(&delta, limits));
    accepted.unwrap();
    assert_eq!(allocations, 0);
    assert_eq!(receiver.frame(), Some(&after));
    assert_eq!(before.apply(&delta, limits), Ok(after));
}
