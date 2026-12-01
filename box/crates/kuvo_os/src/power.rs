//! Idle-only sleep protection and notifications that a suspended computer is running again.

use std::{
    collections::HashMap,
    sync::{LazyLock, Mutex, mpsc},
    time::Duration,
};
use tokio::sync::watch;

#[cfg(target_os = "macos")]
#[path = "power/mac.rs"]
mod sys;
#[cfg(target_os = "linux")]
#[path = "power/linux.rs"]
mod sys;
#[cfg(windows)]
#[path = "power/windows.rs"]
mod sys;

#[cfg(unix)]
fn clock(clock: libc::clockid_t) -> Option<Duration> {
    let mut at = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: clock_gettime writes a timespec to the supplied valid pointer.
    (unsafe { libc::clock_gettime(clock, &mut at) } == 0)
        .then(|| Duration::new(at.tv_sec as u64, at.tv_nsec as u32))
}

/// Sample suspend time without mistaking a descheduled sampling thread for a
/// sleeping computer. Awake time brackets the boot-clock read: if that pair
/// took appreciable awake time, neither the estimate nor the next baseline may
/// use it. The maximum sampling error is well below the resume threshold.
fn suspend_offset(
    mut awake: impl FnMut() -> Option<Duration>,
    boot: impl FnOnce() -> Option<Duration>,
) -> Option<Duration> {
    let before = awake()?;
    let boot = boot()?;
    let after = awake()?;
    let elapsed = after.checked_sub(before)?;
    if elapsed > Duration::from_millis(5) {
        return None;
    }
    Some(boot.saturating_sub(before + elapsed / 2))
}

const MAX_HOLD: Duration = Duration::from_secs(5 * 60);

/// One idle-sleep hold per continuous episode of unsent work. A still nonempty
/// outbox must not renew its hold after the five-minute deadline, including
/// when more messages arrive during the episode. Dropping the owner releases it.
#[derive(Default)]
pub struct IdleSleepHold {
    pending: Option<mpsc::Sender<()>>,
}

impl IdleSleepHold {
    pub fn update(&mut self, pending: bool) {
        // Tests run in separate homes, but power assertions affect the whole computer.
        let enabled = !cfg!(test) && std::env::var_os("KUVO_TEST_NO_POWER_ASSERTIONS").is_none();
        self.update_with(pending && enabled, || {
            begin_hold(MAX_HOLD, sys::prevent_idle_sleep)
        });
    }

    fn update_with(&mut self, pending: bool, start: impl FnOnce() -> mpsc::Sender<()>) {
        if !pending {
            self.pending.take();
        } else if self.pending.is_none() {
            self.pending = Some(start());
        }
    }
}

fn begin_hold<G: 'static>(
    within: Duration,
    acquire: impl FnOnce(Duration) -> std::io::Result<G> + Send + 'static,
) -> mpsc::Sender<()> {
    let (cancel, release) = mpsc::channel();
    // Acquiring a hold may contact the OS power service. Windows also
    // requires releasing the hold on the same thread that acquired it.
    let _ = std::thread::Builder::new()
        .name("idle-sleep-hold".into())
        .spawn(move || {
            if matches!(release.try_recv(), Err(mpsc::TryRecvError::Disconnected)) {
                return;
            }
            let Ok(guard) = acquire(within) else { return };
            let _ = release.recv_timeout(within);
            drop(guard);
        });
    cancel
}

type ResumeSenders = Mutex<HashMap<tokio::runtime::Id, watch::Sender<u64>>>;
static RESUMES: LazyLock<ResumeSenders> = LazyLock::new(|| Mutex::new(HashMap::new()));

struct Monitor {
    runtime: tokio::runtime::Id,
    sender: watch::Sender<u64>,
}
impl Drop for Monitor {
    fn drop(&mut self) {
        let mut watches = RESUMES.lock().unwrap();
        if watches
            .get(&self.runtime)
            .is_some_and(|sender| sender.same_channel(&self.sender))
        {
            watches.remove(&self.runtime);
        }
    }
}

/// A change to the counter means that the system (or this process) resumed.
/// Keep and clone the receiver for users of the same notifications. The monitor
/// stops when the last receiver is dropped. Register SIGCONT before returning
/// so an immediately suspended Unix process can still see its continuation.
pub fn watch_resumes() -> watch::Receiver<u64> {
    // All components in a resident use one monitor. Independent test runtimes
    // don't share a task that might end when another test shuts down.
    let runtime = tokio::runtime::Handle::current().id();
    let mut watches = RESUMES.lock().unwrap();
    if let Some(sender) = watches
        .get(&runtime)
        .filter(|sender| sender.receiver_count() > 0)
    {
        return sender.subscribe();
    }
    let (changed, receive) = watch::channel(0);
    watches.insert(runtime, changed.clone());
    let monitor = Monitor {
        runtime,
        sender: changed.clone(),
    };
    #[cfg(unix)]
    let mut continued =
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::from_raw(libc::SIGCONT)).ok();
    let (native, mut notifications) = tokio::sync::mpsc::channel(1);
    let native_guard = sys::subscribe(native);
    let mut clock = sys::suspended_time();
    drop(watches);
    tokio::spawn(async move {
        let _monitor = monitor;
        let _native_guard = native_guard;
        // Some wake notifications describe only full system wakes. In particular,
        // a brief DarkWake need not power on the display. Compare a clock that
        // includes system sleep to one that excludes it, not the wall clock.
        let mut tick = crate::timer_fires::interval(
            crate::timer_fires::Timer::PowerResumeCheck,
            Duration::from_millis(500),
        );
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            #[cfg(unix)]
            let signal = async {
                if let Some(continued) = &mut continued {
                    continued.recv().await;
                } else {
                    std::future::pending::<()>().await;
                }
            };
            #[cfg(not(unix))]
            let signal = std::future::pending::<()>();
            let woke = tokio::select! {
                biased;
                _ = changed.closed() => break,
                _ = signal => true,
                Some(()) = notifications.recv() => true,
                _ = tick.tick() => {
                    let current = sys::suspended_time();
                    let slept = current.zip(clock).is_some_and(|(now, before)| {
                        now.saturating_sub(before) >= Duration::from_millis(100)
                    });
                    clock = current.or(clock);
                    slept
                }
            };
            if woke {
                clock = sys::suspended_time().or(clock);
                changed.send_modify(|generation| *generation = generation.wrapping_add(1));
            }
        }
    });
    receive
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resume_clock_ignores_delayed_reads_but_counts_suspended_time() {
        let sample = |before, boot, after| {
            let mut awake = [before, after].into_iter().map(Duration::from_millis);
            suspend_offset(|| awake.next(), || Some(Duration::from_millis(boot)))
        };
        assert_eq!(sample(100, 100, 100), Some(Duration::ZERO));
        // More than 100ms passed between reading the clocks, but the computer
        // kept running; do not announce a fake wake or replace the baseline.
        assert_eq!(sample(100, 250, 251), None);
        // While the computer slept, boot time moved but awake time did not.
        assert_eq!(sample(100, 250, 100), Some(Duration::from_millis(150)));
        assert_eq!(sample(100, 251, 102), Some(Duration::from_millis(150)));
    }

    struct Fake(mpsc::Sender<&'static str>);
    impl Drop for Fake {
        fn drop(&mut self) {
            self.0.send("released").unwrap();
        }
    }

    #[test]
    fn pending_messages_hold_idle_sleep_until_empty_or_deadline() {
        let (events, seen) = mpsc::channel();
        let acquire = |events: mpsc::Sender<&'static str>| {
            move |_| {
                events.send("held").unwrap();
                Ok(Fake(events))
            }
        };
        let mut hold = IdleSleepHold::default();
        let next = || seen.recv_timeout(Duration::from_secs(2)).unwrap();
        hold.update_with(true, || begin_hold(MAX_HOLD, acquire(events.clone())));
        assert_eq!(next(), "held");
        hold.update_with(false, || panic!("started hold on empty outbox"));
        assert_eq!(next(), "released");
        hold.update_with(true, || begin_hold(Duration::ZERO, acquire(events.clone())));
        assert_eq!((next(), next()), ("held", "released"));
        // A queue that remains nonempty after the deadline does not renew the assertion.
        hold.update_with(true, || panic!("renewed expired hold"));
        assert!(seen.try_recv().is_err());
        hold.update_with(false, || panic!("started hold on empty outbox"));
        hold.update_with(true, || begin_hold(MAX_HOLD, acquire(events)));
        assert_eq!(next(), "held");
        drop(hold);
        assert_eq!(next(), "released");
    }
}
