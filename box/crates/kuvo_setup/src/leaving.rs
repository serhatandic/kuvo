//! Remove Kuvo from this computer (#5111): what goes, and the work itself once nothing of Kuvo's
//! runs here any more.
//!
//! The resident describes the sheet (`kuvo/removal`) and leaves the setup first; then a worker
//! outside it (`kuvo-box remove-kuvo`) stops the keeper, takes the startup entries away, forgets
//! the keys Kuvo keeps for itself outside its folder, and either keeps `~/.kuvo-code` for a
//! reinstall (Keep Data) or erases it with what Kuvo left beside it (All Data).
//!
//! On Windows and Linux the app goes too, with all the system knows of it (`leaving/app.rs`,
//! `leaving/linux_app.rs`), and on a Mac it goes to the Trash (`leaving/mac_app.rs`). There, its own
//! uninstall (Installed apps, `Kuvo.exe --uninstall`; on Linux
//! `install.sh --uninstall`) is this removal, asked from outside the app.
//!
//! What works without Kuvo stays (#5626): project folders and their branches, and the coding
//! agents' programs on the computer's PATH (even one Kuvo's Install put there) and their own
//! sign-ins, which the terminal shares. Kuvo never signs an agent out; only its own copies of the
//! agents, in its folder, go with All Data.
//!
//! Every path comes from [`Places`]. A test builds one with [`Places::scratch`], which refuses the
//! account's real home folder; there, nothing runs but the stand-ins in the scratch's own tools
//! folder, so the real Keychain, keyring, crontab and LaunchAgents are never reached.

use std::{
    fs, io,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

use kuvo_os::platform::{Account, Platform};
use kuvo_store::files;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::storage::Files;

mod aside;
pub use aside::{finish_left, finish_left_held};
use aside::Going;
#[cfg(windows)]
mod app;
#[cfg(windows)]
pub use app::{Changing, hand_over_app, remove_app_alone};
#[cfg(target_os = "macos")]
mod mac_app;
#[cfg(target_os = "macos")]
pub use mac_app::{MacApp, changing_on_a_mac};
#[cfg(unix)]
mod linux_app;
#[cfg(unix)]
pub use linux_app::Changing;

/// The job the resident leaves for its worker, in `run/removing.json`.
pub const JOB: &str = "run/removing.json";
/// A removal asked here and not done yet, written before the setup is left; a Mac applies its own
/// unlink while it's there (`actor/removal.rs`).
pub const ASKED: &str = "run/removal-asked.json";
/// What Keep Data noted of its removal, in the folder it kept.
pub const KEPT: &str = "run/removed.json";
/// Kuvo Helper's Keychain items are named after its bundle ID.
const HELPER_ITEMS: &str = "run.kuvo.code.box";
/// The desktop app's bundle ID, which names its folders in `~/Library`.
const APP_ID: &str = "run.kuvo.code";
/// The receipts beside the home: an erase's detached folder, and the wipe's earlier ones.
const RECEIPTS: &str = ".kuvo-code-removal-receipts";
/// Kuvo's folder there, while it's being deleted; its process's number follows, last.
pub(crate) const DETACHED: &str = "erase-removal-";
/// The folders of Kuvo's that its own programs run from. (A person may run theirs from a worktree.)
const PROGRAMS: [&str; 8] = ["bin", "versions", "engine", "rescue", "updater", "browser", "agents", "run"];
/// How long another program has to let go of Kuvo's folder (`Places::held`).
const HELD: Duration = Duration::from_secs(30);
/// How long a window that says Kuvo was removed has to be read and closed.
#[cfg(unix)]
const READ: Duration = Duration::from_secs(120);
/// How long the open app has to end once it's asked to.
#[cfg(unix)]
const CLOSING: Duration = Duration::from_secs(20);

/// What's removed.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Choice {
    /// Kuvo stops and won't start again, the sign-ins it keeps for itself gone; its folder stays
    /// for a reinstall.
    Keep,
    /// Everything Kuvo keeps on this computer goes.
    All,
}

/// The job the resident leaves for the worker that carries the removal out.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Job {
    pub choice: Choice,
    /// The resident that hands it over: the worker starts once it has gone.
    pub after: u32,
    /// The verified pre-wipe backup, where backups are turned on (All Data only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backup: Option<Value>,
    /// This computer has left your setup for this, which a removal that then stops doesn't undo.
    #[serde(default)]
    pub left_setup: bool,
    #[serde(default)]
    pub format_version: u8,
}

impl Job {
    pub fn read(home: &Path) -> io::Result<Option<Self>> {
        let job: Option<Self> = Files::new(home.to_owned())
            .read(JOB)
            .map_err(io::Error::other)?;
        match job {
            Some(job) if job.format_version > 1 => Err(io::Error::other(
                "A newer version of Kuvo requested this removal.",
            )),
            job => Ok(job),
        }
    }

    pub fn write(&self, home: &Path) -> io::Result<()> {
        let mut job = self.clone();
        job.format_version = 1;
        Files::new(home.to_owned())
            .write(JOB, &job)
            .map_err(io::Error::other)
    }
}

/// Where everything this removal touches is.
#[derive(Clone, Debug)]
pub struct Places {
    /// The account's home folder.
    pub account: PathBuf,
    /// Kuvo's folder in it (`~/.kuvo-code`).
    pub home: PathBuf,
    /// Where SSH's short socket folders go when the home's path is too long (`/private/tmp`).
    pub tmp: PathBuf,
    pub platform: Platform,
    /// A shell keeper waits here until the removal is over, starting nothing: it isn't counted as
    /// Kuvo still running.
    pub keeper_waits: bool,
    /// The account's own home: the system's tools are used.
    real: bool,
    /// A scratch home's stand-ins for `security`, `secret-tool` and `defaults`.
    tools: Option<PathBuf>,
    /// The app, where it would be installed for this account: Windows' (never for a scratch one) and
    /// Linux's.
    app: Option<kuvo_installed_app::App>,
    /// The app of this Mac, where it said it opens.
    #[cfg(target_os = "macos")]
    pub mac_app: Option<MacApp>,
    /// How long another program may hold something open in the folder, or write in it, before that's
    /// left there.
    pub held: Duration,
}

/// Whether the box in `home` runs on a sandbox rented from Kuvo: one is cancelled, never removed
/// (it has no app, and its data is exported from its page in Computers).
pub use kuvo_os::rental::rented;

/// Why a sandbox's removal isn't offered.
pub const RENTED: &str = "A sandbox isn’t removed: cancel it from its page in Computers, where you can export its data first.";

/// Why a removal can't be done from here: Kuvo isn't in the account's own folder.
pub const NOT_HERE: &str =
    "Kuvo here doesn’t run from this account’s own folder, so it can’t be removed from here.";

impl Places {
    /// The places of the box in `home`, as this account has them. `home` must be the account's
    /// own `~/.kuvo-code` (a scratch account's, where `HOME` names one).
    pub fn for_home(home: &Path) -> io::Result<Self> {
        let places = Self::for_account()?;
        if home.canonicalize()? != places.home {
            return Err(io::Error::other(NOT_HERE));
        }
        Ok(places)
    }

    /// This account's places, whether or not it has a Kuvo.
    pub fn for_account() -> io::Result<Self> {
        let env = std::env::vars_os().collect();
        let platform = Platform::current();
        let account = Account::current()?.home_folder(platform, &env)?.canonicalize()?;
        let actual = Account::current()?.home.canonicalize()?;
        let real = account == actual;
        let tools = (!real)
            .then(|| std::env::var_os("KUVO_TEST_UNINSTALL_TOOLS"))
            .flatten()
            .map(PathBuf::from)
            .and_then(|tools| tools.canonicalize().ok())
            .filter(|tools| tools.starts_with(&account));
        Ok(Self {
            #[cfg(unix)]
            app: linux_app_of(&account, platform),
            #[cfg(target_os = "macos")]
            mac_app: mac_app::MacApp::of(&account.join(".kuvo-code"), platform),
            home: account.join(".kuvo-code"),
            tmp: if real { PathBuf::from(if platform == Platform::Mac { "/private/tmp" } else { "/tmp" }) } else { account.join("tmp") },
            account,
            platform,
            keeper_waits: false,
            real,
            tools,
            #[cfg(windows)]
            app: real.then(kuvo_installed_app::App::of_this_account).transpose()?,
            held: HELD,
        })
    }

    /// Whether the app is installed here and goes with Kuvo.
    pub fn app_goes(&self) -> bool {
        #[cfg(target_os = "macos")]
        if self.mac_app.is_some() {
            return true;
        }
        self.app.as_ref().is_some_and(kuvo_installed_app::App::installed)
    }

    /// Whether an All Data here was cut short, with some of what it erases still there.
    pub fn unfinished(&self) -> io::Result<bool> {
        aside::unfinished(&self.receipts())
    }

    /// Whether this computer has only the app, and no Kuvo it set up.
    pub fn only_the_app(&self) -> io::Result<bool> {
        only_the_apps(&self.home)
    }

    /// A scratch account's places, for a test: never the account's real home folder.
    pub fn scratch(account: &Path, platform: Platform) -> io::Result<Self> {
        let account = account.canonicalize()?;
        let actual = Account::current()?.home.canonicalize()?;
        if account == actual || actual.starts_with(&account) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "A test removal never runs in the account's real home folder.",
            ));
        }
        let tools = account.join("tools");
        Ok(Self {
            #[cfg(unix)]
            app: linux_app_of(&account, platform),
            #[cfg(target_os = "macos")]
            mac_app: mac_app::MacApp::of(&account.join(".kuvo-code"), platform),
            home: account.join(".kuvo-code"),
            tmp: account.join("tmp"),
            tools: Some(tools),
            account,
            platform,
            keeper_waits: false,
            real: false,
            #[cfg(windows)]
            app: None,
            held: HELD,
        })
    }

    /// What of Kuvo's still runs here, by role (none: it has all stopped).
    pub fn still_running(&self) -> io::Result<Vec<&'static str>> {
        let mut running = crate::uninstall::live_processes(&self.files()).map_err(io::Error::other)?;
        running.retain(|role| !(self.keeper_waits && *role == crate::uninstall::KEEPER));
        Ok(running)
    }

    /// Whether this computer's Kuvo runs, or is about to: its keeper starts it again after an update
    /// or a crash, unless it was turned off.
    pub fn kuvo_runs(&self) -> io::Result<bool> {
        let running = self.still_running()?;
        let off = ["run/off", "run/paused"].iter().any(|mark| self.home.join(mark).exists());
        Ok(running.contains(&"server") || running.contains(&crate::uninstall::KEEPER) && !off)
    }

    fn files(&self) -> Files {
        Files::new(self.home.clone())
    }

    /// The desktop app's folders in `~/Library` on a Mac, its 0.7 folder among them.
    pub fn mac_folders(&self) -> Vec<PathBuf> {
        if self.platform != Platform::Mac {
            return Vec::new();
        }
        let library = self.account.join("Library");
        vec![
            library.join("Caches").join(APP_ID),
            library.join("Logs/Kuvo Code"),
            library.join("WebKit").join(APP_ID),
            library.join("HTTPStorages").join(APP_ID),
            library.join("HTTPStorages").join(format!("{APP_ID}.binarycookies")),
            library.join("Preferences").join(format!("{APP_ID}.plist")),
            library.join("Application Support").join(APP_ID),
        ]
    }

    /// What Kuvo keeps beside its folder: SSH's sockets, an add's reservation, the wipe's lock, and
    /// what an install that was killed had downloaded.
    pub fn beside(&self) -> Vec<PathBuf> {
        let mut beside = vec![
            self.account.join(".kuvo-ssh"),
            self.account.join(".kuvo-ssh-ctl"),
            self.account.join(".kuvo-code-adding"),
            self.account.join(".kuvo-code-adding.lock"),
            self.account.join(".kuvo-code-wipe.lock"),
            self.account.join(".kuvo-code-install"),
        ];
        if let Some(uid) = kuvo_os::platform::effective_user_id() {
            beside.push(self.tmp.join(format!("kuvo-ssh-{uid}")));
        }
        beside
    }

    fn receipts(&self) -> PathBuf {
        self.account.join(RECEIPTS)
    }

    /// Where this process puts Kuvo's folder to delete it: a place of its own, also where an earlier
    /// process of the same number left one.
    fn detached(&self) -> PathBuf {
        let (receipts, own) = (self.receipts(), std::process::id());
        let mut place = receipts.join(format!("{DETACHED}{own}"));
        let mut earlier = 0;
        while fs::symlink_metadata(&place).is_ok() {
            earlier += 1;
            place = receipts.join(format!("{DETACHED}{earlier}-{own}"));
        }
        place
    }

    /// Moves Kuvo's folder aside, to be deleted: in one step, so nothing has gone until it's decided.
    #[cfg(unix)]
    fn move_when_free(&self) -> io::Result<()> {
        files::create_private_dirs(&self.receipts())?;
        files::replace_synced(&self.home, &self.detached())
    }

    /// A program it runs: the system's for the account's real home, else only the scratch's
    /// stand-in (none: it's skipped).
    fn tool(&self, name: &str, system: &[&str]) -> Option<PathBuf> {
        if self.real {
            return system.iter().map(PathBuf::from).find(|path| path.is_file());
        }
        let stand_in = self.tools.as_ref()?.join(name);
        fs::symlink_metadata(&stand_in)
            .is_ok_and(|entry| entry.is_file())
            .then_some(stand_in)
    }
}

/// What the sheet says of this computer's own part, read from its folder.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Facts {
    /// Bytes All Data frees: the folder and what Kuvo keeps beside it.
    pub bytes: u64,
}

/// Measures what All Data frees (`home_bytes`: the folder's size where it was measured lately).
pub fn facts(places: &Places, home_bytes: Option<u64>) -> Facts {
    let mut bytes = home_bytes.unwrap_or_else(|| size_of(&places.home));
    for path in places.mac_folders().iter().chain(&places.beside()) {
        bytes += size_of(path);
    }
    if let Some(app) = places.app.as_ref().filter(|app| app.installed()) {
        bytes += size_of(app.folder());
    }
    Facts { bytes }
}

/// Its size on disk, never following a link.
pub fn size_of(path: &Path) -> u64 {
    let Ok(entry) = fs::symlink_metadata(path) else { return 0 };
    if !entry.is_dir() {
        return entry.len();
    }
    let mut total = 0;
    let mut stack = vec![path.to_owned()];
    while let Some(folder) = stack.pop() {
        for each in fs::read_dir(&folder).into_iter().flatten().flatten() {
            let Ok(kind) = each.file_type() else { continue };
            if kind.is_dir() {
                stack.push(each.path());
            } else if let Ok(meta) = each.metadata() {
                total += meta.len();
            }
        }
    }
    total
}

/// A size as people read it: "1.4 GB", "820 MB".
pub fn size_words(bytes: u64) -> String {
    kuvo_protocol::display_words::file_size(bytes)
}

/// How the removal went: what it removed, what it left, and what it couldn't do.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    pub choice: Option<Choice>,
    /// Paths that went.
    pub removed: Vec<PathBuf>,
    /// Sign-ins signed out outside the folder, in words ("Claude Code account 1a2b3c4d").
    pub signed_out: Vec<String>,
    /// What stays, by path.
    pub kept: Vec<PathBuf>,
    /// What couldn't be done, in words.
    pub problems: Vec<String>,
    /// The kept Kuvo is being added to a setup again: what its link says from here on is that one's.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub joining: bool,
}

/// The startup entries' removal, as the keeper does it on each system.
pub type Startup<'a> = &'a mut dyn FnMut() -> io::Result<()>;

/// The removal didn't finish, so Kuvo's folder is still there: without the mark its worker stopped
/// it by, it can start again, and its sheet says why.
fn startable(home: &Path) {
    if home.join("run").is_dir()
        && let Err(error) = files::remove_file_synced(&home.join("run/off"))
    {
        eprintln!("Removing Kuvo: it stays marked off: {error}");
    }
}

/// The error itself, where others were put around it.
fn itself(error: &io::Error) -> &io::Error {
    error.get_ref().and_then(|within| within.downcast_ref::<io::Error>()).map_or(error, itself)
}

/// An error in words for a person: one of Kuvo's own is in them already, whatever its kind. What the
/// system calls one ("Operation not permitted (os error 1)") is for the log, also where Kuvo added the
/// file it was about: its code stays in the text however it's wrapped.
fn in_words(error: &io::Error) -> Option<String> {
    if itself(error).get_ref().is_none() || error.to_string().contains("(os error ") {
        eprintln!("Removing Kuvo: {error}");
        return None;
    }
    let words = error.to_string();
    Some(if words.ends_with(['.', '!', '?']) { words } else { format!("{words}.") })
}

/// Why a removal stopped, for a person.
pub fn told(error: &io::Error) -> String {
    use io::ErrorKind::{PermissionDenied, QuotaExceeded, ReadOnlyFilesystem, StorageFull};
    in_words(error).unwrap_or_else(|| {
        match itself(error).kind() {
            StorageFull | QuotaExceeded => "This computer’s disk is full. Free up some space first.",
            PermissionDenied | ReadOnlyFilesystem => "Kuvo isn’t allowed to change everything in its folder, .kuvo-code in your home folder. Check that you own what’s in it.",
            _ => "Something on this computer got in the way.",
        }
        .into()
    })
}

/// That something stays, and why where that's in words.
fn stays(what: &str, error: &io::Error) -> String {
    in_words(error).map_or_else(|| format!("{what}."), |why| format!("{what}: {why}"))
}

fn left(stay: &files::Stays) -> String {
    format!("{} You can delete it yourself.", stays(&format!("{} stays", stay.path.display()), &stay.error))
}

/// Why nothing goes on where what starts Kuvo with this computer stays.
pub(crate) fn startup_stays(error: &io::Error) -> io::Error {
    io::Error::other(stays("Kuvo’s startup entries couldn’t be removed", error))
}

/// Gives a removal up: why, where the next sheet reads it, and Kuvo able to start again. Whether
/// its folder is still there to start.
pub fn give_up(home: &Path, job: &Job, problem: &io::Error) -> bool {
    let problem = told(problem);
    let left = if job.left_setup { " This computer has left your setup already." } else { "" };
    let note = serde_json::json!({"choice": job.choice, "problems": [format!("{problem}{left}")]});
    if !home.join("run").is_dir() {
        // (Its folder moved aside and not all deleted: noted beside it, for who waits to hear.)
        if let Some(account) = home.parent()
            && let Err(error) = Files::new(account.join(RECEIPTS)).write(FAILED_BESIDE, &note)
        {
            eprintln!("Removing Kuvo: why it stopped couldn’t be noted: {error}");
        }
        #[cfg(windows)]
        app::decided(home);
        return false;
    }
    let noted = Files::new(home.to_owned()).write(FAILED, &note);
    if let Err(error) = noted {
        eprintln!("Removing Kuvo: why it stopped couldn’t be noted: {error}");
    }
    for done in [JOB, ASKED] {
        let _ = files::remove_file_synced(&home.join(done));
    }
    startable(home);
    #[cfg(windows)]
    app::decided(home);
    true
}

/// Carries the removal out once nothing of Kuvo's runs here: the startup entries first (by
/// `startup`), then the sign-ins outside the folder, then the folder kept (Keep) or erased with
/// what's beside it (All), and last the app, which on a Mac goes to the Trash. `backup`: an already
/// journaled pre-wipe backup point from a released computer.
pub fn finish(places: &Places, choice: Choice, backup: Option<&Value>, startup: Startup) -> io::Result<Report> {
    #[cfg(unix)]
    let in_keyring = linux_app::in_keyring(places);
    #[cfg_attr(unix, allow(unused_variables))]
    let (mut report, again) = carry_out(places, choice, backup, startup).inspect_err(|_| startable(&places.home))?;
    #[cfg(unix)]
    {
        linux_app::remove(places, in_keyring, &mut report);
        #[cfg(target_os = "macos")]
        mac_app::to_the_trash(places, &mut report);
        linux_app::note_left(places, &report);
    }
    #[cfg(windows)]
    {
        app::forget_key(places, &mut report);
        again?;
        app::decided(&places.home);
        app::remove(places, choice, &mut report);
    }
    Ok(report)
}

/// (With it, why the app stays on Windows, to uninstall it again: what's left there to do.)
fn carry_out(places: &Places, choice: Choice, backup: Option<&Value>, startup: Startup) -> io::Result<(Report, io::Result<()>)> {
    let mut again = Ok(());
    let mut report = Report { choice: Some(choice), ..Report::default() };
    if fs::symlink_metadata(&places.home).is_err() {
        return Err(io::Error::other("There’s no Kuvo folder here."));
    }
    let records = places.files();
    // (Nothing is touched while anything of Kuvo's still runs here.)
    let running = places.still_running()?;
    if !running.is_empty() {
        return Err(io::Error::other(format!(
            "Kuvo is still running here ({}), so nothing was removed.",
            running.join(", ")
        )));
    }
    files::write_secret(&places.home.join("run/off"), b"")?;
    let mut entries_go = || {
        startup().map_err(|error| {
            let what = if cfg!(windows) { "Uninstall Kuvo again to finish." } else { "Nothing was deleted." };
            io::Error::other(format!("{} {what}", startup_stays(&error)))
        })
    };
    // (The keys Kuvo keeps for the accounts it added go on both choices; the agents' own
    // sign-ins stay.)
    match choice {
        Choice::Keep => {
            entries_go()?;
            AddedAccounts::read(places, &places.home).forget(places, &mut report);
            forget_integration_keys(places, &mut report);
            if let Err(error) = crate::cleanup::clear_stores(&records) {
                report.problems.push(stays("Some sign-ins in Kuvo’s folder stay", &error));
            }
            report.kept.push(places.home.clone());
            records.write(KEPT, &report).map_err(io::Error::other)?;
            for done in [JOB, ASKED] {
                files::remove_file_synced(&places.home.join(done))?;
            }
        }
        Choice::All => {
            let point = backup
                .map(|point| serde_json::from_value::<crate::backup::ConfiguredPoint>(point.clone()))
                .transpose()
                .map_err(io::Error::other)?;
            // (What's named by the folder is noted beside it before it goes, for whoever finishes this.)
            let folders: Vec<PathBuf> = detached(&places.receipts()).unwrap_or_default().into_iter().chain([places.home.clone()]).collect();
            let going = Going::of(places, &folders);
            // (A backup that can't be checked, its disk unplugged say, stops it before anything goes.)
            crate::backup::with_verified_configured_disk(&places.home, &places.home, point.as_ref(), || {
                if !cfg!(windows) {
                    entries_go()?;
                }
                going.note(places);
                // (Until it's moved nothing has gone, on Windows not while anything in it is open; then
                // it's decided.)
                let earlier = folders.len() > 1;
                places.move_when_free().inspect_err(|_| {
                    if !earlier {
                        Going::forget_note(places);
                    }
                })
            })?;
            if cfg!(windows) {
                again = entries_go();
            }
            aside::finish(places, &going, true, places.held, &mut report);
            // (A program with a folder of Kuvo's by name may have made some of it again. The app's own
            // goes with the app, and one with a program in it is a Kuvo that was put there.)
            if !only_the_apps(&places.home).unwrap_or(true)
                && !places.home.join("bin").exists()
                && let Err(stays) = files::erase_tree(&places.home, Instant::now() + places.held)
            {
                report.problems.push(left(&stays));
            }
            if places.unfinished().unwrap_or(true) {
                #[cfg(windows)]
                {
                    again = again.and(Err(app::not_all_deleted(&places.receipts())));
                }
            } else {
                report.removed.push(places.home.clone());
                // (On Windows this program runs from a copy in the receipts, which goes once this has
                // exited: `forget_worker`.)
                #[cfg(unix)]
                if let Err(stays) = remove_any(&places.receipts()) {
                    report.problems.push(left(&stays));
                }
            }
        }
    }
    Ok((report, again))
}

/// The app where it would be installed on Linux.
#[cfg(unix)]
fn linux_app_of(account: &Path, platform: Platform) -> Option<kuvo_installed_app::App> {
    matches!(platform, Platform::Linux | Platform::Wsl).then(|| kuvo_installed_app::App::in_home(account))
}

/// Whether nothing in Kuvo's folder is a Kuvo's: the app's own settings at most, and what setting it
/// up had staged. (None there: nothing is. On a Mac, where the app says it opens too.)
fn only_the_apps(home: &Path) -> io::Result<bool> {
    let entries = match fs::read_dir(home) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(true),
        Err(error) => return Err(error),
    };
    for entry in entries {
        let name = entry?.file_name();
        if name != "desktop" && name != "updates" && !(cfg!(target_os = "macos") && name == "app") {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Kuvo's folders put aside to be deleted, this removal's and what's left of an earlier one's.
fn detached(receipts: &Path) -> io::Result<Vec<PathBuf>> {
    let entries = match fs::read_dir(receipts) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut found = Vec::new();
    for entry in entries {
        let entry = entry?;
        if entry.file_name().to_string_lossy().starts_with(DETACHED) {
            found.push(entry.path());
        }
    }
    Ok(found)
}

/// Removes a file, link or folder; whether there was one.
fn remove_any(path: &Path) -> Result<bool, files::Stays> {
    match fs::symlink_metadata(path) {
        Ok(_) => files::erase_tree(path, Instant::now() + Duration::from_secs(5)).map(|()| true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(files::Stays { path: path.to_owned(), error }),
    }
}

/// The repositories whose linked worktrees are in `folder`, Kuvo's or where it was moved from `home`
/// (git's own note of each, read from the worktree's `.git` file), so their entries are pruned once the
/// worktrees are gone.
fn worktree_repositories(folder: &Path, home: &Path) -> Vec<PathBuf> {
    let mut repositories = Vec::new();
    let root = folder.join("data/opencode/worktree");
    for project in fs::read_dir(root).into_iter().flatten().flatten() {
        for tree in fs::read_dir(project.path()).into_iter().flatten().flatten() {
            let Ok(text) = fs::read_to_string(tree.path().join(".git")) else { continue };
            let Some(git) = text.trim().strip_prefix("gitdir:").map(|git| PathBuf::from(git.trim())) else { continue };
            // (`<repository>/.git/worktrees/<name>`: the repository is three up.)
            let Some(repository) = git.ancestors().nth(3).map(Path::to_owned) else { continue };
            if !repository.starts_with(home) && !repositories.contains(&repository) {
                repositories.push(repository);
            }
        }
    }
    repositories
}

/// git forgets the worktrees whose folders are gone; nothing else in the repository changes.
fn prune_worktrees(repository: &Path) {
    // (No program the repository's own settings name is run.)
    let _ = kuvo_os::git::command()
        .arg("-C")
        .arg(repository)
        .args(["-c", "core.fsmonitor=false", "-c", "core.hooksPath=/dev/null", "-c", "safe.bareRepository=explicit"])
        .args(["worktree", "prune"])
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

/// The keys Kuvo keeps for itself outside its folder, for the accounts it added: the Keychain or
/// keyring item of each Codex account and, on a Mac, of each Claude Code account (each named after
/// its folder in Kuvo's, never the one the agent shares with the terminal). Read while the folder
/// is there to name them.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
struct AddedAccounts {
    /// Each one's ID, and its items' names.
    claude: Vec<(String, Vec<String>)>,
    codex: Vec<(String, String)>,
}

impl AddedAccounts {
    /// Those in `folder`, Kuvo's or where it was moved: named after where they were in Kuvo's.
    fn read(places: &Places, folder: &Path) -> Self {
        let added = |kind: &str| -> Vec<(String, PathBuf)> {
            let accounts = Path::new("agents").join(kind).join("accounts");
            let mut folders: Vec<PathBuf> = fs::read_dir(folder.join(&accounts))
                .into_iter()
                .flatten()
                .flatten()
                .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
                .map(|entry| places.home.join(&accounts).join(entry.file_name()))
                .collect();
            folders.sort();
            folders.into_iter().map(|folder| (folder.file_name().map(|id| id.to_string_lossy().into_owned()).unwrap_or_default(), folder)).collect()
        };
        let digest = |path: &Path, length: usize| hex::encode(Sha256::digest(path.as_os_str().as_encoded_bytes()))[..length].to_owned();
        Self {
            // (Claude Code names the item after the folder it was given, as it was spelled.)
            claude: added("claude")
                .into_iter()
                .map(|(id, folder)| {
                    let real = folder.canonicalize().ok().filter(|real| *real != folder);
                    (id, [Some(folder), real].into_iter().flatten().map(|folder| format!("Claude Code-credentials-{}", digest(&folder, 8))).collect())
                })
                .collect(),
            // (Codex keeps an account's sign-in there where its settings say so, as `Codex Auth`,
            // named after the account's folder: `kuvo_agents`' `codex::program`.)
            codex: added("codex").into_iter().map(|(id, folder)| (id, format!("cli|{}", digest(&folder.canonicalize().unwrap_or(folder), 16)))).collect(),
        }
    }

    fn take_in(&mut self, more: Self) {
        for account in more.claude {
            if !self.claude.contains(&account) {
                self.claude.push(account);
            }
        }
        for account in more.codex {
            if !self.codex.contains(&account) {
                self.codex.push(account);
            }
        }
    }

    /// Those the Kuvo in `home` doesn't have, where there is one.
    fn gone_from(&self, home: &Path) -> Self {
        let gone = |kind: &str, id: &str| !home.join("agents").join(kind).join("accounts").join(id).exists();
        Self {
            claude: self.claude.iter().filter(|(id, _)| gone("claude", id)).cloned().collect(),
            codex: self.codex.iter().filter(|(id, _)| gone("codex", id)).cloned().collect(),
        }
    }

    /// Forgets them. No agent's sign-out is run: an agent's own sign-in stays as it is.
    fn forget(&self, places: &Places, report: &mut Report) {
        if places.platform == Platform::Mac {
            for (id, services) in &self.claude {
                let mut ok = true;
                for service in services {
                    ok &= keychain_forget(places, service, None, report);
                }
                if ok {
                    report.signed_out.push(format!("Claude Code account {id}"));
                }
            }
        }
        for (id, account) in &self.codex {
            let forgotten = match places.platform {
                Platform::Mac => keychain_forget(places, "Codex Auth", Some(account), report),
                Platform::Linux | Platform::Wsl => match places.tool("secret-tool", &["/usr/bin/secret-tool"]) {
                    Some(tool) => match run(&tool, &["clear", "application", "rust-keyring", "service", "Codex Auth", "username", account]) {
                        Ok(_) => true,
                        Err(error) => {
                            report.problems.push(stays("A Codex account’s sign-in in the keyring stays", &error));
                            false
                        }
                    },
                    None => true,
                },
                #[cfg(windows)]
                Platform::Windows => app::forget_credentials(|name| name.contains(account.as_str()), "A Codex account’s sign-in", report),
                #[cfg(not(windows))]
                Platform::Windows => false,
            };
            if forgotten {
                report.signed_out.push(format!("Codex account {id}"));
            }
        }
    }
}

/// The integration keys Kuvo Helper keeps.
fn forget_integration_keys(places: &Places, report: &mut Report) {
    if places.platform == Platform::Mac && keychain_forget(places, &format!("{HELPER_ITEMS}.integrations"), None, report) {
        report.signed_out.push("Integration keys".into());
    }
}

/// With All Data, once the folder is moved aside and the vault's files are gone: the vault's key,
/// Kuvo Helper's keys and the desktop app's key on a Mac, the keyring's vault key on Linux.
/// (Windows keeps the vault's key in a file in the folder, which went with it.)
fn sign_out_vault(places: &Places, report: &mut Report) {
    let vault = &vault_key_name(&places.home);
    match places.platform {
        Platform::Mac => {
            if keychain_forget(places, vault, Some("key"), report) {
                report.signed_out.push("The vault’s key".into());
            }
            let mut helper = true;
            for (service, account) in [
                ("phone-link", Some("pending")),
                ("phone-link", Some("key")),
                ("phone-link", Some("secret")),
                ("phone-link", Some("sign")),
                ("vault", None),
            ] {
                helper &= keychain_forget(places, &format!("{HELPER_ITEMS}.{service}"), account, report);
            }
            if helper {
                report.signed_out.push("Kuvo Helper’s keys".into());
            }
            if keychain_forget(places, &format!("{APP_ID}.desktop"), Some("link-identity"), report) {
                report.signed_out.push("This Mac’s app key".into());
            }
        }
        Platform::Linux | Platform::Wsl => {
            if let Some(tool) = places.tool("secret-tool", &["/usr/bin/secret-tool"]) {
                match run(&tool, &["clear", "service", "kuvo-vault", "vault", vault]) {
                    Ok(_) => report.signed_out.push("The vault’s key".into()),
                    Err(error) => report.problems.push(stays("The vault’s key in the keyring stays", &error)),
                }
            }
        }
        Platform::Windows => {}
    }
}

/// The vault's key's name in the safe store: after the vault's folder, as the vault names it. (Kuvo's
/// place in the account's real home folder, whether or not it's still there.)
fn vault_key_name(home: &Path) -> String {
    let folder = home.join("box/vault");
    let path = home.canonicalize().map(|home| home.join("box/vault")).unwrap_or(folder);
    format!("kuvo-vault-{}", hex::encode(Sha256::digest(path.to_string_lossy().as_bytes())))
}

/// Every Keychain item named so (and for `account`, where given), deleted; whether it went.
fn keychain_forget(places: &Places, service: &str, account: Option<&str>, report: &mut Report) -> bool {
    let Some(security) = places.tool("security", &["/usr/bin/security"]) else { return true };
    // (Without an account, each call deletes one: until none's left.)
    for _ in 0..500 {
        let mut args = vec!["delete-generic-password", "-s", service];
        if let Some(account) = account {
            args.extend(["-a", account]);
        }
        match run(&security, &args) {
            Ok(0) if account.is_none() => continue,
            Ok(0 | 44) => return true,
            Ok(code) => {
                report.problems.push(format!("The Keychain kept {service} (security said {code})."));
                return false;
            }
            Err(error) => {
                report.problems.push(stays(&format!("The Keychain kept {service}"), &error));
                return false;
            }
        }
    }
    true
}

/// Chrome for Testing's note of its last run, where it names Kuvo's browser (macOS keeps it in
/// the real preferences), and the app's own preferences, forgotten by `cfprefsd`.
fn forget_mac_preferences(places: &Places, report: &mut Report) {
    if places.platform != Platform::Mac {
        return;
    }
    let Some(defaults) = places.tool("defaults", &["/usr/bin/defaults"]) else { return };
    let _ = run(&defaults, &["delete", APP_ID]);
    let chrome = "com.google.chrome.for.testing";
    if let Ok(text) = output(&defaults, &["read", chrome, "LastRunAppBundlePath"])
        && text.contains("/.kuvo-code/")
    {
        match run(&defaults, &["delete", chrome, "LastRunAppBundlePath"]) {
            Ok(0) => report.signed_out.push("Chrome for Testing’s note of Kuvo’s browser".into()),
            _ => report.problems.push("Chrome for Testing’s note of Kuvo’s browser stays.".into()),
        }
    }
}

/// Runs a tool for at most 20 seconds; its exit code.
fn run(tool: &Path, args: &[&str]) -> io::Result<i32> {
    let mut command = Command::new(tool);
    command.args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    run_for_a_while(command)
}

fn run_for_a_while(mut command: Command) -> io::Result<i32> {
    let mut child = command.spawn()?;
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status.code().unwrap_or(-1));
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(io::Error::new(io::ErrorKind::TimedOut, "it didn’t answer"));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn output(tool: &Path, args: &[&str]) -> io::Result<String> {
    let out = Command::new(tool).args(args).stdin(Stdio::null()).stderr(Stdio::null()).output()?;
    if !out.status.success() {
        return Err(io::Error::other("not set"));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Whether the Kuvo in `home` has other computers in its setup, as it last noted them.
pub fn in_a_setup(home: &Path) -> bool {
    let link: Option<crate::model::Link> = Files::new(home.to_owned()).link().ok().flatten();
    link.is_some_and(|link| link.setup().is_ok() && link.member_list().is_ok_and(|members| members.boxes.len() > 1))
}

/// Whether a removal here ended with the data kept.
fn noted_kept(home: &Path) -> bool {
    let report: Option<Report> = Files::new(home.to_owned()).read(KEPT).ok().flatten();
    report.is_some_and(|report| report.choice == Some(Choice::Keep))
}

/// Whether the Kuvo in `home`, which doesn't run, is one to take up again: its data was kept for
/// that, or its removal was cut short before anything went (the computer was turned off).
pub fn resumes(home: &Path) -> bool {
    let cut_short = [JOB, ASKED].iter().any(|mark| home.join(mark).exists());
    (noted_kept(home) || cut_short) && home.join("bin").join(if cfg!(windows) { "kuvo-box.exe" } else { "kuvo-start" }).exists()
}

/// What a Kuvo to take up again ([`resumes`]) is to your other computers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kept {
    /// One of them: its removal stopped before it left, or it was added again and not started yet.
    Member,
    /// Added again, with what it brings or is given still to get through: its code finishes that.
    Joining,
    /// None of them: it's added again with a code.
    Alone,
}

pub fn kept(home: &Path) -> Kept {
    if kept_whole(home) {
        // (Removed while it wasn't running, its link still names the setup it's no longer wanted in.)
        Kept::Alone
    } else if crate::installer::unfinished(home, true) {
        Kept::Joining
    } else if in_a_setup(home) {
        Kept::Member
    } else {
        Kept::Alone
    }
}

/// Whether its data is as Keep Data left it, with no one adding it again yet.
pub(crate) fn kept_whole(home: &Path) -> bool {
    let report: Option<Report> = Files::new(home.to_owned()).read(KEPT).ok().flatten();
    report.is_some_and(|report| report.choice == Some(Choice::Keep) && !report.joining)
}

pub(crate) fn note_joining(home: &Path) -> Result<(), crate::Error> {
    let files = Files::new(home.to_owned());
    match files.read::<Report>(KEPT)? {
        Some(report) => files.write(KEPT, &Report { joining: true, ..report }),
        None => Ok(()),
    }
}

/// It's taken up: nothing says it was removed any more.
pub fn taken_up(home: &Path) -> io::Result<()> {
    forget_failed(home);
    [JOB, ASKED, KEPT].iter().try_for_each(|mark| files::remove_file_synced(&home.join(mark)))
}

/// Held by the worker while it removes the Kuvo in `home`. (On Windows nothing in the folder may be
/// open: the app's own lock says it there.)
#[cfg(unix)]
pub fn hold(home: &Path) -> io::Result<kuvo_store::locks::FileLock> {
    kuvo_store::locks::try_file_lock(&home.join(WORKING))
}

#[cfg(unix)]
const WORKING: &str = "run/.removing.lock";

/// Whether a worker is removing the Kuvo in `home` now.
pub fn under_way(home: &Path) -> io::Result<bool> {
    #[cfg(unix)]
    if home.join("run").is_dir() {
        return match hold(home) {
            Ok(_) => Ok(false),
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => Ok(true),
            Err(error) => Err(error),
        };
    }
    #[cfg(windows)]
    if let Ok(places) = Places::for_home(home)
        && let Some(app) = &places.app
    {
        return app.lock(Duration::ZERO).map(|lock| lock.is_none());
    }
    Ok(false)
}

/// Whether a removal was asked here and isn't done.
pub fn asked(home: &Path) -> bool {
    fs::symlink_metadata(home.join(ASKED)).is_ok()
}

/// Notes a removal asked here (`Some`), or forgets it.
pub fn note_asked(home: &Path, choice: Option<Choice>) -> io::Result<()> {
    match choice {
        Some(choice) => Files::new(home.to_owned()).write(ASKED, &serde_json::json!({"choice": choice})).map_err(io::Error::other),
        None => files::remove_file_synced(&home.join(ASKED)),
    }
}

/// Hands the removal to a worker outside this resident (`kuvo-box remove-kuvo`), which starts
/// at once in a session of its own and outlives it. On Windows the worker runs from a copy beside
/// the folder, as a folder can't be erased while a program in it runs.
pub fn hand_over(home: &Path, job: &Job) -> io::Result<()> {
    // (An earlier one's end isn't this one's.)
    files::remove_file_synced(&home.join(KEPT))?;
    job.write(home)?;
    start_worker(home, &["remove-kuvo"])
}

/// The app of this Mac was deleted: has a worker outside this resident stop Kuvo here (`kuvo-box
/// app-deleted`), with all that's in its folder kept.
#[cfg(target_os = "macos")]
pub fn stop_without_app(home: &Path) -> io::Result<()> {
    start_worker(home, &["app-deleted"])
}

/// Starts this program outside Kuvo's folders to carry a removal out.
fn start_worker(home: &Path, args: &[&str]) -> io::Result<()> {
    let program = std::env::current_exe()?;
    let account = home.parent().ok_or_else(|| io::Error::other(NOT_HERE))?;
    #[cfg(windows)]
    let account = &kuvo_os::platform::windows_conventional_path(account).unwrap_or_else(|| account.to_owned());
    #[cfg(windows)]
    let program = {
        let copy = copy_outside(&program, &account.join(RECEIPTS))?;
        app::begins(home)?;
        copy
    };
    // (Kuvo's own variables stay with the resident; the worker reads only its home's.)
    let env = std::env::vars_os()
        .filter(|(name, _)| {
            let name = name.to_string_lossy();
            !name.starts_with("KUVO_") || name.starts_with("KUVO_TEST_")
        })
        .chain([("KUVO_HOME".into(), home.as_os_str().to_owned())])
        .collect();
    let mut spawn = kuvo_os::process::Spawn::new(program, env);
    spawn.args = args.iter().map(Into::into).collect();
    spawn.cwd = Some(account.to_owned());
    start_outside(&spawn, "kuvo-remove")
}

/// Starts a program that outlives this one, and holds nothing of it: given its log, which is in
/// Kuvo's folder, it would keep Windows from moving the folder it's there to erase.
pub(crate) fn start_outside(spawn: &kuvo_os::process::Spawn, name: &str) -> io::Result<()> {
    let mut worker = spawn.spawn_outliving(&format!("{name}-{}", std::process::id()))?;
    worker.leave_running_on_drop();
    Ok(())
}

/// A copy of this program in `receipts`, a folder of this process's own: Windows doesn't erase a
/// folder a program runs from.
#[cfg(windows)]
pub(crate) fn copy_outside(program: &Path, receipts: &Path) -> io::Result<PathBuf> {
    files::create_private_dirs(receipts)?;
    files::private_folder(receipts)?;
    let eraser = receipts.join(format!("eraser-{}", std::process::id()));
    fs::create_dir_all(&eraser)?;
    let folder = program.parent().ok_or_else(|| io::Error::other(NOT_HERE))?;
    for entry in fs::read_dir(folder)? {
        let path = entry?.path();
        if path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("dll")) {
            fs::copy(&path, eraser.join(path.file_name().unwrap_or_default()))?;
        }
    }
    let copy = eraser.join("kuvo-box.exe");
    fs::copy(program, &copy)?;
    Ok(copy)
}

/// Where the worker notes a removal that stopped after its resident had gone, read by the next
/// sheet on that computer (where Kuvo is started again).
pub const FAILED: &str = "run/removal-failed.json";

/// The same, in the receipts, where the folder itself had gone.
const FAILED_BESIDE: &str = "removal-failed.json";

/// What stopped the last removal here, in its words, where one did.
pub fn failed(home: &Path) -> Option<String> {
    let read = |files: Files, name: &str| -> Option<String> {
        let noted: Value = files.read(name).ok().flatten()?;
        noted["problems"][0].as_str().map(str::to_owned)
    };
    let noted = read(Files::new(home.to_owned()), FAILED);
    let noted = noted.or_else(|| read(Files::new(home.parent()?.join(RECEIPTS)), FAILED_BESIDE));
    noted
}

/// Forgets why the last one stopped, as another begins: it's never read as this one's.
pub fn forget_failed(home: &Path) {
    let _ = files::remove_file_synced(&home.join(FAILED));
    if let Some(account) = home.parent() {
        let _ = files::remove_file_synced(&account.join(RECEIPTS).join(FAILED_BESIDE));
    }
}

/// On Windows, the worker's copy of itself beside the folder goes once it has exited; `erased`: so
/// does what else Kuvo kept there of earlier removals.
#[cfg(windows)]
pub fn forget_worker(erased: bool) {
    use std::os::windows::process::CommandExt as _;
    use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;
    let Ok(program) = std::env::current_exe() else { return };
    let Some((eraser, receipts)) = program.parent().and_then(|eraser| Some((eraser, eraser.parent()?))).filter(|(eraser, receipts)| {
        eraser.file_name().is_some_and(|name| name.to_string_lossy().starts_with("eraser-")) && receipts.file_name().is_some_and(|name| name == RECEIPTS)
    }) else {
        return;
    };
    // (Asked for once a second until it's gone: this program is in it until it has exited. The
    // receipts' own folder goes only once it's empty.)
    let mut command = Command::new("cmd.exe");
    command
        .args(["/d", "/v:off", "/c"])
        .raw_arg("for /l %i in (1,1,60) do @if exist \"%KUVO_GOES%\" (ping -n 2 127.0.0.1 >nul & rmdir /s /q \"%KUVO_GOES%\" & rmdir \"%KUVO_EMPTY%\")")
        .env("KUVO_GOES", if erased { receipts } else { eraser })
        .env("KUVO_EMPTY", receipts)
        .current_dir(receipts.parent().unwrap_or(receipts))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW);
    let _ = command.spawn();
}

/// The startup entries on each system, only looked for (`check`) or removed, whichever of them are left.
pub fn startup_entries(home: &kuvo_store::home::Home, check: bool) -> io::Result<crate::uninstall::StartupEntries> {
    let _fence = if check { None } else { Some(kuvo_keeper::rescue::fence_uninstall(home)?) };
    #[cfg_attr(target_os = "linux", allow(unused_variables))]
    let rescue = kuvo_keeper::rescue::uninstall(home, check)?;
    #[cfg(target_os = "macos")]
    let merge = |legacy: Option<bool>| match (legacy, rescue) {
        (Some(a), Some(b)) => Some(a || b),
        (value, None) | (None, value) => value,
    };
    Ok(crate::uninstall::StartupEntries {
        #[cfg(unix)]
        crontab: kuvo_keeper::crontab::uninstall(home, check)?,
        #[cfg(not(unix))]
        crontab: None,
        #[cfg(target_os = "macos")]
        launch_agent: merge(kuvo_keeper::mac_helper::uninstall(home, check)?),
        #[cfg(not(target_os = "macos"))]
        launch_agent: None,
        #[cfg(target_os = "linux")]
        windows_task: kuvo_keeper::wsl_task::uninstall(home, check)?,
        #[cfg(windows)]
        windows_task: rescue,
        #[cfg(target_os = "macos")]
        windows_task: None,
    })
}

/// The startup entries on each system, as `kuvo-box uninstall` removes them: the login and rescue
/// LaunchAgents on a Mac, the tagged crontab lines (and WSL 2's Windows sign-in task) on Linux,
/// the sign-in and rescue tasks on Windows. Each only for the account's own installation.
pub fn remove_startup(home: &kuvo_store::home::Home) -> io::Result<crate::uninstall::StartupEntries> {
    // (Windows moved the folder aside first: its tasks go by its path.)
    #[cfg(windows)]
    if !home.root().exists() {
        kuvo_keeper::windows::StartupTask::forget(home.root())?;
        return Ok(crate::uninstall::StartupEntries { crontab: None, launch_agent: None, windows_task: Some(true) });
    }
    let entries = startup_entries(home, false)?;
    // (WSL 2's Windows sign-in task removes its record once it's gone.)
    #[cfg(target_os = "linux")]
    if home.run().join("wsl-task").exists() {
        return Err(io::Error::other("Windows’ sign-in task is still there."));
    }
    // (The sign-in task, only for the account's own installation, as `kuvo-box uninstall` does.)
    #[cfg(windows)]
    if home.bin().join(kuvo_keeper::windows::STARTER).is_file()
        || !kuvo_keeper::prepare_command::is_scratch(home)?
    {
        kuvo_keeper::windows::StartupTask::for_home(home.root())?.remove()?;
    }
    Ok(entries)
}
