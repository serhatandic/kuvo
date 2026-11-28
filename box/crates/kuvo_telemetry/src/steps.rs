//! Kuvo's own named steps under way, and the watch for stalls: while the computer is busy it
//! checks four times a second that Kuvo answers; a stall of 2 seconds or more goes out with the
//! steps that were under way, never a stack or a path.

use std::{
    sync::{Mutex, atomic::{AtomicU64, Ordering}},
    time::{Duration, Instant},
};

use tokio::sync::watch;

use crate::{catalog::SystemStalled, values::{Frames, Ms}};

static UNDER_WAY: Mutex<Vec<(u64, &'static str)>> = Mutex::new(Vec::new());
static NEXT: AtomicU64 = AtomicU64::new(0);

/// A named step, under way until dropped. Name it as its function: `kuvo_crate::module::name`.
pub struct Step(u64);

pub fn step(name: &'static str) -> Step {
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    if let Ok(mut steps) = UNDER_WAY.lock() {
        steps.push((id, name));
    }
    Step(id)
}

impl Drop for Step {
    fn drop(&mut self) {
        if let Ok(mut steps) = UNDER_WAY.lock() {
            steps.retain(|(id, _)| *id != self.0);
        }
    }
}

pub fn under_way() -> Vec<&'static str> {
    UNDER_WAY.lock().map(|steps| steps.iter().map(|(_, name)| *name).collect()).unwrap_or_default()
}

const TICK: Duration = Duration::from_millis(250);

/// Watch for stalls while `busy` says the computer works; asleep otherwise.
pub async fn watch(mut busy: watch::Receiver<bool>) {
    loop {
        while !*busy.borrow_and_update() {
            if busy.changed().await.is_err() {
                return;
            }
        }
        let mut seen = under_way();
        while *busy.borrow() {
            let before = Instant::now();
            tokio::time::sleep(TICK).await;
            let late = before.elapsed().saturating_sub(TICK);
            let now = under_way();
            if late >= Duration::from_millis(100)
                && let Some(analytics) = crate::send::current()
            {
                analytics.pause(late);
                if late >= Duration::from_secs(2) {
                    let mut frames: Vec<&str> = seen.iter().chain(&now).copied().collect();
                    frames.sort_unstable();
                    frames.dedup();
                    frames.truncate(16);
                    analytics.record(SystemStalled {
                        duration_ms: Ms::new(late.as_millis() as u64),
                        frames: Frames::new(&frames.join(",")),
                    });
                }
            }
            seen = now;
        }
    }
}
