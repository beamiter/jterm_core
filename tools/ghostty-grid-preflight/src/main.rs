use std::{env, ffi::c_void, fs, ptr::NonNull, time::Instant};

#[allow(dead_code)]
#[path = "../../../crates/jterm_engine/examples/grid_feed_pilot.rs"]
mod jterm;

const CHUNK: usize = 4096;
const PAIRS: usize = 32;

unsafe extern "C" {
    fn jterm_ghostty_create() -> *mut c_void;
    fn jterm_ghostty_verify(terminal: *mut c_void) -> usize;
    fn ghostty_terminal_vt_write(terminal: *mut c_void, data: *const u8, len: usize);
    fn ghostty_terminal_free(terminal: *mut c_void);
}

struct Ghostty(NonNull<c_void>);

impl Ghostty {
    fn new() -> Self {
        // The C fixture returns a fresh terminal with both scrollback caps checked.
        Self(NonNull::new(unsafe { jterm_ghostty_create() }).expect("native Ghostty terminal"))
    }

    fn feed(&mut self, bytes: &[u8]) {
        // The handle is live and uniquely owned; the native C API reads this slice
        // synchronously and does not keep its pointer after the call.
        unsafe { ghostty_terminal_vt_write(self.0.as_ptr(), bytes.as_ptr(), bytes.len()) };
    }

    fn verify(&self) -> usize {
        // The C fixture uses short-lived grid references only during readback.
        unsafe { jterm_ghostty_verify(self.0.as_ptr()) }
    }
}

impl Drop for Ghostty {
    fn drop(&mut self) {
        // This handle was returned by the native constructor and is dropped once.
        unsafe { ghostty_terminal_free(self.0.as_ptr()) }
    }
}

fn ghostty(input: &[u8]) -> (u128, usize) {
    let mut terminal = Ghostty::new();
    let start = Instant::now();
    for chunk in input.chunks(CHUNK) {
        terminal.feed(chunk);
    }
    let elapsed = start.elapsed().as_nanos();
    (elapsed, terminal.verify())
}

fn main() {
    let input = fs::read(env::args_os().nth(1).expect("verified corpus path")).unwrap();
    assert_eq!(input.len(), 129_024);
    assert_eq!(input.len().div_ceil(CHUNK), 32);
    for _ in 0..3 {
        jterm::sample(&input);
        ghostty(&input);
    }

    let mut receipts = Vec::with_capacity(PAIRS);
    for pair in 0..PAIRS {
        let ghostty_first = pair % 2 != 0;
        let (jt, gt) = if ghostty_first {
            let gt = ghostty(&input);
            (jterm::sample(&input), gt)
        } else {
            (jterm::sample(&input), ghostty(&input))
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
