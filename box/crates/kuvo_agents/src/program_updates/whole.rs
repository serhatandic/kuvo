//! Whether an agent's program is all there. An installer that fails, is given up or is cut off by a
//! restart can leave half of one, which looks like the program and never runs. Whatever looks for an
//! agent's program passes over such a file (`find`), so the agent is offered to be installed again.
//! A file is known by its stamp: once anything changes it, it counts until it's found wanting anew.
//! The same file is asked again as the box starts and when someone needs the agent (`look_again`).

use std::{cell::Cell, collections::HashMap, io, path::{Path, PathBuf}, sync::{Mutex, OnceLock, atomic::{AtomicBool, Ordering}}, time::Duration};

use kuvo_os::platform::{Account, Environment, Executable, Platform, env_value, which};
use serde::{Deserialize, Serialize};

use super::{FileStamp, Limit, file_stamp, kept_installed_version, lock, version_in, with};
use crate::accounts::AgentKind;

/// How long a program just installed may take to say its version: the system may scan it first.
const ANSWERS_WITHIN: Duration = Duration::from_secs(60);
/// The same for one looked at again, which someone waits for.
const AGAIN_WITHIN: Duration = Duration::from_secs(10);

#[derive(Default)]
struct Known {
    /// Each file found wanting, as it was then.
    halves: HashMap<PathBuf, FileStamp>,
    /// Each file that started and said no version, as it was then: it isn't started again to see.
    starts: HashMap<PathBuf, FileStamp>,
    /// The programs an installer may be writing now, by name.
    written: HashMap<&'static str, usize>,
}

fn known() -> &'static Mutex<Known> {
    static KNOWN: OnceLock<Mutex<Known>> = OnceLock::new();
    KNOWN.get_or_init(Mutex::default)
}

/// As kept for the box that starts after this one.
#[derive(Deserialize, Serialize)]
struct Kept {
    v: u8,
    halves: HashMap<PathBuf, FileStamp>,
}

fn file(home: &Path) -> PathBuf {
    home.join("run/agents/installs/halves.json")
}

fn read(home: &Path) -> HashMap<PathBuf, FileStamp> {
    let kept = std::fs::read(file(home)).ok().and_then(|bytes| serde_json::from_slice::<Kept>(&bytes).ok());
    kept.filter(|kept| kept.v == 1).map(|kept| kept.halves).unwrap_or_default()
}

/// What the box before this one found wanting, where it's still the same file.
pub(crate) fn recall(home: &Path) {
    let halves = read(home).into_iter().filter(|(path, stamp)| file_stamp(path).as_ref() == Some(stamp));
    lock(known()).halves.extend(halves);
}

fn is_half(path: &Path) -> bool {
    let stamp = lock(known()).halves.get(path).cloned();
    stamp.is_some_and(|stamp| file_stamp(path) == Some(stamp))
}

/// `path` isn't known to be whole, as it is now.
pub(crate) fn unsettle(home: &Path, path: &Path) {
    keep(home, path, file_stamp(path));
}

/// `path` is half a program where it's still the file of `half`; none, it's whole.
fn keep(home: &Path, path: &Path, half: Option<FileStamp>) {
    let mut known = lock(known());
    if known.halves.get(path) == half.as_ref() {
        return;
    }
    let mut halves = read(home);
    match half {
        Some(stamp) => {
            known.halves.insert(path.to_owned(), stamp.clone());
            halves.insert(path.to_owned(), stamp);
        }
        None => {
            known.halves.remove(path);
            halves.remove(path);
        }
    }
    halves.retain(|path, stamp| file_stamp(path).as_ref() == Some(stamp));
    let file = file(home);
    if halves.is_empty() {
        let _ = std::fs::remove_file(file);
    } else if file.parent().is_some_and(|folder| super::files::create_private_dirs(folder).is_ok())
        && let Ok(bytes) = serde_json::to_vec(&Kept { v: 1, halves })
    {
        let _ = super::files::write_atomic(&file, &bytes);
    }
}

/// While its installer runs, what's in the person's own folders isn't known to be whole.
pub(crate) struct Written(&'static str);

pub(crate) fn written(kind: AgentKind) -> Written {
    let name = command(kind);
    *lock(known()).written.entry(name).or_default() += 1;
    Written(name)
}

impl Drop for Written {
    fn drop(&mut self) {
        let mut known = lock(known());
        if let Some(count) = known.written.get_mut(self.0) {
            *count -= 1;
            if *count == 0 { known.written.remove(self.0); }
        }
    }
}

/// What an installer leaves, a half until it's looked at: also where nobody waits for that any more.
pub(super) struct Unsettled<'a, F: Fn() -> Option<PathBuf>> {
    home: &'a Path,
    found: &'a F,
    settled: AtomicBool,
}

impl<'a, F: Fn() -> Option<PathBuf>> Unsettled<'a, F> {
    pub(super) fn new(home: &'a Path, found: &'a F) -> Self {
        Self { home, found, settled: AtomicBool::new(false) }
    }

    pub(super) fn settle(&self) {
        if !self.settled.swap(true, Ordering::Relaxed) && let Some(there) = (self.found)() {
            unsettle(self.home, &there);
        }
    }
}

impl<F: Fn() -> Option<PathBuf>> Drop for Unsettled<'_, F> {
    fn drop(&mut self) {
        self.settle();
    }
}

fn command(kind: AgentKind) -> &'static str {
    match kind {
        AgentKind::Claude => "claude",
        AgentKind::Codex => "codex",
        AgentKind::Cursor => "cursor",
        AgentKind::Antigravity => "agy",
        AgentKind::OpenCode => "opencode",
    }
}

thread_local! {
    static HALVES_TOO: Cell<bool> = const { Cell::new(false) };
}

/// `look` finds a program whether it's whole or not: for its install, which settles that.
pub(crate) fn halves_too<T>(look: impl FnOnce() -> T) -> T {
    struct Before(bool);
    impl Drop for Before { fn drop(&mut self) { HALVES_TOO.set(self.0); } }
    let _before = Before(HALVES_TOO.replace(true));
    look()
}

/// Whether the file found for `name` is one to run.
pub(crate) fn counts(name: &str, path: &Path, env: &Environment) -> bool {
    if HALVES_TOO.get() {
        return true;
    }
    if is_half(path) {
        return false;
    }
    !lock(known()).written.contains_key(name)
        || !Account::current().and_then(|account| account.home_folder(Platform::current(), env)).is_ok_and(|home| path.starts_with(home))
}

/// `name` on the PATH, then in `folders`, passing over a file that isn't whole.
pub(crate) fn find(name: &str, env: &Environment, folders: &[PathBuf]) -> Option<Executable> {
    let found = which(name.as_ref(), env, folders)?;
    if counts(name, found.path(), env) {
        return Some(found);
    }
    let on_path = env_value(Platform::current(), env, "PATH").map(std::env::split_paths).into_iter().flatten();
    on_path.chain(folders.iter().cloned())
        .filter_map(|folder| which(folder.join(name).as_os_str(), env, &[]))
        .find(|found| counts(name, found.path(), env))
}

/// The version `path` answers with, read once for each file as it is: none, and it isn't whole. That
/// stands until it's looked at again (`look_again`).
pub(crate) async fn version(home: &Path, path: &Path, within: Option<Duration>) -> Option<String> {
    let known = kept_installed_version(path, &home.join("run/agents/program-cache")).filter(|_| !is_half(path));
    if known.is_some() {
        return known;
    }
    // (As it was before it ran: one put there meanwhile isn't what was found wanting.)
    let stamp = file_stamp(path)?;
    let limit = Limit::Within(within.unwrap_or(ANSWERS_WITHIN));
    let ran = super::run_until(path, &["--version".into()], with(&[]), None, limit, Default::default()).await;
    let version = ran.filter(|ran| ran.success).and_then(|ran| version_in(&format!("{} {}", ran.stdout, ran.stderr)));
    keep(home, path, Some(stamp).filter(|_| version.is_none()));
    version
}

/// A program that didn't say its version in an ordinary look at it: found wanting only where the
/// system can't start it at all, twice. One that's slow, or fails for a reason of its own, isn't.
pub(crate) async fn look(home: &Path, path: &Path) -> bool {
    let Some(stamp) = file_stamp(path) else { return true };
    if lock(known()).starts.get(path) == Some(&stamp) {
        return true;
    }
    for again in [false, true] {
        if again { tokio::time::sleep(Duration::from_secs(2)).await; }
        let file = path.to_owned();
        if tokio::task::spawn_blocking(move || starts(&file)).await.unwrap_or(true) {
            lock(known()).starts.insert(path.to_owned(), stamp);
            return true;
        }
    }
    keep(home, path, Some(stamp));
    false
}

/// Whether anything is found wanting now.
pub(crate) fn any() -> bool {
    !lock(known()).halves.is_empty()
}

/// Asks what was found wanting for its version once more (`kind`'s, or every agent's), at a moment that
/// needs it: the system also kills a whole program when memory runs out. The agents whose program is
/// there again.
pub(crate) async fn look_again(home: &Path, kind: Option<AgentKind>) -> Vec<AgentKind> {
    let mut back = Vec::new();
    for of in AgentKind::ALL.into_iter().filter(|of| kind.is_none_or(|kind| kind == *of)) {
        let name = command(of);
        // (One an installer writes now is its install's to settle.)
        let halves = || {
            let known = lock(known());
            let of_it = known.halves.keys().filter(|path| path.file_stem().is_some_and(|stem| stem == name)).cloned();
            if known.written.contains_key(name) { Vec::new() } else { of_it.collect::<Vec<_>>() }
        };
        if halves().is_empty() {
            continue;
        }
        let one = super::one_at_a_time(&format!("half:{name}"));
        let _one = one.lock().await;
        for path in halves() {
            if is_half(&path) && version(home, &path, Some(AGAIN_WITHIN)).await.is_some() {
                // (Its last check found no version.)
                let _ = std::fs::remove_file(super::check_file(&home.join("run/agents/program-cache"), &path));
                back.push(of);
            }
        }
    }
    back
}

/// Whether the system starts `path`: not a file cut short, which it refuses or kills on the spot.
fn starts(path: &Path) -> bool {
    let env = with(&[]);
    // (Gone, or not to be run by anyone: nothing to say of it.)
    let Some(executable) = which(path.as_os_str(), &env, &[]) else { return true };
    let mut spawn = kuvo_os::process::Spawn::new(path, env);
    spawn.executable = executable;
    spawn.priority = kuvo_os::process::background();
    spawn.args = vec!["--version".into()];
    let mut child = match spawn.spawn() {
        Ok(child) => child,
        Err(error) => return !cut_short(&error),
    };
    let end = std::time::Instant::now() + Duration::from_secs(15);
    while !child.has_exited().unwrap_or(true) {
        if std::time::Instant::now() >= end { return true; }
        std::thread::sleep(Duration::from_millis(50));
    }
    !child.wait().is_ok_and(killed)
}

fn cut_short(error: &io::Error) -> bool {
    // ENOEXEC, and a Mac's EBADEXEC and EBADMACHO; ERROR_BAD_EXE_FORMAT.
    let refused: &[i32] = if cfg!(windows) { &[193] } else if cfg!(target_os = "macos") { &[8, 85, 88] } else { &[8] };
    error.raw_os_error().is_some_and(|code| refused.contains(&code))
}

fn killed(status: std::process::ExitStatus) -> bool {
    let code = kuvo_os::process::exit_code(status);
    if cfg!(windows) {
        // An access violation, or an image that can't be loaded.
        return matches!(code as u32, 0xC000_0005 | 0xC000_007B);
    }
    // By SIGILL, SIGTRAP, SIGKILL, SIGSEGV or SIGBUS (7 on Linux, 10 on a Mac).
    matches!(code - 128, 4 | 5 | 9 | 11) || code - 128 == if cfg!(target_os = "macos") { 10 } else { 7 }
}
