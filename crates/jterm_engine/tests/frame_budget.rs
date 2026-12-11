//! Allocation checks for frame delta application and admission.
use jterm_engine::{
    frame::*,
    grid::{CursorShape, TerminalCell},
    terminal::Terminal,
};
use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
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
    for rows in [vec![], vec![(1, base.rows()[1].clone())]] {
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
        // Cursor-only updates reuse the rows; content updates still exercise
        // the allocation observer's successful-copy positive control.
        let (accepted, allocations) = measured(|| base.apply(&delta, LIMITS));
        if delta.rows.is_empty() {
            assert_eq!(allocations, 0);
        } else {
            assert!(allocations > 0);
        }
        assert_eq!(accepted.unwrap().stamp(), delta.next);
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
        assert_eq!(
            allocations, 3,
            "cell rows, underline colors, and annotations"
        );
    }
}
