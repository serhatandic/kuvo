use crate::{
    platform::Environment,
    process::{ChildGroup, Spawn, Stdio},
};
use std::{io, time::Duration};
use tokio::sync::mpsc;

/// The idle (not sleep) inhibitor leaves deliberate suspend/lid-close alone.
/// The command's stdin closes when this process exits; timeout also bounds it
/// when this process is frozen. Dropping ChildGroup ends and reaps its group.
pub fn prevent_idle_sleep(within: Duration) -> io::Result<ChildGroup> {
    let mut spawn = Spawn::new("/usr/bin/systemd-inhibit", Environment::new());
    spawn.args = [
        "--what=idle",
        "--mode=block",
        "--who=Kuvo",
        "--why=Sending messages",
        "--no-ask-password",
        "/usr/bin/timeout",
        &within.as_secs().to_string(),
        "/bin/cat",
    ]
    .into_iter()
    .map(Into::into)
    .collect();
    spawn.stdin = Stdio::Pipe;
    spawn.spawn()
}

pub fn suspended_time() -> Option<Duration> {
    // CLOCK_BOOTTIME includes suspended time; CLOCK_MONOTONIC excludes it.
    super::suspend_offset(
        || super::clock(libc::CLOCK_MONOTONIC),
        || super::clock(libc::CLOCK_BOOTTIME),
    )
}

// The kernel's two clocks detect system suspend even without logind (e.g. WSL).
pub fn subscribe(_: mpsc::Sender<()>) {}
