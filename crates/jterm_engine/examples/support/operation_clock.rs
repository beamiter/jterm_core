//! Linux operation clocks for component experiments, including scheduler delay.

use std::time::Instant;

#[cfg(target_os = "linux")]
fn thread_cpu_ns() -> u64 {
    use std::os::raw::{c_int, c_long};
    #[repr(C)]
    struct Timespec {
        seconds: c_long,
        nanoseconds: c_long,
    }
    unsafe extern "C" {
        fn clock_gettime(clock: c_int, time: *mut Timespec) -> c_int;
    }
    let mut time = Timespec {
        seconds: 0,
        nanoseconds: 0,
    };
    // SAFETY: the writable Timespec has the Linux libc timespec ABI. Clock 3
    // is CLOCK_THREAD_CPUTIME_ID and does not require external clock calibration.
    assert_eq!(
        unsafe { clock_gettime(3, &mut time) },
        0,
        "thread CPU clock unavailable"
    );
    assert!(time.seconds >= 0 && (0..1_000_000_000).contains(&time.nanoseconds));
    (time.seconds as u64)
        .checked_mul(1_000_000_000)
        .and_then(|seconds| seconds.checked_add(time.nanoseconds as u64))
        .unwrap()
}

#[cfg(not(target_os = "linux"))]
fn thread_cpu_ns() -> u64 {
    panic!("operation CPU scope requires Linux CLOCK_THREAD_CPUTIME_ID")
}

pub struct OperationClock {
    wall: Instant,
    cpu: u64,
}

impl OperationClock {
    pub fn start() -> Self {
        Self {
            wall: Instant::now(),
            cpu: thread_cpu_ns(),
        }
    }

    pub fn finish(self) -> (u128, u64) {
        let cpu = thread_cpu_ns()
            .checked_sub(self.cpu)
            .expect("thread CPU clock moved backwards");
        (self.wall.elapsed().as_nanos(), cpu)
    }
}
