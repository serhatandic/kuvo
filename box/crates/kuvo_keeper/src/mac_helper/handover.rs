//! Renew a Helper that predates the self-renewing Helper protocol.

use std::{
    fs::File,
    io::{self, Read},
    os::unix::fs::MetadataExt as _,
    path::{Path, PathBuf},
    process::Command,
    thread,
    time::{Duration, Instant},
};

use kuvo_os::{
    platform::{Account, Platform},
    process::{CommandLine, ProcessIdentity, ProcessState, Spawn},
};
use kuvo_store::{files, home::Home, locks};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::task::JoinHandle;

use super::{HELPER, LABEL, LaunchAgent, domain, output};

const RECORD: &str = "helper-handover.json";
const HELPER_PROGRAM: &str = "Contents/MacOS/Kuvo Helper";

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Outcome {
    Handing,
    Handed,
    Stopped,
    Gone,
    Stayed,
    Failed,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Receipt {
    #[serde(default)]
    v: u8,
    bundle: String,
    copy: u64,
    pid: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    helper: Option<ProcessIdentity>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    by: Option<u32>,
    at: u64,
    outcome: Outcome,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    still_old: Option<StillOld>,
}

#[derive(Serialize, Deserialize)]
struct StillOld {
    pid: u32,
    at: u64,
}

impl Receipt {
    fn read(home: &Home) -> io::Result<Option<Self>> {
        let Some(bytes) = files::read(&home.run().join(RECORD))? else {
            return Ok(None);
        };
        let record: Self = serde_json::from_slice(&bytes)?;
        if record.v > 1 {
            return Err(io::Error::other(
                "The Helper handover record uses an unsupported format.",
            ));
        }
        Ok(Some(record))
    }

    fn save(&self, home: &Home) -> io::Result<()> {
        files::write_secret(&home.run().join(RECORD), &serde_json::to_vec(self)?)
    }
}

pub(super) fn status(home: &Home) -> io::Result<serde_json::Value> {
    Ok(serde_json::to_value(Receipt::read(home)?)?)
}

/// The older Helper may still be supervising the newly selected resident. Capture its
/// actual executable's bundle (not the moving bin link), so closing the launch pipe
/// during its own renewal can be distinguished from an ordinary AppKit Quit.
pub struct Renewal {
    seal: String,
    selected: PathBuf,
    updating: PathBuf,
}

impl Renewal {
    pub fn observe(home: &Path) -> Option<Self> {
        Self::from_bundle(
            &helper_of(std::process::id())?,
            home.join("bin").join(HELPER),
        )
    }

    fn from_bundle(running: &Path, selected: PathBuf) -> Option<Self> {
        let (seal, _) = bundle_build(running).ok()??;
        let updating = selected.parent()?.parent()?.join("run/.updating");
        Some(Self { seal, selected, updating })
    }

    pub fn replacing(&self) -> bool {
        !self.updating.exists() && bundle_build(&self.selected)
            .ok()
            .flatten()
            .is_some_and(|(seal, _)| self.seal != seal)
    }
}

/// The Kuvo Helper that started the process `pid`, as the bundle its program really is in.
fn helper_of(pid: u32) -> Option<PathBuf> {
    let program = parent(pid)?.executable_path().ok()??;
    let bundle = program.parent()?.parent()?.parent()?;
    (bundle.file_name()? == HELPER && program == bundle.join(HELPER_PROGRAM))
        .then(|| bundle.to_owned())
}

/// Whether the resident `pid` runs under the selected release's own Kuvo Helper, or why not. A Mac's
/// keys are that Helper's to read, so a resident the Helper before it started proves nothing of the
/// release on trial: that Helper leaves a few seconds later, and the new one may be refused.
pub fn under_selected_helper(home: &Home, pid: u32) -> Result<(), String> {
    let Some((selected, _)) = build(home).ok().flatten() else {
        return Err("The selected release has no Kuvo Helper that can be read".into());
    };
    let Some(running) = helper_of(pid) else {
        return Err("The resident wasn't started by Kuvo Helper".into());
    };
    if bundle_build(&running)
        .ok()
        .flatten()
        .is_some_and(|(seal, _)| seal == selected)
    {
        return Ok(());
    }
    // The Helper before it stays while the old box's update lock is there, though its update ended.
    let lock = home.run().join(".updating");
    if lock.exists()
        && !crate::update_status::legacy_update_lock_active(
            home,
            crate::update_status::updater_running,
        )
        && let Err(error) = std::fs::remove_dir_all(&lock)
    {
        return Err(format!(
            "An earlier update's lock holds the Kuvo Helper from before the update: {error}"
        ));
    }
    Err("The resident still runs under the Kuvo Helper from before the update".into())
}

fn parent(pid: u32) -> Option<ProcessIdentity> {
    let parent =
        output(Command::new("/bin/ps").args(["-o", "ppid=", "-p", &pid.to_string()])).ok()?;
    let pid = String::from_utf8_lossy(&parent.stdout)
        .trim()
        .parse()
        .ok()?;
    ProcessIdentity::read(pid).ok()?
}

pub fn watch_handover(home: Home) -> Option<JoinHandle<()>> {
    let (agent, real) = tools(&home).ok()??;
    drop(agent);
    let helper = parent(std::process::id())?;
    let shorter = (!real)
        .then(|| {
            std::env::var("KUVO_TEST_CODE_EVERY")
                .ok()?
                .parse::<u64>()
                .ok()
        })
        .flatten();
    let round = Duration::from_millis(shorter.filter(|ms| *ms > 0).unwrap_or(30_000));
    Some(tokio::spawn(async move {
        loop {
            match consider(&home, &helper) {
                Ok(true) => tokio::time::sleep(round).await,
                Ok(false) => return,
                Err(error) => {
                    eprintln!("Kuvo Helper handover: {error}");
                    return;
                }
            }
        }
    }))
}

/// Retry while the update or a previous handover is still active.
fn consider(home: &Home, helper: &ProcessIdentity) -> io::Result<bool> {
    if stopped(home) || !ours(home, helper)? {
        return Ok(false);
    }
    if updating(home) {
        return Ok(true);
    }
    let Some((bundle, copy)) = build(home)? else {
        return Ok(true);
    };
    if !renews(home) {
        return Ok(false);
    }
    let _lock = locks::try_file_lock(&home.run().join(".helper-handover.lock"))?;
    if let Some(mut ready) = Receipt::read(home)?
        && ready.bundle == bundle
        && ready.copy == copy
    {
        if still_handing(&ready, now(), arguments) {
            return Ok(true);
        }
        if ready.still_old.is_none() {
            if ready.outcome == Outcome::Handing {
                ready.outcome = Outcome::Failed;
                ready.message = Some("The hand-over ended before it said how it went.".into());
            }
            ready.still_old = Some(StillOld {
                pid: helper.pid,
                at: now(),
            });
            ready.save(home)?;
            eprintln!(
                "Kuvo Helper is still the one from before the update after it was handed over once."
            );
        }
        return Ok(false);
    }
    let mut record = Receipt {
        v: 1,
        bundle,
        copy,
        pid: helper.pid,
        helper: Some(helper.clone()),
        by: None,
        at: now(),
        outcome: Outcome::Handing,
        message: None,
        still_old: None,
    };
    record.save(home)?;
    let mut start = Spawn::new(std::env::current_exe()?, std::env::vars_os().collect());
    start.args.push("helper-hand-over".into());
    start.cwd = Some(home.root().into());
    start
        .env
        .insert("KUVO_HOME".into(), home.root().as_os_str().into());
    match start.spawn() {
        Ok(mut child) => {
            record.by = Some(child.identity().pid);
            child.leave_running_on_drop();
        }
        Err(error) => {
            record.outcome = Outcome::Failed;
            record.message = Some(error.to_string());
        }
    }
    record.save(home)?;
    Ok(false)
}

pub fn run_handover(home: &Home) -> io::Result<()> {
    let mut record = {
        let lock = home.run().join(".helper-handover.lock");
        let deadline = Instant::now() + Duration::from_secs(1);
        let _lock = loop {
            match locks::try_file_lock(&lock) {
                Ok(lock) => break lock,
                Err(error)
                    if error.kind() == io::ErrorKind::WouldBlock && Instant::now() < deadline =>
                {
                    thread::sleep(Duration::from_millis(20));
                }
                Err(error) => return Err(error),
            }
        };
        let Some(mut record) = Receipt::read(home)? else {
            return Ok(());
        };
        if record.outcome != Outcome::Handing
            || record.by.is_some_and(|by| by != std::process::id())
        {
            return Ok(());
        }
        record.by = Some(std::process::id());
        record.save(home)?;
        record
    };
    let result = perform(home, &record);
    let (outcome, message) = match result {
        Ok((outcome, message)) => (outcome, message.to_owned()),
        Err(error) => (
            if error.kind() == io::ErrorKind::Interrupted {
                Outcome::Stopped
            } else {
                Outcome::Failed
            },
            error.to_string(),
        ),
    };
    record.outcome = outcome;
    record.message = Some(message);
    record.save(home)
}

fn perform(home: &Home, record: &Receipt) -> io::Result<(Outcome, &'static str)> {
    let Some((agent, _)) = tools(home)? else {
        return Err(io::Error::other(
            "Only Kuvo on a Mac in ~/.kuvo-code runs under Kuvo Helper.",
        ));
    };
    LaunchAgent::automatic(home, true)?;
    while updating(home) {
        LaunchAgent::automatic(home, true)?;
        thread::sleep(Duration::from_millis(100));
    }
    if build(home)?.as_ref() != Some(&(record.bundle.clone(), record.copy)) {
        return Err(io::Error::other(
            "Kuvo changed releases before the Helper handover.",
        ));
    }
    let Some(helper) = record
        .helper
        .as_ref()
        .filter(|helper| helper.pid == record.pid)
    else {
        return Err(io::Error::other(
            "The Helper handover is missing its process identity.",
        ));
    };
    if !ours(home, helper)? {
        return Ok((
            Outcome::Gone,
            "Kuvo Helper from before the update had gone already: nothing was done.",
        ));
    }
    LaunchAgent::automatic(home, true)?;
    let _ = output(Command::new("/bin/kill").args(["-TERM", &record.pid.to_string()]))?;
    let deadline = Instant::now() + Duration::from_secs(60);
    while helper.state() != ProcessState::Stale {
        if Instant::now() >= deadline {
            return Ok((
                Outcome::Stayed,
                "Kuvo Helper from before the update didn't stop: it moves to the new one at your next login.",
            ));
        }
        thread::sleep(Duration::from_millis(100));
    }
    let service = format!("{}/{LABEL}", domain()?);
    let expected = format!("pid = {}", record.pid);
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        let shown = agent.run(["print", &service])?;
        if !String::from_utf8_lossy(&shown.stdout)
            .lines()
            .any(|line| line.trim() == expected)
        {
            break;
        }
        thread::sleep(Duration::from_millis(100));
    }
    let app = files::text_of(&agent.plist).and_then(|text| {
        let (_, value) = text.split_once("<key>AssociatedBundleIdentifiers</key>")?;
        let (_, value) = value.split_once("<string>")?;
        let (id, _) = value.split_once("</string>")?;
        (!id.is_empty()
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b".-".contains(&b)))
        .then(|| id.to_owned())
    });
    let message = agent.start_in(home, app.as_deref().unwrap_or("run.kuvo.code"), true)?;
    Ok((Outcome::Handed, message.message()))
}

fn tools(home: &Home) -> io::Result<Option<(LaunchAgent, bool)>> {
    let account = Account::current()?;
    let profile = account
        .home_folder(Platform::Mac, &std::env::vars_os().collect())?
        .canonicalize()?;
    let root = home.root().canonicalize()?;
    let expected = profile.join(".kuvo-code").canonicalize()?;
    if root != expected
        || !kuvo_os::mac_box::mac_home(home.root())
    {
        return Ok(None);
    }
    let real = profile == account.home.canonicalize()?;
    Ok(LaunchAgent::for_account(&profile, real).map(|agent| (agent, real)))
}

fn build(home: &Home) -> io::Result<Option<(String, u64)>> {
    bundle_build(&home.bin().join(HELPER))
}

fn bundle_build(bundle: &Path) -> io::Result<Option<(String, u64)>> {
    let mut seal = Sha256::new();
    let mut copy = None;
    for part in [
        HELPER_PROGRAM,
        "Contents/Info.plist",
        "Contents/_CodeSignature/CodeResources",
    ] {
        let mut file = match File::open(bundle.join(part)) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        if part == HELPER_PROGRAM {
            copy = Some(file.metadata()?.ino());
        }
        let mut buffer = [0; 8192];
        loop {
            let n = file.read(&mut buffer)?;
            if n == 0 {
                break;
            }
            seal.update(&buffer[..n]);
        }
    }
    Ok(copy.map(|copy| (format!("{:x}", seal.finalize()), copy)))
}

fn renews(home: &Home) -> bool {
    files::text_of(&home.bin().join(HELPER).join("Contents/Info.plist"))
        .and_then(|text| {
            let (_, next) = text.split_once("<key>KuvoHelperRenews</key>")?;
            Some(
                next.trim_start()
                    .strip_prefix("<true")
                    .is_some_and(|next| next.trim_start().starts_with("/>")),
            )
        })
        .unwrap_or(false)
}

/// The arguments the live process `pid` was started with; none once it's gone.
fn arguments(pid: u32) -> io::Result<Option<CommandLine>> {
    if pid <= 1 || pid > i32::MAX as u32 {
        return Ok(None);
    }
    match ProcessIdentity::read(pid)? {
        Some(process) => process.command_line(),
        None => Ok(None),
    }
}

/// Whether `helper` is the Helper this home's login job starts: this home's Helper program,
/// started to keep Kuvo (`<program> keep --home <home>`).
fn ours(home: &Home, helper: &ProcessIdentity) -> io::Result<bool> {
    if helper.pid <= 1 {
        return Ok(false);
    }
    let Some(line) = helper.command_line()? else {
        return Ok(false);
    };
    let [started, mode, ..] = line.args() else {
        return Ok(false);
    };
    if mode != "keep" {
        return Ok(false);
    }
    let program = home.bin().join(HELPER).join(HELPER_PROGRAM);
    if Path::new(started) == program {
        return Ok(true);
    }
    // The job may have used a symlink or a different argv[0]. Verify the actual executable
    // belongs to this home, including the old version which is still running after a switch.
    let Some(executable) = helper.executable_path()? else {
        return Ok(false);
    };
    let executable = executable.canonicalize().unwrap_or(executable);
    if program.canonicalize().is_ok_and(|path| path == executable) {
        return Ok(true);
    }
    let root = home.root().canonicalize()?;
    let executable = executable.strip_prefix(root).ok();
    let helper_path = Path::new(HELPER).join(HELPER_PROGRAM);
    Ok(executable.is_some_and(|path| {
        if path == Path::new("bin").join(&helper_path) {
            return true;
        }
        let Some(version) = path.strip_prefix("versions").ok() else {
            return false;
        };
        let mut parts = version.components();
        parts.next().is_some() && parts.as_path() == Path::new("bin").join(&helper_path)
    }))
}

/// A failed observation cannot finish a hand-over on the worker's behalf.
fn still_handing(
    ready: &Receipt,
    at: u64,
    read: impl FnOnce(u32) -> io::Result<Option<CommandLine>>,
) -> bool {
    ready.outcome == Outcome::Handing
        && ready.by.map_or_else(
            || at.saturating_sub(ready.at) < 120_000,
            |pid| read(pid).map_or(true, |line| line.as_ref().is_some_and(hands_over)),
        )
}

/// Whether the recorded hand-over worker still has its own command.
// COMPAT(2027-03-11): TypeScript receipts name `<runtime> ... kuvo-link.js helper hand-over`.
// Goes when no supported upgrade starts from that box.
fn hands_over(line: &CommandLine) -> bool {
    matches!(line.args(), [_, command] if command == "helper-hand-over")
        || line.args().windows(3).any(|args| {
            Path::new(&args[0])
                .file_name()
                .is_some_and(|name| name == "kuvo-link.js")
                && args[1] == "helper"
                && args[2] == "hand-over"
        })
}

fn stopped(home: &Home) -> bool {
    LaunchAgent::automatic(home, true).is_err()
}

/// A release on trial doesn't hold the hand-over: the trial is confirmed only under the new Helper
/// (`under_selected_helper`), which leaves by itself if the release before comes back.
fn updating(home: &Home) -> bool {
    crate::update_status::legacy_update_lock_active(home, crate::update_status::updater_running)
}

use kuvo_store::now_ms_u64 as now;

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn a_helper_started_before_the_switch_recognizes_only_a_different_bundle_build() {
        let folder = tempfile::tempdir().unwrap();
        let old = folder.path().join("old").join(HELPER);
        let new = folder.path().join("new").join(HELPER);
        for bundle in [&old, &new] {
            for part in [
                HELPER_PROGRAM,
                "Contents/Info.plist",
                "Contents/_CodeSignature/CodeResources",
            ] {
                let path = bundle.join(part);
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(path, b"same build").unwrap();
            }
        }
        // By its contents, not the inode: another copy of the same Helper isn't a renewal.
        let renewal = Renewal::from_bundle(&old, new.clone()).unwrap();
        assert!(!renewal.replacing());
        fs::write(new.join("Contents/Info.plist"), b"new build").unwrap();
        assert!(renewal.replacing());
        fs::create_dir_all(folder.path().join("run/.updating")).unwrap();
        assert!(!renewal.replacing(), "a temporary selection must not be mistaken for renewal");
    }

    /// A shell holding its stdin open, started with exactly the requested arguments.
    fn running(folder: &Path, first: &Path, args: &[&str]) -> std::process::Child {
        use std::os::unix::process::CommandExt;
        Command::new("/bin/bash")
            .arg0(first)
            .args(args)
            .current_dir(folder)
            .stdin(std::process::Stdio::piped())
            .spawn()
            .unwrap()
    }

    fn stop(mut child: std::process::Child) {
        child.kill().unwrap();
        child.wait().unwrap();
    }

    #[test]
    fn only_the_helper_program_started_to_keep_is_the_helper_not_a_line_that_names_it() {
        let folder = tempfile::tempdir().unwrap();
        let home = Home::new(folder.path().to_owned()).unwrap();
        let program = home.bin().join(HELPER).join(HELPER_PROGRAM);
        fs::write(folder.path().join("keep"), "read -r line\n").unwrap();
        let helper = running(
            folder.path(),
            &program,
            &["keep", "--home", folder.path().to_str().unwrap()],
        );
        // As `ps` prints it, this one says "<program> keep" too.
        let alike = running(
            folder.path(),
            Path::new("/bin/bash"),
            &["-c", &format!("read -r line # {} keep", program.display())],
        );
        let identity = |child: &std::process::Child| ProcessIdentity::read(child.id()).unwrap().unwrap();
        assert!(ours(&home, &identity(&helper)).unwrap());
        assert!(!ours(&home, &identity(&alike)).unwrap());
        stop(helper);
        stop(alike);
    }

    /// A bundle whose program is a shell, at `bundle`, its seal told apart by `build`.
    fn stand_in(bundle: &Path, build: &str) {
        use std::os::unix::fs::PermissionsExt;
        let program = bundle.join(HELPER_PROGRAM);
        for (part, bytes) in [
            (HELPER_PROGRAM, fs::read("/bin/bash").unwrap()),
            ("Contents/Info.plist", build.into()),
            ("Contents/_CodeSignature/CodeResources", b"seal".into()),
        ] {
            fs::create_dir_all(bundle.join(part).parent().unwrap()).unwrap();
            fs::write(bundle.join(part), bytes).unwrap();
        }
        fs::set_permissions(&program, fs::Permissions::from_mode(0o700)).unwrap();
        // Signed on its own, outside the unfinished bundle.
        let alone = bundle.with_extension("program");
        fs::rename(&program, &alone).unwrap();
        assert!(
            Command::new("/usr/bin/codesign")
                .args(["--force", "--sign", "-"])
                .arg(&alone)
                .status()
                .unwrap()
                .success()
        );
        fs::rename(&alone, &program).unwrap();
    }

    #[test]
    fn a_resident_counts_only_under_the_selected_releases_helper() {
        use std::io::{BufRead as _, BufReader};
        let folder = tempfile::tempdir().unwrap();
        let home = Home::new(folder.path().canonicalize().unwrap()).unwrap();
        let version = |name: &str| home.root().join("versions").join(name).join("bin");
        for name in ["before", "same", "next"] {
            stand_in(
                &version(name).join(HELPER),
                if name == "next" { "2" } else { "1" },
            );
        }
        let select = |name: &str| {
            let _ = fs::remove_file(home.bin());
            std::os::unix::fs::symlink(version(name), home.bin()).unwrap();
        };
        select("before");
        // Its child is the resident: it says its own number, then waits for the Helper's end.
        let mut helper = Command::new(home.bin().join(HELPER).join(HELPER_PROGRAM))
            .args(["-c", "/bin/sh -c 'echo $$; read -r line'; exit $?"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        BufReader::new(helper.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        let resident: u32 = line.trim().parse().unwrap();
        assert_eq!(under_selected_helper(&home, resident), Ok(()));
        // Another copy of the same Helper is the same program to the Keychain.
        select("same");
        assert_eq!(under_selected_helper(&home, resident), Ok(()));
        select("next");
        let lock = home.run().join(".updating");
        fs::create_dir_all(&lock).unwrap();
        fs::write(lock.join("pid"), helper.id().to_string()).unwrap();
        assert!(
            under_selected_helper(&home, resident)
                .unwrap_err()
                .contains("from before the update")
        );
        assert!(
            !lock.exists(),
            "an ended update's lock doesn't keep the Helper before it"
        );
        // Not Kuvo Helper's child (this test's own), and a release without one, prove nothing.
        assert!(under_selected_helper(&home, helper.id()).is_err());
        fs::remove_dir_all(version("next").join(HELPER)).unwrap();
        assert!(under_selected_helper(&home, resident).is_err());
        stop(helper);
    }

    #[test]
    fn an_update_or_a_hand_over_is_known_by_its_arguments_not_by_text_that_looks_like_them() {
        let folder = tempfile::tempdir().unwrap();
        let home = Home::new(folder.path().to_owned()).unwrap();
        fs::write(folder.path().join("update"), "read -r line\n").unwrap();
        fs::write(folder.path().join("helper-hand-over"), "read -r line\n").unwrap();
        let lock = home.run().join(".updating");
        fs::create_dir_all(&lock).unwrap();
        let box_program = folder.path().join("kuvo-box");
        let real = running(folder.path(), &box_program, &["update"]);
        let handing = running(folder.path(), &box_program, &["helper-hand-over"]);
        // As `ps` prints them, these say "kuvo-box update" and end in " helper-hand-over".
        let alike = running(
            folder.path(),
            Path::new("/bin/bash"),
            &["-c", "read -r line # kuvo-box update helper-hand-over"],
        );
        fs::write(lock.join("pid"), real.id().to_string()).unwrap();
        assert!(updating(&home));
        assert!(arguments(handing.id()).unwrap().as_ref().is_some_and(hands_over));
        fs::write(lock.join("pid"), alike.id().to_string()).unwrap();
        // (Nor does a release on trial hold it: the trial waits for the new Helper.)
        fs::write(
            home.run().join("previous"),
            "versions/0.8.0-222222222222/bin",
        )
        .unwrap();
        assert!(!updating(&home));
        assert!(!arguments(alike.id()).unwrap().as_ref().is_some_and(hands_over));
        for child in [real, handing, alike] {
            stop(child);
        }
    }
    #[test]
    fn the_helper_running_from_an_older_version_with_a_short_program_name_is_still_ours() {
        use std::os::unix::{fs::PermissionsExt, process::CommandExt};
        use std::process::Stdio;

        let folder = tempfile::tempdir().unwrap();
        let home = Home::new(folder.path().to_owned()).unwrap();
        let old = home
            .root()
            .join("versions/old/bin")
            .join(HELPER)
            .join(HELPER_PROGRAM);
        let selected = home.bin().join(HELPER).join(HELPER_PROGRAM);
        // Copy only the binary's bytes, not the system file's restricted/compressed metadata.
        // Sign the stand-in outside the incomplete app bundle.
        let shell = folder.path().join("helper-stand-in");
        fs::write(&shell, fs::read("/bin/bash").unwrap()).unwrap();
        fs::set_permissions(&shell, fs::Permissions::from_mode(0o700)).unwrap();
        assert!(
            Command::new("/usr/bin/codesign")
                .args(["--force", "--sign", "-"])
                .arg(&shell)
                .status()
                .unwrap()
                .success()
        );
        for program in [&old, &selected] {
            fs::create_dir_all(program.parent().unwrap()).unwrap();
            fs::write(program, fs::read(&shell).unwrap()).unwrap();
            fs::set_permissions(program, fs::Permissions::from_mode(0o700)).unwrap();
        }
        fs::write(folder.path().join("keep"), "read -r line\n").unwrap();
        let mut child = Command::new(&old)
            .arg0("Kuvo Helper")
            .args(["keep", "--home"])
            .arg(home.root())
            .current_dir(folder.path())
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        let identity = ProcessIdentity::read(child.id()).unwrap().unwrap();
        let result = ours(&home, &identity);
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(result.unwrap());
    }

    #[test]
    fn a_helper_whose_identity_is_unknown_is_not_reported_to_have_gone() {
        let folder = tempfile::tempdir().unwrap();
        let home = Home::new(folder.path().to_owned()).unwrap();
        let helper = ProcessIdentity {
            pid: std::process::id(),
            start_identity: String::new(),
        };
        assert!(ours(&home, &helper).is_err());
    }

    #[test]
    fn a_hand_over_started_by_the_typescript_box_is_still_handing_over() {
        use std::process::Stdio;
        let folder = tempfile::tempdir().unwrap();
        let script = folder.path().join("kuvo-link.js");
        fs::write(&script, "read -r line\n").unwrap();
        let mut child = Command::new("/bin/sh")
            .arg(script)
            .args(["helper", "hand-over"])
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        let ready: Receipt = serde_json::from_value(serde_json::json!({
            "v": 1, "bundle": "old", "copy": 1, "pid": 2,
            "by": child.id(), "at": 1, "outcome": "handing"
        }))
        .unwrap();
        let during = still_handing(&ready, 200_000, arguments);
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(during);
        assert!(!still_handing(&ready, 200_000, arguments));
    }

    #[test]
    fn an_unreadable_hand_over_is_not_reported_to_have_ended() {
        let ready: Receipt = serde_json::from_value(serde_json::json!({
            "v": 1, "bundle": "old", "copy": 1, "pid": 2,
            "by": std::process::id(), "at": 1, "outcome": "handing"
        }))
        .unwrap();
        assert!(still_handing(&ready, 200_000, |_| Err(
            io::ErrorKind::PermissionDenied.into()
        )));
        assert!(!still_handing(&ready, 200_000, |_| Ok(None)));
    }
}
