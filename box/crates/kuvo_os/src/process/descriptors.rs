//! How many files this process may hold open, and the coding-agent servers it starts with it.

/// The most open files the box asks for. Plenty for dozens of conversations on a shared agent
/// server, yet under what macOS grants a process (it refuses more than `kern.maxfilesperproc`).
pub const OPEN_FILES_WANTED: u64 = 10_240;

/// The soft limit to ask for given today's soft and hard limits (`None` is unlimited): the
/// lower of the hard limit and `wanted`, and only ever higher than now.
pub fn raised_open_files(soft: Option<u64>, hard: Option<u64>, wanted: u64) -> Option<u64> {
    let target = hard.map_or(wanted, |hard| hard.min(wanted));
    soft.is_some_and(|soft| soft < target).then_some(target)
}

/// Raises the soft limit on open files toward the hard one, capped at [`OPEN_FILES_WANTED`].
/// Launchd gives 256, which a shared Codex server (a rollout file, a lock and some pipes for each
/// conversation) outgrows in a day. What the box starts inherits it. Returns the new limit when
/// it changed; any refusal leaves the limit as it was.
#[cfg(unix)]
pub fn raise_open_files() -> Option<u64> {
    use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};
    let now = getrlimit(Resource::Nofile);
    let target = raised_open_files(now.current, now.maximum, OPEN_FILES_WANTED)?;
    setrlimit(
        Resource::Nofile,
        Rlimit {
            current: Some(target),
            maximum: now.maximum,
        },
    )
    .ok()
    .map(|()| target)
}

#[cfg(not(unix))]
pub fn raise_open_files() -> Option<u64> {
    None
}
