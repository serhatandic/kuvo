//! Keeping each coding agent's own program current: which version you have, the newest one, and
//! the way to update it, through the installer that owns it (a Homebrew keg or cask by that
//! Homebrew, an npm global by the npm of that prefix, an agent's own installer by its own
//! updater). One under someone else's `node_modules` is left to you. Nothing runs until asked, and
//! an update counts only if the version changed.
//!
//! Its update is the box's to keep for every client: under way, updated to a version, already the
//! newest, or why it couldn't be, by program (one program serves every account with it). Running
//! agent processes execute from side-by-side versioned directories (`store`), so updating never
//! waits for running turns, never locks anyone out, and cleans up old versions once nothing uses
//! them.

pub mod notices;
pub mod store;
mod versions;
mod releases;
pub(crate) mod rental;
mod opencode;
mod installer;
pub(crate) mod whole;
pub use installer::Installer;
pub use opencode::install_computer_opencode;

use std::{
    collections::HashMap,
    ffi::OsString,
    io::{self, Read},
    path::{Path, PathBuf},
    sync::{Arc, Mutex as Plain, OnceLock, atomic::{AtomicBool, AtomicU64, Ordering}},
    time::{Duration, Instant, SystemTime},
};

use futures_util::future::{BoxFuture, FutureExt, Shared};
use kuvo_os::{
    platform::{Environment, Executable},
    process::{ProcessIdentity, Spawn, Stdio},
};
use kuvo_store::files;
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;
use crate::{accounts::AgentKind, moving::{Moving, stands_still}, removed::{EarlyVersions, Removed}, why::Why};
pub use releases::Build;
pub(crate) use releases::node_platform;
pub use versions::compare_versions;
pub(crate) use versions::{homebrew_keg, npm_global_prefix, version_in};

/// How often what you have is read again, unless asked anew.
pub(crate) const CHECKED_FOR: Duration = Duration::from_secs(4 * 60 * 60);
/// How long until a program that didn't say its version is asked again (a busy computer, or one that
/// just started), by how many times in a row it didn't; from then on as often as one that did.
const UNSAID_FOR: [Duration; 4] = [Duration::from_secs(60), Duration::from_secs(5 * 60), Duration::from_secs(15 * 60), Duration::from_secs(60 * 60)];
/// How long after a start the programs are first checked. Starting alone runs none of them and asks
/// nobody: what the last check found counts until then, and until someone looks.
const FIRST_CHECK: Duration = Duration::from_secs(5 * 60);

pub(crate) fn first_check() -> Duration {
    if std::env::var_os("KUVO_TEST_PATH_ONLY").as_deref() == Some(std::ffi::OsStr::new("1"))
        && let Some(ms) = std::env::var("KUVO_TEST_FIRST_AGENT_CHECK_MS").ok().and_then(|ms| ms.parse().ok())
    {
        return Duration::from_millis(ms);
    }
    FIRST_CHECK
}

/// How long npm's newest is kept.
const NEWEST_FOR: Duration = CHECKED_FOR;
/// How long what an update brought is news. Why one failed stays until it's seen.
pub(crate) const NEWS_KEPT: u64 = 60 * 60_000;

/// An agent's program, as its maintenance sees it.
#[derive(Clone, Debug)]
pub struct Definition {
    /// As people read it: "Codex".
    pub name: String,
    pub executable: PathBuf,
    /// Its npm package, where npm has its releases.
    pub npm_package: Option<String>,
    /// The agent's own updater (`codex update`), and how to tell its own installer put it there.
    pub native: Option<Native>,
    pub early: Option<Early>,
}

/// The early versions of an agent that has them: newer than the one its installer, or the channel
/// its settings follow, gives. Kuvo downloads one into its own store and runs that (`store::early`).
/// The computer's own program, its updater and its settings stay as they are.
#[derive(Clone, Debug)]
pub struct Early {
    pub home: PathBuf,
    pub kind: AgentKind,
    /// The npm dist-tags that name them; the newest counts.
    pub tags: &'static [&'static str],
    /// This computer's build.
    pub build: Build,
    /// Turned on here by a person: the newest is an early one while it's ahead.
    pub on: bool,
}

impl Early {
    /// `kind`'s, for the box at `home`. None where there's no build for this computer.
    pub(crate) fn here(home: &Path, kind: AgentKind, tags: &'static [&'static str], build: Option<Build>) -> Option<Self> {
        Some(Self {
            home: home.to_owned(),
            kind,
            tags,
            build: build?,
            on: EarlyVersions::of(home).has(kind),
        })
    }
}

/// What Kuvo runs of an agent: the early version a person took here, else `own`, the computer's.
pub fn in_use(home: &Path, program: &str, own: Executable, env: &Environment) -> Executable {
    store::early(home, program)
        .and_then(|(_, early)| kuvo_os::platform::which(early.as_os_str(), env, &[]))
        .unwrap_or(own)
}

/// Whether an agent started here may update itself: as Settings › Updates says, but never one on
/// an early version, which is a copy of Kuvo's own.
pub(crate) fn may_update_itself(home: &Path, program: &str) -> bool {
    notices::agents_update_themselves(home) && store::early(home, program).is_none()
}

/// Which version an update goes to.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Target {
    /// The newest a person gets here.
    Newest,
    /// The newest early one, once: early versions aren't turned on.
    Early,
    /// Back from an early one to the computer's own program.
    Normal,
}

#[derive(Clone, Debug)]
pub struct Native {
    pub args: Vec<String>,
    /// What paths of its own installer's have: `/.codex/`.
    pub markers: Vec<String>,
    /// The npm dist-tag its updater follows, when not `latest`.
    pub dist_tag: Option<String>,
}

impl Native {
    fn is_native(&self, path: &Path) -> bool {
        let path = path.to_string_lossy();
        self.markers
            .iter()
            .any(|marker| path.contains(marker.as_str()))
    }
}

fn with_api_status(definition: &Definition, folder: &Path, stamp: &FileStamp, mut value: Maintenance) -> Maintenance {
    // The launch gate's isolated HTTP result is separate from the ordinary
    // version/installer cache. A failed check is visible in Accounts but a
    // later launch can retry it without needing a special version hold.
    if opencode::is_computer(definition) && value.compatibility.is_none()
        && std::fs::read(check_file(&folder.join("api-failure"), &definition.executable)).ok()
            .and_then(|bytes| serde_json::from_slice::<FileStamp>(&bytes).ok()).as_ref() == Some(stamp)
    {
        value.compatibility = Some("OpenCode didn’t pass its compatibility check. Check for updates in Settings › Updates.".into());
    }
    value
}

/// What you have, the newest, and how to update.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Maintenance {
    /// The version Kuvo uses.
    pub installed: Option<String>,
    pub latest: Option<String>,
    /// What updating runs; none when it's yours to do.
    pub command: Option<Vec<String>>,
    /// That command as you'd type it.
    pub shown: Option<String>,
    pub env: Vec<(String, String)>,
    /// A program was found, but cannot provide the required capabilities.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compatibility: Option<String>,
    /// Its installer (or npm) couldn't be asked for the newest: `latest` is what was known before.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unconfirmed: bool,
    /// The newest early version, as last read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub early: Option<String>,
    /// `installed` is an early version, a copy of Kuvo's own.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub on_early: bool,
    /// The computer's own version, while Kuvo is on an early one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub normal: Option<String>,
    /// `latest` is an early version, which Kuvo downloads itself.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub takes_early: bool,
    /// This reading let the early version go: the computer's own had reached it.
    #[serde(skip)]
    pub left_early: bool,
}

/// How a program's newest version is read.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Newest {
    /// As kept, for up to four hours.
    Kept,
    /// Read again, as its installer knows it.
    Read,
    /// A person asked: its installer also asks its maker (Homebrew keeps a list of its own, which
    /// otherwise says what was newest when it last updated that).
    Asked,
}

impl Maintenance {
    /// A newer version than yours.
    pub fn needs_update(&self) -> bool {
        self.is_outdated() || self.compatibility.is_some()
    }

    pub fn is_outdated(&self) -> bool {
        matches!((&self.installed, &self.latest), (Some(installed), Some(latest))
            if compare_versions(installed, latest).is_lt())
    }

    /// The early version that's the only newer one: offered by itself, never as an update.
    pub fn only_early(&self) -> Option<&str> {
        let newer = |version: &str, than: &Option<String>| than.as_deref().is_some_and(|than| compare_versions(version, than).is_gt());
        self.early.as_deref().filter(|early| !self.is_outdated() && newer(early, &self.installed) && newer(early, &self.latest))
    }
}

/// `value`, read of the computer's own program, as Kuvo uses it: on the early version a person
/// took, until the computer's own reaches it, and with the newest early one as the newest where
/// they're on.
async fn as_used(definition: &Definition, mut value: Maintenance) -> Maintenance {
    let Some(early) = &definition.early else { return value };
    if let Some((version, _)) = store::early(&early.home, early.kind.name()) {
        value.left_early = reached(&value, &version) && leave_early(definition, early, &version).await.is_ok();
        if !value.left_early {
            value.normal = value.installed.replace(version);
            value.on_early = true;
        }
    }
    let ahead = value.early.clone().filter(|version| {
        early.on && value.latest.as_deref().is_none_or(|latest| compare_versions(version, latest).is_gt())
    });
    if let Some(version) = ahead {
        value.latest = Some(version);
        value.takes_early = true;
        (value.command, value.shown, value.env) = (None, None, Vec::new());
    }
    value
}

/// The computer's own program is as new as the early version.
fn reached(value: &Maintenance, early: &str) -> bool {
    value.installed.as_deref().is_some_and(|own| compare_versions(own, early).is_ge())
}

async fn leave_early(definition: &Definition, early: &Early, version: &str) -> io::Result<()> {
    let (home, program, version) = (early.home.clone(), early.kind.name(), version.to_owned());
    let (executable, npm_package) = (definition.executable.clone(), definition.npm_package.clone());
    tokio::task::spawn_blocking(move || store::leave_early(&home, program, &version, &executable, npm_package.as_deref()))
        .await
        .map_err(io::Error::other)?
}

/// The newest early version, and whether it could be asked for. It is only where it matters:
/// they're on, one is in use, or a person asked. Otherwise it's `kept`.
async fn newest_early(definition: &Definition, newest: Newest, kept: Option<String>) -> (Option<String>, bool) {
    let (Some(early), Some(package)) = (&definition.early, &definition.npm_package) else { return (None, true) };
    if !early.on && newest != Newest::Asked && store::early(&early.home, early.kind.name()).is_none() {
        return (kept, true);
    }
    let asked = early.tags.iter().map(|tag| npm_latest(package, newest != Newest::Kept, Some(tag)));
    let (mut found, mut answered) = (None::<String>, true);
    for said in futures_util::future::join_all(asked).await {
        answered &= said.is_ok();
        let version = said.unwrap_or_else(|last| last);
        if let Some(version) = version
            && found.as_deref().is_none_or(|before| compare_versions(&version, before).is_gt())
        {
            found = Some(version);
        }
    }
    (if answered { found } else { found.or(kept) }, answered)
}

/// How an update went.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct UpdateResult {
    pub updated: bool,
    /// The newest version the updater knew about when it started.
    pub target: Option<String>,
    pub version: Option<String>,
    /// What went wrong, with the program’s bounded, redacted output.
    pub message: Option<String>,
    /// What went wrong in Kuvo's own sentence, without anything the program printed: what can be
    /// shown to the person (`message` may hold their folders or keys).
    pub reason: Option<String>,
}

impl UpdateResult {
    /// Failed for a reason Kuvo words itself: the message is that sentence alone.
    fn failed(reason: impl Into<String>) -> Self {
        let reason = reason.into();
        Self {
            message: Some(reason.clone()),
            reason: Some(reason),
            ..Self::default()
        }
    }

    /// Failed, as `sentence` says and then what the program printed.
    fn left_as_it_was(sentence: String, output: &str, version: Option<String>, target: Option<String>) -> Self {
        let message = if output.is_empty() { sentence.clone() } else { format!("{sentence}\n\n{output}") };
        Self { updated: false, version, target, message: Some(message), reason: Some(sentence) }
    }
}

fn lock<T>(plain: &Plain<T>) -> std::sync::MutexGuard<'_, T> {
    plain.lock().unwrap_or_else(|error| error.into_inner())
}

use kuvo_store::now_ms_u64 as now_ms;

/// What each program was found to be, and npm's newest, kept a while.
#[derive(Default)]
struct Known {
    newest: HashMap<String, (Instant, Option<String>)>,
    /// One installed Codex and its staged copy have the same stage key.
    codex: Option<(String, Arc<tokio::sync::OnceCell<String>>)>,
}

fn known() -> &'static Plain<Known> {
    static KNOWN: OnceLock<Plain<Known>> = OnceLock::new();
    KNOWN.get_or_init(Plain::default)
}

/// The actual installed file, including the target of a symlink. A replacement or modification
/// invalidates what `--version` said, even for a request within the update-check interval.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct FileStamp {
    path: PathBuf,
    changed: SystemTime,
    size: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    companion: Option<Box<FileStamp>>,
}

pub(crate) fn file_stamp(path: &Path) -> Option<FileStamp> {
    let path = std::fs::canonicalize(path).ok()?;
    let metadata = std::fs::metadata(&path).ok()?;
    let companion = opencode::windows_shim_target(&path).and_then(|target| file_stamp(&target)).map(Box::new);
    Some(FileStamp {
        path,
        changed: metadata.modified().ok()?,
        size: metadata.len(),
        companion,
    })
}

// Revision 2 retires cached compatibility warnings that only said to update.
const PROBE_REVISION: u8 = 2;

#[derive(Serialize, Deserialize)]
struct Checked {
    #[serde(default)]
    probe_revision: u8,
    file: FileStamp,
    /// Which staged copy can use this version when deciding Codex's launch arguments.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    stage_key: Option<String>,
    at: u64,
    value: Maintenance,
    #[serde(default)]
    retry_probe: bool,
    /// How many times in a row it was asked for its version and didn't say.
    #[serde(default)]
    unsaid: u32,
}

impl Checked {
    /// How long it still counts. That it didn't answer isn't an answer, so that's asked again soon.
    fn counts_for(&self) -> Duration {
        let whole = match (&self.value.installed, self.unsaid) {
            (Some(_), _) => CHECKED_FOR,
            // (Kept by a box from before these were counted.)
            (None, 0) => Duration::ZERO,
            (None, times) => UNSAID_FOR.get(times as usize - 1).copied().unwrap_or(CHECKED_FOR),
        };
        whole.saturating_sub(Duration::from_millis(now_ms().saturating_sub(self.at)))
    }
}

async fn stage_key(definition: &Definition) -> Option<String> {
    if definition.npm_package.as_deref() != Some("@openai/codex") {
        return None;
    }
    let source = definition.executable.clone();
    tokio::task::spawn_blocking(move || store::codex_key(&source)).await.ok()?
}

/// Starting a server can race the first background check, or finish before it
/// starts. Share just the local read, without waiting for the registry. Keep only
/// the last stage and let the next caller retry a failed read.
pub(crate) async fn codex_version(key: &str, read: impl Future<Output = Option<String>>) -> Option<String> {
    let cell = {
        let mut known = lock(known());
        match &known.codex {
            Some((same, cell)) if same == key => cell.clone(),
            _ => {
                let cell = Arc::new(tokio::sync::OnceCell::new());
                known.codex = Some((key.to_owned(), cell.clone()));
                cell
            }
        }
    };
    cell.get_or_try_init(|| async { read.await.ok_or(()) }).await.ok().cloned()
}

/// One file per executable, kept across resident restarts. A path is local to this computer.
fn check_file(folder: &Path, executable: &Path) -> PathBuf {
    use sha2::{Digest, Sha256};
    folder.join(format!(
        "{}.json",
        hex::encode(Sha256::digest(executable.as_os_str().as_encoded_bytes()))
    ))
}

/// What was found of the program at `stamp`, none where it's another one now.
fn kept_check(file: &Path, stamp: &FileStamp) -> Option<Checked> {
    serde_json::from_slice::<Checked>(&std::fs::read(file).ok()?).ok()
        .filter(|before| before.file == *stamp && before.probe_revision == PROBE_REVISION)
}

/// An already-read executable version, without starting the program or checking its maker.
pub fn kept_installed_version(executable: &Path, folder: &Path) -> Option<String> {
    if let Some(early) = store::early_version_at(executable) {
        return Some(early);
    }
    let stamp = file_stamp(executable)?;
    [check_file(folder, executable), check_file(&folder.join("launch"), executable)].into_iter()
        .find_map(|file| kept_check(&file, &stamp)?.value.installed)
}
/// What you have, the newest, and how to update. The installed version is read only when its
/// file changes. Remote checks are every four hours, or when the agents page explicitly asks for fresh data.
pub async fn maintenance(definition: &Definition, newest: Newest, folder: &Path) -> Maintenance {
    let file = check_file(folder, &definition.executable);
    let gate = one_at_a_time(&format!("maintenance:{}", file.display()));
    let _gate = gate.lock().await;
    let Some(stamp) = file_stamp(&definition.executable) else {
        return Maintenance::default();
    };
    let key = stage_key(definition).await;
    let same = kept_check(&file, &stamp).filter(|before| before.stage_key == key);
    let same = same.as_ref();
    if newest == Newest::Kept
        && let Some(before) = same
        && !before.value.unconfirmed
        && !before.counts_for().is_zero()
    {
        return as_used(definition, with_api_status(definition, folder, &stamp, before.value.clone())).await;
    }
    let computer_opencode = opencode::is_computer(definition);
    let installed = async {
        // (One that didn't say its version may have been too busy to: it's asked again.)
        if let Some(before) = same.filter(|before| before.value.installed.is_some()) {
            return before.value.installed.clone();
        }
        if let Some(stage) = &key {
            return codex_version(stage, async {
                let version = installed_version(&definition.executable).await?;
                // An update during the read mustn't give a running older copy the new version.
                (stage_key(definition).await.as_ref() == Some(stage)).then_some(version)
            }).await;
        }
        installed_version(&definition.executable).await
    };
    let (installed, updater) = tokio::join!(installed, resolve_updater(definition, newest));
    // Homebrew's own newest, or none known: npm's may not have reached it.
    let before = || same.and_then(|before| before.value.latest.clone());
    let (latest, unconfirmed) = match (&updater.homebrew, &updater.latest, &definition.npm_package) {
        (true, latest, _) if updater.unconfirmed => (latest.clone().or_else(before), true),
        (true, latest, _) => (latest.clone(), false),
        (false, Some(latest), _) => (Some(latest.clone()), false),
        (false, None, Some(package)) => {
            match npm_latest(package, newest != Newest::Kept, updater.dist_tag.as_deref()).await {
                Ok(latest) => (latest, false),
                Err(kept) => (kept.or_else(before), true),
            }
        }
        _ => (None, false),
    };
    let (early, answered) = newest_early(definition, newest, same.and_then(|before| before.value.early.clone())).await;
    let (compatibility, retry_probe) = if computer_opencode {
        if let Some(before) = same.filter(|before| !before.retry_probe) {
            (before.value.compatibility.clone(), false)
        } else {
            opencode::compatibility(&definition.executable, installed.as_deref(), folder).await
        }
    } else {
        (None, false)
    };
    // OpenCode's v1 updater does not cross the major version without explicit consent.
    let updater = if computer_opencode {
        opencode::upgrade_from_v1(definition, installed.as_deref(), updater)
    } else {
        updater
    };
    let value = Maintenance {
        installed,
        latest,
        command: updater.command,
        shown: updater.shown,
        env: updater.env,
        compatibility,
        unconfirmed: unconfirmed || !answered,
        early,
        ..Maintenance::default()
    };
    let unsaid = if value.installed.is_some() { 0 } else { same.map_or(0, |before| before.unsaid).saturating_add(1) };
    // If an installer raced this check, a later request must read the new executable.
    if file_stamp(&definition.executable).as_ref() == Some(&stamp) && stage_key(definition).await == key {
        if let Ok(bytes) = serde_json::to_vec(&Checked {
            probe_revision: PROBE_REVISION,
            file: stamp.clone(),
            stage_key: key,
            at: now_ms(),
            value: value.clone(),
            retry_probe,
            unsaid,
        }) {
            let _ = tokio::task::spawn_blocking(move || files::write_atomic(&file, &bytes)).await;
        }
    }
    as_used(definition, with_api_status(definition, folder, &stamp, value)).await
}

/// The last check of the program as it is now, however old. It isn't started and nobody's asked.
pub(crate) async fn known_maintenance(definition: &Definition, folder: &Path) -> Option<Maintenance> {
    let stamp = file_stamp(&definition.executable)?;
    let kept = kept_check(&check_file(folder, &definition.executable), &stamp)?;
    // (Leaving an early version changes what runs, so that's for a check to do.)
    if definition.early.as_ref().and_then(|early| store::early(&early.home, early.kind.name())).is_some_and(|(early, _)| reached(&kept.value, &early)) {
        return None;
    }
    Some(as_used(definition, with_api_status(definition, folder, &stamp, kept.value)).await)
}

/// What a program says it is (`--version`).
pub async fn installed_version(executable: &Path) -> Option<String> {
    let ran = run(
        executable,
        &["--version".into()],
        &[],
        None,
        Duration::from_secs(15),
    )
    .await?;
    ran.success.then(|| version_in(&format!("{} {}", ran.stdout, ran.stderr))).flatten()
}

/// The newest release on npm (on a dist-tag: a channel), none where npm has no such package. An
/// error where npm couldn't say, with what it last said.
async fn npm_latest(package: &str, fresh: bool, tag: Option<&str>) -> Result<Option<String>, Option<String>> {
    let tag = tag.unwrap_or("latest");
    let key = format!("{package}@{tag}");
    let kept = lock(known()).newest.get(&key).cloned();
    if !fresh
        && let Some((at, value)) = &kept
        && at.elapsed() < NEWEST_FOR
    {
        return Ok(value.clone());
    }
    // (Tests name a registry of their own.)
    let registry = std::env::var("KUVO_TEST_NPM_REGISTRY")
        .ok()
        .filter(|registry| !registry.is_empty())
        .unwrap_or_else(|| "https://registry.npmjs.org".into());
    let url = format!(
        "{}/{}/{tag}",
        registry.trim_end_matches('/'),
        package.replace('/', "%2F")
    );
    let read = async {
        let response = reqwest::Client::new()
            .get(url)
            .timeout(Duration::from_secs(10))
            .send()
            .await
            .ok()?;
        if response.status() == reqwest::StatusCode::NOT_FOUND {
            return Some(None);
        }
        let response = response.error_for_status().ok()?;
        let body: serde_json::Value = response.json().await.ok()?;
        // (It names a folder in Kuvo's store: only what a version is written with.)
        Some(body["version"].as_str().filter(|version| versions::is_written_plainly(version)).map(str::to_owned))
    };
    match read.await {
        Some(value) => {
            lock(known())
                .newest
                .insert(key, (Instant::now(), value.clone()));
            Ok(value)
        }
        None => Err(kept.and_then(|(_, value)| value)),
    }
}

/// How a program is updated, as found from where it really is.
#[derive(Default)]
struct Updater {
    command: Option<Vec<String>>,
    shown: Option<String>,
    env: Vec<(String, String)>,
    /// What that installer can deliver, when it isn't npm's newest (Homebrew trails it).
    latest: Option<String>,
    homebrew: bool,
    /// Homebrew couldn't be asked for its newest.
    unconfirmed: bool,
    dist_tag: Option<String>,
}

async fn resolve_updater(definition: &Definition, newest: Newest) -> Updater {
    let executable = &definition.executable;
    let real = std::fs::canonicalize(executable).unwrap_or_else(|_| executable.clone());
    let name = shown_name(executable);
    let native = definition.native.as_ref().map(|native| Updater {
        command: Some(
            std::iter::once(executable.to_string_lossy().into_owned())
                .chain(native.args.iter().cloned())
                .collect(),
        ),
        shown: Some(
            std::iter::once(name.clone())
                .chain(native.args.iter().cloned())
                .collect::<Vec<_>>()
                .join(" "),
        ),
        dist_tag: native.dist_tag.clone(),
        ..Updater::default()
    });
    if let Some(found) = &definition.native
        && (found.is_native(&real) || (!opencode::is_computer(definition) && found.is_native(executable)))
    {
        return native.unwrap_or_default();
    }
    // npm names the package, so it outranks a Homebrew keg the path passes through.
    if let Some(package) = &definition.npm_package
        && let Some(prefix) = npm_global_prefix(&real.to_string_lossy(), package)
            .or_else(|| opencode::windows_npm_prefix(definition, package))
    {
        let prefix = PathBuf::from(prefix);
        let own = if cfg!(windows) { prefix.join("npm.cmd") } else { prefix.join("bin").join("npm") };
        let npm = if own.exists() {
            own.to_string_lossy().into_owned()
        } else {
            "npm".into()
        };
        let path = crate::login_path::environment()
            .get(std::ffi::OsStr::new("PATH"))
            .map(|path| path.to_string_lossy().into_owned())
            .unwrap_or_default();
        return Updater {
            command: Some(vec![
                npm,
                "install".into(),
                "-g".into(),
                "--prefix".into(),
                prefix.to_string_lossy().into_owned(),
                format!("--allow-scripts={package}"),
                format!("{package}@latest"),
            ]),
            shown: Some(format!("npm install -g {package}@latest")),
            // That npm's own Node first.
            env: vec![(
                "PATH".into(),
                if cfg!(windows) {
                    format!("{};{path}", prefix.display())
                } else {
                    format!("{}:{path}", prefix.join("bin").display())
                },
            )],
            ..Updater::default()
        };
    }
    if let Some(keg) = homebrew_keg(&real.to_string_lossy())
        && !keg.name.eq_ignore_ascii_case("mise")
    {
        if let Some(updater) = homebrew(&keg, newest == Newest::Asked).await { return updater; }
        if opencode::is_computer(definition) { return Updater::default(); }
    }
    // A global v1 npm install has an explicit major-upgrade command. It knows
    // how to transition its old package to the new one without two competing shims.
    if opencode::is_computer(definition)
        && (npm_global_prefix(&real.to_string_lossy(), "opencode-ai").is_some()
            || opencode::windows_npm_prefix(definition, "opencode-ai").is_some())
    {
        return native.unwrap_or_default();
    }
    if someone_elses(&real) {
        return Updater::default();
    }
    native.unwrap_or_default()
}

/// Under someone else's node_modules (a project's) or a version manager's (mise): yours to
/// update. Told by the path's folders, not its text.
fn someone_elses(path: &Path) -> bool {
    path.components().any(|part| {
        matches!(part, std::path::Component::Normal(name) if name == "node_modules" || name == "mise")
    })
}

/// A program's name as you'd type it: `codex`, also where Windows found `codex.CMD`.
fn shown_name(executable: &Path) -> String {
    let runs = executable.extension().is_some_and(|extension| {
        ["exe", "cmd", "bat"]
            .iter()
            .any(|known| extension.eq_ignore_ascii_case(known))
    });
    let name = if runs {
        executable.file_stem()
    } else {
        executable.file_name()
    };
    name.map_or_else(String::new, |name| name.to_string_lossy().into_owned())
}

/// The Homebrew that owns `keg`, its upgrade and the newest it has.
async fn homebrew(keg: &versions::Keg, ask: bool) -> Option<Updater> {
    let own = Path::new(&keg.prefix).join("bin").join("brew");
    let brew = if own.exists() { own } else { which("brew")? };
    let said = run(
        &brew,
        &["--prefix".into()],
        &[],
        None,
        Duration::from_secs(15),
    )
    .await?;
    let said = said.stdout.trim().to_owned();
    let prefix =
        std::fs::canonicalize(&said).map_or(said, |path| path.to_string_lossy().into_owned());
    if prefix != keg.prefix {
        return None;
    }
    let cask = keg.cask;
    let mut args: Vec<OsString> = vec!["info".into(), "--json=v2".into()];
    if cask {
        args.push("--cask".into());
    }
    args.push(keg.name.clone().into());
    let env = [("HOMEBREW_NO_AUTO_UPDATE".to_owned(), "1".to_owned())];
    // `brew info` says what Homebrew's own list has: only updating that list asks for the newest.
    let asked = !ask
        || run(&brew, &["update".into(), "--quiet".into()], &[], None, Duration::from_secs(60)).await.is_some_and(|ran| ran.success);
    let info = run(&brew, &args, &env, None, Duration::from_secs(30)).await;
    let mut command = vec![brew.to_string_lossy().into_owned(), "upgrade".into()];
    if cask {
        command.push("--cask".into());
    }
    command.push(keg.name.clone());
    Some(Updater {
        command: Some(command),
        shown: Some(format!(
            "brew upgrade {}{}",
            if cask { "--cask " } else { "" },
            keg.name
        )),
        unconfirmed: !asked || info.as_ref().is_none_or(|info| !info.success),
        latest: info.and_then(|info| versions::homebrew_latest(&info.stdout, cask)),
        homebrew: true,
        ..Updater::default()
    })
}

fn which(name: &str) -> Option<PathBuf> {
    let env: kuvo_os::platform::Environment = crate::login_path::environment();
    kuvo_os::platform::which(name.as_ref(), &env, &[]).map(|found| found.path().to_owned())
}

/// What a program printed.
pub(crate) struct Ran {
    pub success: bool,
    /// It took longer than it may, or stood still, and was stopped.
    timed_out: bool,
    pub stdout: String,
    stderr: String,
}

impl Ran {
    /// Why it failed (none: it didn't).
    fn why(&self) -> Option<Why> {
        match (self.success, self.timed_out) {
            (true, _) => None,
            (_, true) => Some(Why::Stalled),
            _ => Some(Why::printed(&versions::plain(&format!("{}\n{}", self.stderr, self.stdout)))),
        }
    }
}

/// How long a program may run.
enum Limit {
    Within(Duration),
    Starting(&'static str),
    /// An installer: as long as it gets on, by what all it started does. Its process is told.
    WhileItMoves(Started),
}

/// Runs `program` as a group of its own, at most `timeout` (then its group is stopped). None when
/// it couldn't start.
async fn run(
    program: &Path,
    args: &[OsString],
    env: &[(String, String)],
    cwd: Option<&Path>,
    timeout: Duration,
) -> Option<Ran> {
    run_until(program, args, with(env), cwd, Limit::Within(timeout), CancellationToken::new()).await
}

/// The environment programs run in here, with `env` over it.
fn with(env: &[(String, String)]) -> kuvo_os::platform::Environment {
    let mut environment: kuvo_os::platform::Environment = crate::login_path::environment();
    // COMPAT(2027-03-11): Older keepers use the OpenCode binary as Bun for their own scripts.
    // A computer-owned agent must run as itself, even inside that resident.
    // Goes when all supported peers, clients and rollback releases use the replacement.
    environment.retain(|name, _| !["BUN_BE_BUN", "BUN_RUNTIME_TRANSPILER_CACHE_PATH"]
        .iter().any(|key| name.eq_ignore_ascii_case(std::ffi::OsStr::new(key))));
    for (name, value) in env {
        if cfg!(windows) {
            environment.retain(|key, _| !key.eq_ignore_ascii_case(std::ffi::OsStr::new(name)));
        }
        environment.insert(name.into(), value.into());
    }
    environment
}

/// The same, stopped with all it started once `cancel` is, or once nobody waits for this answer.
async fn run_until(
    program: &Path,
    args: &[OsString],
    environment: kuvo_os::platform::Environment,
    cwd: Option<&Path>,
    limit: Limit,
    cancel: CancellationToken,
) -> Option<Ran> {
    // (A bare name, `npm`, as your PATH finds it.)
    let executable = kuvo_os::platform::which(program.as_os_str(), &environment, &[])?;
    let mut spawn = Spawn::new(program, environment);
    spawn.priority = kuvo_os::process::background();
    spawn.executable = executable;
    spawn.args = args.to_vec();
    spawn.cwd = cwd.map(Path::to_path_buf);
    spawn.stdout = Stdio::Pipe;
    spawn.stderr = Stdio::Pipe;
    tokio::select! {
        () = kuvo_os::process::wait_for_background_memory() => {}
        () = cancel.cancelled() => return None,
    }
    // (An installer can take long: a thread of its own, not one of the runtime's few.)
    let stop = cancel.child_token();
    let _left = stop.clone().drop_guard();
    kuvo_os::threads::own_thread("kuvo-run", move || {
        let mut child = spawn.spawn().ok()?;
        let printed = Arc::new(AtomicU64::new(0));
        let read = |pipe: Option<io::PipeReader>| {
            let printed = printed.clone();
            std::thread::spawn(move || {
                let mut text = String::new();
                if let Some(mut pipe) = pipe {
                    // Keep the installer's last lines, and drain the rest without
                    // allowing an unfamiliar executable to allocate unbounded output.
                    const LIMIT: usize = 256 * 1024;
                    let mut bytes = Vec::new();
                    let mut chunk = [0u8; 8192];
                    while let Ok(read) = pipe.read(&mut chunk) {
                        if read == 0 { break; }
                        printed.fetch_add(read as u64, Ordering::Relaxed);
                        let excess = (bytes.len() + read).saturating_sub(LIMIT);
                        if excess > 0 { bytes.drain(..excess); }
                        bytes.extend_from_slice(&chunk[..read]);
                    }
                    text = String::from_utf8_lossy(&bytes).into_owned();
                }
                text
            })
        };
        let (stdout, stderr) = (read(child.stdout.take()), read(child.stderr.take()));
        if let Limit::WhileItMoves(told) = &limit {
            told(child.identity());
        }
        let started = Instant::now();
        let mut moving = Moving::new(match &limit {
            Limit::Starting(_) => crate::moving::startup_idle(),
            _ => stands_still(),
        });
        while !child.has_exited().unwrap_or(true) && !stop.is_cancelled() {
            let over = match &limit {
                Limit::Within(limit) => started.elapsed() >= *limit,
                Limit::Starting(step) => {
                    let stalled = started.elapsed() >= crate::turn_runtime::TURN_START
                        || moving.stands_still(&child, printed.load(Ordering::Relaxed));
                    if stalled { eprintln!("OpenCode timed out during {step}"); }
                    stalled
                }
                Limit::WhileItMoves(_) => moving.stands_still(&child, printed.load(Ordering::Relaxed)),
            };
            if over { break; }
            std::thread::sleep(Duration::from_millis(50));
        }
        let timed_out = !child.has_exited().unwrap_or(false);
        let success = child.stop(Duration::from_secs(3), |_| {}).is_ok_and(|status| status.success()) && !timed_out;
        Some(Ran {
            success,
            timed_out,
            stdout: stdout.join().unwrap_or_default(),
            stderr: stderr.join().unwrap_or_default(),
        })
    })
    .await
    .ok()
    .flatten()
}

/// Retry only a reported download stall. A timeout of the entire installer
/// could be in the middle of a switch, and is never a reason to run it again.
fn download_stalled(ran: &Ran) -> bool {
    !ran.success && !ran.timed_out && [&ran.stdout, &ran.stderr].iter().any(|text| {
        let plain = versions::plain(text).to_ascii_lowercase();
        plain.contains("stalltimeouterror") || plain.contains("download stalled")
    })
}

fn update_output(ran: &Ran) -> String {
    let text = versions::plain(&format!("{}\n{}", ran.stderr, ran.stdout));
    // (A progress bar writes over its own line: only how it stood last.)
    let text = text.lines().map(|line| line.trim_end_matches('\r').rsplit('\r').next().unwrap_or_default()).collect::<Vec<_>>().join("\n");
    crate::claude::diagnostic::redact(text.trim())
}

/// One update at a time for each program, by its name.
fn one_at_a_time(name: &str) -> Arc<tokio::sync::Mutex<()>> {
    static RUNNING: OnceLock<Plain<HashMap<String, Arc<tokio::sync::Mutex<()>>>>> = OnceLock::new();
    lock(RUNNING.get_or_init(Plain::default))
        .entry(name.to_owned())
        .or_default()
        .clone()
}

/// Runs the update without waiting for running turns, stages the new version side by side, and
/// says whether the version changed.
pub async fn update(
    definition: &Definition,
    home_root: &Path,
    program: &str,
    temporary: &Path,
    target: Target,
) -> UpdateResult {
    let one = one_at_a_time(&definition.name);
    let _one = one.lock().await;
    if target == Target::Normal {
        return go_back(definition).await;
    }
    let folder = home_root.join("run/agents/program-cache");
    let before = maintenance(definition, Newest::Asked, &folder).await;
    if target == Target::Early || before.takes_early {
        return take_early(definition, before, temporary).await;
    }
    let Some(command) = before.command.clone().filter(|command| !command.is_empty()) else {
        return UpdateResult {
            version: before.installed,
            target: before.latest,
            ..UpdateResult::failed(if opencode::is_computer(definition) {
                "Kuvo couldn’t find an updater for this copy of OpenCode. Use its package manager, then refresh Accounts.".into()
            } else {
                format!("Update {} the way you installed it.", definition.name)
            })
        };
    };
    let args: Vec<OsString> = command[1..].iter().map(OsString::from).collect();
    // (Run where Kuvo keeps its scratch, as you'd run it: none of your projects.)
    let _ = files::private_folder(temporary);
    let original = file_stamp(&definition.executable);
    let attempt = || run_until(Path::new(&command[0]), &args, with(&before.env), Some(temporary), Limit::WhileItMoves(Told::default().started), CancellationToken::new());
    let mut ran = attempt().await;
    // Keep both attempts inside the same program lock and one Updating
    // state. Never remove or replace the installed program to retry.
    if ran.as_ref().is_some_and(download_stalled)
        && original.is_some() && file_stamp(&definition.executable) == original
    {
        ran = attempt().await;
    }
    // Keep the diagnostic even if the next probe finds an incompatible
    // OpenCode, as when upgrading from v1 failed during the download.
    let failure = |reason: String, version| {
        let output = ran.as_ref().map(update_output).unwrap_or_default();
        let known = ran.as_ref().and_then(|ran| ran.why()?.update_words(&definition.name));
        let summary = if let Some(known) = known {
            known
        } else if opencode::is_computer(definition) {
            match ran.as_ref() {
                None => "The OpenCode updater couldn’t start. Check its installation and try again.".into(),
                Some(ran) if !ran.success => {
                    let text = output.to_ascii_lowercase();
                    if text.contains("permission denied") || text.contains("eacces") {
                        "The OpenCode updater was denied permission. Install OpenCode for your user account and refresh Accounts.".into()
                    } else {
                        "The OpenCode updater reported an error. Open Details to see what happened, then try again.".into()
                    }
                }
                _ if output.is_empty() => format!("{reason} Refresh Accounts and try again."),
                _ => format!("{reason} Open Details and try again."),
            }
        } else {
            reason
        };
        UpdateResult::left_as_it_was(summary, &output, version, before.latest.clone())
    };
    // The owning installer can replace the PATH entry, rather than just its target.
    let refreshed;
    let definition = if opencode::is_computer(definition) {
        crate::login_path::refresh(home_root).await;
        refreshed = opencode::definition(home_root);
        let Some(found) = refreshed.as_ref() else {
            return failure("OpenCode isn't on PATH after the update.".into(), None);
        };
        found
    } else {
        definition
    };
    let stamp = file_stamp(&definition.executable);
    let after = maintenance(definition, Newest::Read, &folder).await;
    // (Kuvo's own sentences: `opencode::compatibility`.)
    if let Some(sentence) = after.compatibility {
        return failure(sentence, after.installed);
    }
    let changed = after.installed.is_some() && after.installed != before.installed;
    if opencode::is_computer(definition) {
        let Some(stamp) = stamp else { return failure("OpenCode disappeared during the update.".into(), None); };
        let root = home_root.to_owned();
        let found = definition.clone();
        let staged = tokio::task::spawn_blocking(move || store::stage_checked(&root, "opencode", &found.executable, found.npm_package.as_deref(), &stamp)).await;
        if !matches!(staged, Ok(Ok(_))) {
            return failure("OpenCode changed during the check or couldn't be prepared. Try again.".into(), after.installed);
        }
    } else if changed {
        let root = home_root.to_owned();
        let name = program.to_owned();
        let executable = definition.executable.clone();
        let npm_package = definition.npm_package.clone();
        let _ = tokio::task::spawn_blocking(move || {
            store::stage_current(&root, &name, &executable, npm_package.as_deref())
        })
        .await;
    }
    // Unchanged, it's up to date only if the newest is known to be what it has. Where its
    // installer never says which is newest, its own updater finding nothing is all there is to know.
    let never_said = ran.as_ref().is_some_and(|ran| ran.success)
        && after.latest.is_none() && before.latest.is_none() && !after.unconfirmed && !before.unconfirmed;
    if changed || (after.installed.is_some() && !after.is_outdated() && (after.latest.is_some() || never_said)) {
        return UpdateResult {
            updated: changed,
            version: after.installed,
            target: before.latest,
            message: None,
            reason: None,
        };
    }
    let still = after.installed.as_deref().unwrap_or("the same version");
    let shown = before.shown.as_deref().unwrap_or_default();
    failure(format!("{} is still {still} after “{shown}”.", definition.name), after.installed)
}

/// Downloads the newest early version into Kuvo's store, where it's the one in use from then on.
async fn take_early(definition: &Definition, before: Maintenance, temporary: &Path) -> UpdateResult {
    let Some((early, version)) = definition.early.as_ref().zip(before.early) else {
        return UpdateResult {
            version: before.installed,
            ..UpdateResult::failed(format!("Kuvo couldn’t find an early version of {}. Check for updates, then try again.", definition.name))
        };
    };
    // (It's there already, or the normal one passed it meanwhile.)
    if before.installed.as_deref().is_some_and(|installed| compare_versions(installed, &version).is_ge()) {
        return UpdateResult { version: before.installed, target: before.latest, ..UpdateResult::default() };
    }
    let taken = async {
        files::private_folder(temporary)?;
        let unpacked = releases::unpacked(&early.build, &version, temporary).await?;
        let (early, version) = (early.clone(), version.clone());
        tokio::task::spawn_blocking(move || {
            // (Taken out of Kuvo while it was downloaded.)
            if Removed::at(&early.home.join("agents")).has(early.kind) {
                return Err(io::Error::other("The agent was removed."));
            }
            store::take_early(&early.home, early.kind.name(), &version, &early.build.entry, |folder| {
                store::move_into(&unpacked.path().join(releases::PROGRAM), folder)
            })
        })
        .await
        .map_err(io::Error::other)?
    };
    if let Err(error) = taken.await {
        let unreachable = error.get_ref().and_then(|source| source.downcast_ref::<reqwest::Error>()).is_some_and(|error| !error.is_decode());
        let sentence = match error.kind() {
            io::ErrorKind::StorageFull => format!("There’s no room for {version}. Free some space, then try again."),
            io::ErrorKind::InvalidData => format!("{version} didn’t pass its check after the download. Try again later."),
            _ if unreachable => format!("{version} couldn’t be downloaded. Check the connection, then try again."),
            _ => format!("{version} couldn’t be set up. Try again."),
        };
        let output = crate::claude::diagnostic::redact(&error.to_string());
        return UpdateResult::left_as_it_was(sentence, &output, before.installed, Some(version));
    }
    UpdateResult { updated: true, target: Some(version.clone()), version: Some(version), ..UpdateResult::default() }
}

/// Lets the early version go: Kuvo is on the computer's own program again, with nothing asked of
/// the internet.
async fn go_back(definition: &Definition) -> UpdateResult {
    let Some(early) = &definition.early else {
        return UpdateResult::failed(format!("{} has no early versions here.", definition.name));
    };
    let version = installed_version(&definition.executable).await;
    let Some((was, _)) = store::early(&early.home, early.kind.name()) else {
        return UpdateResult { target: version.clone(), version, ..UpdateResult::default() };
    };
    if version.is_none() {
        let sentence = format!("The {} installed here doesn’t start. Install it again, then go back.", definition.name);
        return UpdateResult::left_as_it_was(sentence, "", Some(was), None);
    }
    if let Err(error) = leave_early(definition, early, &was).await {
        let sentence = match error.kind() {
            io::ErrorKind::StorageFull => "There’s no room to go back. Free some space, then try again.",
            _ => "Kuvo couldn’t go back. Try again.",
        };
        return UpdateResult::left_as_it_was(sentence.into(), &error.to_string(), Some(was), version);
    }
    UpdateResult { updated: true, target: version.clone(), version, ..UpdateResult::default() }
}

/// How an install went.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct InstallResult {
    pub installed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// What went wrong, in a sentence.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// The same by its kind, and what its installer said with how to install by hand.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<Why>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub details: Option<String>,
    /// Its maker's installer ran and put the program there (it wasn't there before).
    #[serde(skip)]
    pub ran_installer: bool,
    /// It was stopped by whoever cancelled it, which is no failure.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub cancelled: bool,
}

impl InstallResult {
    pub(crate) fn failed(name: &str, why: Why, installer: Installer, output: &str) -> Self {
        let output = crate::output_tail::last_chars(output.trim(), 2000);
        let details = [installer.by_hand().as_str(), output].iter().filter(|part| !part.is_empty()).copied().collect::<Vec<_>>().join("\n\n");
        Self { message: Some(why.install_words(name)), reason: Some(why), details: Some(details), ..Self::default() }
    }
}

/// Installs an agent's program with its maker's own installer, run as you'd run
/// it in Terminal: it goes where that installer puts it. Once at a time per program, and not while
/// it updates; then whether `found` finds it and it says its version: half a program is none
/// (`whole`). One that's there already isn't installed again.
/// It goes on for as long as something moves. One that stands still is stopped. That one, and one
/// whose connection failed, is run once more (`told.again`), when the installs beside it are
/// done: they share the connection, and Codex's own installer gives up on 180 MB after 5 minutes.
/// Cancelled, its installer is stopped.
pub async fn install(
    kind: crate::accounts::AgentKind,
    installer: Installer,
    temporary: &Path,
    home: &Path,
    cancel: &CancellationToken,
    told: &Told<'_>,
    found: impl Fn() -> Option<PathBuf>,
) -> InstallResult {
    let name = kind.display_name();
    let Some((program, args)) = installer.invocation() else {
        #[cfg(windows)]
        return cancel.run_until_cancelled(opencode::install_windows(home)).await.unwrap_or_default();
        #[cfg(not(windows))]
        return InstallResult::failed(name, Why::Installer, installer, "");
    };
    let one = one_at_a_time(name);
    let Some(_one) = cancel.run_until_cancelled(one.lock()).await else { return InstallResult::default() };
    crate::login_path::refresh(home).await;
    let found = || whole::halves_too(&found);
    if let Some(there) = found() {
        let Some(version) = cancel.run_until_cancelled(whole::version(home, &there, None)).await else { return InstallResult::default() };
        if version.is_some() {
            return InstallResult { installed: true, version, ..InstallResult::default() };
        }
    }
    let _written = whole::written(kind);
    // What's there once an installer ended, however it did: whole only if it says its version.
    // (Given up before that's known, it stays a half: asked for again, it answers at once if it's whole.)
    let unsettled = whole::Unsettled::new(home, &found);
    let left = async || {
        if !cancel.is_cancelled() {
            // (Its installer can have put it on the PATH just now.)
            crate::login_path::refresh(home).await;
        }
        unsettled.settle();
        let there = found()?;
        whole::version(home, &there, cancel.is_cancelled().then_some(Duration::from_secs(3))).await
    };
    let _ = files::private_folder(temporary);
    let mut environment = crate::login_path::environment();
    if cfg!(unix) && !environment.contains_key(std::ffi::OsStr::new("SHELL"))
        && let Ok(account) = kuvo_os::platform::Account::current()
        && let Some(shell) = account.login_shell(kuvo_os::platform::Platform::current(), &environment)
    {
        environment.insert("SHELL".into(), shell.into_os_string());
    }
    if cfg!(windows) && kind == crate::accounts::AgentKind::Codex {
        environment.insert("CODEX_NON_INTERACTIVE".into(), "1".into());
    }
    let args = args.into_iter().map(OsString::from).collect::<Vec<_>>();
    let attempt = || run_until(Path::new(program), &args, environment.clone(), Some(temporary), Limit::WhileItMoves(told.started.clone()), cancel.clone());
    let why = |ran: &Option<Ran>| {
        // (`curl … | sh` succeeds with nothing to run where curl got nothing: its words still say why.)
        ran.as_ref().map_or(Why::Installer, |ran| ran.why().unwrap_or_else(|| Why::printed(&update_output(ran))))
    };
    let mut ran = {
        let _beside = Beside::enter();
        attempt().await
    };
    let mut version = left().await;
    if !cancel.is_cancelled() && version.is_none() && matches!(why(&ran), Why::Stalled | Why::NoConnection) {
        (told.again)();
        let Some(_turn) = cancel.run_until_cancelled(Beside::alone()).await else { return InstallResult::default() };
        let unsettled = whole::Unsettled::new(home, &found);
        let _beside = Beside::enter();
        ran = attempt().await;
        drop(unsettled);
        version = left().await;
    }
    if version.is_some() {
        return InstallResult { installed: true, version, ran_installer: ran.is_some(), ..InstallResult::default() };
    }
    let why = match why(&ran) {
        // Its installer said nothing was wrong.
        Why::Installer if found().is_some() && ran.as_ref().is_some_and(|ran| ran.success) => Why::Damaged,
        why => why,
    };
    InstallResult::failed(name, why, installer, &ran.as_ref().map(update_output).unwrap_or_default())
}

/// What whoever asked for an install hears of it on its way.
pub struct Told<'a> {
    /// It's on its second try.
    pub again: &'a (dyn Fn() + Send + Sync),
    /// Its installer runs, as this process.
    pub started: Started,
}

type Started = Arc<dyn Fn(&ProcessIdentity) + Send + Sync>;

impl Default for Told<'_> {
    fn default() -> Self {
        Self { again: &|| {}, started: Arc::new(|_| {}) }
    }
}

/// The makers' installers running now, which share the connection.
struct Beside;

impl Beside {
    fn running() -> &'static tokio::sync::watch::Sender<usize> {
        static RUNNING: OnceLock<tokio::sync::watch::Sender<usize>> = OnceLock::new();
        RUNNING.get_or_init(|| tokio::sync::watch::channel(0).0)
    }

    fn enter() -> Self {
        Self::running().send_modify(|running| *running += 1);
        Self
    }

    /// Once none runs. The second tries take turns.
    async fn alone() -> tokio::sync::MutexGuard<'static, ()> {
        static TURN: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
        let turn = TURN.lock().await;
        let _ = Self::running().subscribe().wait_for(|running| *running == 0).await;
        turn
    }
}

impl Drop for Beside {
    fn drop(&mut self) {
        Self::running().send_modify(|running| *running -= 1);
    }
}

/// How a program's update stands, by when it last changed (`at`, its id for a client's "seen").
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "state", rename_all = "lowercase")]
pub enum ProgramUpdate {
    Updating {
        at: u64,
    },
    /// Updated just now.
    Updated {
        version: String,
        at: u64,
    },
    /// Asked to, and already on the newest.
    Current {
        version: String,
        at: u64,
    },
    /// Why it couldn't be updated, and the version it was left on. `message` is for diagnosis
    /// (it can hold what the program printed); only `reason` is for showing the person.
    Failed {
        message: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        version: Option<String>,
        at: u64,
    },
}

impl ProgramUpdate {
    fn at(&self) -> u64 {
        match self {
            Self::Updating { at }
            | Self::Updated { at, .. }
            | Self::Current { at, .. }
            | Self::Failed { at, .. } => *at,
        }
    }

    fn version(&self) -> Option<&str> {
        match self {
            Self::Updated { version, .. } | Self::Current { version, .. } => Some(version),
            Self::Failed { version, .. } => version.as_deref(),
            Self::Updating { .. } => None,
        }
    }

    fn of(result: &UpdateResult) -> Self {
        let at = now_ms();
        match (&result.message, result.updated, &result.version) {
            (Some(message), false, version) => Self::Failed {
                message: message.clone(),
                reason: result.reason.clone(),
                version: version.clone(),
                at,
            },
            (_, updated, Some(version)) => {
                let version = version.clone();
                if updated {
                    Self::Updated { version, at }
                } else {
                    Self::Current { version, at }
                }
            }
            _ => Self::Failed {
                message: "The update finished without saying which version it left.".into(),
                reason: Some("The update finished without saying which version it left.".into()),
                version: None,
                at,
            },
        }
    }
}

/// A program an update was asked for: what it's called, how to update it, and what's done around
/// it (the box's half and its agents').
pub trait Program: Send + Sync {
    /// One program serves every account with it: `codex`.
    fn program(&self) -> &str;
    /// The account the update was asked from.
    fn provider(&self) -> String;
    /// As people read it: "Codex".
    fn name(&self) -> String;
    /// An account added to its agent, not its own sign-in: asked after it in Update All.
    fn added(&self) -> bool {
        false
    }
    fn definition(&self) -> Option<Definition>;
    /// Each account with it runs the new program for new turns while existing turns finish.
    fn updated(&self) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }
}

type Running = Shared<BoxFuture<'static, UpdateResult>>;
/// Told a program's update started (`None`) or how it ended.
pub type Changed = Arc<dyn Fn(&str, Option<&UpdateResult>) + Send + Sync>;
/// Every account here, as each update asks.
pub type Accounts = Arc<dyn Fn() -> Vec<Arc<dyn Program>> + Send + Sync>;

/// The updates of the agents' programs here.
#[derive(Clone)]
pub struct ProgramUpdates {
    root: PathBuf,
    temporary: PathBuf,
    kept: Arc<Plain<HashMap<String, ProgramUpdate>>>,
    /// Each with whether a person asked for it: then it isn't held up or slowed down.
    running: Arc<Plain<HashMap<String, (Running, Arc<AtomicBool>)>>>,
    accounts: Accounts,
    /// Told that a program's update changed (started, or ended so): its accounts' rows say so.
    changed: Changed,
}

impl ProgramUpdates {
    /// The updates for a box at `root`. Cleans up any unused old versions left by prior runs.
    pub fn at(root: &Path, accounts: Accounts, changed: Changed) -> Self {
        let sweep_root = root.to_owned();
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn_blocking(move || store::sweep_all(&sweep_root));
        } else {
            store::sweep_all(&sweep_root);
        }
        Self {
            root: root.to_owned(),
            temporary: root.join("tmp"),
            kept: Arc::default(),
            running: Arc::default(),
            accounts,
            changed,
        }
    }

    pub async fn maintenance(&self, definition: &Definition, newest: Newest) -> Maintenance {
        let value = maintenance(definition, newest, &self.checks()).await;
        self.for_here(definition, value)
    }

    /// The same as last checked, without running or asking anything.
    pub(crate) async fn known(&self, definition: &Definition) -> Option<Maintenance> {
        Some(self.for_here(definition, known_maintenance(definition, &self.checks()).await?))
    }

    /// How long until `definition`'s program, which didn't say its version, is to be asked again.
    pub(crate) fn again_in(&self, definition: &Definition) -> Duration {
        file_stamp(&definition.executable)
            .and_then(|stamp| kept_check(&check_file(&self.checks(), &definition.executable), &stamp))
            .map_or(UNSAID_FOR[0], |kept| kept.counts_for())
    }

    fn checks(&self) -> PathBuf {
        self.root.join("run/agents/program-cache")
    }

    fn for_here(&self, definition: &Definition, mut value: Maintenance) -> Maintenance {
        if opencode::is_computer(definition) && kuvo_os::rental::rented(&self.root) {
            // The system installer's command cannot replace a rental's copy.
            value.shown = None;
            value.command = None;
        }
        value
    }

    pub(crate) fn can_update(&self, program: &str, value: &Maintenance) -> bool {
        value.command.is_some() || value.takes_early || (program == "opencode" && kuvo_os::rental::rented(&self.root))
    }

    /// Whether its program is updating now.
    pub fn is_updating(&self, program: &str) -> bool {
        lock(&self.running).contains_key(program)
    }

    /// Publish a maintenance observation in order with the updater's start/finish callbacks.
    pub(crate) fn with_running<T>(&self, program: &str, observe: impl FnOnce(bool) -> T) -> T {
        let running = lock(&self.running);
        observe(running.contains_key(program))
    }

    /// How its update stands, on `installed`: one about an older version, or an hour old (unless
    /// it failed), is no news.
    pub fn update_of(&self, program: &str, installed: Option<&str>) -> Option<ProgramUpdate> {
        let mut kept = lock(&self.kept);
        let update = kept.get(program)?.clone();
        if matches!(update, ProgramUpdate::Updating { .. }) {
            return Some(update);
        }
        let moved_on = matches!((installed, update.version()), (Some(installed), Some(version))
            if compare_versions(installed, version).is_gt());
        let old = !matches!(update, ProgramUpdate::Failed { .. })
            && now_ms().saturating_sub(update.at()) > NEWS_KEPT;
        if !moved_on && !old {
            return Some(update);
        }
        kept.remove(program);
        None
    }

    /// Its outcome seen (`at`: that one), for every client. Whether there was one.
    pub fn forget(&self, program: &str, at: Option<u64>) -> bool {
        let mut kept = lock(&self.kept);
        let Some(update) = kept.get(program) else {
            return false;
        };
        if matches!(update, ProgramUpdate::Updating { .. })
            || at.is_some_and(|at| update.at() != at)
        {
            return false;
        }
        kept.remove(program);
        true
    }

    /// Updates `agent`'s program, or joins the update of it under way: never waits for running
    /// turns. Never fails: what went wrong is its outcome.
    pub fn update(&self, agent: Arc<dyn Program>) -> Running {
        self.start(agent, Target::Newest, true)
    }

    /// The same, by Kuvo itself. A person who asks for it meanwhile joins it.
    pub(crate) fn update_by_itself(&self, agent: Arc<dyn Program>) -> Running {
        self.start(agent, Target::Newest, false)
    }

    /// The same, to one version. One under way already is joined, whichever it goes to.
    pub fn update_to(&self, agent: Arc<dyn Program>, target: Target) -> Running {
        self.start(agent, target, true)
    }

    fn start(&self, agent: Arc<dyn Program>, target: Target, by_person: bool) -> Running {
        let program = agent.program().to_owned();
        let mut running = lock(&self.running);
        if let Some((running, asked)) = running.get(&program) {
            asked.fetch_or(by_person, Ordering::Relaxed);
            return running.clone();
        }
        let asked = Arc::new(AtomicBool::new(by_person));
        lock(&self.kept).insert(program.clone(), ProgramUpdate::Updating { at: now_ms() });
        let this = self.clone();
        let name = program.clone();
        let done = async move {
            let result = if name == "opencode" && kuvo_os::rental::rented(&this.root) {
                rental::install(&this.root, true).await
            } else if let Some(definition) = agent.definition() {
                update(&definition, &this.root, &name, &this.temporary, target).await
            } else {
                UpdateResult::failed(format!("{} isn't installed.", agent.name()))
            };
            // Every account runs the new program for new turns. Running turns
            // finish on their old version.
            if result.updated {
                for each in (this.accounts)() {
                    if each.program() == name {
                        each.updated().await;
                    }
                }
            }
            this.finish(&name, &result);
            result
        };
        let done = kuvo_os::process::waited_for(asked.clone(), done).boxed().shared();
        running.insert(program.clone(), (done.clone(), asked));
        (self.changed)(&program, None);
        drop(running);
        tokio::spawn(done.clone());
        done
    }

    fn finish(&self, program: &str, result: &UpdateResult) {
        let mut running = lock(&self.running);
        lock(&self.kept).insert(program.to_owned(), ProgramUpdate::of(result));
        (self.changed)(program, Some(result));
        running.remove(program);
    }

    /// Update All: each program a newer version is out for that its installer can update, once,
    /// asked of an agent's own sign-in before the accounts added to it. Started, not waited for:
    /// the programs it started, each told to `starting` first.
    pub async fn update_all(&self, starting: impl Fn(&str)) -> Vec<String> {
        let programs = (self.accounts)();
        let mut by_program: Vec<(String, Vec<Arc<dyn Program>>)> = Vec::new();
        // An agent's own sign-in ahead of the accounts added to it.
        let (own, added): (Vec<_>, Vec<_>) = programs.iter().partition(|agent| !agent.added());
        for agent in own.into_iter().chain(added) {
            if agent.definition().is_none() {
                continue;
            }
            match by_program
                .iter_mut()
                .find(|(name, _)| name == agent.program())
            {
                Some((_, each)) => each.push(agent.clone()),
                None => by_program.push((agent.program().to_owned(), vec![agent.clone()])),
            }
        }
        let mut started = Vec::new();
        for (program, candidates) in by_program {
            if self.is_updating(&program) {
                continue;
            }
            for agent in candidates {
                let Some(definition) = agent.definition() else {
                    continue;
                };
                let found = self.maintenance(&definition, Newest::Kept).await;
                if self.can_update(&program, &found) && found.needs_update() && !self.is_updating(&program) {
                    starting(&program);
                    drop(self.update(agent));
                    started.push(program.clone());
                    break;
                }
            }
        }
        started
    }
}

/// An account here, and its agent's program.
impl Program for crate::roster::Entry {
    fn program(&self) -> &str {
        self.account.kind.name()
    }

    fn provider(&self) -> String {
        self.account.provider().to_string()
    }

    fn name(&self) -> String {
        self.account.kind.display_name().into()
    }

    fn added(&self) -> bool {
        self.account.provider().account != "default"
    }

    fn definition(&self) -> Option<Definition> {
        self.agent.program()
    }

    fn updated(&self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            if let Err(error) = self.agent.program_updated().await {
                eprintln!("Kuvo could not switch an updated agent: {error}");
            }
        })
    }
}

#[cfg(test)]
mod tests;


/// The shared choice for Accounts and every server start.
pub fn opencode_definition(home: &Path) -> Option<Definition> {
    opencode::definition(home)
}

/// Whether the OpenCode at `executable` is older than Kuvo runs: as last checked in `home`, or as
/// it says itself.
pub(crate) fn opencode_is_older(home: Option<&Path>, executable: &Path) -> bool {
    let checked = home.zip(file_stamp(executable)).and_then(|(home, stamp)| {
        let folder = home.join("run/agents/program-cache");
        [check_file(&folder, executable), check_file(&folder.join("launch"), executable)].iter()
            .find_map(|file| kept_check(file, &stamp)?.value.installed)
    });
    let version = checked.or_else(|| {
        let said = std::process::Command::new(executable).arg("--version")
            .stdin(std::process::Stdio::null()).output().ok()?;
        version_in(&String::from_utf8_lossy(&said.stdout))
    });
    version.is_some_and(|version| compare_versions(&version, opencode::MINIMUM).is_lt())
}

/// Check and lease the exact compatible executable from PATH. No network
/// update check is needed to start a conversation.
pub async fn prepare_computer_opencode(home: &Path) -> io::Result<(String, store::Staged)> {
    prepare_opencode(home, &tokio_util::sync::CancellationToken::new()).await
}

pub(crate) async fn prepare_opencode(home: &Path, cancel: &tokio_util::sync::CancellationToken) -> io::Result<(String, store::Staged)> {
    let found = opencode_definition(home)
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "OpenCode isn't installed on this computer."))?;
    let stamp = file_stamp(&found.executable).ok_or_else(|| io::Error::other("OpenCode disappeared."))?;
    let folder = home.join("run/agents/program-cache");
    let launch_file = check_file(&folder.join("launch"), &found.executable);
    let gate = one_at_a_time(&format!("launch:{}", launch_file.display()));
    let _gate = tokio::select! {
        gate = gate.lock() => gate,
        () = cancel.cancelled() => return Err(io::ErrorKind::Interrupted.into()),
    };
    let cached = [check_file(&folder, &found.executable), launch_file.clone()].into_iter()
        .find_map(|file| std::fs::read(file).ok()
            .and_then(|bytes| serde_json::from_slice::<Checked>(&bytes).ok())
            .filter(|entry| entry.file == stamp && entry.probe_revision == PROBE_REVISION && !entry.retry_probe));
    let (version, compatibility) = if let Some(cached) = cached {
        (cached.value.installed, cached.value.compatibility)
    } else {
        let read = run_until(&found.executable, &["--version".into()], with(&[]), None,
            Limit::Starting("--version"), cancel.clone()).await;
        if cancel.is_cancelled() { return Err(io::ErrorKind::Interrupted.into()); }
        if read.as_ref().is_some_and(|ran| ran.timed_out) {
            return Err(io::Error::new(io::ErrorKind::TimedOut, "OpenCode timed out reporting its version"));
        }
        let version = read.filter(|ran| ran.success).and_then(|ran| version_in(&format!("{} {}", ran.stdout, ran.stderr)));
        let (compatibility, retry_probe) = opencode::check_commands(&found.executable, version.as_deref(), &folder, Some(cancel)).await;
        if cancel.is_cancelled() { return Err(io::ErrorKind::Interrupted.into()); }
        if !retry_probe && file_stamp(&found.executable).as_ref() == Some(&stamp) {
            let checked = Checked {
                probe_revision: PROBE_REVISION,
                stage_key: None,
                file: stamp.clone(), at: now_ms(), retry_probe, unsaid: 0,
                value: Maintenance { installed: version.clone(), compatibility: compatibility.clone(), ..Default::default() },
            };
            if let Ok(bytes) = serde_json::to_vec(&checked) {
                let _ = files::write_atomic(&launch_file, &bytes);
            }
        }
        (version, compatibility)
    };
    if let Some(message) = compatibility { return Err(io::Error::other(message)); }
    let version = version.ok_or_else(|| io::Error::other("OpenCode didn't report a version."))?;
    let api_file = check_file(&folder.join("api"), &found.executable);
    let probed = std::fs::read(&api_file).ok()
        .and_then(|bytes| serde_json::from_slice::<FileStamp>(&bytes).ok()).as_ref() == Some(&stamp);
    let api_stamp = stamp.clone();
    let failed = check_file(&folder.join("api-failure"), &found.executable);
    let root = home.to_owned();
    let staged = tokio::task::spawn_blocking(move || {
        store::prepare_checked(&root, "opencode", &found.executable, found.npm_package.as_deref(), &stamp)
    }).await??;
    if !probed {
        if let Err(error) = opencode::probe_api(&staged.executable, &version, home, cancel).await {
            if !error.get_ref().is_some_and(|cause| cause.is::<opencode::IncompatibleApi>()) {
                return Err(error);
            }
            files::write_atomic(&failed, &serde_json::to_vec(&api_stamp)?)?;
            return Err(error);
        }
        files::write_atomic(&api_file, &serde_json::to_vec(&api_stamp)?)?;
        files::remove_file_synced(&failed)?;
    }
    Ok((version, staged))
}
