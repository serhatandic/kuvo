//! Whether what a program does still gets on. Work a person waits for has no time limit: a slow
//! connection is slow, not broken. It ends once nothing has moved for a while.

use std::{
    ffi::OsStr,
    time::{Duration, Instant},
};

use kuvo_os::process::{ChildGroup, GroupWork};

/// How long a program and all it started may write no file and use next to no processor time.
/// (A system's scan of a new program, which counts as nobody's work here, can take most of a minute.)
const STANDS_STILL: Duration = Duration::from_secs(90);
/// How long it may only compute: a program that hangs can still draw its spinner.
const ONLY_BUSY: Duration = Duration::from_secs(30 * 60);
/// How long without a byte before Kuvo's own download asks again.
const NO_BYTES: Duration = Duration::from_secs(30);

/// Less than this is no movement: a log line now and then, and a waiting program's own timers.
const WRITES: u64 = 4096;
const BUSY: Duration = Duration::from_millis(200);
const LOOK_EVERY: Duration = Duration::from_millis(500);

/// (Tests can't wait that long.)
pub(crate) fn or_for_tests(name: &str, limit: Duration) -> Duration {
    if std::env::var_os("KUVO_TEST_PATH_ONLY").as_deref() == Some(OsStr::new("1"))
        && let Some(ms) = std::env::var(name).ok().and_then(|ms| ms.parse().ok())
    {
        return Duration::from_millis(ms);
    }
    limit
}

pub(crate) fn stands_still() -> Duration {
    or_for_tests("KUVO_TEST_STANDS_STILL_MS", STANDS_STILL)
}

/// Loading a program from a cold disk can keep it completely silent, with
/// no CPU time charged to it, for the first minute and a half after a wake.
pub(crate) fn startup_idle() -> Duration {
    or_for_tests("KUVO_TEST_STANDS_STILL_MS", Duration::from_secs(120))
}

pub(crate) fn no_bytes() -> Duration {
    or_for_tests("KUVO_TEST_NO_BYTES_MS", NO_BYTES)
}

/// The startup exchange ends on a reply, cancellation or exit. While it's
/// pending, allow a cold program to keep working, but bound a busy loop too.
/// Don't scan processes at all for the usual quick exchange.
pub(crate) async fn startup_stalled(child: Option<kuvo_os::process::ProcessIdentity>) {
    let mut moving = Moving::new(startup_idle());
    let every = (moving.limit / 3).clamp(LOOK_EVERY, Duration::from_secs(10));
    let watch = async {
        loop {
            tokio::time::sleep(every).await;
            if let Some(child) = child.clone() {
                let mut work = std::mem::take(&mut moving.work);
                let Ok(sample) = tokio::task::spawn_blocking(move || {
                    child.work(&mut work);
                    work
                }).await else { return };
                moving.work = sample;
            }
            moving.see(Instant::now(), moving.work.written, moving.work.busy);
            if moving.over() { return; }
        }
    };
    let _ = tokio::time::timeout(crate::turn_runtime::TURN_START, watch).await;
}

/// A running program's movement, by what its whole group did since it last moved.
pub(crate) struct Moving {
    limit: Duration,
    work: GroupWork,
    written: u64,
    busy: Duration,
    looked: Instant,
    moved: Instant,
    wrote: Instant,
}

impl Moving {
    pub(crate) fn new(limit: Duration) -> Self {
        let now = Instant::now();
        Self { limit, work: GroupWork::default(), written: 0, busy: Duration::ZERO, looked: now, moved: now, wrote: now }
    }

    /// Whether `child` stands still. `printed`: the bytes it printed so far, which are no movement.
    pub(crate) fn stands_still(&mut self, child: &ChildGroup, printed: u64) -> bool {
        if self.looked.elapsed() >= LOOK_EVERY {
            child.work(&mut self.work);
            let printed = if GroupWork::COUNTS_PIPES { printed } else { 0 };
            self.see(Instant::now(), self.work.written.saturating_sub(printed), self.work.busy);
        }
        self.over()
    }

    fn see(&mut self, now: Instant, written: u64, busy: Duration) {
        // The computer slept (or this thread was held): nothing could move meanwhile.
        if now.duration_since(self.looked) > Duration::from_secs(15) {
            self.moved = now;
            self.wrote = now;
        }
        self.looked = now;
        if written >= self.written + WRITES {
            self.written = written;
            self.busy = busy;
            self.moved = now;
            self.wrote = now;
        } else if busy >= self.busy + BUSY {
            self.busy = busy;
            self.moved = now;
        }
    }

    fn over(&self) -> bool {
        self.looked.duration_since(self.moved) >= self.limit || self.looked.duration_since(self.wrote) >= ONLY_BUSY
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Seconds from the start, each with what was written and the processor time by then.
    fn ends_at(steps: impl Iterator<Item = (u64, u64, u64)>) -> Option<u64> {
        let mut moving = Moving::new(STANDS_STILL);
        let start = moving.looked;
        for (second, written, busy_ms) in steps {
            moving.see(start + Duration::from_secs(second), written, Duration::from_millis(busy_ms));
            if moving.over() {
                return Some(second);
            }
        }
        None
    }

    #[test]
    fn a_slow_download_never_ends_and_a_frozen_one_always_does() {
        const HOURS: u64 = 3 * 3600;
        // 1 kB a second for three hours.
        assert_eq!(ends_at((1..HOURS).map(|s| (s, s * 1000, 0))), None);
        // One that hangs from the start, and one after a minute.
        assert_eq!(ends_at((1..HOURS).map(|s| (s, 0, 0))), Some(90));
        assert_eq!(ends_at((1..HOURS).map(|s| (s, s.min(60) * 1_000_000, 0))), Some(150));
        // A program that checks or unpacks 20 minutes without a file, and one that spins for ever.
        assert_eq!(ends_at((1..1200).map(|s| (s, 0, s * 900))), None);
        assert_eq!(ends_at((1..HOURS).map(|s| (s, 0, s * 900))), Some(1800));
        // A waiting program's timers and a log line now and then are no movement.
        assert_eq!(ends_at((1..HOURS).map(|s| (s, s / 10, s / 10))), Some(90));
    }

    #[test]
    fn a_computer_that_slept_gives_it_its_time_again() {
        let steps = (1..60).map(|s| (s, 0, 0)).chain((4000..5000).map(|s| (s, 0, 0)));
        assert_eq!(ends_at(steps), Some(4090));
    }
}
