//! A computer's first box, from the signed media its installer carries: `kuvo-install` on Linux,
//! the desktop app on native Windows. One flow; the systems differ only in how the selected
//! release is published and how its keeper starts (`start_keeper`).

#[cfg(unix)]
use std::process::{Command, Stdio};
use std::{
    ffi::OsStr,
    fs, io,
    path::{Component, Path, PathBuf},
    process::ExitCode,
    time::Duration,
};

#[cfg(unix)]
use kuvo_keeper::crontab;
use kuvo_keeper::{
    Release,
    manifest::{SignedRelease, local_target, update_keys},
    staging,
};
use kuvo_move::install::{self, Verdict};
use kuvo_os::platform::{Account, Platform};
use kuvo_store::{files, home::Home, layout, locks};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::command::InstallVerb;

#[cfg(target_os = "linux")]
use crate::install_checks::resident_answers;
#[cfg(unix)]
use crate::install_checks::wait_for_resident;
use crate::install_checks::{check_stopped, regular};

/// The system whose home folder and installations are judged.
#[cfg(unix)]
const PLATFORM: Platform = Platform::Linux;
#[cfg(windows)]
const PLATFORM: Platform = Platform::Windows;

const JOURNAL: &str = "fresh-machine.json";
const STAGED: &str = "fresh-machine-media";
/// How long a Kuvo that was just quit has to finish stopping.
const STOPS_WITHIN: Duration = Duration::from_secs(45);

#[derive(Deserialize, Serialize)]
struct Attempt {
    format_version: u8,
    selection: String,
    aside: String,
    entries: Vec<PathBuf>,
    preserved: bool,
    start_failed: bool,
}

impl Attempt {
    fn read(marker: &Path) -> io::Result<Option<Self>> {
        regular(marker, false)?;
        files::read(marker)?
            .map(|bytes| {
                let attempt: Self = serde_json::from_slice(&bytes)?;
                let valid_entry = |entry: &PathBuf| {
                    let mut parts = entry.components();
                    match (parts.next(), parts.next(), parts.next()) {
                        (Some(Component::Normal(name)), None, None) => {
                            name != "desktop"
                                && name != "trash"
                                && name != "updates"
                                && name != ".folder-upgrade.lock"
                        }
                        (Some(Component::Normal(folder)), Some(Component::Normal(name)), None) => {
                            folder == "updates"
                                && name != "install"
                                && name != "rehome"
                                && name != ".install-media.lock"
                                || folder == "run" && !add_record(Path::new(folder).join(name))
                        }
                        _ => false,
                    }
                };
                if attempt.format_version != 1
                    || !attempt.aside.starts_with("earlier-box-")
                    || Path::new(&attempt.aside)
                        .file_name()
                        .is_none_or(|name| name != attempt.aside.as_str())
                    || !attempt.entries.iter().all(valid_entry)
                {
                    return Err(io::Error::other(
                        "The interrupted installation marker is unreadable.",
                    ));
                }
                Ok(attempt)
            })
            .transpose()
    }

    fn write(&self, marker: &Path) -> io::Result<()> {
        files::write_secret(marker, &serde_json::to_vec(self)?)
    }
}

#[cfg(target_os = "linux")]
pub(super) fn pending(home: &Home) -> io::Result<bool> {
    Ok(Attempt::read(&home.updates().join("install").join(JOURNAL))?.is_some())
}

pub fn run(verb: InstallVerb, source: &OsStr, name: &OsStr) -> ExitCode {
    match apply(verb, Path::new(source), Path::new(name)) {
        Ok(status) => ExitCode::from(status),
        Err(error) => {
            println!(
                "{}",
                json!({"result":"failed", "message":error.to_string()})
            );
            ExitCode::FAILURE
        }
    }
}

fn apply(verb: InstallVerb, source: &Path, name: &Path) -> Result<u8, Box<dyn std::error::Error>> {
    if !source.is_absolute() || name.file_name() != Some(name.as_os_str()) {
        return Err(io::Error::other("The release or Kuvo home has an invalid path.").into());
    }
    let account = Account::current()?;
    let profile = profile(&account)?;
    let home = Home::new(profile.join(name))?;
    let updates = home.updates();
    let install = updates.join("install");
    for directory in [home.root(), updates.as_path(), &install] {
        regular(directory, true)?;
    }
    if super::refused_install_attempt(&home) {
        return Ok(1);
    }
    let wipe = kuvo_setup::wipe::installer_wipe(home.root(), verb == InstallVerb::Status)?;
    if wipe.waiting() {
        return Ok(wipe_waiting(&home, verb));
    }
    let scratch = profile != plain(account.home.canonicalize()?);
    let key = scratch
        .then(|| std::env::var("KUVO_TEST_RELEASE_KEY").ok())
        .flatten();
    let key = update_keys(key.as_deref());
    let marker = install.join(JOURNAL);
    let judgement = install::judge(&home, None, PLATFORM, None)?;
    let pending = Attempt::read(&marker)?.is_some() && judgement.verdict != Verdict::Waits;
    if verb != InstallVerb::Status && being_removed(&home)? {
        return Ok(answer("waits", Verdict::Waits, "Kuvo is being removed from this computer. Wait until that’s done, then try again.", 4));
    }
    // (Its data was kept for this, and it doesn't run yet, also where taking it up was cut short.)
    let resumes = !pending
        && judgement.verdict == Verdict::Machine
        && kuvo_setup::leaving::resumes(home.root())
        && check_stopped(&home).is_ok();
    // Set up here, and it doesn't run: opening the app, or its Start Kuvo, starts it.
    let set_up = !pending && judgement.verdict == Verdict::Machine && !home.run().join("off").exists() && !kuvo_setup::leaving::resumes(home.root());
    let down = match set_up {
        true if home.run().join("paused").exists() => Some(Down::Quit),
        true if stays_down(&home)? => Some(Down::Stopped),
        _ => None,
    };
    let verdict = if pending || resumes {
        Verdict::Fresh
    } else {
        judgement.verdict
    };
    if verb == InstallVerb::Status {
        let signed = staging::check_install_media(&home, source, &key)?;
        // A resumable installation starts its own keeper, which updates through the frozen feed.
        // Otherwise check before a server asks for a setup code or an app starts making a home.
        let fresh = verdict == Verdict::Fresh && !pending;
        let kept = fresh && kuvo_setup::leaving::resumes(home.root());
        if fresh && !kept && let Some(refusal) = installer_refusal(&home, &signed, &key)?
        {
            println!("{refusal}");
            return Ok(1);
        }
        let suggested = if pending || resumes || down.is_some() {
            Some(install::Verb::New)
        } else {
            judgement.verb
        };
        let mut reply = json!({"verdict":verdict, "verb":suggested, "status":judgement.status});
        // (What the Kuvo that's kept here is to your other computers.)
        if kept {
            reply["kept"] = json!(kuvo_setup::leaving::kept(home.root()));
        }
        super::install_wipe_offer(&mut reply, wipe.receipt());
        super::say_switching(&mut reply, &home);
        println!("{reply}");
        return Ok(0);
    }
    if verb == InstallVerb::Move {
        println!(
            "{}",
            json!({"result":"refused","verdict":verdict,
            "message":"There's nothing to move on this computer: Kuvo is where it belongs already.",
            "status":judgement.status})
        );
        return Ok(1);
    }
    #[cfg(target_os = "linux")]
    if verb == InstallVerb::Again {
        return match verdict {
            Verdict::Machine => again(&home, &profile, scratch),
            Verdict::Fresh if !pending && kuvo_setup::leaving::resumes(home.root()) && kuvo_setup::leaving::kept(home.root()) != kuvo_setup::leaving::Kept::Alone => take_up_again(&home, &profile, scratch),
            Verdict::Fresh => Ok(answer("refused", verdict, "Kuvo isn't set up on this computer yet.", 1)),
            _ => Ok(refuse_new(verdict)),
        };
    }
    if let Some(down) = down
        && verb == InstallVerb::New
    {
        return start_again(&home, &profile, scratch, down);
    }
    if verdict != Verdict::Fresh {
        return Ok(refuse_new(verdict));
    }
    if name != Path::new(".kuvo-code") {
        let message = if cfg!(windows) {
            "On Windows, Kuvo is always in .kuvo-code in your user folder."
        } else {
            "On Linux, Kuvo is always in ~/.kuvo-code."
        };
        return Ok(answer("refused", verdict, message, 1));
    }
    if !pending && let Some(code) = running_refusal(&home)? {
        return Ok(code);
    }
    // (An add over SSH begins a new Kuvo here; anything else goes on with the one whose data was kept.)
    if !pending && kuvo_setup::leaving::resumes(home.root()) {
        if verb == InstallVerb::New {
            return take_up_again(&home, &profile, scratch);
        }
        #[cfg(target_os = "linux")]
        if verb == InstallVerb::Join {
            let code = match super::resolve_code(&home, super::read_installer_input(4098)?) {
                Ok(code) => code,
                Err(error) => return Ok(answer("refused", Verdict::Fresh, &error.to_string(), 1)),
            };
            if let Err(error) = kuvo_setup::installer::check_join_code(&code.invite, kuvo_setup::installer::unfinished(home.root(), false)) {
                return Ok(answer("refused", Verdict::Fresh, &error.to_string(), 1));
            }
            let name = hostname::get()?.to_string_lossy().into_owned();
            let runtime = super::runtime()?;
            runtime.block_on(kuvo_setup::installer::join_kept(&home, name, &code))?;
            runtime.shutdown_background();
            return take_up_again(&home, &profile, scratch);
        }
    }
    let envelope = staging::read_release(&source.join("boxes.json"), staging::MAX_ENVELOPE)?;
    let signed = SignedRelease::verify(&envelope, &key)?;
    if !signed.launches_rust() {
        return Err(io::Error::other("The selected release does not start Rust.").into());
    }
    // A release past 0.8.0 never starts on what an earlier Kuvo left here (data kept when it was
    // removed, from before 0.8.0): that goes through 0.8.0 first. An install of its own, cut short,
    // goes on as it was.
    if !pending && let Some(refusal) = installer_refusal(&home, &signed, &key)? {
        println!("{refusal}");
        return Ok(1);
    }
    let selected = signed
        .reference(signed.pack_for(local_target()?)?)
        .target()?;
    // Windows: the home is made with its final, user-only ACL, which the box checks at each start.
    #[cfg(windows)]
    kuvo_os::windows::private_home(home.root(), true)?;
    files::create_private_dirs(&install)?;
    let Some(_install) = one_at_a_time(&home)? else { return Ok(refuse_new(Verdict::Waits)) };
    if kuvo_setup::wipe::installer_wipe(home.root(), false)?.waiting() {
        return Ok(wipe_waiting(&home, verb));
    }
    let staged = Home::new(install.join(STAGED))?;
    regular(staged.root(), true)?;
    let saved = Attempt::read(&marker)?;
    if saved.is_none() {
        let verdict = install::judge(&home, None, PLATFORM, None)?.verdict;
        if verdict != Verdict::Fresh {
            return Ok(refuse_new(verdict));
        }
        if let Some(code) = running_refusal(&home)? {
            return Ok(code);
        }
    }
    // A code is read, as an enrollment's is, before anything is made.
    let code = if verb == InstallVerb::Join {
        match super::resolve_code(&home, super::read_installer_input(4098)?) {
            Ok(code) => Some(code),
            Err(error) => return Ok(answer("refused", Verdict::Fresh, &error.to_string(), 1)),
        }
    } else {
        None
    };
    // (One that can't be right makes nothing. A pending install's may be past its time: it's claimed.)
    if let Some(code) = &code
        && let Err(error) = kuvo_setup::installer::check_join_code(&code.invite, saved.is_some())
    {
        return Ok(answer("refused", Verdict::Fresh, &error.to_string(), 1));
    }
    let mut attempt = prepare(&home, &staged, &marker, &signed, source, &envelope, saved, &selected)?;
    if verb == InstallVerb::Hold {
        println!("{}", json!({"result":"held","verdict":"fresh"}));
        return Ok(0);
    }
    // (A try that joined before its keeper couldn't start goes on to the start.)
    if let Some(code) = code
        && !home.run().join("setup-card.json").exists()
    {
        let name = hostname::get()?.to_string_lossy().into_owned();
        let runtime = super::runtime()?;
        runtime.block_on(kuvo_setup::installer::join_resolved(&home, name, &code))?;
        runtime.shutdown_background();
    }
    let start = starts(&home, scratch)?;
    let mut value = json!({"result":"done","verdict":"machine","started":start});
    if !attempt.entries.is_empty() {
        value["setAside"] = json!(home.root().join("trash").join(&attempt.aside));
    }
    if start && let Err(error) = start_keeper(&home, &profile, scratch, false) {
        attempt.start_failed = true;
        attempt.write(&marker)?;
        value["result"] = "failed".into();
        value["verdict"] = "fresh".into();
        value["started"] = false.into();
        value["message"] = format!(
            "Kuvo is installed on this computer, but couldn't be started: {error}. Try again."
        )
        .into();
        println!("{value}");
        return Ok(1);
    }
    if start && let Some(receipt) = wipe.receipt() {
        kuvo_setup::wipe::finish_reinstall(home.root(), receipt)?;
    }
    // Publish completion while holding the installer lock. A stopped or
    // failed cleanup cannot leave a partial tree at the active staging path.
    let retired = updates.join(format!("retired-install-{}", attempt.aside));
    files::replace_synced(&install, &retired)?;
    if let Err(error) = files::remove_tree_synced(&retired) {
        eprintln!("Removing retired installer staging: {error}");
    }
    let result = install::judge(&home, None, PLATFORM, None)?;
    value["verdict"] = json!(result.verdict);
    value["status"] = result.status;
    if !start {
        value["message"] = "It's made, and starts by itself only in ~/.kuvo-code.".into();
    }
    #[cfg(target_os = "linux")]
    note_cron(&mut value);
    println!("{value}");
    Ok(0)
}

fn installer_refusal(home: &Home, signed: &SignedRelease, keys: &[String]) -> io::Result<Option<serde_json::Value>> {
    let Some(behind) = kuvo_keeper::stone::required_first(home, signed, keys) else {
        return Ok(None);
    };
    let target = local_target()?;
    let url = behind.installer_download_url(target);
    let version = &behind.requires;
    Ok(Some(json!({
        "result": "refused",
        "message": format!("{behind} Download Kuvo {version} from {url}"),
        "download": {"label":format!("Download Kuvo {version}"), "url":behind.installer_url(target)}
    })))
}

/// Starts the Kuvo that Remove Kuvo, Keep Data left here for a reinstall, or one whose removal was
/// cut short before anything went: its own version, with its
/// sessions and settings, which the app's carried release then updates as it updates any.
fn take_up_again(home: &Home, profile: &Path, scratch: bool) -> Result<u8, Box<dyn std::error::Error>> {
    #[cfg(windows)]
    kuvo_os::windows::private_home(home.root(), false)?;
    let marks = ["off", "paused", "stopped"].map(|mark| home.run().join(mark));
    for mark in &marks {
        files::remove_file_synced(mark)?;
    }
    let started = starts(home, scratch).and_then(|start| if start { start_keeper(home, profile, scratch, false).map(|()| true) } else { Ok(false) });
    match started {
        Ok(started) => {
            kuvo_setup::leaving::taken_up(home.root())?;
            let judged = install::judge(home, None, PLATFORM, None)?;
            let mut value = json!({"result":"done","verdict":judged.verdict,"started":started,"status":judged.status});
            if !started {
                value["message"] = "It's there, and starts by itself only in ~/.kuvo-code.".into();
            }
            #[cfg(target_os = "linux")]
            {
                value["version"] = json!(kuvo_keeper::fleet::installed(home)?.0);
                note_cron(&mut value);
            }
            println!("{value}");
            Ok(0)
        }
        Err(error) => {
            // (Kept still, to try again.)
            files::write_secret(&marks[0], b"")?;
            Ok(answer("failed", Verdict::Fresh, &format!("Kuvo's data is here, but Kuvo couldn't be started: {error}. Try again."), 1))
        }
    }
}

/// Why a Kuvo that's set up here doesn't run.
#[derive(Clone, Copy, PartialEq)]
enum Down {
    /// Quit from its tray. Some of it may still be stopping.
    Quit,
    /// It ended without anyone asking for that, and nothing here is bringing it back.
    Stopped,
}

/// Whether Kuvo here doesn't run, and nothing that's at work on it starts it again: an update, a
/// restore or its removal.
fn stays_down(home: &Home) -> io::Result<bool> {
    Ok(!kuvo_keeper::resident_runs(home)?
        && !kuvo_keeper::updater::switching(home)
        && !home.root().join("backup/restoring").exists()
        && !being_removed(home)?)
}

/// (On a disk that takes no files, no removal goes on. That's said where Kuvo is started.)
fn being_removed(home: &Home) -> io::Result<bool> {
    match kuvo_setup::leaving::under_way(home.root()) {
        Err(error) if matches!(error.kind(), io::ErrorKind::ReadOnlyFilesystem | io::ErrorKind::StorageFull) => Ok(false),
        said => said,
    }
}

/// The installer's turn at this home. None while another has it.
fn one_at_a_time(home: &Home) -> io::Result<Option<locks::FileLock>> {
    let lock = home.updates().join(".install-media.lock");
    regular(&lock, false)?;
    match locks::try_file_lock(&lock) {
        Ok(lock) => Ok(Some(lock)),
        Err(error) if error.kind() == io::ErrorKind::WouldBlock => Ok(None),
        Err(error) => Err(error),
    }
}

/// Starts the Kuvo that's set up here, as it starts with the computer. Two that ask at once start one.
fn start_again(home: &Home, profile: &Path, scratch: bool, down: Down) -> Result<u8, Box<dyn std::error::Error>> {
    let failed = |why: &str| Ok(answer("failed", Verdict::Machine, why, 1));
    let run = home.run();
    if let Err(error) = kuvo_keeper::silence::takes_files(&run) {
        eprintln!("Kuvo wasn't started: {error}");
        return failed("Kuvo can’t write its files on this computer. Free up some space on its disk first.");
    }
    files::create_private_dirs(&home.updates())?;
    let Some(_turn) = one_at_a_time(home)? else {
        return Ok(answer("waits", Verdict::Machine, "Kuvo is being started already.", 4));
    };
    // (Another may have started it before this one had its turn.)
    if down == Down::Quit && run.join("paused").exists() {
        // What of it is still stopping goes first: its keeper would take the mark's going for a change
        // of mind.
        let until = std::time::Instant::now() + STOPS_WITHIN;
        while let Err(error) = check_stopped(home) {
            if error.kind() != io::ErrorKind::WouldBlock {
                return Err(error.into());
            }
            if std::time::Instant::now() >= until {
                return failed("Kuvo is still stopping on this computer. Try again in a moment.");
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    } else if !stays_down(home)? {
        println!("{}", json!({"result":"nothing","verdict":Verdict::Machine,"started":true}));
        return Ok(0);
    }
    for mark in ["paused", "stopped"] {
        files::remove_file_synced(&run.join(mark))?;
    }
    // (Its start with the computer is put right along the way. Now it starts without that too.)
    let start = starts(home, scratch).unwrap_or_else(|error| {
        eprintln!("Checking what starts Kuvo with this computer: {error}");
        !scratch
    });
    // (Not marked quit again: it was opened, and what keeps Kuvo running tries again by itself. One that
    // runs by now and only takes long to answer is started.)
    if start
        && let Err(error) = start_keeper(home, profile, scratch, true)
        && !kuvo_keeper::resident_runs(home)?
    {
        eprintln!("Starting Kuvo: {error}");
        return failed(&match error.kind() {
            io::ErrorKind::TimedOut => "It was started, but didn’t answer.".to_owned(),
            _ if cfg!(windows) => format!("{}.", error.to_string().trim().trim_end_matches('.')),
            _ => "Part of Kuvo couldn’t be run on this computer.".to_owned(),
        });
    }
    println!("{}", json!({"result":"done","verdict":Verdict::Machine,"started":start}));
    Ok(0)
}

/// The installer run again where Kuvo is set up: its files put right and Kuvo started, where it isn't
/// running, and it looks for an update now. It updates itself, with the rest of its setup, so the
/// release the installer brought is never put over it.
#[cfg(target_os = "linux")]
fn again(home: &Home, profile: &Path, scratch: bool) -> Result<u8, Box<dyn std::error::Error>> {
    // (By its answer: what a computer that lost its power left may name another program by now.)
    let runs = super::runtime()?.block_on(resident_answers(home))?;
    if !runs {
        if check_stopped(home).is_ok()
            && let Err(error) = super::repair(home) {
            eprintln!("Checking Kuvo's files: {error}");
        }
        for mark in ["paused", "stopped"] {
            files::remove_file_synced(&home.run().join(mark))?;
        }
    }
    // (Also where it runs: its line in cron may have gone, or cron may be new here.)
    let start = starts(home, scratch)?;
    if !runs && start && let Err(error) = start_keeper(home, profile, scratch, true) {
        return Ok(answer("failed", Verdict::Machine, &format!("Kuvo is set up on this computer, but couldn't be started: {error}. Try again."), 1));
    }
    kuvo_keeper::updater::request_check(home)?;
    let version = kuvo_keeper::fleet::installed(home)?.0;
    let mut value = json!({"result":"done","verdict":Verdict::Machine,"version":version,"started":!runs && start});
    note_cron(&mut value);
    println!("{value}");
    Ok(0)
}

/// What a person does for Kuvo to start again after a restart, where that isn't seen to already.
#[cfg(target_os = "linux")]
fn note_cron(value: &mut serde_json::Value) {
    // (WSL 2 starts at Windows sign-in.)
    if Platform::current() != Platform::Wsl
        && let Some((note, command)) = crate::linux_system::cron_words("this computer")
    {
        value["note"] = note.into();
        value["command"] = command.into();
    }
}

/// (Windows canonicalizes to an extended `\\?\` path; the box's homes use the plain one.)
fn plain(path: PathBuf) -> PathBuf {
    kuvo_os::platform::windows_conventional_path(&path).unwrap_or(path)
}

/// The account's home folder, where its Kuvo is.
pub fn profile(account: &Account) -> io::Result<PathBuf> {
    Ok(plain(account.home_folder(PLATFORM, &std::env::vars_os().collect())?.canonicalize()?))
}

fn wipe_waiting(home: &Home, verb: InstallVerb) -> u8 {
    let mut reply = super::wipe_waiting_status(home, super::WIPE_WAIT);
    let code = if verb == InstallVerb::Status {
        0
    } else {
        reply.as_object_mut().expect("status object").remove("verb");
        if verb == InstallVerb::Move {
            reply["result"] = "refused".into();
            reply["message"] =
                "There's nothing to move on this computer: Kuvo is where it belongs already."
                    .into();
            1
        } else {
            reply["result"] = "waits".into();
            4
        }
    };
    println!("{reply}");
    code
}

fn answer(result: &str, verdict: Verdict, message: &str, code: u8) -> u8 {
    println!(
        "{}",
        json!({"result":result, "verdict":verdict, "message":message})
    );
    code
}

fn refuse_new(verdict: Verdict) -> u8 {
    match verdict {
        Verdict::Waits => answer("waits", verdict, "Another move is under way.", 4),
        Verdict::Machine => answer(
            "refused",
            verdict,
            "This computer is set up as one of your machines already: Kuvo uses what's here.",
            1,
        ),
        _ => answer(
            "refused",
            verdict,
            "Kuvo on this computer is moving: that's finished first.",
            1,
        ),
    }
}

fn running_refusal(home: &Home) -> io::Result<Option<u8>> {
    match check_stopped(home) {
        Ok(()) => Ok(None),
        Err(error) if error.kind() == io::ErrorKind::WouldBlock => Ok(Some(answer(
            "refused",
            Verdict::Fresh,
            "Something is running in this computer's ~/.kuvo-code: Kuvo is installed there once that's stopped.",
            1,
        ))),
        Err(error) => Err(error),
    }
}

/// Whether the new box starts now. A scratch home starts only where a test asks for its startup
/// entry (WSL's and Windows' sign-in task), or, on Linux, where cron takes its entry.
#[cfg(unix)]
fn starts(home: &Home, scratch: bool) -> io::Result<bool> {
    Ok(wsl(scratch) || crontab::install(home)?.is_some() || !scratch)
}

#[cfg(windows)]
fn starts(_home: &Home, scratch: bool) -> io::Result<bool> {
    Ok(!scratch || std::env::var_os("KUVO_TEST_WINDOWS_TASK").is_some())
}

/// WSL 2 starts at Windows sign-in, by its task; cron runs only while WSL does.
#[cfg(unix)]
fn wsl(scratch: bool) -> bool {
    Platform::current() == Platform::Wsl
        && (!scratch || std::env::var_os("KUVO_TEST_WSL_TASK").is_some())
}

/// Windows: Task Scheduler starts the keeper at sign-in, and now.
#[cfg(windows)]
fn start_keeper(home: &Home, _profile: &Path, _scratch: bool, set_up: bool) -> io::Result<()> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(super::start_windows(home, set_up))
        .map(drop)
}

#[cfg(unix)]
fn start_keeper(home: &Home, profile: &Path, scratch: bool, _set_up: bool) -> io::Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    if wsl(scratch) {
        return runtime.block_on(async {
            let task = kuvo_keeper::wsl_task::WslTask::for_home(home)
                .await
                .and_then(|task| task.ok_or_else(|| io::Error::other("this isn't WSL 2")));
            if let Err(error) = match task {
                Ok(task) => task.register(home).await,
                Err(error) => Err(error),
            } {
                return Err(io::Error::other(format!(
                    "Windows sign-in startup couldn't be set up ({error}). Sign in to Windows, check that WSL interop is enabled, then try again"
                )));
            }
            // The task's keeper waits while an add over SSH holds this account, and starts when
            // the add ends.
            if fs::symlink_metadata(profile.join(kuvo_setup::SSH_ADD_RESERVATION)).is_ok() {
                return Ok(());
            }
            wait_for_resident(home).await
        });
    }
    let started = Command::new("/bin/sh")
        .arg(kuvo_keeper::shell_keeper(&home.bin()))
        .arg("box")
        .env("HOME", profile)
        .current_dir(home.root())
        .stdin(Stdio::null())
        .status()?;
    if !started.success() {
        return Err(io::Error::other("its keeper didn't start"));
    }
    runtime.block_on(wait_for_resident(home))
}

#[expect(clippy::too_many_arguments, reason = "one release, and where it goes")]
fn prepare(
    home: &Home,
    staged: &Home,
    marker: &Path,
    signed: &SignedRelease,
    source: &Path,
    envelope: &[u8],
    saved: Option<Attempt>,
    selected: &Release,
) -> Result<Attempt, Box<dyn std::error::Error>> {
    let _move = layout::lock_for_move(home, Duration::from_secs(3))?;
    layout::inspect(home)?;
    let mut attempt = if let Some(attempt) = saved
        && !(attempt.start_failed && check_stopped(home).is_ok())
    {
        if attempt.selection == selected.to_string() {
            attempt
        } else {
            bring_release(home, staged, marker, signed, source, envelope, attempt)?
        }
    } else {
        check_stopped(home)?;
        files::remove_tree_synced(staged.root())?;
        let selection = staging::prepare_install_selection(staged, signed, source, envelope)?;
        let mut entries = Vec::new();
        for entry in fs::read_dir(home.root())? {
            let name = entry?.file_name();
            if name != "desktop"
                && name != "trash"
                && name != "updates"
                && name != "run"
                && name != ".folder-upgrade.lock"
            {
                entries.push(PathBuf::from(name));
            }
        }
        for entry in fs::read_dir(home.updates())? {
            let name = entry?.file_name();
            if name != "install" && name != "rehome" && name != ".install-media.lock" {
                entries.push(Path::new("updates").join(name));
            }
        }
        // An add over SSH that this installation is part of keeps its record where it is.
        regular(&home.run(), true)?;
        if has_entry(&home.run())? {
            for entry in fs::read_dir(home.run())? {
                let entry = Path::new("run").join(entry?.file_name());
                if !add_record(entry.clone()) {
                    entries.push(entry);
                }
            }
        }
        entries.sort();
        // This is a formatted calendar timestamp, not an epoch number.
        let ago = jiff::Timestamp::now()
            .strftime("%Y-%m-%dT%H-%M-%S-%3fZ")
            .to_string();
        let attempt = Attempt {
            format_version: 1,
            selection: selection.to_string(),
            aside: format!("earlier-box-{ago}-{}", std::process::id()),
            entries,
            preserved: false,
            start_failed: false,
        };
        attempt.write(marker)?;
        attempt
    };
    let aside = home.root().join("trash").join(&attempt.aside);
    if !attempt.preserved {
        regular(&home.root().join("trash"), true)?;
        regular(&aside, true)?;
        regular(&aside.join("updates"), true)?;
        for entry in &attempt.entries {
            let original = home.root().join(entry);
            let saved = aside.join(entry);
            if has_entry(&saved)? {
                if has_entry(&original)? {
                    return Err(io::Error::other(
                        "The files changed while Kuvo was setting them aside.",
                    )
                    .into());
                }
                continue;
            }
            files::create_private_dirs(saved.parent().expect("saved parent"))?;
            files::replace_synced(&original, &saved)?;
        }
        attempt.preserved = true;
        attempt.write(marker)?;
    }
    for folder in ["engine", "versions"] {
        let from = staged.root().join(folder);
        let to = home.root().join(folder);
        if has_entry(&from)? {
            if has_entry(&to)? {
                return Err(
                    io::Error::other("The files changed while Kuvo was being installed.").into(),
                );
            }
            files::replace_synced(&from, &to)?;
        }
    }
    let selection: Release = attempt.selection.parse()?;
    staging::select_initial(home, &selection)?;
    layout::publish(home)?;
    prepare_launch(home)?;
    Ok(attempt)
}

/// An install that was left unfinished goes on with the release the installer brings now, in place of
/// the one it had (a newer one came out meanwhile). What it did besides (the person's files set aside,
/// the code it claimed) stays.
fn bring_release(
    home: &Home,
    staged: &Home,
    marker: &Path,
    signed: &SignedRelease,
    source: &Path,
    envelope: &[u8],
    mut attempt: Attempt,
) -> Result<Attempt, Box<dyn std::error::Error>> {
    check_stopped(home)?;
    files::remove_tree_synced(staged.root())?;
    attempt.selection = staging::prepare_install_selection(staged, signed, source, envelope)?.to_string();
    // (Once the person's own are set aside, these are the unfinished install's. Gone before the new one
    // is noted: cut short here, it begins again from what it finds.)
    if attempt.preserved {
        for put in ["engine", "versions"] {
            files::remove_tree_synced(&home.root().join(put))?;
        }
        let bin = home.bin();
        match fs::symlink_metadata(&bin) {
            Ok(there) if there.is_dir() => files::remove_tree_synced(&bin)?,
            Ok(_) => files::remove_file_synced(&bin)?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        #[cfg(windows)]
        files::remove_file_synced(&home.root().join(kuvo_keeper::SELECTOR))?;
    }
    attempt.write(marker)?;
    Ok(attempt)
}

fn add_record(entry: PathBuf) -> bool {
    entry == Path::new(kuvo_setup::SSH_ADD_RECORD)
}

fn has_entry(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

fn prepare_launch(home: &Home) -> Result<(), Box<dyn std::error::Error>> {
    let run = home.run();
    regular(&run, true)?;
    files::create_private_dirs(&run)?;
    let launch = run.join("launch.env");
    regular(&launch, false)?;
    // COMPAT(2027-03-11): Compatibility record for older Unix keepers. The Rust keeper takes its
    // current environment instead of exporting this file.
    // Goes when supported upgrades, restores and rollbacks no longer need the old records.
    if cfg!(unix) && !has_entry(&launch)? {
        let mut env = String::from("OPENCODE_CLIENT=desktop\n");
        for (name, value) in std::env::vars_os() {
            if let (Some(name), Some(value)) = (name.to_str(), value.to_str())
                && (matches!(name, "PATH" | "SHELL" | "LANG") || name.starts_with("LC_"))
                && !value.contains('\n')
            {
                env.push_str(&format!("{name}={value}\n"));
            }
        }
        files::write_secret(&launch, env.as_bytes())?;
    }
    regular(&home.root().join("machine-id"), false)?;
    kuvo_setup::installer::ensure_machine_id(home)?;
    Ok(())
}
