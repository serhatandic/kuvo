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
//!     updater.json             what the updater says to the app: whether it updates it here, and how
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
    time::{Duration, Instant},
};

use crate::{App, version, versions};

/// A version's bundle in its folder.
pub const BUNDLE: &str = "bundle";
const WHERE: &str = "where";
const PLACED: &str = "placed";
const UPDATER: &str = "updater.json";
const SPARKLE: &str = "sparkle";
/// The app's own program that brings it back as it restarts: it runs from the bundle, and isn't the app.
const HELPER: &str = "restarting";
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

// MARK: The app's folder

impl App {
    /// The app's folder of a Mac (`~/.kuvo-code/app`).
    pub fn mac(folder: impl Into<PathBuf>) -> Self {
        Self { folder: folder.into(), mac: true }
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

    /// The app's programs that run now, each by its number and its program: the bundle's, wherever it is, and a
    /// version's that's kept.
    pub(crate) fn mac_running(&self) -> Vec<(u32, PathBuf)> {
        let bundle = self.bundle().map(|bundle| bundle.canonicalize().unwrap_or(bundle));
        let versions = self.versions().canonicalize().unwrap_or_else(|_| self.versions());
        let ours = |program: &Path| bundle.as_ref().is_some_and(|bundle| program.starts_with(bundle.join("Contents/MacOS"))) || program.starts_with(&versions);
        let mine = std::process::id();
        let helper = self.helper();
        all_processes().into_iter().filter(|(id, program)| *id != mine && Some(*id) != helper && ours(program)).collect()
    }

    /// The app's own program that brings it back as it restarts, where it runs: noted by its number, which
    /// counts only while that process still runs the app's program (it's the one before's after a swap).
    fn helper(&self) -> Option<u32> {
        let id: u32 = fs::read_to_string(self.folder.join(HELPER)).ok()?.trim().parse().ok()?;
        let bundle = self.bundle().map(|bundle| bundle.canonicalize().unwrap_or(bundle));
        let versions = self.versions().canonicalize().unwrap_or_else(|_| self.versions());
        let program = program_of(id)?;
        (bundle.is_some_and(|bundle| program.starts_with(bundle.join("Contents/MacOS"))) || program.starts_with(&versions)).then_some(id)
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
        spot(&bundle, &self.versions())
    }

    /// Puts the version that's chosen where the app is, in one swap, where the app isn't open. Whether it's
    /// there now.
    pub fn put_in_place(&self) -> io::Result<bool> {
        let (Some(bundle), Some(want)) = (self.bundle(), self.current()) else { return Ok(false) };
        let Some(info) = Info::of(&bundle) else { return Ok(false) };
        if info.version == want {
            return Ok(true);
        }
        let Some(_lock) = self.lock(Duration::ZERO)? else { return Ok(false) };
        // (Asked again under the lock: another may have done it meanwhile.)
        let (Some(info), Some(want)) = (Info::of(&bundle), self.current()) else { return Ok(false) };
        if info.version == want {
            return Ok(true);
        }
        // (Never over what this didn't put there, or a build to try: it's taken as what opens instead.)
        if self.sparkle() || self.spot() != Spot::Writable || !self.placed().contains(&info.version) || !updates_itself(&bundle) || !self.mac_running().is_empty() {
            return Ok(false);
        }
        let new = self.kept_bundle(&want);
        if !new.try_exists()? && self.shared_bundle(&bundle, &want).is_some() {
            self.note_placed(&[&info.version, &want])?;
            self.exchange_beside(&bundle, &info, &want, None)?;
            return Ok(true);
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
            return Ok(true);
        }
        swap(&bundle, &new)?;
        fs::rename(self.version_folder(&want), &displaced)?;
        let _ = fs::remove_file(displaced.join(versions::MADE_FROM));
        sync(&self.versions());
        self.note_placed(&[&want])?;
        touch(&bundle);
        Ok(true)
    }
}

/// Where a bundle is, as far as putting a version there from `versions` goes.
pub fn spot(bundle: &Path, versions: &Path) -> Spot {
    let text = bundle.to_string_lossy();
    if text.contains("/AppTranslocation/") {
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
        (false, _) => Spot::Administrator,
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

    fn place_from_app(&self) -> io::Result<bool> {
        let result = self.put_in_place();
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
    /// The updater's process.
    pub process: u32,
}

impl App {
    pub fn say(&self, says: &Says) -> io::Result<()> {
        let text = format!("{{\"updates\":{},\"administrator\":{},\"process\":{}}}\n", says.updates, says.administrator, says.process);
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
        let says = Says { updates: flag("updates") && !self.bundle().is_some_and(|bundle| self.exchange_failed(&bundle)), administrator: flag("administrator"), process };
        // (Still Kuvo's updater, from Kuvo's own folder: its number may be another program's by now.)
        let home = self.folder.parent()?.canonicalize().ok()?;
        let updater = |program: &Path| program.starts_with(&home) && program.file_name().is_some_and(|name| name == "kuvo-box" || name == "kuvo-keeper");
        program_of(says.process).is_some_and(|program| updater(&program)).then_some(says)
    }

    /// The app that opened last updates with Sparkle (the versions that carry it still, until each Mac's own
    /// updater does it), or not: nothing then puts another version where it is, so the two never meet.
    pub fn note_sparkle(&self, sparkle: bool) -> io::Result<()> {
        // COMPAT(0.7 sparkle): the app that opened last updates with Sparkle, so its updater leaves it alone.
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

// MARK: Coming back as the new version

/// How long the app that goes has to be gone.
const GOES: Duration = Duration::from_secs(60);
/// How long the version that's chosen has to be put in place before the app opens as it is.
const PLACES: Duration = Duration::from_secs(60);
/// How long the updater has to decide: longer than a version has to open, twice.
const DECIDES: Duration = Duration::from_secs(6 * 60);
/// How long nothing of the app is open before it's opened again.
const GONE: Duration = Duration::from_secs(3);

/// What brings the app back once process `goes` is gone (`--bring-back`), or puts the version that's chosen
/// in place only, as the app closes (`reopen` false). It's the app's own program, so macOS lets it change
/// the app as it lets the app. It decides nothing: the updater does, in the app's folder.
pub fn bring_back(app: &App, goes: u32, reopen: bool, admin: &(dyn Fn(&[String]) -> bool + Sync)) -> i32 {
    let began = Instant::now();
    while runs(goes) {
        if began.elapsed() > GOES {
            return 1;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    if !reopen {
        return i32::from(!app.place_from_app().unwrap_or(false));
    }
    let Some(bundle) = app.bundle() else { return 1 };
    let _ = write_whole(&app.folder.join(HELPER), &format!("{}\n", std::process::id()));
    let done = brought_back(app, &bundle, admin);
    let _ = fs::remove_file(app.folder.join(HELPER));
    done
}

fn brought_back(app: &App, bundle: &Path, admin: &(dyn Fn(&[String]) -> bool + Sync)) -> i32 {
    // (Where only an administrator may change it, they're asked now, as a person pressed Restart.)
    let for_admin = (app.spot() == Spot::Administrator).then(|| {
        let (have, want) = (Info::of(bundle)?.version, app.current()?);
        (have != want).then_some(())?;
        let _ = app.note_placed(&[&have, &want]);
        Some(vec![app.folder().to_string_lossy().into_owned(), bundle.to_string_lossy().into_owned(), have, want])
    });
    std::thread::scope(|scope| {
        let asked = for_admin.flatten().map(|arguments| scope.spawn(move || admin(&arguments)));
        follow(app, bundle, asked.as_ref())
    })
}

/// Opens the app once the version that's chosen is in place, and again where the updater goes back.
fn follow(app: &App, bundle: &Path, asked: Option<&std::thread::ScopedJoinHandle<'_, bool>>) -> i32 {
    let open = || std::process::Command::new("/usr/bin/open").arg(bundle).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).status().is_ok_and(|done| done.success());
    let (mut began, mut seen) = (Instant::now(), Instant::now());
    let mut opened: Option<(String, u32)> = None;
    let finish = |code: i32| code;
    loop {
        // The scoped thread waits for approval however long it takes. Keep
        // following it so a late swap still gets an opening and a rollback.
        if opened.is_none() && asked.is_some_and(|task| !task.is_finished()) {
            began = Instant::now();
        }
        let (at, want) = (Info::of(bundle).map(|info| info.version), app.current());
        let running = !app.mac_running().is_empty();
        if running {
            seen = Instant::now();
        }
        let gone = seen.elapsed() > GONE;
        if !running && at != want && asked.is_none()
            && app.place_from_app().is_err() && app.exchange_failed(bundle)
        {
            open();
            return finish(1);
        }
        let at = Info::of(bundle).map(|info| info.version);
        let decided = app.previous().is_none() && at == want;
        match (&mut opened, at.as_ref().filter(|at| Some(*at) == want.as_ref())) {
            // (It's in place: opened, and once more where it went before it said that it's open.)
            (None, Some(at)) if !running => {
                // Only now can the trial open. Waiting for a password or copying the
                // bundle must never use up the time it has to prove itself.
                let _ = app.note_restarts();
                open();
                opened = Some((at.clone(), 1));
                seen = Instant::now();
            }
            (Some((version, times)), Some(at)) if !running && gone && (version != at || *times < 2 && !decided) => {
                if version == at && was_closed(app, at) {
                    return finish(0);
                }
                *times = if version == at { *times + 1 } else { 1 };
                *version = at.clone();
                open();
                seen = Instant::now();
            }
            _ => {}
        }
        if decided && opened.as_ref().is_some_and(|(version, _)| Some(version) == at.as_ref()) && (running || gone) {
            return finish(0);
        }
        // (It wasn't put in place: the app opens as it is, and the updater goes on later.)
        // (Or an administrator didn't let it, or what they ran ended: it's as it is.)
        if opened.is_none() && !running && (asked.is_none() && began.elapsed() > PLACES || asked.is_some_and(|asked| asked.is_finished()) && at != want) {
            open();
            return finish(0);
        }
        if began.elapsed() > DECIDES {
            return finish(0);
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

/// Whether the version that opens was opened last and ended as it should.
fn was_closed(app: &App, current: &str) -> bool {
    let notes = app.openings();
    let last = notes.iter().rev().find_map(|note| match note {
        crate::openings::Note::Began { version, id, .. } if version == current => Some(*id),
        _ => None,
    });
    last.is_some_and(|id| notes.contains(&crate::openings::Note::Ended { id }))
}

/// The command that's run as an administrator for `arguments` ([`bring_back`]'s): the app's own program, by
/// its path, which the account can't change where this is needed.
pub fn as_admin_command(program: &Path, arguments: &[String]) -> String {
    let quote = |text: &str| format!("'{}'", text.replace('\'', r"'\''"));
    std::iter::once(quote(&program.to_string_lossy())).chain(std::iter::once(quote(AS_ADMIN))).chain(arguments.iter().map(|argument| quote(argument))).collect::<Vec<_>>().join(" ")
}

/// What the app's program is run with as an administrator.
pub const AS_ADMIN: &str = "--put-in-place-as-admin";

/// Asks for an administrator's password, as macOS does, and runs `command` as one. Whether it ran and
/// ended well.
pub fn ask_for_admin(command: &str) -> bool {
    let script = format!("do shell script \"{}\" with prompt \"Kuvo wants to install its update.\" with administrator privileges", command.replace('\\', "\\\\").replace('"', "\\\""));
    std::process::Command::new("/usr/bin/osascript").arg("-e").arg(script).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).status().is_ok_and(|done| done.success())
}

/// What an administrator runs ([`AS_ADMIN`]): `folder` is the app's, `bundle` where it is; `have` is there
/// now and `want` is chosen. While the updater decides whether `want` stays, this puts what it chooses of
/// the two in place, each time the app is closed. Only those two, and only a bundle signed as the one that's
/// there now: what's taken from the account's folder is copied beside the app first, where the account
/// can't change it, and checked there. Ends once it's decided, or after a while.
pub fn put_in_place_as_admin(arguments: &[String]) -> i32 {
    let [folder, bundle, have, want] = arguments else { return 2 };
    let (app, bundle) = (App::mac(folder), PathBuf::from(bundle));
    if !valid_bundle(&bundle.to_string_lossy()) || !version::valid(have) || !version::valid(want) || app.bundle().as_deref() != Some(bundle.as_path()) {
        return 2;
    }
    // (Only this very app's: the program that runs is its own, from the bundle the account can't change.)
    let own = std::env::current_exe().ok().and_then(|own| Some(own.parent()?.parent()?.parent()?.to_owned())).and_then(|own| Info::of(&own));
    let Some(first) = Info::of(&bundle).filter(|info| (info.version == *have || info.version == *want) && own.as_ref().is_some_and(|own| own.id == info.id)) else { return 2 };
    let me = effective_uid();
    // (Never where the app in place isn't signed by a team: then nothing says a bundle is Kuvo's. Only a
    // test runs this as an account of its own.)
    if me == 0 && team(&bundle).is_none() {
        eprintln!("Kuvo in place isn’t signed by a team, so no other version is put there as an administrator.");
        return 2;
    }
    let Some(parent) = bundle.parent() else { return 2 };
    let kept = parent.join(KEPT);
    use std::os::unix::fs::{DirBuilderExt as _, MetadataExt as _, PermissionsExt as _};
    // (Made by whoever runs this, an administrator, and only they write there; the account reads it, as
    // its updater looks there for the version to go back to.)
    if fs::symlink_metadata(&kept).is_ok_and(|there| !there.is_dir() || there.uid() != me) {
        return 2;
    }
    if !kept.exists() && fs::DirBuilder::new().mode(0o755).create(&kept).is_err() {
        return 1;
    }
    if fs::set_permissions(&kept, fs::Permissions::from_mode(0o755)).is_err() || name_kept(&kept).is_err() {
        return 1;
    }
    let began = Instant::now();
    loop {
        let Some(at) = Info::of(&bundle).map(|info| info.version) else { return 1 };
        let chosen = app.current().filter(|chosen| chosen == have || chosen == want);
        if chosen.as_ref() == Some(&at) && app.previous().is_none() {
            // It's decided, and in place: what was kept for it goes.
            let _ = fs::remove_dir_all(&kept);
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

fn swap_as_admin(app: &App, bundle: &Path, kept: &Path, (at, chosen): (&str, &str), first: &Info, me: u32) -> io::Result<()> {
    let ready = kept.join(format!("v_{chosen}"));
    if Info::of(&ready).is_none_or(|info| info.version != chosen) {
        // (From the account's folder: copied here first, where the account can't change it, without what
        // would let it change it after (ACLs, write for others, setuid), and only then checked against the
        // one in place.)
        let next = kept.join(format!("v_{chosen}.next"));
        let _ = fs::remove_dir_all(&next);
        let _ = fs::remove_dir_all(&ready);
        let run = |tool: &str, arguments: &[&std::ffi::OsStr]| -> io::Result<()> {
            let done = std::process::Command::new(tool).args(arguments).status()?;
            if done.success() { Ok(()) } else { Err(io::Error::other(format!("{tool} failed"))) }
        };
        run("/usr/bin/ditto", &["--noacl".as_ref(), "--noqtn".as_ref(), app.kept_bundle(chosen).as_os_str(), next.as_os_str()])?;
        run("/usr/sbin/chown", &["-R".as_ref(), format!("{me}:{}", if me == 0 { 0 } else { unsafe_getegid() }).as_ref(), next.as_os_str()])?;
        run("/bin/chmod", &["-R".as_ref(), "-N".as_ref(), next.as_os_str()])?;
        run("/bin/chmod", &["-R".as_ref(), "u-s,g-s,go-w".as_ref(), next.as_os_str()])?;
        Info::of(&next).filter(|info| info.version == chosen && info.id == first.id).ok_or_else(|| io::Error::other("it isn’t that version of Kuvo"))?;
        verify(&next, bundle).map_err(io::Error::other)?;
        fs::rename(&next, &ready)?;
        sync(kept);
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
    let shown = std::process::Command::new("/usr/bin/codesign").arg("-dv").arg(bundle).output().ok()?;
    String::from_utf8_lossy(&shown.stderr).lines().find_map(|line| line.strip_prefix("TeamIdentifier=").map(str::to_owned)).filter(|team| team != "not set" && team.bytes().all(|byte| byte.is_ascii_alphanumeric()))
}

// MARK: Checking a version

/// Whether `new` may take `old`'s place: whole, as its signature says, Kuvo with the same ID, signed as `old`
/// is (by the same team, where it's signed by one), and made for this macOS. (That it's Kuvo's release is the
/// signed manifest's, checked before.) Why not,
/// in a sentence.
pub fn verify(new: &Path, old: &Path) -> Result<(), String> {
    let bad = || "Kuvo’s new version isn’t signed as Kuvo is, so it wasn’t used.".to_owned();
    let (Some(info), Some(was)) = (Info::of(new), Info::of(old)) else { return Err(bad()) };
    if info.id != was.id {
        return Err(bad());
    }
    let codesign = |arguments: &[&str]| std::process::Command::new("/usr/bin/codesign").args(arguments).output();
    let checked = codesign(&["--verify", "--deep", "--strict", &new.to_string_lossy()]).map_err(|_| bad())?;
    if !checked.status.success() {
        return Err(bad());
    }
    if let Some(team) = team(old) {
        let requirement = format!("-R=anchor apple generic and certificate leaf[subject.OU] = \"{team}\" and identifier \"{}\"", info.id);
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
    let _ = std::process::Command::new("/usr/bin/touch").arg(bundle).status();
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

/// The program process `id` runs.
fn program_of(id: u32) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStrExt as _;
    let mut path = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: a buffer and its size.
    let read = unsafe { libc::proc_pidpath(libc::c_int::try_from(id).ok()?, path.as_mut_ptr().cast(), path.len() as u32) };
    let read = usize::try_from(read).ok().filter(|read| *read > 0)?;
    Some(PathBuf::from(std::ffi::OsStr::from_bytes(&path[..read])))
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
            assert!(std::process::Command::new("/usr/bin/codesign").args(["--force", "--sign", "-"]).arg(path).status().unwrap().success());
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
        assert!(std::process::Command::new("/usr/bin/ditto").arg(&original).arg(&there).status().unwrap().success());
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
        assert_eq!(spot(&there, &versions), Spot::Administrator);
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
        app.say(&Says { updates: true, administrator: false, process: std::process::id() }).unwrap();
        assert_eq!(app.says(), None, "this test isn't in Kuvo's folder");
        app.say(&Says { updates: true, administrator: false, process: u32::MAX / 2 - 3 }).unwrap();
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
