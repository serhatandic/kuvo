//! Helpers shared by the app's tests.

use std::time::Duration;

use gpui::{Entity, VisualTestContext};

/// `seconds` of the test's clock at 60 frames a second, each frame delivered.
#[allow(dead_code)]
pub fn run_for(cx: &mut VisualTestContext, seconds: f32) {
    for _ in 0..(seconds * 60.).round() as usize {
        cx.executor().advance_clock(Duration::from_micros(16_667));
        cx.run_until_parked();
        cx.update(|window, cx| window.simulate_next_frame(cx));
        cx.run_until_parked();
    }
}

/// Runs the window until `done`, waiting (on no clock) for what the follows' own threads hand on:
/// each time it's still not done, until `view` is told something again.
pub fn until<T: 'static>(cx: &mut VisualTestContext, view: &Entity<T>, mut done: impl FnMut(&mut VisualTestContext) -> bool) {
    use futures::StreamExt as _;
    cx.executor().allow_parking();
    let mut told = cx.notifications(view);
    // A guard, not a clock the test leans on: a follow that never hands anything on would leave it
    // waiting for good, so this test fails, saying so, rather than hanging unseen. A failure ends
    // only this test, not the rest of the binary.
    let (finished, guard) = std::sync::mpsc::channel::<()>();
    let (timed_out, timeout) = futures::channel::oneshot::channel::<()>();
    std::thread::spawn(move || {
        if guard.recv_timeout(std::time::Duration::from_secs(60)) == Err(std::sync::mpsc::RecvTimeoutError::Timeout) {
            let _ = timed_out.send(());
        }
    });
    let _finished = finished;
    let mut timeout = Box::pin(timeout);
    loop {
        cx.run_until_parked();
        if done(cx) {
            return;
        }
        let next = told.next();
        futures::pin_mut!(next);
        let expired = cx.foreground_executor().block_test(async {
            matches!(futures::future::select(next, timeout.as_mut()).await, futures::future::Either::Right(_))
        });
        assert!(!expired, "the live follow handed nothing on for a minute: the test stops here");
    }
}
