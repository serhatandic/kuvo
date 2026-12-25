use std::sync::atomic::{AtomicUsize, Ordering};

/// Ends this process at a named step of a send, as a crash would, where a test asks for it. Asked
/// for as `step#3`, it ends the third time it gets there.
pub fn at(step: &str) {
    static TIMES: AtomicUsize = AtomicUsize::new(0);
    let Some(asked) = std::env::var_os("KUVO_TEST_SEND_STOP") else { return };
    let asked = asked.to_string_lossy();
    let (named, time) = asked.split_once('#').unwrap_or((&asked, "1"));
    if named == step && (TIMES.fetch_add(1, Ordering::Relaxed) + 1).to_string() == time {
        std::process::abort();
    }
}
