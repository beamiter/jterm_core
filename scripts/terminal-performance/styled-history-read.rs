//! Linux retained-history read benchmark. Build through styled-history-read.py.
use jterm_engine::terminal::{HistoryPage, Terminal};
use std::{env, fs, hint::black_box, io::Write, path::Path};

const ROWS: usize = 16_000;
const PAGE: usize = 40;
const EXPORTS: usize = 4;

#[repr(C)]
struct ProcessTime {
    seconds: std::os::raw::c_long,
    nanos: std::os::raw::c_long,
}
unsafe extern "C" {
    fn clock_gettime(clock: std::os::raw::c_int, value: *mut ProcessTime) -> std::os::raw::c_int;
}
fn cpu_ns() -> std::io::Result<u128> {
    let mut value = ProcessTime {
        seconds: 0,
        nanos: 0,
    };
    // Linux CLOCK_PROCESS_CPUTIME_ID, shared by the other native feed probes.
    if unsafe { clock_gettime(2, &mut value) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    if value.seconds < 0 || !(0..1_000_000_000).contains(&value.nanos) {
        return Err(std::io::Error::other("invalid process clock"));
    }
    Ok(value.seconds as u128 * 1_000_000_000 + value.nanos as u128)
}

fn export(terminal: &Terminal, text: &mut Vec<u8>) -> std::io::Result<()> {
    for _ in 0..EXPORTS {
        text.clear();
        terminal.write_retained_text(text)?;
        black_box(&*text);
    }
    Ok(())
}

fn pages(terminal: &Terminal) -> Result<(), String> {
    for offset in (0..ROWS).step_by(PAGE) {
        let page = terminal.history_page(offset, PAGE)?;
        if page.row_count != PAGE {
            return Err("incomplete physical page".into());
        }
        black_box(page);
    }
    Ok(())
}

fn project(terminal: &Terminal) -> Result<usize, String> {
    // The timed sweep includes the warmed layout lookup and page destruction.
    let layout = terminal.history_layout_for_viewport()?;
    if layout.is_empty() || layout.len() > ROWS * 120 {
        return Err("projected row count out of bounds".into());
    }
    for first in (0..layout.len()).step_by(PAGE) {
        let count = PAGE.min(layout.len() - first);
        let page = terminal.projected_history_viewport_rows(&layout, first, count)?;
        if page.row_count != count {
            return Err("incomplete projected page".into());
        }
        black_box(page);
    }
    Ok(layout.len())
}

fn write_page(output: &mut impl Write, page: &HistoryPage, text: &str) -> std::io::Result<()> {
    // Length-delimited records preserve page boundaries in the text witness.
    output.write_all(&(page.row_count as u64).to_le_bytes())?;
    output.write_all(&(text.len() as u64).to_le_bytes())?;
    output.write_all(text.as_bytes())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args = env::args().skip(1).collect::<Vec<_>>();
    if args.len() != 3 || !matches!(args[1].as_str(), "default" | "tracked") {
        return Err("usage: reader PAYLOAD default|tracked OUTPUT_DIRECTORY".into());
    }
    let data = fs::read(&args[0])?;
    let lines = data.windows(2).filter(|pair| *pair == b"\r\n").count();
    if lines == 0 {
        return Err("capture has no CRLF lines".into());
    }
    let mut terminal = Terminal::new(40, 120)?;
    terminal.enable_grapheme_clusters();
    terminal.set_history_row_limit(ROWS);
    if args[1] == "tracked" {
        terminal.enable_primary_reflow();
        terminal.enable_underline_colors();
        terminal.observe_command_blocks();
        terminal.enable_hosted_device_answers();
        terminal.enable_hyperlinks(|_, _| true);
    }
    // These eight scrolling captures have at least one physical row per CRLF.
    // Stop at a finite capture-derived bound if a build cannot retain 16k rows.
    let mut copies = 0;
    for _ in 0..(ROWS + 40).div_ceil(lines) + 2 {
        for chunk in data.chunks(4096) {
            terminal.feed(chunk)?;
        }
        copies += 1;
        if terminal.history_rows() == ROWS {
            break;
        }
    }
    if terminal.history_rows() != ROWS || terminal.unsupported_count() != 0 {
        return Err("capture did not produce 16000 supported retained rows".into());
    }

    let mut text = Vec::with_capacity(8 * 1024 * 1024);
    export(&terminal, &mut text)?;
    pages(&terminal)?;
    project(&terminal)?;
    let expected = text.clone();

    let start = cpu_ns()?;
    export(&terminal, &mut text)?;
    let export_ns = cpu_ns()? - start;
    let start = cpu_ns()?;
    pages(&terminal)?;
    let page_ns = cpu_ns()? - start;
    let start = cpu_ns()?;
    let projected_rows = project(&terminal)?;
    let project_ns = cpu_ns()? - start;
    if text != expected {
        return Err("export changed after warmup".into());
    }

    // Actual text is retained outside timing for SHA-256 verification in Python.
    let output = Path::new(&args[2]);
    fs::write(output.join("export.bin"), &text)?;
    let mut physical = fs::File::create(output.join("page.bin"))?;
    for offset in (0..ROWS).step_by(PAGE) {
        let page = terminal.history_page(offset, PAGE)?;
        write_page(&mut physical, &page, &page.text)?;
    }
    let mut projected = fs::File::create(output.join("project.bin"))?;
    let layout = terminal.history_layout_for_viewport()?;
    for first in (0..layout.len()).step_by(PAGE) {
        let page = terminal.projected_history_viewport_rows(
            &layout,
            first,
            PAGE.min(layout.len() - first),
        )?;
        let copy = page.selection_text(0, 0, page.row_count, 0)?;
        write_page(&mut projected, &page, &copy)?;
    }
    let extent = terminal.history_extent();
    println!(
        "{{\"rows\":{},\"charged_bytes\":{},\"history_start\":{},\"history_end\":{},\"copies\":{copies},\"projected_rows\":{projected_rows},\"export_bytes\":{},\"cpu_ns\":{{\"export\":{export_ns},\"page\":{page_ns},\"project\":{project_ns}}}}}",
        terminal.history_rows(), terminal.history_retained_bytes(), extent.start, extent.end, text.len(),
    );
    Ok(())
}
