use std::{env, ffi::{c_int, c_void}, fs, ptr::NonNull, time::Instant};

#[allow(dead_code)]
#[path = "../../../crates/jterm_engine/examples/grid_feed_pilot.rs"]
mod jterm;

const CHUNK: usize = 4096;
const PAIRS: usize = 32;

unsafe extern "C" {
    fn jterm_ghostty_create(retain_history: c_int) -> *mut c_void;
    fn jterm_ghostty_verify(terminal: *mut c_void, retain_history: c_int, hot_row: c_int) -> usize;
    fn ghostty_terminal_vt_write(terminal: *mut c_void, data: *const u8, len: usize);
    fn ghostty_terminal_free(terminal: *mut c_void);
}

struct Ghostty(NonNull<c_void>, bool);

impl Ghostty {
    fn new(retain_history: bool) -> Self {
        // The C fixture returns a fresh terminal with both scrollback caps checked.
        let terminal = unsafe { jterm_ghostty_create(c_int::from(retain_history)) };
        Self(NonNull::new(terminal).expect("native Ghostty terminal"), retain_history)
    }

    fn feed(&mut self, bytes: &[u8]) {
        // The handle is live and uniquely owned; the native C API reads this slice
        // synchronously and does not keep its pointer after the call.
        unsafe { ghostty_terminal_vt_write(self.0.as_ptr(), bytes.as_ptr(), bytes.len()) };
    }

    fn verify(&self, hot_row: bool) -> usize {
        // The C fixture uses short-lived grid references only during readback.
        unsafe { jterm_ghostty_verify(self.0.as_ptr(), c_int::from(self.1), c_int::from(hot_row)) }
    }
}

impl Drop for Ghostty {
    fn drop(&mut self) {
        // This handle was returned by the native constructor and is dropped once.
        unsafe { ghostty_terminal_free(self.0.as_ptr()) }
    }
}

fn ghostty(input: &[u8], retain_history: bool) -> (u128, usize) {
    ghostty_mode(input, retain_history, false)
}

fn ghostty_mode(input: &[u8], retain_history: bool, hot_row: bool) -> (u128, usize) {
    assert!(!hot_row || !retain_history);
    let mut terminal = Ghostty::new(retain_history);
    let start = Instant::now();
    for chunk in input.chunks(CHUNK) {
        terminal.feed(chunk);
    }
    let elapsed = start.elapsed().as_nanos();
    (elapsed, terminal.verify(hot_row))
}

fn main() {
    let input = fs::read(env::args_os().nth(1).expect("verified corpus path")).unwrap();
    assert_eq!(input.len(), 129_024);
    assert_eq!(input.len().div_ceil(CHUNK), 32);
    if env::args_os().nth(2).as_deref() == Some(std::ffi::OsStr::new("--hot-row-cost")) {
        hot_row_cost(&input);
        return;
    }
    if env::args_os().nth(2).as_deref() == Some(std::ffi::OsStr::new("--history-cost")) {
        history_cost(&input);
        return;
    }
    for _ in 0..3 {
        jterm::sample(&input);
        ghostty(&input, true);
    }

    let mut receipts = Vec::with_capacity(PAIRS);
    for pair in 0..PAIRS {
        let ghostty_first = pair % 2 != 0;
        let (jt, gt) = if ghostty_first {
            let gt = ghostty(&input, true);
            (jterm::sample(&input), gt)
        } else {
            (jterm::sample(&input), ghostty(&input, true))
        };
        assert_eq!((jt.1, gt.1), (2025, 2025));
        receipts.push((pair, ghostty_first, jt.0, gt.0, jt.1));
    }
    println!("pair,first,input_bytes,jterm_ns,ghostty_ns,retained_rows");
    for (pair, ghostty_first, jt, gt, history) in receipts {
        let first = if ghostty_first { "Ghostty" } else { "JTerm" };
        println!("{pair},{first},{},{jt},{gt},{history}", input.len());
    }
}

fn history_cost(input: &[u8]) {
    let sample = |retain, ghostty_first| {
        let (jt, gt) = if ghostty_first {
            let gt = ghostty(input, retain);
            (jterm::sample_history(input, 2048, retain), gt)
        } else {
            (jterm::sample_history(input, 2048, retain), ghostty(input, retain))
        };
        let expected = if retain { 2025 } else { 0 };
        assert_eq!((jt.1, gt.1), (expected, expected));
        (jt.0, gt.0, expected)
    };
    for i in 0..4 {
        for slot in 0..2 {
            sample((slot ^ (i / 2)) == 0, i % 2 != 0);
        }
    }
    let mut receipts = Vec::with_capacity(PAIRS * 2);
    for i in 0..PAIRS {
        for slot in 0..2 {
            let retain = (slot ^ ((i / 2) % 2)) == 0;
            let ghostty_first = i % 2 != 0;
            let (jt, gt, history) = sample(retain, ghostty_first);
            receipts.push((i, slot, retain, ghostty_first, jt, gt, history));
        }
    }
    println!("pair,slot,history_enabled,first,input_bytes,jterm_ns,ghostty_ns,retained_rows");
    for (i, slot, retain, ghostty_first, jt, gt, history) in receipts {
        let first = if ghostty_first { "Ghostty" } else { "JTerm" };
        println!("{i},{slot},{retain},{first},{},{jt},{gt},{history}", input.len());
    }
}

fn hot_row_cost(input: &[u8]) {
    const LINE_BYTES: usize = 63;
    const LINES: usize = 2048;
    let mut redraw = input.to_vec();
    for (source, derived) in input.chunks_exact(LINE_BYTES).zip(redraw.chunks_exact_mut(LINE_BYTES)) {
        assert!(source[..LINE_BYTES - 2].iter().all(|b| (b' '..=b'~').contains(b)));
        assert_eq!(&source[LINE_BYTES - 2..], b"\r\n");
        derived[LINE_BYTES - 1] = b'\r';
    }
    assert_eq!(input.len(), LINES * LINE_BYTES);
    assert_eq!(input.len().div_ceil(CHUNK), redraw.len().div_ceil(CHUNK));
    let changed = input.iter().zip(&redraw).filter(|(a, b)| a != b).count();
    assert_eq!(changed, LINES);

    let measure = |hot_row, ghostty_first| {
        let bytes = if hot_row { redraw.as_slice() } else { input };
        let sample_jterm = || jterm::sample_mode(bytes, LINES, false, hot_row);
        let sample_ghostty = || ghostty_mode(bytes, false, hot_row);
        let (jt, gt) = if ghostty_first {
            let gt = sample_ghostty();
            (sample_jterm(), gt)
        } else {
            (sample_jterm(), sample_ghostty())
        };
        assert_eq!((jt.1, gt.1), (0, 0));
        (jt.0, gt.0)
    };
    for i in 0..4 {
        for slot in 0..2 {
            measure((slot ^ (i / 2)) == 1, i % 2 != 0);
        }
    }
    let mut receipts = Vec::with_capacity(PAIRS * 2);
    for i in 0..PAIRS {
        for slot in 0..2 {
            let hot_row = (slot ^ ((i / 2) % 2)) == 1;
            let ghostty_first = i % 2 != 0;
            let (jt, gt) = measure(hot_row, ghostty_first);
            receipts.push((i, slot, hot_row, ghostty_first, jt, gt));
        }
    }
    println!("pair,slot,hot_row,first,input_bytes,jterm_ns,ghostty_ns,retained_rows");
    for (i, slot, hot_row, ghostty_first, jt, gt) in receipts {
        let first = if ghostty_first { "Ghostty" } else { "JTerm" };
        println!("{i},{slot},{hot_row},{first},{},{jt},{gt},0", input.len());
    }
}
