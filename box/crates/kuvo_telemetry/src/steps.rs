//! Kuvo's own named steps under way, and the watch for stalls: while the computer is busy it
//! checks four times a second that Kuvo answers; a stall of 2 seconds or more goes out with the
//! steps that were under way, never a stack or a path.

use std::{
    sync::{Mutex, atomic::{AtomicU64, Ordering}},
    time::{Duration, Instant},
};

use tokio::sync::watch;

use crate::{catalog::{StallArea, SystemStalled}, values::{Frames, Ms}};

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

/// Which part of Kuvo a named step belongs to, by its module prefix.
pub fn area_of_step(name: &str) -> StallArea {
    if name.starts_with("kuvo_server") {
        StallArea::Server
    } else if name.starts_with("kuvo_agents") {
        StallArea::Agents
    } else if name.starts_with("kuvo_work") {
        StallArea::Work
    } else if name.starts_with("kuvo_setup") {
        StallArea::Setup
    } else if name.contains("browser") {
        StallArea::Browser
    } else if name.starts_with("kuvo_keeper::updater")
        || name.starts_with("kuvo_keeper::update")
        || name.starts_with("kuvo_box::updates")
        || name.starts_with("kuvo_box::serve::analytics::updates")
        || name.starts_with("kuvo_telemetry::send")
    {
        StallArea::Update
    } else {
        StallArea::Other
    }
}

/// Where a stall happened: from the steps under way, else the watcher's own stage.
pub fn area_of(steps: &[&'static str], fallback: StallArea) -> StallArea {
    steps
        .iter()
        .map(|name| area_of_step(name))
        .find(|area| *area != StallArea::Other)
        .unwrap_or(fallback)
}

/// Watch for stalls while `busy` says the computer works; asleep otherwise.
pub async fn watch(busy: watch::Receiver<bool>) {
    watch_in(StallArea::Other, busy).await
}

/// Like `watch`, with the stage's area when no named step is under way.
pub async fn watch_in(fallback: StallArea, mut busy: watch::Receiver<bool>) {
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
                    let mut frames: Vec<&'static str> = seen.iter().chain(&now).copied().collect();
                    let area = area_of(&frames, fallback);
                    frames.sort_unstable();
                    frames.dedup();
                    frames.truncate(16);
                    analytics.record(SystemStalled {
                        duration_ms: Ms::new(late.as_millis() as u64),
                        frames: Frames::new(&frames.join(",")),
                        area: Some(area),
                    });
                }
            }
            seen = now;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stall_is_placed_by_its_steps_or_its_watcher_stage() {
        assert_eq!(area_of_step("kuvo_server::dispatch::dispatch_scoped"), StallArea::Server);
        assert_eq!(area_of_step("kuvo_agents::session_runs::begin"), StallArea::Agents);
        assert_eq!(area_of_step("kuvo_work::wakes::fire::wakes"), StallArea::Work);
        assert_eq!(area_of_step("kuvo_setup::actor::request"), StallArea::Setup);
        assert_eq!(area_of_step("kuvo_services::browser::tick"), StallArea::Browser);
        assert_eq!(area_of_step("kuvo_box::serve::analytics::updates"), StallArea::Update);
        assert_eq!(area_of_step("something_else"), StallArea::Other);
        assert_eq!(area_of(&["kuvo_work::wakes::fire::wakes"], StallArea::Agents), StallArea::Work);
        assert_eq!(area_of(&[], StallArea::Agents), StallArea::Agents);
        assert_eq!(area_of(&["something_else"], StallArea::Server), StallArea::Server);
    }
}
