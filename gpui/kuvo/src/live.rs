//! Running a view's work against the box off the window's thread in the app, and at once in tests
//! and shots (against the stand-in, so nothing waits on a clock).

use std::{sync::mpsc, time::Duration};

use gpui::{Context, Task};

/// What `run` started: the foreground task in the app, none in tests and shots (where `then` has
/// already run). Dropped without being kept, the task is detached, as a fire-and-forget request is.
pub(crate) struct Running {
    task: Option<Task<()>>,
}

impl Running {
    /// The spawned task in the app; none in tests and shots.
    pub(crate) fn into_task(mut self) -> Option<Task<()>> {
        self.task.take()
    }

    /// Keeps the task in `slot` in the app; in tests and shots leaves the slot as it is.
    pub(crate) fn keep(mut self, slot: &mut Option<Task<()>>) {
        if let Some(task) = self.task.take() {
            *slot = Some(task);
        }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        if let Some(task) = self.task.take() {
            task.detach();
        }
    }
}

/// What `work` gives within `limit`. After that it's no longer waited for, and ends by itself.
pub(crate) fn within<T: Send + 'static>(limit: Duration, work: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let (done, waits) = mpsc::channel();
    std::thread::spawn(move || done.send(work()).ok());
    waits.recv_timeout(limit).ok()
}

/// Runs `work` (a request to the box) off the window's thread in the app, or at once in tests and
/// shots, and hands what it gave to `then` on `view`.
pub(crate) fn run<V: 'static, T: Send + 'static>(
    view: &mut V,
    live: bool,
    cx: &mut Context<V>,
    work: impl FnOnce() -> T + Send + 'static,
    then: impl FnOnce(&mut V, T, &mut Context<V>) + 'static,
) -> Running {
    let task = if live {
        Some(cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { work() }).await;
            this.update(cx, |this, cx| then(this, result, cx)).ok();
        }))
    } else {
        let result = work();
        then(view, result, cx);
        None
    };
    Running { task }
}
