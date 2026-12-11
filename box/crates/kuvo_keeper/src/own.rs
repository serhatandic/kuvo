//! The updater replacing itself where the system can't replace a program that runs (Windows). Elsewhere
//! the rescue job's program is replaced in one rename (`rescue::adopt_release_keeper`).
//!
//! ```text
//! .kuvo-code\bin\Kuvo.exe          the starter the sign-in task runs (`starter`)
//!            bin\kuvo-box.exe      the updater this computer was set up with: it's always there
//!            updater\state.json    which updater runs, the one before it, and whether it's on trial
//!            updater\<sum>\        an updater, whole; nothing is ever replaced in there
//!            rescue\Kuvo.exe       the same starter for the rescue task, replaced last
//! ```
//!
//! A new updater is checked and put beside the old one, `state.json` names it in one write, and a starter
//! starts it while the old one still runs: they hand the box over, which goes on. It stays once it has read
//! and verified the release feed by itself ([`proved`]). Where it crashes twice the starter goes back to the
//! one before. Where it runs and doesn't verify the feed, the one before is asked ([`judge`]): only if that
//! one can read the feed is it the new one's fault, and not the network's. One that was gone back from
//! isn't tried again; a newer one is.

use std::{
    fs, io,
    path::{Path, PathBuf},
    time::Duration,
};

use kuvo_os::process::{ProcessIdentity, ProcessState};
use kuvo_store::{files, home::Home, now_ms};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use crate::{Release, prepare_command, rescue};

const FOLDER: &str = "updater";
const STATE: &str = "state.json";
/// The process that runs as an updater that can replace itself, and which one it is ([`Runs`]).
const RUNS: &str = "runs.json";
const EXE: &str = std::env::consts::EXE_SUFFIX;
/// The starter, in `bin` and in `rescue`.
pub const STARTER: &str = if cfg!(windows) { "Kuvo.exe" } else { "kuvo-starter" };
/// How long a new updater has before the one before it is asked, and then before it's gone back.
const PROVES: Duration = Duration::from_secs(10 * 60);
pub(crate) const LAST_CHANCE: Duration = Duration::from_secs(3 * 60);
/// How long a new updater has to run until it stays, the feed read: a second of working isn't enough.
const STAYS: Duration = Duration::from_secs(2 * 60);
/// How long the new updater has to take over; and how long it waits itself where the box isn't up just then.
const TAKES_OVER: Duration = Duration::from_secs(60);
pub(crate) const HANDS_OVER: Duration = Duration::from_secs(45);
/// What an updater ends with where it couldn't take over just then: nothing is wrong with it.
pub const NOT_NOW: u8 = 75;

/// Whether an updater couldn't take over only for now.
pub fn not_now(error: &io::Error) -> bool {
    matches!(error.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::NotConnected)
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct State {
    /// The release the updater is from: an older one's never replaces it.
    pub version: Option<String>,
    /// The updater that runs, by its folder; none: the one in `bin`.
    pub current: Option<String>,
    /// The one before it.
    pub previous: Option<String>,
    pub trial: Option<Trial>,
    /// Those that were gone back from.
    pub refused: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Runs {
    process: ProcessIdentity,
    program: PathBuf,
}

impl Runs {
    fn read(home: &Path) -> Option<Self> {
        files::read_state(&folder(home).join(RUNS)).ok().flatten()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Trial {
    /// Since when (ms).
    pub at: i64,
    pub crashes: u32,
    /// The release of the one before.
    pub from: Option<String>,
}

/// Whether the updater of this home replaces itself this way. (A test's home on another system may too.)
pub fn here(home: &Home) -> bool {
    cfg!(windows) || std::env::var_os("KUVO_TEST_STARTER").is_some() && prepare_command::is_scratch(home).unwrap_or(false)
}

fn folder(home: &Path) -> PathBuf {
    home.join(FOLDER)
}

impl State {
    /// As it was kept. (One that can't be read is a new one: the updater in `bin` runs then.)
    pub fn read(home: &Path) -> Self {
        files::read_state(&folder(home).join(STATE)).ok().flatten().unwrap_or_default()
    }

    pub fn write(&self, home: &Path) -> io::Result<()> {
        files::write_secret(&folder(home).join(STATE), &serde_json::to_vec(self)?)
    }

    /// The program that runs: where that's gone, the one before it, and else the one in `bin`.
    pub fn program(&self, home: &Path) -> PathBuf {
        [&self.current, &self.previous].into_iter().flatten().map(|id| in_folder(home, id)).find(|program| program.is_file()).unwrap_or_else(|| first(home))
    }

    /// The program before it.
    pub fn program_before(&self, home: &Path) -> PathBuf {
        self.previous.as_ref().map(|id| in_folder(home, id)).filter(|program| program.is_file()).unwrap_or_else(|| first(home))
    }

    /// Whether the updater had its time to prove itself.
    pub fn overdue(&self, proves: Duration) -> bool {
        self.trial.as_ref().is_some_and(|trial| (now_ms() - trial.at).unsigned_abs() > proves.as_millis() as u64)
    }

    /// Goes back to the updater before; the one that's left isn't tried again where `refused`.
    pub fn go_back(&mut self, refused: bool) {
        let Some(trial) = self.trial.take() else { return };
        if let Some(left) = std::mem::replace(&mut self.current, self.previous.take())
            && refused
        {
            self.refused.push(left);
            let excess = self.refused.len().saturating_sub(16);
            self.refused.drain(..excess);
        }
        self.version = trial.from;
    }
}

fn in_folder(home: &Path, id: &str) -> PathBuf {
    folder(home).join(id).join(format!("kuvo-keeper{EXE}"))
}

fn first(home: &Path) -> PathBuf {
    home.join("bin").join(rescue::PROGRAM)
}

/// A wait, or a test's.
pub fn proves(home: &Home) -> Duration {
    given(home, "KUVO_TEST_UPDATER_PROVES", PROVES)
}

pub(crate) fn last_chance(home: &Home) -> Duration {
    given(home, "KUVO_TEST_UPDATER_LAST_CHANCE", LAST_CHANCE)
}

pub(crate) fn stays(home: &Home) -> Duration {
    given(home, "KUVO_TEST_UPDATER_STAYS", STAYS)
}

fn given(home: &Home, name: &str, otherwise: Duration) -> Duration {
    let given = std::env::var(name).ok().filter(|_| prepare_command::is_scratch(home).unwrap_or(false));
    given.and_then(|given| given.parse().ok()).map_or(otherwise, Duration::from_millis)
}

/// Where the power goes, in a test: this process is gone at once at the step the test named, the once.
pub fn cut(home: &Home, step: &str) {
    let named = home.run().join("test-updater-cut");
    if prepare_command::is_scratch(home).unwrap_or(false) && fs::read_to_string(&named).is_ok_and(|cut| cut.trim() == step) {
        let _ = fs::remove_file(named);
        std::process::abort();
    }
}

/// This process is this home's updater from here.
pub fn begins(home: &Home) -> io::Result<()> {
    let root = home.root();
    if !folder(root).join(STATE).is_file() {
        State { version: set_up_with(root), ..State::default() }.write(root)?;
    }
    restore_starter(&home.bin())?;
    restore_starter(&root.join("rescue"))?;
    let process = ProcessIdentity::read(std::process::id())?.ok_or_else(|| io::Error::other("Couldn't identify the updater"))?;
    let program = std::env::current_exe()?.canonicalize()?;
    files::write_secret(&folder(root).join(RUNS), &serde_json::to_vec(&Runs { process, program })?)
}

/// Whether another updater runs than the one that's named, and nothing is on trial: it went back from that one,
/// which didn't make way yet.
pub fn makes_way(home: &Path) -> bool {
    let state = State::read(home);
    state.trial.is_none() && Runs::read(home).is_some_and(|runs| runs.process.state() == ProcessState::Live && state.program(home).canonicalize().is_ok_and(|named| named != runs.program))
}

/// The release this computer was set up with, whose updater is in `bin`.
fn set_up_with(home: &Path) -> Option<String> {
    let record: serde_json::Value = files::read_state(&home.join("box.json")).ok()??;
    record["version"].as_str().map(str::to_owned)
}

/// Whether an updater runs here, as the box's keeper.
pub fn runs(home: &Home) -> bool {
    owner(home, "keeper-owner").is_some()
}

fn owner(home: &Home, record: &str) -> Option<ProcessIdentity> {
    files::read_state::<ProcessIdentity>(&home.run().join(record)).ok().flatten().filter(|owner| owner.state() == ProcessState::Live)
}

/// The updates are this updater's. Another process that has them isn't this home's updater: a box that started
/// just as one updater took over from another began one of its own, which would never give them back. It's
/// ended, after a moment in which the updater before lets go of them by itself.
pub(crate) async fn takes_updates(home: &Home) -> crate::lease::Lease {
    let lets_go = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        match crate::lease::Lease::take(home, crate::lease::UPDATER) {
            Ok(lock) => return lock,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                if tokio::time::Instant::now() > lets_go
                    && let Some(other) = owner(home, "keeper-updater-owner").filter(|other| other.pid != std::process::id())
                    && let Err(error) = end(home, other).await
                {
                    eprintln!("Ending another updater: {error}");
                }
            }
            Err(error) => eprintln!("Taking Kuvo’s updates over: {error}"),
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

/// Ends an updater of this home's, that very process, where its program is one of this home's.
pub(crate) async fn end(home: &Home, updater: ProcessIdentity) -> io::Result<()> {
    let root = home.root().canonicalize()?;
    let ended = tokio::task::spawn_blocking(move || -> io::Result<()> {
        let ours = |program: &Path| program.canonicalize().is_ok_and(|program| program.starts_with(&root));
        if let Some(mut stuck) = kuvo_os::process::AdoptedProcess::open(updater.pid, Some(&updater.start_identity), ours, None)? {
            stuck.stop(Duration::from_secs(5))?;
        }
        Ok(())
    });
    ended.await.map_err(io::Error::other)?
}

/// COMPAT(2027-03-11): Whether the keeper that runs is one from before updaters replaced themselves. It can't be replaced by
/// itself, so the box does it ([`replace_the_old`]).
/// Goes when all supported peers, clients and rollback releases use the replacement.
pub fn is_old(home: &Home) -> bool {
    let runs = Runs::read(home.root()).map(|runs| runs.process);
    here(home) && owner(home, "keeper-owner").is_some_and(|owner| Some(owner) != runs)
}

// MARK: Putting a new one there

struct Parts {
    /// What each is called in a release, what it's called in an updater's folder, and its sum.
    files: Vec<(String, String, String)>,
    /// What starts it. (An older one wouldn't know how: a release without one replaces no updater.)
    starter: (String, String),
    id: String,
}

fn parts(home: &Home, release: &Release, keys: &[String]) -> io::Result<Option<Parts>> {
    let Some(signed) = crate::staging::signed_file_list(home, release, keys)? else { return Ok(None) };
    let part = |name: String| signed.get(&name).cloned().map(|sum| (name, sum));
    let Some((program, sum)) = part(format!("bin/kuvo-keeper{EXE}")).or_else(|| part(format!("bin/{}", rescue::PROGRAM))) else { return Ok(None) };
    let Some(starter) = part(format!("bin/kuvo-starter{EXE}")) else { return Ok(None) };
    let mut files = vec![(program, format!("kuvo-keeper{EXE}"), sum)];
    files.extend(part("bin/libunwind.dll".into()).map(|(name, sum)| (name, "libunwind.dll".into(), sum)));
    let id = Sha256::digest(files.iter().map(|(_, name, sum)| format!("{name} {sum}\n")).collect::<String>());
    Ok(Some(Parts { id: format!("{id:x}")[..12].to_owned(), files, starter }))
}

/// What came of [`put`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Put {
    /// There's nothing to do for this release.
    Nothing,
    /// The starter is to start the one that's named ([`hand_on`]).
    Named,
    /// This updater is itself on trial: asked again later.
    Later,
}

/// Puts `release`'s updater beside this one and names it as the one that runs from now on, on trial.
pub fn put(home: &Home, release: &Release, keys: &[String]) -> io::Result<Put> {
    let root = home.root();
    let mut state = State::read(root);
    let newer = state.version.as_deref().is_none_or(|version| prepare_command::version_order(release.version()) > prepare_command::version_order(version));
    if state.trial.is_some() {
        // (One that's named and doesn't run: its start was cut short, and the one before runs again.)
        let this = std::env::current_exe()?.canonicalize()?;
        return Ok(if state.program(root).canonicalize().ok() == Some(this) { Put::Later } else { Put::Named });
    }
    if !newer {
        return Ok(Put::Nothing);
    }
    let Some(parts) = parts(home, release, keys)? else { return Ok(Put::Nothing) };
    if state.refused.contains(&parts.id) {
        return Ok(Put::Nothing);
    }
    if state.current.as_ref() == Some(&parts.id) {
        // (The same one in a newer release.)
        state.version = Some(release.version().into());
        state.write(root)?;
        return Ok(Put::Nothing);
    }
    let (from, to) = (release.folder(root), folder(root).join(&parts.id));
    let next = folder(root).join(format!("{}.next", parts.id));
    files::create_private_dirs(&folder(root))?;
    remove_all(&next)?;
    files::create_private_dirs(&next)?;
    for (name, called, sum) in &parts.files {
        copy_checked(&from.join(name), &next.join(called), sum)?;
    }
    cut(home, "copied");
    // (One that can't be started just now, or takes long, may be held by a virus scan: it's tried again later.)
    if let Err(reason) = rescue::answers(home, &next.join(format!("kuvo-keeper{EXE}")))? {
        remove_all(&next)?;
        eprintln!("Kuvo keeps its updater: {reason}");
        state.refused.push(parts.id);
        state.write(root)?;
        return Ok(Put::Nothing);
    }
    remove_all(&to)?;
    kuvo_installed_app::versions::patiently(|| fs::rename(&next, &to))?;
    files::sync_parent(&to)?;
    cut(home, "in its place");
    put_starter(home, &home.bin(), &from.join(&parts.starter.0), &parts.starter.1)?;
    cut(home, "its starter in its place");
    state.previous = state.current.replace(parts.id);
    state.trial = Some(Trial { at: now_ms(), crashes: 0, from: state.version.replace(release.version().into()) });
    state.write(root)?;
    cut(home, "named");
    Ok(Put::Named)
}

fn copy_checked(from: &Path, to: &Path, sum: &str) -> io::Result<()> {
    rescue::copy_synced(from, to)?;
    if rescue::digest(to)? != sum {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "The release's updater isn't what its signed list says."));
    }
    Ok(())
}

fn remove_all(folder: &Path) -> io::Result<()> {
    match fs::remove_dir_all(folder) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// A starter that was replaced while it ran is called this until it's gone.
const REPLACED: &str = "-replaced-";

/// Puts the starter in `folder`, where it's another. A program that runs can be renamed, not replaced: the
/// old one goes aside first.
fn put_starter(home: &Home, folder: &Path, from: &Path, sum: &str) -> io::Result<()> {
    let starter = folder.join(STARTER);
    if rescue::digest(&starter).is_ok_and(|there| there == sum) {
        return Ok(());
    }
    let next = folder.join(format!("kuvo-starter-next{EXE}"));
    copy_checked(from, &next, sum)?;
    if starter.is_file() {
        let aside = folder.join(format!("kuvo-starter{REPLACED}{}{EXE}", uuid::Uuid::new_v4().simple()));
        fs::rename(&starter, &aside)?;
    }
    cut(home, "its old starter aside");
    let put = files::replace_synced(&next, &starter);
    if put.is_err() {
        restore_starter(folder)?;
    }
    put
}

/// Where a starter was to be replaced and wasn't, the one that was there is again.
fn restore_starter(folder: &Path) -> io::Result<()> {
    let starter = folder.join(STARTER);
    let aside = replaced(folder);
    if !starter.is_file()
        && let Some(newest) = aside.iter().max_by_key(|aside| fs::metadata(aside).and_then(|aside| aside.modified()).ok())
    {
        return files::replace_synced(newest, &starter);
    }
    Ok(())
}

fn replaced(folder: &Path) -> Vec<PathBuf> {
    fs::read_dir(folder).into_iter().flatten().flatten().filter(|file| file.file_name().to_string_lossy().contains(REPLACED)).map(|file| file.path()).collect()
}

/// Starts the updater that's named now while the old one still runs, and waits for it to take over. Whether
/// it did: the old one ends as it does. Else it crashed and isn't tried again, or it's tried another time.
pub async fn hand_on(home: &Home) -> io::Result<bool> {
    let trial = State::read(home.root()).trial;
    let runs = || Runs::read(home.root()).map(|runs| runs.process);
    let before = runs();
    let mut command = std::process::Command::new(home.bin().join(STARTER));
    command.arg("--next").env("KUVO_HOME", home.root()).current_dir(home.root());
    command.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        // DETACHED_PROCESS, CREATE_NEW_PROCESS_GROUP: it isn't this one's, whose job lets go of it.
        command.creation_flags(0x0000_0008 | 0x0000_0200);
    }
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    let started = command.spawn().map(drop);
    if started.is_ok() {
        let until = tokio::time::Instant::now() + given(home, "KUVO_TEST_UPDATER_TAKES_OVER", TAKES_OVER);
        while tokio::time::Instant::now() < until {
            tokio::time::sleep(Duration::from_millis(200)).await;
            if runs() != before {
                return Ok(true);
            }
            if State::read(home.root()).trial.is_none() {
                return Ok(false);
            }
        }
    }
    let mut state = State::read(home.root());
    if state.trial.is_some() && state.trial.as_ref().map(|trial| trial.at) == trial.map(|trial| trial.at) {
        state.go_back(false);
        state.write(home.root())?;
    }
    started.and_then(|()| Err(io::Error::other("The new updater didn't take over. It's tried again later.")))
}

/// This updater read and verified the feed by itself, and runs for a while: it stays. What only the one before
/// needed goes, also where that was cut short the last time.
pub fn proved(home: &Home) -> io::Result<()> {
    let root = home.root();
    let mut state = State::read(root);
    // (An old one that still runs proves nothing of the new one.)
    let own = std::env::current_exe()?.canonicalize()?;
    if state.program(root).canonicalize().ok() != Some(own) {
        return Ok(());
    }
    if state.trial.take().is_some() {
        state.write(root)?;
        cut(home, "proved");
    }
    tidy(home, &state)
}

/// The rescue task's starter is the same from here, and the updaters nobody goes back to go.
fn tidy(home: &Home, state: &State) -> io::Result<()> {
    let (root, starter) = (home.root(), home.bin().join(STARTER));
    if root.join("rescue").is_dir() && starter.is_file() {
        put_starter(home, &root.join("rescue"), &starter, &rescue::digest(&starter)?)?;
    }
    for aside in [home.bin(), root.join("rescue")].iter().flat_map(|folder| replaced(folder)) {
        let _ = fs::remove_file(aside);
    }
    for entry in fs::read_dir(folder(root))?.flatten().filter(|entry| entry.path().is_dir()) {
        let name = entry.file_name();
        let kept = [&state.current, &state.previous].into_iter().flatten().any(|kept| name == kept.as_str());
        if !kept {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
    Ok(())
}

/// Asked of the updater before one that runs and hasn't proved itself: whether the feed can be read here at
/// all, as `reads` finds. If it can, the new one has a last chance, and is then gone back from.
pub async fn judge(home: &Home, reads: impl Future<Output = bool>) -> io::Result<()> {
    if !State::read(home.root()).overdue(proves(home)) || !reads.await {
        return Ok(());
    }
    crate::updater::request_check(home)?;
    let until = tokio::time::Instant::now() + last_chance(home);
    while tokio::time::Instant::now() < until {
        if State::read(home.root()).trial.is_none() {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    let mut state = State::read(home.root());
    if state.trial.is_some() {
        eprintln!("Kuvo’s new updater can’t read the release feed, which this one can: it goes back.");
        state.go_back(true);
        state.write(home.root())?;
    }
    Ok(())
}

/// COMPAT(2027-03-11): The box replaces a keeper from before updaters did that themselves, with its own release's updater. It
/// waits for the box's release to be confirmed, and is tried again later where it doesn't work.
/// Goes when all supported peers, clients and rollback releases use the replacement.
pub async fn replace_the_old(home: Home) {
    while here(&home) {
        if is_old(&home) && !home.run().join("previous").exists() && !crate::fleet::stopped(&home) {
            let there = home.clone();
            let put = tokio::task::spawn_blocking(move || match crate::fleet::selected(&there)? {
                Some(release) => put(&there, &release, &crate::fleet::trusted_keys(&there)),
                None => Ok(Put::Nothing),
            });
            let done = match put.await.map_err(io::Error::other).flatten() {
                Ok(Put::Named) => hand_on(&home).await.map(drop),
                done => done.map(drop),
            };
            if let Err(error) = done {
                eprintln!("Replacing Kuvo’s older updater: {error}");
            }
            tokio::time::sleep(Duration::from_secs(3600)).await;
        } else {
            tokio::time::sleep(Duration::from_secs(5)).await;
            if !is_old(&home) && home.root().join(FOLDER).join(RUNS).exists() {
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn going_back_names_the_one_before_and_refuses_only_what_is_bad() {
        let mut state = State { version: Some("0.8.2".into()), current: Some("b".into()), previous: Some("a".into()), trial: Some(Trial { at: now_ms(), crashes: 2, from: Some("0.8.1".into()) }), refused: vec![] };
        let mut cut_short = state.clone();
        state.go_back(true);
        assert_eq!(state, State { version: Some("0.8.1".into()), current: Some("a".into()), refused: vec!["b".into()], ..State::default() });
        state.go_back(true);
        assert_eq!(state.current.as_deref(), Some("a"), "there's nothing to go back from");
        cut_short.go_back(false);
        assert!(cut_short.refused.is_empty());
    }

    #[test]
    fn an_updater_that_is_gone_or_a_state_that_cant_be_read_leaves_the_one_in_bin() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path();
        let state = State { current: Some("b".into()), previous: Some("a".into()), ..State::default() };
        assert_eq!(state.program(root), root.join("bin").join(rescue::PROGRAM));
        for id in ["a", "b"] {
            fs::create_dir_all(folder(root).join(id)).unwrap();
            fs::write(in_folder(root, id), "").unwrap();
            assert_eq!(state.program(root), in_folder(root, id));
        }
        fs::write(folder(root).join(STATE), "{\"cur").unwrap();
        assert_eq!(State::read(root), State::default());
    }

    #[test]
    fn a_starter_whose_replacement_was_cut_short_is_there_again() {
        let bin = tempfile::tempdir().unwrap();
        fs::write(bin.path().join(format!("kuvo-starter{REPLACED}1{EXE}")), "old").unwrap();
        restore_starter(bin.path()).unwrap();
        assert_eq!(fs::read(bin.path().join(STARTER)).unwrap(), b"old");
        assert!(replaced(bin.path()).is_empty());
    }
}
