//! Time physical copy pages and projected paint pages on a fixed retained tail.
use jterm_engine::terminal::Terminal;
use std::{env, fs, hint::black_box, os::raw::c_long};

#[repr(C)]
struct Timespec {
    seconds: c_long,
    nanos: c_long,
}

unsafe extern "C" {
    fn clock_gettime(id: i32, value: *mut Timespec) -> i32;
}

fn cpu_time_ns() -> u128 {
    let mut value = Timespec {
        seconds: 0,
        nanos: 0,
    };
    // Linux CLOCK_PROCESS_CPUTIME_ID. The output pointer stays valid for the call.
    assert_eq!(unsafe { clock_gettime(2, &mut value) }, 0);
    value.seconds as u128 * 1_000_000_000 + value.nanos as u128
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    const ROWS: usize = 4096;
    const PAGE_ROWS: usize = 40;
    const PAGES: usize = 400;
    let payload = fs::read(env::args().nth(1).ok_or("provide a PTY capture")?)?;
    let mut terminal = Terminal::new(40, 120)?;
    terminal.enable_grapheme_clusters();
    terminal.set_history_row_limit(ROWS);
    for _ in 0..64 {
        for chunk in payload.chunks(4096) {
            terminal.feed(chunk)?;
        }
    }
    assert_eq!(terminal.history_rows(), ROWS);
    let layout = terminal.history_layout_for_viewport()?;
    let start = cpu_time_ns();
    for index in 0..PAGES {
        let offset = (index * 113) % (ROWS - PAGE_ROWS + 1);
        let page = terminal.history_page(offset, PAGE_ROWS)?;
        assert_eq!(page.row_count, PAGE_ROWS);
        black_box(page);
    }
    let copy_time = cpu_time_ns() - start;
    let start = cpu_time_ns();
    for index in 0..PAGES {
        let first = (index * 113) % (layout.len() - PAGE_ROWS + 1);
        let page = terminal.projected_history_viewport_rows(&layout, first, PAGE_ROWS)?;
        assert_eq!(page.row_count, PAGE_ROWS);
        black_box(page);
    }
    let paint_time = cpu_time_ns() - start;
    println!(
        "{copy_time} {paint_time} {} {}",
        layout.len(),
        terminal.history_retained_bytes()
    );
    Ok(())
}
