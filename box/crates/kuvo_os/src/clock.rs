//! Time that nobody can set and that goes on while the computer sleeps. `std::time::Instant` does
//! neither everywhere: on macOS and Linux it stands still in sleep.

use std::time::Duration;

/// How long ago this computer started, the time it slept included.
#[cfg(unix)]
pub fn since_start() -> Duration {
    // Apple's CLOCK_MONOTONIC_RAW is mach_continuous_time; Linux's of that name stops in sleep.
    #[cfg(target_os = "macos")]
    const CLOCK: libc::clockid_t = libc::CLOCK_MONOTONIC_RAW;
    #[cfg(not(target_os = "macos"))]
    const CLOCK: libc::clockid_t = libc::CLOCK_BOOTTIME;
    let mut now = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: `now` is a timespec to write to, and the clock is one every supported system has.
    let read = unsafe { libc::clock_gettime(CLOCK, &mut now) };
    assert_eq!(read, 0, "the system's clock");
    Duration::new(now.tv_sec as u64, now.tv_nsec as u32)
}

/// How long ago this computer started, the time it slept or hibernated included.
#[cfg(windows)]
pub fn since_start() -> Duration {
    // SAFETY: it takes nothing and can't fail.
    Duration::from_millis(unsafe { windows_sys::Win32::System::SystemInformation::GetTickCount64() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_goes_on_with_time_and_counts_from_the_computers_start() {
        let (before, awake) = (since_start(), std::time::Instant::now());
        std::thread::sleep(Duration::from_millis(60));
        let (passed, waited) = (since_start() - before, awake.elapsed());
        assert!(passed + Duration::from_millis(20) >= waited && passed < waited + Duration::from_secs(5), "{passed:?} for {waited:?}");
        // The time since it started, by the system's own record of when that was.
        #[cfg(target_os = "linux")]
        {
            let said: f64 = std::fs::read_to_string("/proc/uptime").unwrap().split(' ').next().unwrap().parse().unwrap();
            assert!((since_start().as_secs_f64() - said).abs() < 5.0, "{said}");
        }
    }
}
