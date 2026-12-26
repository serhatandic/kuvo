//! The app on a Mac: one bundle, where the person put it (`/Applications/Kuvo.app`, mostly), updated by the
//! same updater as on Windows and Linux (`docs/architecture/updates-unstoppable.md`, "The Mac").
//!
//! Its folder is Kuvo's own (`~/.kuvo-code/app`), laid out as on the other systems, with the same notes
//! (`open`, `openings`), the same `current` and `previous`, and the same versions:
//!
//! ```text
//! ~/.kuvo-code/app/
//!     where                    the bundle's path, as the app said it the last time it opened
//!     current, previous        the version that opens, and the one to go back to: as elsewhere
//!     placed                   the versions this put at the bundle's place last (one, or the two of a swap)
//!     versions/v_0.8.1/bundle  a version's bundle that isn't where the app is (not named `.app`: macOS
//!                              passes it over, and never opens it for Kuvo)
//!     versions/v_0.8.1/shared  identity of a bundle kept beside the app during a same-folder exchange
//!     updater.json             what the updater says to the app: whether it updates it here, and how, and
//!                              whether Kuvo here runs 0.8.0 or later, confirmed and moved (`past`)
//!     held                     what kept the chosen version from being put in place at the last restart
//!     sparkle                  the app that opened last updates with Sparkle (its version before this)
//! ```
//!
//! What differs is only how the version that's chosen is put where the app is: in one swap of the two
//! bundles ([`App::put_in_place`]), and only while the app isn't open. The one that was there goes to the
//! versions, so going back is the same swap again. The updater does it as the app closes, or the app's own
//! program as it restarts ([`bring_back`]), which may ask for an administrator's password where the app's
//! folder can't be written ([`put_in_place_as_admin`]).

use std::{
    fs, io,
    io::Write as _,
    os::unix::fs::MetadataExt as _,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

use crate::{App, openings, version, versions};

pub mod deleted;

/// A version's bundle in its folder.
pub const BUNDLE: &str = "bundle";
const WHERE: &str = "where";
const PLACED: &str = "placed";
const UPDATER: &str = "updater.json";
const SPARKLE: &str = "sparkle";
/// The app's own program that brings it back as it restarts: it runs from the bundle, and isn't the app.
const HELPER: &str = "restarting";
/// What kept the version that's chosen from being put in place as the app restarted.
const HELD: &str = "held";
/// The processes a test's app takes for another account's ([`App::mac_fixture`]).
const TEST_ANOTHER_ACCOUNT: &str = "test-another-account";
/// Beside the app, where an administrator's swap keeps the two versions it swaps: only the
/// administrator writes there.
const KEPT: &str = ".kuvo-update";
/// The most that's read of a bundle's Info.plist.
const MOST: u64 = 256 * 1024;

// MARK: A bundle

/// What a bundle's Info.plist says of it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Info {
    pub id: String,
    pub version: String,
    pub executable: String,
    /// The oldest macOS it opens on.
    pub minimum: Option<String>,
}

impl Info {
    /// As `bundle` says it; none where it isn't a bundle of a release's version.
    pub fn of(bundle: &Path) -> Option<Self> {
        use std::io::Read as _;
        let mut text = String::new();
        fs::File::open(bundle.join("Contents/Info.plist")).ok()?.take(MOST).read_to_string(&mut text).ok()?;
        let info = Self { id: string(&text, "CFBundleIdentifier")?, version: string(&text, "CFBundleShortVersionString")?, executable: string(&text, "CFBundleExecutable")?, minimum: string(&text, "LSMinimumSystemVersion") };
        let plain = |text: &str| !text.is_empty() && !text.contains(['/', '\0']) && text != "." && text != "..";
        (version::valid(&info.version) && plain(&info.executable) && plain(&info.id)).then_some(info)
    }

    /// Its program, in `bundle`.
    pub fn program(&self, bundle: &Path) -> PathBuf {
        bundle.join("Contents/MacOS").join(&self.executable)
    }
}

/// A string an XML property list names `key`. (Kuvo's are XML: `scripts/build-desktop-app.sh`.)
fn string(text: &str, key: &str) -> Option<String> {
    let at = text.find(&format!("<key>{key}</key>"))? + key.len() + 11;
    let rest = text[at..].trim_start().strip_prefix("<string>")?;
    let value = &rest[..rest.find("</string>")?];
    Some(value.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'").replace("&amp;", "&"))
}

/// Whether `bundle` is a build that updates itself (a release's, or the private feed's): its Info.plist names
/// a feed. Another (a build to try) is never put another version in place of.
pub fn updates_itself(bundle: &Path) -> bool {
    use std::io::Read as _;
    let mut text = String::new();
    fs::File::open(bundle.join("Contents/Info.plist")).and_then(|file| file.take(MOST).read_to_string(&mut text)).is_ok() && (text.contains("<key>SUFeedURL</key>") || text.contains("<key>KuvoUpdates</key>"))
}

/// Whether `text` is a bundle's path as an app says it: absolute, an `.app`, nothing that leads elsewhere.
pub fn valid_bundle(text: &str) -> bool {
    let path = Path::new(text);
    text.len() < 1024
        && !text.contains('\0')
        && path.is_absolute()
        && text.ends_with(".app")
        && text.split('/').skip(1).all(|part| !part.is_empty() && part != "." && part != "..")
}

/// Where a bundle is, as far as putting another version there goes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Spot {
    /// It's put there by this account.
    Writable,
    /// Only an administrator may: their password is asked for at Restart.
    Administrator,
    /// Nothing is put there; why, in a sentence for a person.
    Not(String),
}

/// What keeps the version that's chosen from being put where the app is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum InTheWay {
    /// This account has a copy of the app open.
    Open,
    /// Something else changes the app now.
    Changing,
    /// Another put there what's there now, or updates it.
    NotOurs,
}

impl InTheWay {
    /// As a person is told it, once the app is back as it was.
    fn words(self) -> &'static str {
        match self {
            Self::Open => "Another copy of Kuvo was still open, so the update couldn’t go in. Quit every open Kuvo, then open it again.",
            Self::Changing => "Kuvo was still busy with another change, so the update couldn’t go in. Choose Restart to Update to try again.",
            Self::NotOurs => "The update couldn’t go in. Choose Restart to Update to try again.",
        }
    }
}

/// What a swap that failed is told as.
fn failed_words(error: &io::Error) -> &'static str {
    match error.kind() {
        io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded => "This Mac’s disk is full, so the update couldn’t go in. Free up some space, then choose Restart to Update.",
        io::ErrorKind::PermissionDenied => "macOS didn’t let Kuvo replace its app. Allow Kuvo under App Management in System Settings › Privacy & Security, then choose Restart to Update.",
        _ => InTheWay::NotOurs.words(),
    }
}

const NOT_APPROVED: &str = "The update needs an administrator’s approval, and it didn’t go in. Choose Restart to Update to try again.";

/// A process of the app, told by its program's file wherever its bundle goes meanwhile.
#[derive(Clone, Debug)]
pub struct Running {
    id: u32,
    file: (u64, u64),
}

impl Running {
    fn of(id: u32) -> Option<Self> {
        let file = fs::metadata(program_of(id)?).ok()?;
        Some(Self { id, file: (file.dev(), file.ino()) })
    }

    pub fn still(&self) -> bool {
        Self::of(self.id).is_some_and(|now| now.file == self.file)
    }

    /// Asks it to end.
    pub fn end(&self) {
        self.signal(libc::SIGTERM);
    }

    fn signal(&self, signal: libc::c_int) {
        if self.still()
            && let Ok(id) = i32::try_from(self.id)
        {
            // SAFETY: a plain call, with the number of a process this account runs.
            unsafe { libc::kill(id, signal) };
        }
    }
}

// MARK: The app's folder

impl App {
    /// The app's folder of a Mac (`~/.kuvo-code/app`).
    pub fn mac(folder: impl Into<PathBuf>) -> Self {
        Self { folder: folder.into(), mac: true, fixture: false }
    }

    /// For the stand-in and its scratch keeper only. This simulates the UI
    /// choice, never the authorization command or the privileged checks, and
    /// takes the processes the test names for another account's.
    pub fn mac_fixture(folder: impl Into<PathBuf>) -> Self {
        Self { fixture: true, ..Self::mac(folder) }
    }

    /// Where the app says where it is.
    pub fn where_file(&self) -> PathBuf {
        self.folder.join(WHERE)
    }

    /// The app that said last that it's open, where it still is: its process, and its bundle wherever that
    /// has gone. `id`: its bundle ID (the number may be another program's by now).
    pub fn still_open(&self, id: &str) -> Option<(u32, PathBuf)> {
        let (_, process) = self.open()?;
        let program = program_of(process)?;
        let bundle = program.ancestors().find(|folder| folder.extension().is_some_and(|kind| kind == "app"))?;
        Info::of(bundle).is_some_and(|info| info.id == id).then(|| (process, bundle.to_owned()))
    }

    /// The app's processes, to follow while its bundle goes.
    pub fn running_now(&self) -> Vec<Running> {
        self.mac_running().into_iter().filter_map(|(id, _)| Running::of(id)).collect()
    }

    /// Where the bundle is, as the app said the last time it opened.
    pub fn bundle(&self) -> Option<PathBuf> {
        let text = fs::read_to_string(self.folder.join(WHERE)).ok()?;
        let text = text.trim_end_matches('\n');
        valid_bundle(text).then(|| PathBuf::from(text))
    }

    /// The app opens from `bundle`.
    pub fn note_bundle(&self, bundle: &Path) -> io::Result<()> {
        let text = bundle.to_str().filter(|text| valid_bundle(text)).ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "not an app’s bundle"))?;
        if self.bundle().as_deref() == Some(bundle) {
            return Ok(());
        }
        write_whole(&self.folder.join(WHERE), &format!("{text}\n"))
    }

    /// What the bundle where the app is says of itself.
    pub fn bundle_info(&self) -> Option<Info> {
        Info::of(&self.bundle()?)
    }

    /// A version's bundle that isn't where the app is.
    pub fn kept_bundle(&self, version: &str) -> PathBuf {
        self.version_folder(version).join(BUNDLE)
    }

    pub(crate) fn mac_program(&self, version: &str) -> Option<PathBuf> {
        let here = self.bundle().and_then(|bundle| Some((Info::of(&bundle)?, bundle))).filter(|(info, _)| info.version == version);
        // (Kept in the versions, or beside the app by an administrator's swap, which goes back to it.)
        let beside = self.bundle().and_then(|bundle| Some(bundle.parent()?.join(KEPT).join(format!("v_{version}"))));
        let (info, bundle) = here.or_else(|| {
            [Some(self.kept_bundle(version)), self.bundle().and_then(|bundle| self.shared_bundle(&bundle, version)), beside].into_iter().flatten().find_map(|kept| Some((Info::of(&kept).filter(|info| info.version == version)?, kept)))
        })?;
        Some(info.program(&bundle)).filter(|program| program.is_file())
    }

    pub(crate) fn mac_installed(&self) -> bool {
        self.bundle().is_some_and(|bundle| fs::symlink_metadata(&bundle).is_ok_and(|there| there.is_dir()) && Info::of(&bundle).is_some())
    }

    /// The versions this put where the app is last: one, or the two of a swap that may have been cut short.
    fn placed(&self) -> Vec<String> {
        fs::read_to_string(self.folder.join(PLACED)).unwrap_or_default().split_whitespace().filter(|one| version::valid(one)).map(str::to_owned).collect()
    }

    fn note_placed(&self, versions: &[&str]) -> io::Result<()> {
        write_whole(&self.folder.join(PLACED), &format!("{}\n", versions.join(" ")))
    }

    /// Takes the version that's where the app is as what opens, where it's another than this put there (a
    /// setup, Sparkle, or a person did); and what a swap that was cut short left, under its own name.
    /// Whether the app is there at all.
    pub fn adopt(&self) -> io::Result<bool> {
        let Some(info) = self.bundle_info() else { return Ok(false) };
        // (A build to try, put where a release was, is never put another version in place of.)
        if !self.bundle().is_some_and(|bundle| updates_itself(&bundle)) {
            return Ok(false);
        }
        fs::create_dir_all(self.versions())?;
        self.name_kept_bundles()?;
        let placed = self.placed();
        if placed.contains(&info.version) && self.current().is_some() {
            return Ok(true);
        }
        let Some(_lock) = self.lock(Duration::from_secs(5))? else { return Ok(true) };
        self.select(&info.version, None)?;
        self.note_placed(&[&info.version])?;
        Ok(true)
    }

    /// Each version's folder named after the bundle in it. (A swap cut short between its two steps leaves the
    /// version that was where the app is under the other's name.)
    fn name_kept_bundles(&self) -> io::Result<()> {
        for entry in fs::read_dir(self.versions()).into_iter().flatten().flatten() {
            let folder = entry.path();
            let Some(name) = folder.file_name().and_then(|name| name.to_str()).and_then(|name| name.strip_prefix("v_")) else { continue };
            if !version::valid(name) {
                continue;
            }
            let Some(info) = Info::of(&folder.join(BUNDLE)) else { continue };
            if info.version != name {
                let right = self.version_folder(&info.version);
                if right.exists() { versions::discard(&folder)? } else { fs::rename(&folder, &right)? }
            }
        }
        Ok(())
    }

    /// The app's programs this account runs now, each by its number and its program: the bundle's, wherever it
    /// is, and a version's that's kept. (Another account's Kuvo runs from the same bundle, and never counts: it
    /// goes on where the bundle under it is exchanged, and says nothing of whether this account has an app.)
    pub(crate) fn mac_running(&self) -> Vec<(u32, PathBuf)> {
        let account = self.account();
        let mine = |id: u32| self.account_of(id).is_none_or(|of| of == account);
        let mut running: Vec<_> = self.mac_running_anywhere().into_iter().filter(|(id, _)| mine(*id)).collect();
        // (The one that said it's open went with its bundle, where another account put a newer one there.)
        if let Some((_, id)) = self.open()
            && id != std::process::id() && Some(id) != self.helper()
            && running.iter().all(|(other, _)| *other != id)
            && let Some(program) = program_of(id)
            && program.parent().is_some_and(|folder| folder.ends_with("Contents/MacOS"))
            && program.file_name().is_some_and(|name| self.bundle_info().is_some_and(|info| name == info.executable.as_str()))
            && mine(id)
        {
            running.push((id, program));
        }
        running
    }

    /// The same of every account on this Mac: what a version isn't taken away under.
    pub(crate) fn mac_running_anywhere(&self) -> Vec<(u32, PathBuf)> {
        let bundle = self.bundle().map(|bundle| bundle.canonicalize().unwrap_or(bundle));
        let versions = self.versions().canonicalize().unwrap_or_else(|_| self.versions());
        let ours = |program: &Path| is_app_program(program, bundle.as_deref(), &versions);
        let mine = std::process::id();
        let helper = self.helper();
        all_processes().into_iter().filter(|(id, program)| *id != mine && Some(*id) != helper && ours(program)).collect()
    }

    /// Whether another account runs a program in `folder`. (This one's is the helper that waits here.)
    fn another_runs_in(&self, folder: &Path) -> bool {
        let (folder, account) = (folder.canonicalize().unwrap_or_else(|_| folder.to_owned()), self.account());
        all_processes().into_iter().any(|(id, program)| id != std::process::id() && program.starts_with(&folder) && self.account_of(id) != Some(account))
    }

    /// The account whose app this is, by its folder: what an administrator runs isn't run as it.
    fn account(&self) -> u32 {
        fs::metadata(&self.folder).map_or_else(|_| effective_uid(), |folder| folder.uid())
    }

    /// The account process `id` runs as; none where that can't be told.
    fn account_of(&self, id: u32) -> Option<u32> {
        if self.fixture && fs::read_to_string(self.folder.join(TEST_ANOTHER_ACCOUNT)).is_ok_and(|ids| ids.split_whitespace().any(|other| other.parse() == Ok(id))) {
            return Some(u32::MAX);
        }
        account_of(id)
    }

    /// The app's own program that brings it back as it restarts, where it runs: noted by its number, which
    /// counts only while that process still runs the app's program (it's the one before's after a swap).
    fn helper(&self) -> Option<u32> {
        let id: u32 = fs::read_to_string(self.folder.join(HELPER)).ok()?.trim().parse().ok()?;
        let bundle = self.bundle().map(|bundle| bundle.canonicalize().unwrap_or(bundle));
        let versions = self.versions().canonicalize().unwrap_or_else(|_| self.versions());
        let program = program_of(id)?;
        is_app_program(&program, bundle.as_deref(), &versions).then_some(id)
    }

    /// Whether the app's own program is bringing it back now: it puts the version that's chosen in place
    /// itself, and the updater leaves that to it.
    pub fn restarting(&self) -> bool {
        self.helper().is_some()
    }

    /// Where the bundle is, as far as putting a version there goes.
    pub fn spot(&self) -> Spot {
        let Some(bundle) = self.bundle() else { return Spot::Not("Kuvo hasn’t said yet where it’s installed. It does once it’s opened.".into()) };
        if self.exchange_failed(&bundle) {
            return Spot::Not("Kuvo couldn’t replace this copy in Applications. Update it from the account that installed it, or install a new copy from kuvo.run/download.".into());
        }
        location(&bundle, &self.versions(), self.fixture)
    }

    /// Puts the version that's chosen where the app is, in one swap, where this account doesn't have the app
    /// open. Whether it's there now.
    pub fn put_in_place(&self) -> io::Result<bool> {
        self.place().map(|way| way.is_none())
    }

    /// The same; what's in the way where it isn't there now.
    fn place(&self) -> io::Result<Option<InTheWay>> {
        let (Some(bundle), Some(want)) = (self.bundle(), self.current()) else { return Ok(Some(InTheWay::NotOurs)) };
        let Some(info) = Info::of(&bundle) else { return Ok(Some(InTheWay::NotOurs)) };
        if info.version == want {
            return Ok(None);
        }
        let Some(_lock) = self.lock(Duration::ZERO)? else { return Ok(Some(InTheWay::Changing)) };
        // (Asked again under the lock: another may have done it meanwhile.)
        let (Some(info), Some(want)) = (Info::of(&bundle), self.current()) else { return Ok(Some(InTheWay::NotOurs)) };
        if info.version == want {
            return Ok(None);
        }
        // (Never over what this didn't put there, or a build to try: it's taken as what opens instead.)
        if self.sparkle() || self.spot() != Spot::Writable || !self.placed().contains(&info.version) || !updates_itself(&bundle) {
            return Ok(Some(InTheWay::NotOurs));
        }
        if !self.mac_running().is_empty() {
            return Ok(Some(InTheWay::Open));
        }
        let new = self.kept_bundle(&want);
        if !new.try_exists()? && self.shared_bundle(&bundle, &want).is_some() {
            self.note_placed(&[&info.version, &want])?;
            self.exchange_beside(&bundle, &info, &want, None)?;
            return Ok(None);
        }
        if Info::of(&new).is_none_or(|kept| kept.version != want || kept.id != info.id) {
            return Err(io::Error::new(io::ErrorKind::NotFound, format!("Kuvo {want} isn’t ready to be put in place")));
        }
        let displaced = self.version_folder(&info.version);
        if displaced.exists() {
            versions::discard(&displaced)?;
        }
        self.note_placed(&[&info.version, &want])?;
        if !writable(&bundle) {
            self.exchange_beside(&bundle, &info, &want, Some(&new))?;
            return Ok(None);
        }
        swap(&bundle, &new)?;
        fs::rename(self.version_folder(&want), &displaced)?;
        let _ = fs::remove_file(displaced.join(versions::MADE_FROM));
        sync(&self.versions());
        self.note_placed(&[&want])?;
        touch(&bundle);
        Ok(None)
    }
}

/// Whether macOS runs the app from a place of its own, apart from where the person put it.
pub fn translocated(bundle: &Path) -> bool {
    bundle.components().any(|part| part.as_os_str() == "AppTranslocation")
}

/// Where a bundle is, as far as putting a version there from `versions` goes.
pub fn spot(bundle: &Path, versions: &Path) -> Spot {
    location(bundle, versions, false)
}

fn location(bundle: &Path, versions: &Path, simulated_admin: bool) -> Spot {
    if translocated(bundle) {
        return Spot::Not("Kuvo was opened where macOS keeps it apart, so it can’t update itself. Move it to Applications and open it from there.".into());
    }
    let Some(parent) = bundle.parent() else { return Spot::Not("Kuvo isn’t in a folder.".into()) };
    if read_only(parent) {
        return Spot::Not("Kuvo is opened from a disk that can’t be changed, so it can’t update itself. Move it to Applications and open it from there.".into());
    }
    let near = versions.ancestors().find_map(|folder| fs::metadata(folder).ok());
    if fs::metadata(parent).ok().zip(near).is_none_or(|(there, here)| there.dev() != here.dev()) {
        return Spot::Not("Kuvo is on another disk than your home folder, so it can’t update itself. Move it to Applications.".into());
    }
    match (writable(parent), writable(bundle)) {
        (true, true) => Spot::Writable,
        (true, false) if can_exchange(bundle, parent) => Spot::Writable,
        // (Only where the account can't change the folder either: else it could put another bundle there,
        // or rename what an administrator keeps, between the question and what's run.)
        (false, _) if simulated_admin || protected_program(bundle) => Spot::Administrator,
        (false, _) => Spot::Not("Kuvo can’t safely replace this copy. Ask an administrator to install Kuvo in Applications.".into()),
        (true, false) => Spot::Not("Kuvo was put in Applications by another account, so it can’t update itself from this one. Update it from that account, or move it to Applications from this one.".into()),
    }
}

// MARK: A bundle another account put in Applications

// macOS allows exchanging two directories in the same folder without write access
// to the directories themselves. Moving one across folders would change its "..".
// Ask about the actual rename rights too (Darwin sys/unistd.h).
fn can_exchange(bundle: &Path, parent: &Path) -> bool {
    const DELETE_OK: i32 = 1 << 12;
    const APPEND_OK: i32 = 1 << 13;
    parent.ends_with("Applications")
        && fs::symlink_metadata(parent).is_ok_and(|m| m.is_dir() && m.mode() & 0o002 == 0)
        && fs::symlink_metadata(bundle).is_ok_and(|m| m.is_dir())
        && access(parent, APPEND_OK)
        && access(bundle, DELETE_OK)
}

// Keep only the identity of each bundle in its version folder. The sibling's name
// alone is never evidence that it's ours. In particular, neither the administrator's
// directory nor a symlink or a replacement with the right Info.plist will do.
const SHARED: &str = "shared";
const EXCHANGE_FAILED: &str = "exchange-failed";

fn identity(bundle: &Path) -> io::Result<String> {
    let meta = fs::symlink_metadata(bundle)?;
    if !meta.is_dir() {
        return Err(io::Error::other("expected an app directory"));
    }
    Ok(format!("{}-{}-{}", meta.dev(), meta.ino(), meta.uid()))
}

impl App {
    // Only the app's own last attempt can give up on a shared install. macOS
    // may have denied the updater permission while still allowing the app.
    fn exchange_failed(&self, bundle: &Path) -> bool {
        let Some(want) = self.current() else { return false };
        let Ok(held) = fs::read_to_string(self.version_folder(&want).join(EXCHANGE_FAILED)) else { return false };
        !writable(bundle) && identity(bundle).is_ok_and(|id| id == held)
    }

    fn place_from_app(&self) -> io::Result<Option<InTheWay>> {
        let result = self.place();
        if result.is_err()
            && let (Some(bundle), Some(want), Some(previous)) = (self.bundle(), self.current(), self.previous())
            && !writable(&bundle)
            && Info::of(&bundle).is_some_and(|at| at.version == previous)
        {
            write_whole(&self.version_folder(&want).join(EXCHANGE_FAILED), &identity(&bundle)?)?;
        }
        result
    }

    fn shared_bundle(&self, bundle: &Path, version: &str) -> Option<PathBuf> {
        let note = fs::read_to_string(self.version_folder(version).join(SHARED)).ok()?;
        let (key, expected) = note.split_once(' ')?;
        if key.is_empty() || !key.bytes().all(|b| b.is_ascii_digit() || b == b'-') {
            return None;
        }
        let other = bundle.with_file_name(format!(".kuvo-{key}"));
        (identity(&other).ok()? == expected).then_some(other)
    }

    fn exchange_beside(&self, bundle: &Path, at: &Info, want: &str, ready: Option<&Path>) -> io::Result<()> {
        let parent = bundle.parent().unwrap();
        let original = identity(bundle)?;
        if !can_exchange(bundle, parent) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        if let Some(ready) = ready {
            if fs::symlink_metadata(ready)?.uid() != effective_uid() {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            let key = identity(ready)?;
            let other = bundle.with_file_name(format!(".kuvo-{key}"));
            // Record both sides before moving anything. After either atomic rename
            // the version in question can be found by its original identity.
            for (version, id) in [(want, &key), (&at.version[..], &original)] {
                let folder = self.version_folder(version);
                write_whole(&folder.join(SHARED), &format!("{key} {id}"))?;
                sync(&folder);
            }
            sync(&self.versions());
            rename(ready, &other, libc::RENAME_EXCL)?;
        }
        let changed = || io::Error::other("the apps in Applications changed during the update");
        let other = self.shared_bundle(bundle, want).ok_or_else(changed)?;
        if Info::of(&other).is_none_or(|info| info.version != want || info.id != at.id) {
            return Err(changed());
        }
        // After an interrupted move the live app must still be the exact directory
        // recorded for rollback. Another copy of the same release isn't enough.
        let staged = identity(&other)?;
        let forward = other == bundle.with_file_name(format!(".kuvo-{staged}"));
        if forward {
            let recorded = fs::read_to_string(self.version_folder(&at.version).join(SHARED))?;
            if recorded != format!("{staged} {original}") {
                return Err(changed());
            }
            verify(bundle, &other).map_err(io::Error::other)?;
        }
        // Check the actual replacement in the shared folder, also on recovery and
        // on the way back. Never delete or change permissions on what's left there.
        verify(&other, bundle).map_err(io::Error::other)?;
        if !self.mac_running().is_empty()
            || identity(bundle)? != original
            || Info::of(bundle).as_ref() != Some(at)
            || self.shared_bundle(bundle, want).as_ref() != Some(&other)
        {
            return Err(changed());
        }
        swap(bundle, &other)?;
        // After rollback reclaim only the candidate we moved out of our own
        // version folder. No recursive removal, overwrite or chmod in Applications.
        if !forward
            && other == bundle.with_file_name(format!(".kuvo-{original}"))
            && self.shared_bundle(bundle, &at.version).as_ref() == Some(&other)
            && fs::symlink_metadata(&other).is_ok_and(|m| m.uid() == effective_uid())
        {
            let _ = rename(&other, &self.kept_bundle(&at.version), libc::RENAME_EXCL);
        }
        let _ = fs::remove_file(self.version_folder(want).join(versions::MADE_FROM));
        self.note_placed(&[want])?;
        if writable(bundle) {
            touch(bundle);
        }
        Ok(())
    }
}

// MARK: What the updater says to the app

/// What the updater says to the app that opens (`updater.json`): whether it updates it where it is, so
/// the app has no other updater; and whether that takes an administrator's password at Restart.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Says {
    pub updates: bool,
    pub administrator: bool,
    /// Kuvo on this Mac runs 0.8.0 or later, confirmed, with the move of its older folder done
    /// (`kuvo_keeper::stone`): only then does the app's Sparkle read the live feed ([`live_feed`]).
    /// Added after 0.8.0's betas: an earlier updater never says it.
    pub past: bool,
    /// The updater's process.
    pub process: u32,
}

/// The feed the app's Sparkle reads, of the live one its bundle names (`KuvoCurrentFeedURL`): that one
/// only where Kuvo's updater, running, says this Mac is past 0.8.0. Otherwise none, and Sparkle reads
/// the one in `SUFeedURL`, which stays 0.8.0's: a Mac whose earlier Kuvo hasn't moved yet is never
/// offered a version that won't move it (docs/releases.md, "Two feeds").
pub fn live_feed<'a>(says: Option<&Says>, live: Option<&'a str>) -> Option<&'a str> {
    live.filter(|_| says.is_some_and(|says| says.past))
}

impl App {
    pub fn say(&self, says: &Says) -> io::Result<()> {
        let text = format!(
            "{{\"updates\":{},\"administrator\":{},\"past\":{},\"process\":{}}}\n",
            says.updates, says.administrator, says.past, says.process
        );
        if fs::read_to_string(self.folder.join(UPDATER)).is_ok_and(|was| was == text) {
            return Ok(());
        }
        write_whole(&self.folder.join(UPDATER), &text)
    }

    /// What the updater said last, where it still runs.
    pub fn says(&self) -> Option<Says> {
        let text = fs::read_to_string(self.folder.join(UPDATER)).ok()?;
        let flag = |name: &str| text.contains(&format!("\"{name}\":true"));
        let process = text.split("\"process\":").nth(1)?.split(|c: char| !c.is_ascii_digit()).next()?.parse().ok()?;
        let says = Says { updates: flag("updates") && !self.bundle().is_some_and(|bundle| self.exchange_failed(&bundle)), administrator: flag("administrator"), past: flag("past"), process };
        // (Still Kuvo's updater, from Kuvo's own folder: its number may be another program's by now.)
        let home = self.folder.parent()?.canonicalize().ok()?;
        let updater = |program: &Path| program.starts_with(&home) && program.file_name().is_some_and(|name| name == "kuvo-box" || name == "kuvo-keeper");
        program_of(says.process).is_some_and(|program| updater(&program)).then_some(says)
    }

    /// The app that opened last updates with Sparkle (the versions that carry it still, until each Mac's own
    /// updater does it), or not: nothing then puts another version where it is, so the two never meet.
    pub fn note_sparkle(&self, sparkle: bool) -> io::Result<()> {
        // COMPAT(0.7 sparkle): [review 2027-06-26] the app that opened last updates with Sparkle, so its updater leaves it alone.
        // Goes on the user's word, once no 0.7 Mac is expected to update.
        if sparkle {
            write_whole(&self.folder.join(SPARKLE), "")
        } else {
            match fs::remove_file(self.folder.join(SPARKLE)) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
                _ => Ok(()),
            }
        }
    }

    pub fn sparkle(&self) -> bool {
        self.folder.join(SPARKLE).exists()
    }
}

// MARK: What kept it from being put in place

impl App {
    /// What a restart notes for the app that opens as it was, for a person.
    fn note_held(&self, words: &str) -> io::Result<()> {
        let Some(want) = self.current() else { return Ok(()) };
        write_whole(&self.folder.join(HELD), &format!("{want}\n{words}\n"))
    }

    /// Why the version that waits isn't in place although the app restarted for it. None once it is, or once
    /// another version waits.
    pub fn held(&self) -> Option<String> {
        let text = fs::read_to_string(self.folder.join(HELD)).ok()?;
        let (version, words) = text.trim_end().split_once('\n')?;
        let waits = self.current().is_some_and(|want| want == version) && self.bundle_info().is_some_and(|info| info.version != version);
        (waits && !words.is_empty()).then(|| words.to_owned())
    }
}

// MARK: Coming back as the new version

/// How long the app that closes has to be gone.
const CLOSES: Duration = Duration::from_secs(60);
/// The same for one that restarts, before it's ended: a person waits for it to come back.
const GOES: Duration = Duration::from_secs(20);
/// How long one that's asked to end has for that.
const ENDS: Duration = Duration::from_secs(5);
/// How long the version that's chosen has to be put in place before the app opens as it is.
const PLACES: Duration = Duration::from_secs(10);
/// How long the updater has to decide: longer than a version has to open, twice.
const DECIDES: Duration = Duration::from_secs(6 * 60);
/// How long nothing of the app is open before it's opened again.
const GONE: Duration = Duration::from_secs(3);
/// How long the updater has to go back from a version that crashes, before this does.
const GOES_BACK: Duration = Duration::from_secs(20);
/// How long an administrator has to answer, before the app opens as it was.
const ANSWERS: Duration = Duration::from_secs(2 * 60);
/// How often the app is opened until it runs.
const OPENS: u32 = 5;
const LOOKS: Duration = Duration::from_millis(250);

/// What brings the app back once process `goes` is gone (`--bring-back`), or puts the version that's chosen
/// in place only, as the app closes (`reopen` false). It's the app's own program, so macOS lets it change
/// the app as it lets the app. It decides nothing that the updater does, in the app's folder. Whatever comes
/// of the update, a person who pressed Restart has an app again ([`opens`]).
pub fn bring_back(app: &App, goes: u32, reopen: bool, admin: &dyn Fn(&[String]) -> Option<Command>) -> i32 {
    if !reopen {
        return i32::from(!is_gone(goes, CLOSES) || !app.put_from_app());
    }
    let going = Running::of(goes).filter(|_| app.mac_running().iter().any(|(id, _)| *id == goes));
    if !is_gone(goes, GOES)
        && let Some(going) = going
    {
        // (It was told to quit, and what's typed is kept as it's typed: Force Quit is all that's left.)
        for signal in [libc::SIGTERM, libc::SIGKILL] {
            going.signal(signal);
            if is_gone(goes, ENDS) {
                break;
            }
        }
    }
    let Some(bundle) = app.bundle().or_else(own_bundle) else { return 1 };
    let _ = fs::remove_file(app.folder.join(HELD));
    let _ = write_whole(&app.folder.join(HELPER), &format!("{}\n", std::process::id()));
    let done = brought_back(app, &bundle, &By { admin, open: &open, answers: ANSWERS });
    let _ = fs::remove_file(app.folder.join(HELPER));
    i32::from(!done)
}

/// Whether process `id` went within `limit`.
fn is_gone(id: u32, limit: Duration) -> bool {
    let until = Instant::now() + limit;
    while runs(id) {
        if Instant::now() >= until {
            return false;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    true
}

/// The bundle this program was opened from.
fn own_bundle() -> Option<PathBuf> {
    let own = std::env::current_exe().ok()?;
    own.ancestors().find(|folder| folder.extension().is_some_and(|kind| kind == "app")).map(Path::to_path_buf)
}

/// What bringing the app back is done by.
struct By<'a> {
    /// The command that asks for an administrator's password, and is as long at it as what's run as one.
    admin: &'a dyn Fn(&[String]) -> Option<Command>,
    open: &'a dyn Fn(&Path),
    answers: Duration,
}

/// An administrator who's asked.
struct Asked(Child);

impl Asked {
    fn answered(&mut self) -> bool {
        !matches!(self.0.try_wait(), Ok(None))
    }

    /// Takes the question away. (Where it's approved in this very moment, the swap waits for the app to be
    /// closed, as it does for any that's open.)
    fn end(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Whether what an administrator let in is at work: it holds the folder it keeps versions in.
fn admin_works(bundle: &Path) -> bool {
    use std::os::fd::AsRawFd as _;
    let Some(kept) = bundle.parent().and_then(|parent| fs::File::open(parent.join(KEPT)).ok()) else { return false };
    // SAFETY: an open folder's lock, let go with it.
    unsafe { libc::flock(kept.as_raw_fd(), libc::LOCK_SH | libc::LOCK_NB) != 0 }
}

/// Whether a person has an app now.
fn brought_back(app: &App, bundle: &Path, by: &By) -> bool {
    // (Where only an administrator may change it, they're asked now, as a person pressed Restart. Not while
    // another copy of this account's is open: the swap would wait for that one.)
    let for_admin = (app.spot() == Spot::Administrator && app.mac_running().is_empty()).then(|| {
        let (have, want) = (Info::of(bundle)?.version, app.current()?);
        (have != want).then_some(())?;
        let _ = app.note_placed(&[&have, &want]);
        Some(vec![app.folder().to_string_lossy().into_owned(), bundle.to_string_lossy().into_owned(), have, want])
    });
    let asked = for_admin.flatten().map(|arguments| (by.admin)(&arguments).and_then(|mut command| command.spawn().ok()).map(Asked));
    match follow(app, bundle, by, asked) {
        Came::Back | Came::Closed => true,
        Came::NotYet => opens(app, bundle, by),
    }
}

/// How the app stands as nothing is left to follow.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Came {
    /// It ran since it was opened.
    Back,
    /// A person closed it.
    Closed,
    /// Nothing says that a person has an app.
    NotYet,
}

fn open(bundle: &Path) {
    let _ = Command::new("/usr/bin/open").arg(bundle).stdout(Stdio::null()).stderr(Stdio::null()).status();
}

/// Opens the app until it runs: every way out that doesn't know of an app that does ends here.
fn opens(app: &App, bundle: &Path, by: &By) -> bool {
    use std::os::unix::process::CommandExt as _;
    for time in 1..=OPENS {
        // (Its own program at last, where macOS can't open the bundle.)
        match Info::of(bundle).filter(|_| time == OPENS) {
            Some(info) => drop(Command::new(info.program(bundle)).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).process_group(0).spawn()),
            None => (by.open)(bundle),
        }
        let until = Instant::now() + GONE;
        while Instant::now() < until {
            if !app.mac_running().is_empty() {
                return true;
            }
            std::thread::sleep(LOOKS);
        }
    }
    false
}

/// Opens the app once the version that's chosen is in place, and again where the updater goes back.
/// (`asked`: where an administrator is needed, the one who was asked, if that could be.)
fn follow(app: &App, bundle: &Path, by: &By, mut asked: Option<Option<Asked>>) -> Came {
    let asks = Instant::now();
    let since = openings::now();
    let (mut began, mut seen) = (asks, asks);
    let mut opened: Option<(String, u32)> = None;
    let mut came = Came::NotYet;
    let mut held = InTheWay::NotOurs.words();
    let mut crashes: Option<Instant> = None;
    loop {
        // (Before what's in place is read: it may be put there as this ends.)
        let mut answered = asked.as_mut().is_none_or(|asked| asked.as_mut().is_none_or(Asked::answered));
        if !answered && opened.is_none() && asks.elapsed() > by.answers && !admin_works(bundle)
            && let Some(Some(asked)) = &mut asked
        {
            asked.end();
            answered = true;
        }
        // (Waiting for a password uses up none of the time there is to decide.)
        if opened.is_none() && !answered {
            began = Instant::now();
        }
        let (at, want) = (Info::of(bundle).map(|info| info.version), app.current());
        let running = !app.mac_running().is_empty();
        if running {
            seen = Instant::now();
            if opened.is_some() {
                came = Came::Back;
            }
        }
        let gone = seen.elapsed() > GONE;
        if at != want && asked.is_none() {
            match if running { Ok(Some(InTheWay::Open)) } else { app.place_from_app() } {
                Ok(None) => {}
                Ok(Some(way)) => held = way.words(),
                Err(error) => {
                    held = failed_words(&error);
                    if app.exchange_failed(bundle) {
                        return Came::NotYet;
                    }
                }
            }
        }
        let at = Info::of(bundle).map(|info| info.version);
        let decided = app.previous().is_none() && at == want;
        match (&mut opened, at.as_ref().filter(|at| Some(*at) == want.as_ref())) {
            // (It's in place: opened, and once more where it went before it said that it's open.)
            (None, Some(at)) => {
                // Only now can the trial open. Waiting for a password or copying the
                // bundle must never use up the time it has to prove itself.
                let _ = app.note_restarts();
                (by.open)(bundle);
                opened = Some((at.clone(), 1));
                (seen, came) = (Instant::now(), Came::NotYet);
            }
            (Some((version, times)), Some(at)) if !running && gone && (version != at || *times < 2 && !decided) => {
                if version == at && app.closed_since(since) {
                    return Came::Closed;
                }
                *times = if version == at { *times + 1 } else { 1 };
                *version = at.clone();
                (by.open)(bundle);
                (seen, came) = (Instant::now(), Came::NotYet);
            }
            _ => {}
        }
        // (By what's seen since it was opened last: what another version did says nothing of this one.)
        let gone = seen.elapsed() > GONE;
        if decided && opened.as_ref().is_some_and(|(version, _)| Some(version) == at.as_ref()) && (running || gone) {
            return came;
        }
        // (It wasn't put in place, or an administrator didn't let it: the app opens as it is, says so, and
        // the updater goes on later.)
        if opened.is_none() && answered && (asked.is_some() || began.elapsed() > PLACES) {
            let _ = app.note_held(if asked.is_some() { NOT_APPROVED } else { held });
            return Came::NotYet;
        }
        // (Nothing decides that it doesn't open: as the launcher elsewhere, the one before opens.)
        if running || !app.crashes() {
            crashes = None;
        } else if crashes.get_or_insert_with(Instant::now).elapsed() > GOES_BACK {
            let _ = app.back_from_crashes();
            crashes = None;
        }
        if began.elapsed() > DECIDES {
            return if running { Came::Back } else if app.closed_since(since) { Came::Closed } else { Came::NotYet };
        }
        std::thread::sleep(LOOKS);
    }
}

impl App {
    fn put_from_app(&self) -> bool {
        self.place_from_app().is_ok_and(|way| way.is_none())
    }

    /// Chooses the version before the one that crashes, where the updater doesn't.
    fn back_from_crashes(&self) -> io::Result<()> {
        let Some(_lock) = self.lock(Duration::ZERO)? else { return Ok(()) };
        match self.previous().filter(|_| self.crashes()) {
            Some(previous) => self.select(&previous, None),
            None => Ok(()),
        }
    }
}

/// A protected parent alone doesn't make a program safe to run as root.
/// Check every path component, including who could chmod or rename it.
/// /Applications is normally root:admin 0775. Never elevate there if this
/// account can change it, including via a writable ancestor.
fn protected_program(bundle: &Path) -> bool {
    if !valid_bundle(&bundle.to_string_lossy()) {
        return false;
    }
    let program = bundle.join("Contents/MacOS/kuvo");
    program.ancestors().all(|path| {
        let Ok(meta) = fs::symlink_metadata(path) else { return false };
        let applications = path == Path::new("/Applications") && meta.gid() == 80;
        let mask = if applications { 0o6002 } else { 0o6022 };
        meta.uid() == 0 && meta.mode() & mask == 0 && !writable(path)
            && if path == program { meta.is_file() } else { meta.is_dir() }
    }) && accessible_launch_path(bundle, &program).is_ok()
}

/// Pin the running helper, not the executable that happens to occupy a path
/// after the password dialog. The system shell independently checks the path,
/// signature and hash before it runs a single instruction from that bundle.
pub fn as_admin_command(program: &Path, arguments: &[String]) -> String {
    let [_, path, _, _] = arguments else { return String::new() };
    let bundle = Path::new(path);
    if !protected_program(bundle) || program != bundle.join("Contents/MacOS/kuvo")
        || std::env::current_exe().as_deref().ok() != Some(program)
    {
        return String::new();
    }
    let Ok(shown) = Command::new("/usr/bin/codesign")
        .args(["-dv", "--verbose=4", &std::process::id().to_string()]).output() else { return String::new() };
    let text = String::from_utf8_lossy(&shown.stderr);
    let value = |key: &str| text.lines().find_map(|line| line.strip_prefix(key));
    let (Some(team), Some(id), Some(hash)) = (value("TeamIdentifier="), value("Identifier="), value("CDHash=")) else { return String::new() };
    if !shown.status.success() || team.is_empty() || !team.bytes().all(|b| b.is_ascii_alphanumeric())
        || !valid_identifier(id) || hash.len() != 40 || !hash.bytes().all(|b| b.is_ascii_hexdigit())
        || Info::of(bundle).is_none_or(|info| info.id != id || info.program(bundle) != program)
    {
        return String::new();
    }
    let requirement = signing_requirement(team, id);
    let quote = |text: &str| format!("'{}'", text.replace('\'', r"'\''"));
    let words = [quote(&program.to_string_lossy()), quote(&requirement), quote(hash)]
        .into_iter().chain(arguments.iter().map(|argument| quote(argument))).collect::<Vec<_>>().join(" ");
    format!("set -- {words}\n{}", include_str!("admin.sh"))
}

fn valid_identifier(id: &str) -> bool {
    !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))
}

fn signing_requirement(team: &str, id: &str) -> String {
    format!("anchor apple generic and certificate leaf[subject.OU] = \"{team}\" and identifier \"{id}\"")
}

/// What the app's program is run with as an administrator.
pub const AS_ADMIN: &str = "--put-in-place-as-admin";

/// What asks for an administrator's password, as macOS does, and runs `command` as one: it ends once that has.
pub fn asks_for_admin(command: &str) -> Option<Command> {
    if command.is_empty() {
        return None;
    }
    // Pass the command as data. Never interpolate paths into AppleScript.
    let script = "on run argv\n do shell script (item 1 of argv) with prompt \"Kuvo wants to install its update.\" with administrator privileges\nend run";
    let mut asks = Command::new("/usr/bin/osascript");
    asks.args(["-e", script, command]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    Some(asks)
}

/// What an administrator runs ([`AS_ADMIN`]): `folder` is the app's, `bundle` where it is; `have` is there
/// now and `want` is chosen. While the updater decides whether `want` stays, this puts what it chooses of
/// the two in place, each time the app is closed. Only those two, and only a bundle signed as the one that's
/// there now: what's taken from the account's folder is copied beside the app first, where the account
/// can't change it, and checked there. Ends once it's decided, or after a while.
pub fn put_in_place_as_admin(arguments: &[String]) -> i32 {
    put_in_place_as(App::mac, arguments)
}

/// The same with the app `app` makes of its folder: a test's is [`App::mac_fixture`].
pub fn put_in_place_as(app: impl Fn(PathBuf) -> App, arguments: &[String]) -> i32 {
    let [folder, bundle, have, want] = arguments else { return 2 };
    let (app, bundle) = (app(folder.into()), PathBuf::from(bundle));
    if !valid_bundle(&bundle.to_string_lossy()) || !version::valid(have) || !version::valid(want) || app.bundle().as_deref() != Some(bundle.as_path()) {
        return 2;
    }
    // (Only this very app's: the program that runs is its own, from the bundle the account can't change.)
    let Some(first) = Info::of(&bundle).filter(|info| info.version == *have && info.executable == "kuvo" && valid_identifier(&info.id)) else { return 2 };
    let me = effective_uid();
    if std::env::current_exe().as_deref().ok() != Some(first.program(&bundle).as_path())
        || checked_bundle(&bundle, have, &first, me).is_err()
        || (me == 0 && team(&bundle).is_none())
        || verify(&bundle, &bundle).is_err()
    {
        return 2;
    }
    let Some(parent) = bundle.parent() else { return 2 };
    let kept = parent.join(KEPT);
    use std::os::unix::fs::{DirBuilderExt as _, PermissionsExt as _};
    // (Made by whoever runs this, an administrator, and only they write there; the account reads it, as
    // its updater looks there for the version to go back to.)
    if fs::symlink_metadata(&kept).is_ok_and(|there| !there.is_dir() || there.uid() != me) {
        return 2;
    }
    if !kept.exists() && fs::DirBuilder::new().mode(0o755).create(&kept).is_err() {
        return 1;
    }
    let Ok(directory) = fs::File::open(&kept) else { return 1 };
    use std::os::fd::AsRawFd as _;
    // SAFETY: the open directory holds this lock for the whole decision.
    if unsafe { libc::flock(directory.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0
        || protected_tree(&kept, me).is_err() || name_kept(&kept).is_err()
        || directory.set_permissions(fs::Permissions::from_mode(0o755)).is_err()
    {
        return 1;
    }
    let began = Instant::now();
    loop {
        let Some(at) = Info::of(&bundle).map(|info| info.version) else { return 1 };
        let chosen = app.current().filter(|chosen| chosen == have || chosen == want);
        if chosen.as_ref() == Some(&at) && app.previous().is_none() {
            // It's decided, and in place: what was kept for it goes. Not under another account that has it
            // open: it goes after the next update then.
            if !app.another_runs_in(&kept) {
                let _ = fs::remove_dir_all(&kept);
            }
            return 0;
        }
        // (No lock of the account's is taken: nothing of an administrator's is left in its folder. Its
        // updater leaves the swap to this while the app's own program brings it back.)
        if let Some(chosen) = chosen.filter(|chosen| *chosen != at)
            && app.mac_running().is_empty()
            && let Err(error) = swap_as_admin(&app, &bundle, &kept, (&at, &chosen), &first, me)
        {
            // (What's kept stays: it may be the version to go back to.)
            eprintln!("Kuvo {chosen} couldn’t be put in place: {error}");
            return 1;
        }
        if began.elapsed() > DECIDES {
            return 0;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

/// Each of the versions an administrator keeps named after the bundle in it (a power cut between a swap and
/// its rename leaves the one that was in place under the other's name), and nothing else there.
fn name_kept(kept: &Path) -> io::Result<()> {
    for entry in fs::read_dir(kept)?.flatten() {
        let folder = entry.path();
        let name = folder.file_name().and_then(|name| name.to_str()).unwrap_or_default().to_owned();
        match Info::of(&folder) {
            Some(info) if name != format!("v_{}", info.version) && !name.ends_with(".next") => {
                let right = kept.join(format!("v_{}", info.version));
                if right.exists() { fs::remove_dir_all(&folder)? } else { fs::rename(&folder, &right)? }
            }
            Some(_) if !name.ends_with(".next") => {}
            _ => fs::remove_dir_all(&folder)?,
        }
    }
    Ok(())
}

/// A newly copied bundle and a copy left by a previous attempt must satisfy
/// the same checks. Do not follow symlinks when inspecting ownership or modes.
fn protected_tree(path: &Path, me: u32) -> io::Result<()> {
    let result = Command::new("/usr/bin/find")
        .arg("-P").arg(path)
        .args(["(", "!", "-user", &me.to_string(), "-o", "-acl", "-o", "(", "!", "-type", "l", "-a", "-perm", "+6022", ")", ")", "-print"])
        .output()?;
    if !result.status.success() || !result.stdout.is_empty() || !fs::symlink_metadata(path)?.is_dir() {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(())
}

// Root can verify an owner-only copy that the account cannot even
// identify after the swap. Without the plist the trial cannot start
// or roll back. Check the launch path on both sides of the exchange.
fn accessible_launch_path(path: &Path, program: &Path) -> io::Result<()> {
    let contents = path.join("Contents");
    for entry in [path, &contents, &contents.join("MacOS"), program] {
        if fs::symlink_metadata(entry)?.mode() & 0o055 != 0o055 {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
    }
    let plist = fs::symlink_metadata(contents.join("Info.plist"))?;
    if !plist.is_file() || plist.mode() & 0o044 != 0o044 {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(())
}

fn checked_bundle(path: &Path, version: &str, first: &Info, me: u32) -> io::Result<()> {
    protected_tree(path, me)?;
    let real = path.canonicalize()?;
    let program = first.program(path);
    accessible_launch_path(path, &program)?;
    if program.canonicalize()? != first.program(&real) || !fs::symlink_metadata(&program)?.is_file()
        || Info::of(path).is_none_or(|info| info.version != version || info.id != first.id || info.executable != first.executable)
    {
        return Err(io::Error::other("it isn’t that version of Kuvo"));
    }
    Ok(())
}

/// Only the private wrapper is created in the traversable recovery directory.
/// ditto may preserve the source's ownership and mode, including on the root
/// of the copy, so the wrapper must never itself be the copy destination.
fn stage_as_admin(source: &Path, kept: &Path, ready: &Path, me: u32, check: impl FnOnce(&Path) -> io::Result<()>) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt as _;
    let private = kept.join(format!("{}.next", std::process::id()));
    fs::DirBuilder::new().mode(0o700).create(&private)?;
    let staged = private.join("bundle");
    let copy = || -> io::Result<()> {
        protected_tree(&private, me)?;
        let run = |tool: &str, arguments: &[&std::ffi::OsStr]| -> io::Result<()> {
            let done = Command::new(tool).args(arguments).status()?;
            if done.success() { Ok(()) } else { Err(io::Error::other(format!("{tool} failed"))) }
        };
        run("/usr/bin/ditto", &["--noacl".as_ref(), "--noqtn".as_ref(), "--norsrc".as_ref(), "--noextattr".as_ref(), source.as_os_str(), staged.as_os_str()])?;
        if !fs::symlink_metadata(&staged)?.is_dir() {
            return Err(io::ErrorKind::InvalidData.into());
        }
        run("/bin/chmod", &["-RP".as_ref(), "-N".as_ref(), staged.as_os_str()])?;
        run("/bin/chmod", &["-RP".as_ref(), "u-s,g-s,go-w".as_ref(), staged.as_os_str()])?;
        run("/usr/sbin/chown", &["-RPh".as_ref(), format!("{me}:{}", unsafe_getegid()).as_ref(), staged.as_os_str()])?;
        check(&staged)?;
        rename(&staged, ready, libc::RENAME_EXCL)?;
        sync(kept);
        Ok(())
    };
    let result = copy();
    let _ = fs::remove_dir_all(private);
    result
}

fn swap_as_admin(app: &App, bundle: &Path, kept: &Path, (at, chosen): (&str, &str), first: &Info, me: u32) -> io::Result<()> {
    let ready = kept.join(format!("v_{chosen}"));
    checked_bundle(bundle, at, first, me)?;
    let signing_team = team(bundle);
    if me == 0 && signing_team.is_none() {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let check = |candidate: &Path| -> io::Result<()> {
        checked_bundle(candidate, chosen, first, me)?;
        verify_with_team(candidate, bundle, signing_team.as_deref()).map_err(io::Error::other)
    };
    if !ready.try_exists()? {
        stage_as_admin(&app.kept_bundle(chosen), kept, &ready, me, check)?;
    }
    // Check the actual replacement immediately before EVERY exchange, also
    // on rollback. A directory name is neither identity nor a signature.
    check(&ready)?;
    // (Copying and checking take a while, and the app may have opened since: it goes in once that's closed.)
    if !app.mac_running().is_empty() {
        return Ok(());
    }
    swap(bundle, &ready)?;
    fs::rename(&ready, kept.join(format!("v_{at}")))?;
    sync(kept);
    touch(bundle);
    Ok(())
}

fn effective_uid() -> u32 {
    // SAFETY: a plain call.
    unsafe { libc::geteuid() }
}

fn unsafe_getegid() -> u32 {
    // SAFETY: a plain call.
    unsafe { libc::getegid() }
}

/// The team a bundle is signed by; none where it's signed ad hoc, or not at all.
fn team(bundle: &Path) -> Option<String> {
    let shown = Command::new("/usr/bin/codesign").arg("-dv").arg(bundle).output().ok()?;
    shown.status.success().then_some(())?;
    String::from_utf8_lossy(&shown.stderr).lines().find_map(|line| line.strip_prefix("TeamIdentifier=").map(str::to_owned)).filter(|team| team != "not set" && team.bytes().all(|byte| byte.is_ascii_alphanumeric()))
}

// MARK: Checking a version

/// Whether `new` may take `old`'s place: whole, as its signature says, Kuvo with the same ID, signed as `old`
/// is (by the same team, where it's signed by one), and made for this macOS. (That it's Kuvo's release is the
/// signed manifest's, checked before.) Why not,
/// in a sentence.
pub fn verify(new: &Path, old: &Path) -> Result<(), String> {
    verify_with_team(new, old, team(old).as_deref())
}

fn verify_with_team(new: &Path, old: &Path, expected: Option<&str>) -> Result<(), String> {
    let bad = || "Kuvo’s new version isn’t signed as Kuvo is, so it wasn’t used.".to_owned();
    let (Some(info), Some(was)) = (Info::of(new), Info::of(old)) else { return Err(bad()) };
    if info.id != was.id || !valid_identifier(&info.id) {
        return Err(bad());
    }
    let codesign = |arguments: &[&str]| Command::new("/usr/bin/codesign").args(arguments).output();
    let checked = codesign(&["--verify", "--deep", "--strict", &new.to_string_lossy()]).map_err(|_| bad())?;
    if !checked.status.success() {
        return Err(bad());
    }
    if let Some(team) = expected {
        let requirement = format!("-R={}", signing_requirement(team, &info.id));
        if !codesign(&["--verify", &requirement, &new.to_string_lossy()]).is_ok_and(|done| done.status.success()) {
            return Err(bad());
        }
    }
    if let Some(minimum) = &info.minimum
        && let Some(here) = this_macos()
        && older(&here, minimum)
    {
        return Err(format!("Kuvo’s new version needs macOS {minimum} or newer; this Mac has {here}."));
    }
    Ok(())
}

/// This Mac's macOS version ("26.1").
fn this_macos() -> Option<String> {
    let mut buffer = [0u8; 64];
    let mut size = buffer.len();
    // SAFETY: a buffer and its size, as sysctlbyname takes them.
    let done = unsafe { libc::sysctlbyname(c"kern.osproductversion".as_ptr(), buffer.as_mut_ptr().cast(), &mut size, std::ptr::null_mut(), 0) };
    (done == 0).then(|| String::from_utf8_lossy(&buffer[..size.saturating_sub(1)]).into_owned())
}

/// Whether macOS version `one` is older than `other`.
fn older(one: &str, other: &str) -> bool {
    let numbers = |text: &str| text.split('.').map(|part| part.parse::<u32>().unwrap_or(0)).chain(std::iter::repeat(0)).take(3).collect::<Vec<_>>();
    numbers(one) < numbers(other)
}

// MARK: The system

/// Swaps two folders in one step: each is where the other was.
pub fn swap(one: &Path, other: &Path) -> io::Result<()> {
    rename(one, other, libc::RENAME_SWAP)
}

fn rename(one: &Path, other: &Path, flags: libc::c_uint) -> io::Result<()> {
    use std::os::unix::ffi::OsStrExt as _;
    let c = |path: &Path| std::ffi::CString::new(path.as_os_str().as_bytes()).map_err(io::Error::other);
    let (one_c, other_c) = (c(one)?, c(other)?);
    // SAFETY: two paths, as renamex_np takes them.
    if unsafe { libc::renamex_np(one_c.as_ptr(), other_c.as_ptr(), flags) } != 0 {
        return Err(io::Error::last_os_error());
    }
    for folder in [one.parent(), other.parent()].into_iter().flatten() {
        sync(folder);
    }
    Ok(())
}

fn sync(folder: &Path) {
    let _ = fs::File::open(folder).and_then(|folder| folder.sync_all());
}

/// Finder and the Dock see the new version's icon and name.
fn touch(bundle: &Path) {
    let _ = Command::new("/usr/bin/touch").arg(bundle).status();
}

fn writable(path: &Path) -> bool {
    access(path, libc::W_OK)
}

fn access(path: &Path, mode: i32) -> bool {
    use std::os::unix::ffi::OsStrExt as _;
    std::ffi::CString::new(path.as_os_str().as_bytes()).is_ok_and(|path| {
        // SAFETY: a path, as access takes it.
        unsafe { libc::access(path.as_ptr(), mode) == 0 }
    })
}

fn read_only(path: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt as _;
    let Ok(path) = std::ffi::CString::new(path.as_os_str().as_bytes()) else { return true };
    // SAFETY: a plain C struct, all zeroes, for statfs to fill.
    let mut stats: libc::statfs = unsafe { std::mem::zeroed() };
    // SAFETY: a path and a statfs to fill.
    unsafe { libc::statfs(path.as_ptr(), &mut stats) == 0 && stats.f_flags & libc::MNT_RDONLY as u32 != 0 }
}

/// Whether process `id` runs.
pub fn runs(id: u32) -> bool {
    // SAFETY: signal 0 only asks whether the process is there.
    libc::pid_t::try_from(id).is_ok_and(|id| id > 0 && (unsafe { libc::kill(id, 0) } == 0 || io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)))
}

/// Whether `program` is the app's own: in the bundle where the app is, or in a kept version's. (Never
/// another program one carries, as the copy of Kuvo Helper: that says nothing of the app being open.)
fn is_app_program(program: &Path, bundle: Option<&Path>, versions: &Path) -> bool {
    let kept = || Some(versions.join(program.strip_prefix(versions).ok()?.components().next()?).join(BUNDLE));
    bundle.map(Path::to_path_buf).into_iter().chain(kept()).any(|bundle| program.starts_with(bundle.join("Contents/MacOS")))
}

/// The program process `id` runs.
fn program_of(id: u32) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStrExt as _;
    let mut path = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: a buffer and its size.
    let read = unsafe { libc::proc_pidpath(libc::c_int::try_from(id).ok()?, path.as_mut_ptr().cast(), path.len() as u32) };
    let read = usize::try_from(read).ok().filter(|read| *read > 0)?;
    Some(PathBuf::from(std::ffi::OsStr::from_bytes(&path[..read])))
}

/// The account process `id` runs as, which any account may ask.
fn account_of(id: u32) -> Option<u32> {
    // SAFETY: a plain C struct, all zeroes, for proc_pidinfo to fill.
    let mut info: libc::proc_bsdshortinfo = unsafe { std::mem::zeroed() };
    let size = size_of::<libc::proc_bsdshortinfo>() as libc::c_int;
    // SAFETY: a struct and its size.
    let read = unsafe { libc::proc_pidinfo(libc::c_int::try_from(id).ok()?, libc::PROC_PIDT_SHORTBSDINFO, 0, (&raw mut info).cast(), size) };
    (read == size).then_some(info.pbsi_uid)
}

/// Every process this account may see, by its number and its program.
fn all_processes() -> Vec<(u32, PathBuf)> {
    use std::os::unix::ffi::OsStrExt as _;
    let mut ids = vec![0 as libc::pid_t; 8192];
    // SAFETY: a buffer and its size in bytes.
    let count = unsafe { libc::proc_listallpids(ids.as_mut_ptr().cast(), (ids.len() * size_of::<libc::pid_t>()) as libc::c_int) };
    ids.truncate(usize::try_from(count).unwrap_or(0));
    ids.into_iter()
        .filter_map(|id| {
            let mut path = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
            // SAFETY: a buffer and its size.
            let read = unsafe { libc::proc_pidpath(id, path.as_mut_ptr().cast(), path.len() as u32) };
            let read = usize::try_from(read).ok().filter(|read| *read > 0)?;
            Some((u32::try_from(id).ok()?, PathBuf::from(std::ffi::OsStr::from_bytes(&path[..read]))))
        })
        .collect()
}

fn write_whole(file: &Path, text: &str) -> io::Result<()> {
    if let Some(folder) = file.parent() {
        fs::create_dir_all(folder)?;
    }
    let new = versions::beside(file, &format!(".{}", std::process::id()));
    let mut written = fs::File::create(&new)?;
    written.write_all(text.as_bytes())?;
    written.sync_all()?;
    drop(written);
    fs::rename(&new, file).inspect_err(|_| drop(fs::remove_file(&new)))
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead as _, Read as _};

    use super::*;

    const PLIST: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
	<key>CFBundleExecutable</key>
	<string>kuvo</string>
	<key>CFBundleIdentifier</key>
	<string>run.kuvo.code</string>
	<key>CFBundleShortVersionString</key>
	<string>0.8.1</string>
	<key>LSMinimumSystemVersion</key>
	<string>26.0</string>
	<key>KuvoUpdates</key>
	<true/>
</dict></plist>"#;

    fn bundle(folder: &Path, plist: &str) -> PathBuf {
        let bundle = folder.join("Kuvo.app");
        fs::create_dir_all(bundle.join("Contents/MacOS")).unwrap();
        fs::write(bundle.join("Contents/Info.plist"), plist).unwrap();
        fs::write(bundle.join("Contents/MacOS/kuvo"), "").unwrap();
        bundle
    }

    #[test]
    fn a_bundle_says_what_it_is_and_nothing_leads_out_of_it() {
        let folder = tempfile::tempdir().unwrap();
        let info = Info::of(&bundle(folder.path(), PLIST)).unwrap();
        assert_eq!(info, Info { id: "run.kuvo.code".into(), version: "0.8.1".into(), executable: "kuvo".into(), minimum: Some("26.0".into()) });
        for evil in [PLIST.replace(">kuvo<", ">../../bin/sh<"), PLIST.replace(">0.8.1<", ">../x<"), PLIST.replace("CFBundleExecutable", "Nothing")] {
            assert_eq!(Info::of(&bundle(folder.path(), &evil)), None, "{evil}");
        }
        for not in ["Kuvo.app", "/Applications/../tmp/Kuvo.app", "/Applications/Kuvo", "/Applications/./Kuvo.app"] {
            assert!(!valid_bundle(not), "{not}");
        }
        assert!(valid_bundle("/Applications/Kuvo.app"));
        assert!(older("15.7", "26.0") && !older("26.0", "26") && !older("26.1", "26.0"));
    }

    #[test]
    fn only_the_apps_own_program_says_its_open() {
        let (app, versions) = (Path::new("/Applications/Kuvo.app"), Path::new("/Users/sam/.kuvo-code/app/versions"));
        let kept = versions.join("v_0.8.1").join(BUNDLE);
        for bundle in [app, &kept] {
            assert!(is_app_program(&bundle.join("Contents/MacOS/kuvo"), Some(app), versions));
            assert!(!is_app_program(&bundle.join("Contents/Library/Kuvo Helper.app/Contents/MacOS/Kuvo Helper"), Some(app), versions));
        }
        assert!(is_app_program(&kept.join("Contents/MacOS/kuvo"), None, versions));
        assert!(!is_app_program(Path::new("/Applications/Other.app/Contents/MacOS/kuvo"), Some(app), versions));
    }

    // A read-only bundle stands in for one installed by a different account. Both
    // programs are inert copies of the test binary, signed ad hoc without an identity.
    struct ReadOnlyFixture(fs::File);

    impl Drop for ReadOnlyFixture {
        fn drop(&mut self) {
            use std::os::unix::fs::PermissionsExt as _;
            self.0.set_permissions(fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    fn shared_install(root: &Path) -> (App, PathBuf, ReadOnlyFixture) {
        use std::os::unix::fs::PermissionsExt as _;
        let app = App::mac(root.join("app"));
        let plist = PLIST.replace("26.0", "13.0");
        let there = bundle(&root.join("Applications"), &plist);
        let next = bundle(root, &plist.replace("0.8.1", "0.8.2"));
        for path in [&there, &next] {
            fs::copy(std::env::current_exe().unwrap(), path.join("Contents/MacOS/kuvo")).unwrap();
            assert!(Command::new("/usr/bin/codesign").args(["--force", "--sign", "-"]).arg(path).status().unwrap().success());
        }
        fs::set_permissions(&there, fs::Permissions::from_mode(0o555)).unwrap();
        app.note_bundle(&there).unwrap();
        assert!(app.adopt().unwrap());
        fs::create_dir_all(app.version_folder("0.8.2")).unwrap();
        fs::rename(next, app.kept_bundle("0.8.2")).unwrap();
        app.select("0.8.2", Some("0.8.1")).unwrap();
        let fixture = ReadOnlyFixture(fs::File::open(&there).unwrap());
        (app, there, fixture)
    }

    #[test]
    fn a_shared_install_updates_and_goes_back_without_an_administrator() {
        let scratch = tempfile::tempdir().unwrap();
        let (app, there, _fixture) = shared_install(scratch.path());
        let original = fs::metadata(&there).unwrap().ino();
        assert_eq!(app.spot(), Spot::Writable);
        assert!(app.put_in_place().unwrap());
        assert_eq!(app.bundle_info().unwrap().version, "0.8.2");
        let restarted = App::mac(app.folder());
        assert!(restarted.adopt().unwrap());
        restarted.select("0.8.1", None).unwrap();
        assert!(restarted.put_in_place().unwrap());
        assert_eq!(fs::metadata(&there).unwrap().ino(), original);
        assert!(!writable(&there));
        assert_eq!(Info::of(&app.kept_bundle("0.8.2")).unwrap().version, "0.8.2");
    }

    #[test]
    fn a_shared_install_recovers_either_side_of_the_exchange() {
        let scratch = tempfile::tempdir().unwrap();
        let (app, there, _fixture) = shared_install(scratch.path());
        assert!(app.put_in_place().unwrap());
        let other = app.program("0.8.1").unwrap().ancestors().nth(3).unwrap().to_owned();
        // Power lost after moving the candidate beside the old app, before exchanging them.
        swap(&there, &other).unwrap();
        app.note_placed(&["0.8.1", "0.8.2"]).unwrap();
        let restarted = App::mac(app.folder());
        assert!(restarted.adopt().unwrap());
        assert!(restarted.put_in_place().unwrap());
        assert_eq!(restarted.bundle_info().unwrap().version, "0.8.2");
        // Power lost after exchanging them, before recording completion.
        app.note_placed(&["0.8.1", "0.8.2"]).unwrap();
        let restarted = App::mac(app.folder());
        assert!(restarted.adopt().unwrap());
        restarted.select("0.8.1", None).unwrap();
        assert!(restarted.put_in_place().unwrap());
        assert_eq!(restarted.bundle_info().unwrap().version, "0.8.1");
    }

    #[test]
    fn a_shared_install_wont_resume_over_a_different_copy_of_the_same_release() {
        let scratch = tempfile::tempdir().unwrap();
        let (app, there, _fixture) = shared_install(scratch.path());
        assert!(app.put_in_place().unwrap());
        let other = app.program("0.8.1").unwrap().ancestors().nth(3).unwrap().to_owned();
        swap(&there, &other).unwrap();
        app.note_placed(&["0.8.1", "0.8.2"]).unwrap();
        let original = there.with_extension("original");
        fs::rename(&there, &original).unwrap();
        assert!(Command::new("/usr/bin/ditto").arg(&original).arg(&there).status().unwrap().success());
        let copy = ReadOnlyFixture(fs::File::open(&there).unwrap());
        assert!(app.adopt().unwrap());
        assert!(app.put_in_place().is_err());
        assert_eq!(fs::metadata(&there).unwrap().ino(), copy.0.metadata().unwrap().ino());
    }

    #[test]
    fn a_shared_install_requires_a_valid_rollback_before_it_updates() {
        let scratch = tempfile::tempdir().unwrap();
        let (app, there, _fixture) = shared_install(scratch.path());
        fs::write(there.join("Contents/MacOS/kuvo"), "damaged").unwrap();
        assert!(app.put_in_place().is_err());
        assert_eq!(app.bundle_info().unwrap().version, "0.8.1");
    }

    #[test]
    fn a_shared_install_never_overwrites_a_neighbor_or_uses_a_substitute_for_rollback() {
        let scratch = tempfile::tempdir().unwrap();
        let (app, there, _fixture) = shared_install(scratch.path());
        let key = identity(&app.kept_bundle("0.8.2")).unwrap();
        let neighbor = there.with_file_name(format!(".kuvo-{key}"));
        fs::write(&neighbor, "someone else's file").unwrap();
        assert_eq!(app.put_in_place().unwrap_err().kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read_to_string(&neighbor).unwrap(), "someone else's file");
        assert_eq!(app.bundle_info().unwrap().version, "0.8.1");
        fs::remove_file(&neighbor).unwrap();
        assert!(app.put_in_place().unwrap());
        app.select("0.8.1", None).unwrap();
        let moved = neighbor.with_extension("moved");
        fs::rename(&neighbor, &moved).unwrap();
        std::os::unix::fs::symlink(&moved, &neighbor).unwrap();
        assert!(app.put_in_place().is_err());
        assert_eq!(app.bundle_info().unwrap().version, "0.8.2");
        fs::remove_file(&neighbor).unwrap();
        fs::rename(&moved, &neighbor).unwrap();
        fs::write(neighbor.join("Contents/MacOS/kuvo"), "changed").unwrap();
        assert!(app.put_in_place().is_err());
        assert_eq!(app.bundle_info().unwrap().version, "0.8.2");
    }

    #[test]
    fn a_shared_install_leaves_sparkle_and_unsupported_locations_alone() {
        use std::os::unix::fs::PermissionsExt as _;
        let scratch = tempfile::tempdir().unwrap();
        let (app, there, _fixture) = shared_install(scratch.path());
        app.note_sparkle(true).unwrap();
        assert!(!app.put_in_place().unwrap());
        app.note_sparkle(false).unwrap();
        fs::set_permissions(there.parent().unwrap(), fs::Permissions::from_mode(0o777)).unwrap();
        assert!(matches!(app.spot(), Spot::Not(_)));
        assert!(!app.put_in_place().unwrap());
        assert_eq!(app.bundle_info().unwrap().version, "0.8.1");
        assert!(app.kept_bundle("0.8.2").exists());
    }

    #[test]
    fn admin_refuses_a_changeable_program_or_ancestor_before_approval() {
        use std::os::unix::fs::PermissionsExt as _;
        let scratch = tempfile::tempdir().unwrap();
        let (app, there, _fixture) = shared_install(scratch.path());
        let parent = there.parent().unwrap();
        let program = there.join("Contents/MacOS/kuvo");
        let arguments = vec![app.folder().display().to_string(), there.display().to_string(), "0.8.1".into(), "0.8.2".into()];
        let _restore = ReadOnlyFixture(fs::File::open(parent).unwrap());
        fs::set_permissions(parent, fs::Permissions::from_mode(0o555)).unwrap();
        assert!(writable(&program));
        assert!(matches!(app.spot(), Spot::Not(_)), "a protected parent doesn't protect its contents");
        assert!(as_admin_command(&program, &arguments).is_empty());
        fs::set_permissions(&program, fs::Permissions::from_mode(0o555)).unwrap();
        assert!(matches!(app.spot(), Spot::Not(_)), "the owner can change permissions or replace an ancestor");
        assert!(as_admin_command(&program, &arguments).is_empty());
    }

    #[test]
    fn admin_checks_kept_bundles_even_when_the_version_matches() {
        use std::os::unix::fs::PermissionsExt as _;
        for damage in [true, false] {
            let scratch = tempfile::tempdir().unwrap();
            let (app, there, _fixture) = shared_install(scratch.path());
            fs::set_permissions(&there, fs::Permissions::from_mode(0o755)).unwrap();
            let first = Info::of(&there).unwrap();
            let kept = there.parent().unwrap().join(KEPT);
            fs::create_dir(&kept).unwrap();
            let ready = kept.join("v_0.8.2");
            fs::rename(app.kept_bundle("0.8.2"), &ready).unwrap();
            if damage {
                fs::write(ready.join("Contents/MacOS/kuvo"), "broken").unwrap();
            } else {
                fs::write(ready.join("Contents/Info.plist"), PLIST.replace("26.0", "13.0").replace("0.8.1", "0.8.2").replace("run.kuvo.code", "run.kuvo.other")).unwrap();
                assert!(Command::new("/usr/bin/codesign").args(["--force", "--sign", "-"]).arg(&ready).status().unwrap().success());
            }
            assert!(swap_as_admin(&app, &there, &kept, ("0.8.1", "0.8.2"), &first, effective_uid()).is_err());
            assert_eq!(Info::of(&there), Some(first));
        }
    }

    #[test]
    fn admin_rejects_unsafe_permissions_even_on_a_signed_kept_copy() {
        use std::os::unix::fs::PermissionsExt as _;
        let scratch = tempfile::tempdir().unwrap();
        let (app, there, _fixture) = shared_install(scratch.path());
        fs::set_permissions(&there, fs::Permissions::from_mode(0o755)).unwrap();
        let first = Info::of(&there).unwrap();
        let kept = there.parent().unwrap().join(KEPT);
        fs::create_dir(&kept).unwrap();
        let ready = kept.join("v_0.8.2");
        fs::rename(app.kept_bundle("0.8.2"), &ready).unwrap();
        fs::set_permissions(ready.join("Contents/MacOS/kuvo"), fs::Permissions::from_mode(0o6777)).unwrap();
        assert!(swap_as_admin(&app, &there, &kept, ("0.8.1", "0.8.2"), &first, effective_uid()).is_err());
        assert_eq!(Info::of(&there), Some(first));
    }

    #[test]
    fn admin_never_swaps_in_a_bundle_only_its_owner_can_open() {
        use std::os::unix::fs::PermissionsExt as _;
        let scratch = tempfile::tempdir().unwrap();
        let (app, there, _fixture) = shared_install(scratch.path());
        fs::set_permissions(&there, fs::Permissions::from_mode(0o755)).unwrap();
        let first = Info::of(&there).unwrap();
        let kept = there.parent().unwrap().join(KEPT);
        fs::create_dir(&kept).unwrap();
        // A restrictive build umask survives the zip and signature checks.
        // After chown, only root would be able to read the version or start it.
        let source = app.kept_bundle("0.8.2");
        fs::set_permissions(&source, fs::Permissions::from_mode(0o700)).unwrap();
        verify(&source, &there).unwrap();
        assert!(swap_as_admin(&app, &there, &kept, ("0.8.1", "0.8.2"), &first, effective_uid()).is_err());
        assert_eq!(Info::of(&there), Some(first));
    }

    #[test]
    fn admin_never_swaps_under_an_app_that_opened_as_its_version_was_copied() {
        use std::os::unix::fs::PermissionsExt as _;
        let scratch = tempfile::tempdir().unwrap();
        let (app, there, _fixture) = shared_install(scratch.path());
        fs::set_permissions(&there, fs::Permissions::from_mode(0o755)).unwrap();
        let first = Info::of(&there).unwrap();
        let kept = there.parent().unwrap().join(KEPT);
        fs::create_dir(&kept).unwrap();
        let swapped = || swap_as_admin(&app, &there, &kept, ("0.8.1", "0.8.2"), &first, effective_uid());
        let open = Open::as_it_is(&there);
        swapped().unwrap();
        assert_eq!(Info::of(&there).unwrap().version, "0.8.1");
        // It's ready, and goes in once the app is closed.
        drop(open);
        swapped().unwrap();
        assert_eq!(Info::of(&there).unwrap().version, "0.8.2");
    }

    #[test]
    fn admin_staging_is_private_until_the_sanitized_copy_is_checked() {
        use std::os::unix::fs::PermissionsExt as _;
        let scratch = tempfile::tempdir().unwrap();
        let (app, there, _fixture) = shared_install(scratch.path());
        let source = app.kept_bundle("0.8.2");
        let kept = there.parent().unwrap().join(KEPT);
        fs::create_dir(&kept).unwrap();
        let ready = kept.join("v_0.8.2");
        fs::set_permissions(source.join("Contents/MacOS/kuvo"), fs::Permissions::from_mode(0o6777)).unwrap();
        let result = stage_as_admin(&source, &kept, &ready, effective_uid(), |candidate| {
            assert!(!ready.exists());
            assert_eq!(fs::metadata(candidate.parent().unwrap())?.mode() & 0o777, 0o700);
            assert_eq!(fs::metadata(candidate.join("Contents/MacOS/kuvo"))?.mode() & 0o6022, 0);
            Err(io::Error::other("refused"))
        });
        assert_eq!(result.unwrap_err().to_string(), "refused");
        assert!(!ready.exists());
        assert_eq!(fs::read_dir(kept).unwrap().count(), 0);
    }

    #[test]
    fn an_administrator_is_asked_only_where_the_apps_folder_is_closed_to_the_account() {
        use std::os::unix::fs::PermissionsExt as _;
        let scratch = tempfile::tempdir().unwrap();
        let versions = scratch.path().join("app/versions");
        fs::create_dir_all(&versions).unwrap();
        let there = bundle(&scratch.path().join("Applications"), PLIST);
        let mode = |path: &Path, mode| fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
        assert_eq!(spot(&there, &versions), Spot::Writable);
        mode(&there, 0o555);
        assert_eq!(spot(&there, &versions), Spot::Writable);
        mode(there.parent().unwrap(), 0o777);
        assert!(matches!(spot(&there, &versions), Spot::Not(_)));
        mode(there.parent().unwrap(), 0o555);
        assert!(matches!(spot(&there, &versions), Spot::Not(_)));
        mode(there.parent().unwrap(), 0o755);
        mode(&there, 0o755);
        assert!(matches!(spot(Path::new("/private/var/folders/x/AppTranslocation/y/Kuvo.app"), &versions), Spot::Not(_)));
    }

    /// What an administrator keeps is named after what's in it, after a power cut between a swap and its
    /// rename; what isn't a bundle goes.
    #[test]
    fn an_administrators_kept_versions_are_named_after_what_they_hold() {
        let scratch = tempfile::tempdir().unwrap();
        let kept = scratch.path().join(KEPT);
        let one = bundle(&kept.join("v_0.8.1"), PLIST);
        fs::rename(&one, kept.join("x")).unwrap();
        fs::remove_dir_all(kept.join("v_0.8.1")).unwrap();
        fs::rename(kept.join("x"), kept.join("v_0.8.2")).unwrap();
        fs::create_dir_all(kept.join("junk")).unwrap();
        name_kept(&kept).unwrap();
        let names: Vec<_> = fs::read_dir(&kept).unwrap().map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect();
        assert_eq!(names, ["v_0.8.1"]);
    }

    /// A build to try, put where the app was, is never replaced.
    #[test]
    fn a_build_that_doesnt_update_itself_is_never_replaced() {
        let scratch = tempfile::tempdir().unwrap();
        let app = App::mac(scratch.path().join("app"));
        let there = bundle(&scratch.path().join("Applications"), &PLIST.replace("<key>KuvoUpdates</key>", "<key>Other</key>"));
        app.note_bundle(&there).unwrap();
        assert!(!app.adopt().unwrap());
        assert_eq!(app.current(), None);
    }

    /// The app goes with the updater only where it's Kuvo's, from Kuvo's own folder, and runs: never on a
    /// number another program has by now, so Sparkle stays where the updater is gone.
    #[test]
    fn what_the_updater_said_counts_only_while_it_runs_from_kuvos_folder() {
        let scratch = tempfile::tempdir().unwrap();
        let app = App::mac(scratch.path().join("app"));
        app.say(&Says { updates: true, administrator: false, past: false, process: std::process::id() }).unwrap();
        assert_eq!(app.says(), None, "this test isn't in Kuvo's folder");
        app.say(&Says { updates: true, administrator: false, past: false, process: u32::MAX / 2 - 3 }).unwrap();
        assert_eq!(app.says(), None, "no such process");
        // (From a folder beside it, as Kuvo's updater runs from Kuvo's home.)
        let ours = App::mac(std::env::current_exe().unwrap().parent().unwrap().join("app"));
        let text = format!("{{\"updates\":true,\"administrator\":true,\"process\":{}}}\n", std::process::id());
        let _ = fs::remove_dir_all(ours.folder());
        fs::create_dir_all(ours.folder()).unwrap();
        fs::write(ours.folder().join(UPDATER), text).unwrap();
        assert_eq!(ours.says(), None, "a program from Kuvo's folder that isn't its updater");
        fs::remove_dir_all(ours.folder()).unwrap();
    }

    /// A Mac's Sparkle reads the live feed only once Kuvo's updater, running, says it's past 0.8.0: before
    /// its earlier Kuvo has moved, it stays on 0.8.0's feed, which offers nothing that won't move it.
    #[test]
    fn sparkle_reads_the_live_feed_only_once_the_updater_says_this_mac_is_past_0_8_0() {
        let live = Some("https://example.invalid/appcast-current.xml");
        let says = |past| Says { updates: false, administrator: false, past, process: 1 };
        assert_eq!(live_feed(None, live), None, "no updater running: 0.8.0's feed");
        assert_eq!(live_feed(Some(&says(false)), live), None, "the move isn't confirmed yet");
        assert_eq!(live_feed(Some(&says(true)), live), live);
        assert_eq!(live_feed(Some(&says(true)), None), None, "a build before 0.8.0 names no live feed");
        // What it writes says it, and what an earlier updater wrote (no `past`) says it isn't.
        let scratch = tempfile::tempdir().unwrap();
        let app = App::mac(scratch.path().join("app"));
        fs::create_dir_all(app.folder()).unwrap();
        app.say(&says(true)).unwrap();
        assert!(fs::read_to_string(app.folder().join(UPDATER)).unwrap().contains("\"past\":true"));
        app.say(&says(false)).unwrap();
        assert!(fs::read_to_string(app.folder().join(UPDATER)).unwrap().contains("\"past\":false"));
    }

    /// `version` made ready and chosen in `app`, with `from` to go back to.
    fn chosen(app: &App, version: &str, from: &str) {
        let next = app.kept_bundle(version);
        fs::create_dir_all(next.join("Contents/MacOS")).unwrap();
        fs::write(next.join("Contents/Info.plist"), PLIST.replace("0.8.1", version)).unwrap();
        fs::write(next.join("Contents/MacOS/kuvo"), "").unwrap();
        app.select(version, Some(from)).unwrap();
    }

    /// A program that runs from `bundle` until it's killed.
    struct Open(Child);

    impl Open {
        fn from(bundle: &Path) -> Self {
            let program = bundle.join("Contents/MacOS/kuvo");
            fs::remove_file(&program).unwrap();
            // (A copy of this one: macOS holds or ends a copy of one of its own as it starts, now and then.)
            fs::copy(std::env::current_exe().unwrap(), &program).unwrap();
            Self::as_it_is(bundle)
        }

        /// The same where its program is one already.
        fn as_it_is(bundle: &Path) -> Self {
            let mut child = Command::new(bundle.join("Contents/MacOS/kuvo"))
                .args(["--exact", "mac::tests::what_runs_as_the_open_app", "--ignored", "--nocapture"])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            let said = io::BufReader::new(child.stdout.as_mut().unwrap()).lines().any(|line| line.unwrap().contains("open now"));
            assert!(said, "it should have opened");
            Self(child)
        }
    }

    impl Drop for Open {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    /// No updater runs here: what one would decide, the test does.
    fn trial(scratch: &Path) -> (App, PathBuf) {
        let there = bundle(&scratch.join("Applications"), PLIST);
        let app = App::mac_fixture(scratch.join("app"));
        app.note_bundle(&there).unwrap();
        assert!(app.adopt().unwrap());
        chosen(&app, "0.8.2", "0.8.1");
        (app, there)
    }

    #[test]
    fn the_version_thats_gone_back_to_is_opened_until_it_runs() {
        let scratch = tempfile::tempdir().unwrap();
        let (app, there) = trial(scratch.path());
        let (runs, tried) = (std::cell::RefCell::new(None), std::cell::Cell::new(0));
        let open = |bundle: &Path| {
            if Info::of(bundle).unwrap().version == "0.8.2" {
                // It runs for a moment, and is gone back from.
                let (app, brief) = (app.clone(), Open::from(bundle));
                std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_secs(1));
                    app.select("0.8.1", None).unwrap();
                    drop(brief);
                });
                return;
            }
            tried.set(tried.get() + 1);
            if tried.get() == 2 {
                *runs.borrow_mut() = Some(Open::from(bundle));
            }
        };
        assert!(brought_back(&app, &there, &By { admin: &|_| None, open: &open, answers: ANSWERS }));
        assert_eq!((tried.get(), app.mac_running().len()), (2, 1), "macOS didn't open it the first time");
        assert_eq!(Info::of(&there).unwrap().version, "0.8.1");
    }

    #[test]
    fn an_administrator_who_doesnt_answer_doesnt_keep_the_app_closed() {
        use std::os::unix::fs::PermissionsExt as _;
        // (One who has answered is waited for: what's run as one holds its folder.)
        for (works, takes) in [(false, 0..4), (true, 4..9)] {
            let scratch = tempfile::tempdir().unwrap();
            let (app, there) = trial(scratch.path());
            let applications = there.parent().unwrap();
            fs::create_dir(applications.join(KEPT)).unwrap();
            let _held = works.then(|| {
                use std::os::fd::AsRawFd as _;
                let kept = fs::File::open(applications.join(KEPT)).unwrap();
                // SAFETY: an open folder's lock, let go with it.
                assert_eq!(unsafe { libc::flock(kept.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) }, 0);
                kept
            });
            fs::set_permissions(applications, fs::Permissions::from_mode(0o555)).unwrap();
            let runs = std::cell::RefCell::new(None);
            let admin = |_: &[String]| {
                let mut asks = Command::new("/bin/sleep");
                asks.arg("5");
                Some(asks)
            };
            let began = Instant::now();
            let back = brought_back(&app, &there, &By { admin: &admin, open: &|bundle| *runs.borrow_mut() = Some(Open::from(bundle)), answers: Duration::from_secs(1) });
            let took = began.elapsed().as_secs();
            fs::set_permissions(applications, fs::Permissions::from_mode(0o755)).unwrap();
            assert!(back && takes.contains(&took), "{took} s");
            assert_eq!((Info::of(&there).unwrap().version.as_str(), app.held().as_deref(), app.mac_running().len()), ("0.8.1", Some(NOT_APPROVED), 1));
        }
    }

    #[test]
    #[ignore = "only what `Open` starts"]
    fn what_runs_as_the_open_app() {
        println!("open now");
        // Open for as long as the one that started it is there.
        let _ = io::stdin().read(&mut [0]);
    }

    #[test]
    fn every_process_says_whose_it_is() {
        assert_eq!(account_of(std::process::id()), Some(effective_uid()));
        assert_eq!(account_of(1), Some(0), "another account's, which this one may ask as well");
        assert_eq!(account_of(u32::MAX / 2 - 3), None);
    }

    /// One app in Applications, two accounts with Kuvo open, and an update waiting in both.
    #[test]
    fn two_accounts_update_the_same_app_and_neither_is_in_the_others_way() {
        let scratch = tempfile::tempdir().unwrap();
        let there = bundle(&scratch.path().join("Applications"), PLIST);
        let [one, two] = ["one", "two"].map(|name| {
            let app = App::mac_fixture(scratch.path().join(name).join("app"));
            app.note_bundle(&there).unwrap();
            assert!(app.adopt().unwrap());
            app
        });
        chosen(&one, "0.8.2", "0.8.1");
        chosen(&two, "0.8.2", "0.8.1");
        let open = Open::from(&there);
        let id = open.0.id();
        two.note_open("0.8.1", id).unwrap();
        fs::write(one.folder().join(TEST_ANOTHER_ACCOUNT), id.to_string()).unwrap();
        // It's the second's own, so only the first may put another version under it.
        assert_eq!(two.place().unwrap(), Some(InTheWay::Open));
        assert!(one.mac_running().is_empty());
        assert_eq!(one.place().unwrap(), None);
        assert_eq!(Info::of(&there).unwrap().version, "0.8.2");
        // Its program went with its bundle, which stays for as long as it runs, and its own account still
        // knows that it's open.
        assert_eq!(one.open_versions(), ["v_0.8.1"]);
        one.select("0.8.2", None).unwrap();
        assert!(one.set_versions_aside(|_| false).0.is_empty());
        assert!(one.kept_bundle("0.8.1").exists());
        assert_eq!(two.mac_running().iter().map(|(id, _)| *id).collect::<Vec<_>>(), [id]);
        // The second finds its version there and has only to open it.
        assert_eq!(two.place().unwrap(), None);
        assert!(two.adopt().unwrap());
        assert_eq!(two.current().as_deref(), Some("0.8.2"));
        // One with nothing ready takes what it finds as what opens.
        let third = App::mac(scratch.path().join("three/app"));
        fs::create_dir_all(third.versions()).unwrap();
        third.note_bundle(&there).unwrap();
        third.note_placed(&["0.8.1"]).unwrap();
        assert!(third.adopt().unwrap());
        assert_eq!((third.current().as_deref(), third.previous()), (Some("0.8.2"), None));
        drop(open);
        assert_eq!(one.set_versions_aside(|_| false).0.len(), 1);
    }

    #[test]
    fn what_kept_an_update_is_said_until_its_in_place_or_another_waits() {
        let scratch = tempfile::tempdir().unwrap();
        let app = App::mac(scratch.path().join("app"));
        let there = bundle(&scratch.path().join("Applications"), PLIST);
        app.note_bundle(&there).unwrap();
        app.adopt().unwrap();
        chosen(&app, "0.8.2", "0.8.1");
        assert_eq!(app.held(), None);
        app.note_held(InTheWay::Open.words()).unwrap();
        assert_eq!(app.held().as_deref(), Some(InTheWay::Open.words()));
        chosen(&app, "0.8.3", "0.8.1");
        assert_eq!(app.held(), None, "another waits");
        app.select("0.8.2", Some("0.8.1")).unwrap();
        assert!(app.held().is_some());
        assert_eq!(app.place().unwrap(), None);
        assert_eq!(app.held(), None, "it's in place");
        for (code, says) in [(libc::ENOSPC, "disk is full"), (libc::EDQUOT, "disk is full"), (libc::EPERM, "App Management"), (libc::EACCES, "App Management"), (libc::EIO, "couldn’t go in")] {
            assert!(failed_words(&io::Error::from_raw_os_error(code)).contains(says), "{code}");
        }
    }

    #[test]
    fn the_chosen_version_is_swapped_in_and_the_one_that_was_there_kept_to_go_back_to() {
        let scratch = tempfile::tempdir().unwrap();
        let app = App::mac(scratch.path().join("app"));
        let there = bundle(&scratch.path().join("Applications"), PLIST);
        app.note_bundle(&there).unwrap();
        assert!(app.adopt().unwrap());
        assert_eq!((app.current().as_deref(), app.program("0.8.1")), (Some("0.8.1"), Some(there.join("Contents/MacOS/kuvo"))));
        // 0.8.2 made ready, and chosen.
        let next = app.kept_bundle("0.8.2");
        fs::create_dir_all(next.join("Contents/MacOS")).unwrap();
        fs::write(next.join("Contents/Info.plist"), PLIST.replace("0.8.1", "0.8.2")).unwrap();
        fs::write(next.join("Contents/MacOS/kuvo"), "").unwrap();
        app.select("0.8.2", Some("0.8.1")).unwrap();
        assert!(app.put_in_place().unwrap());
        assert_eq!(Info::of(&there).unwrap().version, "0.8.2");
        assert_eq!(Info::of(&app.kept_bundle("0.8.1")).unwrap().version, "0.8.1");
        assert!(!app.version_folder("0.8.2").exists());
        // Going back is the same swap again.
        app.select("0.8.1", None).unwrap();
        assert!(app.put_in_place().unwrap());
        assert_eq!(Info::of(&there).unwrap().version, "0.8.1");
        // A swap cut short between its two steps: the folders are named after what's in them again.
        fs::rename(app.version_folder("0.8.2"), app.version_folder("0.8.9")).unwrap();
        app.adopt().unwrap();
        assert_eq!(Info::of(&app.kept_bundle("0.8.2")).unwrap().version, "0.8.2");
        // Another put a version there (Sparkle, a person): it's what opens, and nothing is swapped over it.
        fs::write(there.join("Contents/Info.plist"), PLIST.replace("0.8.1", "0.8.5")).unwrap();
        app.select("0.8.2", Some("0.8.1")).unwrap();
        assert!(!app.put_in_place().unwrap());
        app.adopt().unwrap();
        assert_eq!((app.current().as_deref(), app.previous()), (Some("0.8.5"), None));
    }
}
