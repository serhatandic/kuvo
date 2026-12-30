//! Periodic, account-owned rescue jobs. The executable lives outside the
//! selected release, so a damaged or missing resident cannot strand updates.
use std::{
    fs, io,
    path::{Path, PathBuf},
};

use kuvo_os::platform::{Account, Environment, Platform};
use kuvo_store::{files, home::Home, locks};

pub const LABEL: &str = "run.kuvo.code.rescue";
pub const PROGRAM: &str = if cfg!(windows) {
    "kuvo-box.exe"
} else {
    "kuvo-box"
};
pub const INTERVAL_MINUTES: u32 = 5;
#[cfg(any(unix, test))]
pub const ARGS: &str = "keep rescue";
#[cfg(any(windows, test))]
pub const WINDOWS_ARGS: &str = "--rescue";
#[cfg(windows)]
pub const WINDOWS_PROGRAM: &str = "Kuvo.exe";

/// Never register OS jobs for a scratch installation or an alternate HOME.
fn profile(home: &Home, env: &Environment) -> io::Result<Option<PathBuf>> {
    let account = Account::current()?;
    let profile = account
        .home_folder(Platform::current(), env)?
        .canonicalize()?;
    Ok((profile == account.home.canonicalize()?
        && fs::symlink_metadata(home.root()).is_ok_and(|metadata| metadata.is_dir())
        && home.root().canonicalize()? == profile.join(".kuvo-code")
        && !crate::prepare_command::is_scratch(home)?)
    .then_some(profile))
}

pub fn program(home: &Home) -> PathBuf {
    home.root().join("rescue").join(PROGRAM)
}

/// COMPAT(2027-03-11): A previous keeper may already own updates during the first upgrade to rescue.
/// The resident's compatibility start must still give the new keeper a chance
/// to register its OS job.
/// Goes when all supported peers, clients and rollback releases use the replacement.
pub fn installed(home: &Home) -> bool {
    home.run().join("rescue-installed").is_file()
        && program(home).is_file()
        && (!cfg!(windows) || home.root().join("rescue/Kuvo.exe").is_file())
}

pub fn allowed(home: &Home) -> bool {
    fs::symlink_metadata(home.root()).is_ok_and(|metadata| metadata.is_dir())
        && fs::symlink_metadata(home.run()).is_ok_and(|metadata| metadata.is_dir())
        && !crate::fleet::stopped(home)
        && !home.root().join("backup/restoring").exists()
        && !home.run().join("uninstall-stop").exists()
}

/// A successful first install pins the already-running keeper bytes. Future
/// keeper artifact admission/replacement is separate from release selection.
fn seed(source: &Path, target: &Path) -> io::Result<()> {
    let folder = target.parent().ok_or(io::ErrorKind::InvalidInput)?;
    files::create_private_dirs(folder)?;
    if !fs::symlink_metadata(folder)?.is_dir() {
        return Err(io::Error::other("Kuvo's rescue folder is not a directory"));
    }
    match fs::symlink_metadata(target) {
        Ok(metadata) if metadata.is_file() => return files::sync_parent(target),
        Ok(_) => return Err(io::Error::other("Kuvo's rescue program is not a file")),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let draft = tempfile::NamedTempFile::new_in(folder)?;
    fs::copy(source, draft.path())?;
    draft.as_file().sync_all()?;
    draft
        .persist_noclobber(target)
        .map_err(|error| error.error)?;
    files::sync_parent(target)?;
    Ok(())
}

pub fn install(home: &Home, env: &Environment) -> io::Result<()> {
    let Some(profile) = profile(home, env)? else {
        return Ok(());
    };
    let _lock = match locks::try_file_lock(&home.run().join(".rescue-install.lock")) {
        Ok(lock) => lock,
        Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(()),
        Err(error) => return Err(error),
    };
    if !allowed(home) {
        return Ok(());
    }
    let running = std::env::current_exe()?;
    #[cfg(target_os = "macos")]
    let own_job =
        running.canonicalize().ok() == program(home).canonicalize().ok() && program(home).is_file();
    let target = program(home);
    let first = !fs::symlink_metadata(&target).is_ok_and(|metadata| metadata.is_file());
    let standalone = running.with_file_name(format!("kuvo-keeper{}", std::env::consts::EXE_SUFFIX));
    let standalone_name = format!("bin/kuvo-keeper{}", std::env::consts::EXE_SUFFIX);
    let checked_standalone = first
        && fs::symlink_metadata(&standalone).is_ok_and(|metadata| metadata.is_file())
        && running_release(&running)
            .and_then(|release| {
                crate::staging::signed_file_list(home, &release, &crate::fleet::trusted_keys(home))
                    .ok()
                    .flatten()
            })
            .and_then(|files| files.get(&standalone_name).cloned())
            .is_some_and(|expected| {
                fs::symlink_metadata(&standalone).is_ok_and(|metadata| metadata.is_file())
                    && digest(&standalone).is_ok_and(|actual| actual == expected)
            });
    let source = if checked_standalone {
        standalone
    } else {
        running
    };
    // Native builds may have a shared runtime next to the executable.
    #[cfg(windows)]
    if source.with_file_name("libunwind.dll").is_file() {
        seed(
            &source.with_file_name("libunwind.dll"),
            &target.with_file_name("libunwind.dll"),
        )?;
    }
    seed(&source, &target)?;
    // The first keeper's release is the baseline no older release's keeper replaces.
    if first
        && !kept_path(home).exists()
        && let Some(release) = running_release(&std::env::current_exe()?)
    {
        Kept {
            version: Some(release.version().into()),
            ..Kept::default()
        }
        .write(home)?;
    }
    // The existing windowless native starter runs the stable keeper in its
    // own job and captures diagnostics without flashing a console at each tick.
    #[cfg(windows)]
    {
        let staged = source.with_file_name("kuvo-starter.exe");
        // The first native installation already copied its starter to bin/Kuvo.exe.
        let starter = if staged.is_file() {
            staged
        } else {
            home.bin().join(crate::windows::STARTER)
        };
        seed(&starter, &target.with_file_name(WINDOWS_PROGRAM))?;
    }
    #[cfg(target_os = "macos")]
    mac::install(&profile, home, &target, own_job)?;
    #[cfg(target_os = "linux")]
    {
        let _ = profile;
        // The rental's shell keeper runs this job in the service cgroup.
        if !kuvo_os::rental::rented(home.root()) && crate::crontab::install_rescue(home)?.is_none() {
            return Err(io::Error::other(
                "No user crontab is available for Kuvo rescue",
            ));
        }
    }
    #[cfg(windows)]
    {
        let _ = profile;
        crate::windows::StartupTask::rescue_for_home(home.root())?.register()?;
    }
    if !installed(home) {
        files::write_secret(&home.run().join("rescue-installed"), b"")?;
    }
    Ok(())
}

pub fn install_best_effort(home: &Home, env: &Environment) {
    if let Err(error) = install(home, env) {
        let _ = files::remove_file_synced(&home.run().join("rescue-installed"));
        eprintln!("Installing Kuvo's rescue launcher: {error}");
    }
}

/// What a keeper answers `keep probe` with: it started, read this home, and would keep it.
pub const PROBE_ANSWER: &str = "kuvo-keeper probe ok";
/// What the rescue program is, beside it: the release it came from, and the keeper digests that
/// didn't start here (never tried again; a newer one still is).
const KEPT: &str = "keeper.json";
/// (Long enough for a virus scan of a program that was never started before.)
const PROBE_TIME: std::time::Duration = std::time::Duration::from_secs(if cfg!(test) { 10 } else { 60 });

#[derive(Default, serde::Deserialize, serde::Serialize)]
struct Kept {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    refused: Vec<String>,
    /// The release the last good keeper (beside it) came from.
    #[serde(default, rename = "lastGood", skip_serializing_if = "Option::is_none")]
    last_good: Option<String>,
}

impl Kept {
    fn read(home: &Home) -> io::Result<Self> {
        Ok(files::read_state(&kept_path(home))?.unwrap_or_default())
    }

    fn write(&self, home: &Home) -> io::Result<()> {
        files::write_secret(&kept_path(home), &serde_json::to_vec(self)?)
    }

    fn refuse(mut self, home: &Home, digest: &str) -> io::Result<()> {
        if !self.refused.iter().any(|refused| refused == digest) {
            self.refused.push(digest.into());
        }
        // (A few are plenty: each is one release that didn't start here.)
        let excess = self.refused.len().saturating_sub(16);
        self.refused.drain(..excess);
        self.write(home)
    }
}

fn kept_path(home: &Home) -> PathBuf {
    home.root().join("rescue").join(KEPT)
}

/// The program beside the rescue program, for one being tried or the one it replaced.
pub(crate) fn beside(home: &Home, label: &str) -> PathBuf {
    home.root()
        .join("rescue")
        .join(format!("kuvo-box-{label}{}", std::env::consts::EXE_SUFFIX))
}

#[derive(Debug, PartialEq, Eq)]
pub enum Adoption {
    /// The rescue program already is this release's keeper, or may not take it.
    Unchanged,
    /// The rescue program is now this release's keeper; the one before is kept as the last good.
    Replaced,
    /// Its keeper didn't start here: the rescue program stays, and this keeper isn't tried again.
    Refused(String),
}

/// Take a confirmed release's keeper for the rescue job: the program its signed file list names,
/// checked byte for byte, tried before it's put in place and tried again once there. One that
/// doesn't start leaves (or puts back) the last good one. Never an older release's keeper.
pub fn adopt_release_keeper(home: &Home, release: &crate::Release) -> io::Result<Adoption> {
    adopt_release_keeper_with_keys(home, release, &crate::fleet::trusted_keys(home))
}

fn adopt_release_keeper_with_keys(
    home: &Home,
    release: &crate::Release,
    keys: &[String],
) -> io::Result<Adoption> {
    let target = program(home);
    if !installed(home) {
        return Ok(Adoption::Unchanged);
    }
    let folder = release.folder(home.root());
    let Some(signed_files) = crate::staging::signed_file_list(home, release, keys)? else {
        return Ok(Adoption::Unchanged);
    };
    let Some((name, expected)) = [
        format!("bin/kuvo-keeper{}", std::env::consts::EXE_SUFFIX),
        format!("bin/{PROGRAM}"),
    ]
    .into_iter()
    .find_map(|name| {
        signed_files
            .get(&name)
            .cloned()
            .map(|digest| (name, digest))
    }) else {
        return Ok(Adoption::Unchanged);
    };
    let mut kept = Kept::read(home)?;
    if kept.sha256.as_deref() == Some(expected.as_str())
        || kept.refused.contains(&expected)
        || kept.version.as_deref().is_some_and(|version| {
            crate::prepare_command::version_order(release.version())
                <= crate::prepare_command::version_order(version)
        })
    {
        return Ok(Adoption::Unchanged);
    }
    if kept.sha256.is_none() && digest(&target)? == expected {
        // The seeded keeper already is this one.
        kept.version = Some(release.version().into());
        kept.sha256 = Some(expected);
        kept.write(home)?;
        return Ok(Adoption::Unchanged);
    }
    let next = beside(home, "next");
    files::remove_file_synced(&next)?;
    let placed = (|| {
        copy_synced(&folder.join(&name), &next)?;
        if digest(&next)? != expected {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "The release's keeper isn't what its signed list says.",
            ));
        }
        Ok(())
    })();
    if let Err(error) = placed {
        let _ = files::remove_file_synced(&next);
        return Err(error);
    }
    if let Err(reason) = probe(home, &next) {
        files::remove_file_synced(&next)?;
        kept.refuse(home, &expected)?;
        return Ok(Adoption::Refused(reason));
    }
    let last_good = beside(home, "last-good");
    let swapped =
        copy_synced(&target, &last_good).and_then(|()| files::replace_synced(&next, &target));
    if let Err(error) = swapped {
        // (Windows can't replace a running program: the next keeper start tries again.)
        let _ = files::remove_file_synced(&next);
        return Err(error);
    }
    if let Err(reason) = probe(home, &target) {
        restore_last_good(home, true)?;
        kept.refuse(home, &expected)?;
        return Ok(Adoption::Refused(reason));
    }
    kept.last_good = kept.version.take();
    kept.version = Some(release.version().into());
    kept.sha256 = Some(expected);
    kept.write(home)?;
    Ok(Adoption::Replaced)
}

/// Put back the previous keeper. Refuse a failed trial, but let an offline
/// trial be tried again the next time the updater starts.
pub(crate) fn restore_last_good(home: &Home, refuse: bool) -> io::Result<()> {
    let target = program(home);
    let last_good = beside(home, "last-good");
    if !fs::symlink_metadata(&last_good).is_ok_and(|meta| meta.is_file()) {
        return Err(io::Error::other("No earlier keeper is kept to go back to."));
    }
    let failed = digest(&target).ok();
    copy_synced(&last_good, &beside(home, "next"))?;
    files::replace_synced(&beside(home, "next"), &target)?;
    let mut kept = Kept::read(home)?;
    if failed.is_some() && kept.sha256 == failed {
        // (Back to the last good one's release, so an older keeper still isn't taken.)
        kept.version = kept.last_good.take();
        kept.sha256 = digest(&target).ok();
    }
    match failed.filter(|_| refuse) {
        Some(failed) => kept.refuse(home, &failed),
        None => kept.write(home),
    }
}

/// Run `keep probe` with a deadline: the keeper must start, read this home and say so.
pub(crate) fn probe(home: &Home, program: &Path) -> Result<(), String> {
    answers(home, program).map_err(|error| error.to_string()).flatten()
}

/// Whether `program` starts here and says so, and else what it did. An error: it couldn't be tried just now.
pub(crate) fn answers(home: &Home, program: &Path) -> io::Result<Result<(), String>> {
    use std::{io::Read as _, process::Stdio, time::Instant};
    let mut command = std::process::Command::new(program);
    command
        .args(["keep", "probe"])
        .env("KUVO_HOME", home.root())
        .current_dir(home.root())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        // CREATE_NO_WINDOW: a periodic keeper never flashes a console.
        command.creation_flags(0x0800_0000);
    }
    let mut child = command
        .spawn()
        .map_err(|error| io::Error::new(error.kind(), format!("The new keeper couldn't start: {error}")))?;
    let until = Instant::now() + PROBE_TIME;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < until => {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!("The new keeper didn't answer within {} seconds.", PROBE_TIME.as_secs()),
                ));
            }
        }
    };
    let mut answer = String::new();
    if let Some(mut out) = child.stdout.take() {
        let _ = out.read_to_string(&mut answer);
    }
    Ok(if status.success() && answer.trim_end() == PROBE_ANSWER {
        Ok(())
    } else {
        Err(format!("The new keeper didn't start here ({status})."))
    })
}

/// The release a program runs from, when it's a release's (`versions/<release>/bin/…`).
fn running_release(program: &Path) -> Option<crate::Release> {
    let folder = program.parent()?.parent()?;
    let name = folder.file_name()?.to_str()?;
    (folder.parent()?.file_name()? == "versions")
        .then(|| format!("versions/{name}/bin").parse().ok())
        .flatten()
}

pub(crate) fn digest(path: &Path) -> io::Result<String> {
    use sha2::Digest as _;
    let mut digest = sha2::Sha256::new();
    io::copy(&mut fs::File::open(path)?, &mut digest)?;
    Ok(format!("{:x}", digest.finalize()))
}

/// Copy a program (keeping its permissions) and seal it, replacing what was at `to`.
pub(crate) fn copy_synced(from: &Path, to: &Path) -> io::Result<()> {
    let folder = to.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let draft = tempfile::Builder::new()
        .prefix(".kuvo-keeper-")
        .tempfile_in(folder)?
        .into_temp_path();
    fs::copy(from, &draft)?;
    // (Windows flushes a file only through a handle that may write it.)
    fs::File::options().read(true).write(cfg!(windows)).open(&draft)?.sync_all()?;
    files::replace_synced(&draft, to)?;
    // (Moved: nothing left to clean up.)
    let _ = draft.keep();
    Ok(())
}

/// The caller has published run/off. Hold these guards while removing startup
/// jobs so an in-flight installation cannot put a removed job back.
pub fn fence_uninstall(home: &Home) -> io::Result<[locks::FileLock; 3]> {
    Ok([
        wait_lock(&home.run().join(".keeper.lock"))?,
        wait_lock(&home.run().join(".rescue-install.lock"))?,
        wait_lock(&home.run().join(".keeper-updater.lock"))?,
    ])
}

pub(crate) fn wait_lock(path: &Path) -> io::Result<locks::FileLock> {
    use std::time::{Duration, Instant};
    let until = Instant::now() + Duration::from_secs(5);
    loop {
        match locks::try_file_lock(path) {
            Err(error) if error.kind() == io::ErrorKind::WouldBlock && Instant::now() < until => {
                std::thread::sleep(Duration::from_millis(20))
            }
            result => return result,
        }
    }
}

/// Wipe must not erase the program while its external job is still installed.
pub fn startup_present(home: &Home) -> io::Result<bool> {
    #[cfg(target_os = "linux")]
    {
        if profile(home, &std::env::vars_os().collect())?.is_none() {
            return Ok(false);
        }
        Ok(crate::crontab::uninstall(home, true)? == Some(true))
    }
    #[cfg(not(target_os = "linux"))]
    Ok(uninstall(home, true)? == Some(true))
}

pub fn uninstall(home: &Home, check: bool) -> io::Result<Option<bool>> {
    let Some(profile) = profile(home, &std::env::vars_os().collect())? else {
        return Ok(None);
    };
    if !check {
        files::remove_file_synced(&home.run().join("rescue-installed"))?;
    }
    #[cfg(target_os = "macos")]
    return mac::uninstall(&profile, check);
    #[cfg(target_os = "linux")]
    {
        let _ = (profile, check);
        // The same crontab edit removes both owned entries atomically.
        Ok(None)
    }
    #[cfg(windows)]
    {
        let _ = profile;
        let task = crate::windows::StartupTask::rescue_for_home(home.root())?;
        let present = task.registered()?;
        if !check && present {
            task.remove()?;
        }
        Ok(Some(present))
    }
}

#[cfg(any(unix, test))]
pub(crate) const CRON_TAG: &[u8] = b"# kuvo-code: rescue keeper";
#[cfg(any(target_os = "linux", test))]
pub(crate) fn cron_lines() -> Vec<u8> {
    let command = format!(
        r#"cd "$HOME/.kuvo-code" 2>/dev/null && KUVO_HOME="$HOME/.kuvo-code" "$HOME/.kuvo-code/rescue/kuvo-box" {ARGS} >/dev/null 2>&1 {}"#,
        String::from_utf8_lossy(CRON_TAG)
    );
    format!("@reboot {command}\n*/{INTERVAL_MINUTES} * * * * {command}\n").into_bytes()
}

#[cfg(any(target_os = "macos", windows, test))]
fn xml(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

#[cfg(any(target_os = "macos", test))]
pub(crate) fn plist(home: &Path, program: &Path) -> String {
    let home = xml(&home.to_string_lossy());
    let program = xml(&program.to_string_lossy());
    let interval = INTERVAL_MINUTES * 60;
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>Label</key><string>{LABEL}</string>
<key>ProgramArguments</key><array><string>{program}</string><string>keep</string><string>rescue</string></array>
<key>EnvironmentVariables</key><dict><key>KUVO_HOME</key><string>{home}</string></dict>
<key>WorkingDirectory</key><string>{home}</string>
<key>RunAtLoad</key><true/>
<key>StartInterval</key><integer>{interval}</integer>
</dict></plist>
"#
    )
}

// Scheduler expands XML defaults when it stores the task. Compare the actual
// normalized properties instead of its rewritten XML, through a command seam.
#[cfg(any(windows, test))]
fn windows_job_state(sid: &str) -> serde_json::Value {
    serde_json::json!({
        "logonUser": sid,
        "logonEnabled": true,
        "calendarEnabled": true,
        "daysInterval": 1,
        "startBoundary": "2020-01-01T00:00:00",
        "endBoundary": "",
        "interval": format!("PT{INTERVAL_MINUTES}M"),
        "duration": "P1D",
        "stopAtDurationEnd": false,
        "enabled": true,
        "multipleInstances": 2,
        "executionTimeLimit": "PT0S",
        "startWhenAvailable": true,
        "disallowBattery": false,
        "stopOnBattery": false,
        "runLevel": 0,
        "logonType": 3,
    })
}

#[cfg(any(windows, test))]
pub(crate) fn register_windows_job(
    sid: &str,
    mut scheduler: impl FnMut(&str) -> io::Result<String>,
) -> io::Result<bool> {
    let current: serde_json::Value =
        serde_json::from_str(&scheduler("rescue-current")?).map_err(io::Error::other)?;
    if current == windows_job_state(sid) {
        return Ok(false);
    }
    Ok(scheduler("register")?.trim() == "registered")
}

#[cfg(any(windows, test))]
pub(crate) fn task_xml(sid: &str, program: &Path) -> String {
    // (Task Scheduler takes it as text, UTF-16 already: a declared encoding makes it refuse it.)
    let program = xml(&program.to_string_lossy());
    let sid = xml(sid);
    format!(
        r#"<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
<RegistrationInfo><Description>Kuvo keeper rescue</Description></RegistrationInfo>
<Triggers>
<LogonTrigger><Enabled>true</Enabled><UserId>{sid}</UserId></LogonTrigger>
<CalendarTrigger><Repetition><Interval>PT{INTERVAL_MINUTES}M</Interval><Duration>P1D</Duration><StopAtDurationEnd>false</StopAtDurationEnd></Repetition><StartBoundary>2020-01-01T00:00:00</StartBoundary><Enabled>true</Enabled><ScheduleByDay><DaysInterval>1</DaysInterval></ScheduleByDay></CalendarTrigger>
</Triggers>
<Principals><Principal id="User"><UserId>{sid}</UserId><LogonType>InteractiveToken</LogonType><RunLevel>LeastPrivilege</RunLevel></Principal></Principals>
<Settings><MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy><DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries><StopIfGoingOnBatteries>false</StopIfGoingOnBatteries><StartWhenAvailable>true</StartWhenAvailable><ExecutionTimeLimit>PT0S</ExecutionTimeLimit></Settings>
<Actions Context="User"><Exec><Command>{program}</Command><Arguments>{WINDOWS_ARGS}</Arguments></Exec></Actions></Task>
"#
    )
}

#[cfg(any(target_os = "macos", test))]
mod mac {
    use super::*;
    #[cfg(target_os = "macos")]
    use std::process::Command;

    #[cfg(target_os = "macos")]
    pub(super) fn install(
        profile: &Path,
        home: &Home,
        program: &Path,
        own_job: bool,
    ) -> io::Result<()> {
        install_with(profile, home, program, &domain()?, own_job, call)
    }

    pub(super) fn install_with(
        profile: &Path,
        home: &Home,
        program: &Path,
        domain: &str,
        own_job: bool,
        mut call: impl FnMut(&[&str]) -> io::Result<bool>,
    ) -> io::Result<()> {
        let path = path(profile);
        let desired = super::plist(home.root(), program);
        let service = format!("{domain}/{LABEL}");
        let loaded = call(&["print", &service])?;
        let changed = fs::read(&path).ok().as_deref() != Some(desired.as_bytes());
        if changed {
            // A launchd job cannot boot itself out and then bootstrap its
            // replacement. Keep the working job; the next ordinary keeper
            // start retries registration (the failed install clears its receipt).
            if loaded && own_job {
                return Err(io::Error::other(
                    "Rescue job repair waits for an ordinary keeper start",
                ));
            }
            if loaded && !call(&["bootout", &service])? {
                return Err(io::Error::other(
                    "Couldn't replace the Kuvo rescue LaunchAgent",
                ));
            }
            files::write_atomic(&path, desired.as_bytes())?;
        }
        if changed || !loaded {
            let path = path.to_str().ok_or(io::ErrorKind::InvalidInput)?;
            if !call(&["bootstrap", domain, path])? {
                return Err(io::Error::other(
                    "Couldn't load the Kuvo rescue LaunchAgent",
                ));
            }
        }
        Ok(())
    }

    #[cfg(target_os = "macos")]
    pub(super) fn uninstall(profile: &Path, check: bool) -> io::Result<Option<bool>> {
        uninstall_with(profile, check, &domain()?, call)
    }

    pub(super) fn uninstall_with(
        profile: &Path,
        check: bool,
        domain: &str,
        mut call: impl FnMut(&[&str]) -> io::Result<bool>,
    ) -> io::Result<Option<bool>> {
        let path = path(profile);
        let service = format!("{domain}/{LABEL}");
        let loaded = call(&["print", &service])?;
        let present = loaded || path.try_exists()?;
        if !check && present {
            // (One that's at work is taken out once it has ended, and launchd says it isn't done yet.)
            if loaded && !call(&["bootout", &service])? && !gone(|| call(&["print", &service]))? {
                return Err(io::Error::other(
                    "Kuvo couldn’t confirm that its rescue job had stopped.",
                ));
            }
            files::remove_file_synced(&path)?;
        }
        Ok(Some(present))
    }

    fn gone(mut loaded: impl FnMut() -> io::Result<bool>) -> io::Result<bool> {
        for _ in 0..20 {
            if !loaded()? {
                return Ok(true);
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        Ok(false)
    }

    fn path(profile: &Path) -> PathBuf {
        profile
            .join("Library/LaunchAgents")
            .join(format!("{LABEL}.plist"))
    }

    #[cfg(target_os = "macos")]
    fn domain() -> io::Result<String> {
        let uid = Command::new("/usr/bin/id").arg("-u").output()?;
        let uid: u32 = String::from_utf8_lossy(&uid.stdout)
            .trim()
            .parse()
            .map_err(io::Error::other)?;
        Ok(format!("gui/{uid}"))
    }

    #[cfg(target_os = "macos")]
    fn call(args: &[&str]) -> io::Result<bool> {
        Ok(
            crate::mac_helper::output(Command::new("/bin/launchctl").args(args))?
                .status
                .success(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_scratch_profile_never_registers_os_jobs() {
        let scratch = tempfile::tempdir().unwrap();
        let home = Home::new(scratch.path().join(".kuvo-code")).unwrap();
        fs::create_dir_all(home.run()).unwrap();
        let env = Environment::from([(
            if cfg!(windows) { "USERPROFILE" } else { "HOME" }.into(),
            scratch.path().as_os_str().into(),
        )]);
        install(&home, &env).unwrap();
        assert!(!program(&home).exists());
        assert!(!home.run().join("rescue-installed").exists());
        assert!(!scratch.path().join("Library").exists());
    }

    #[test]
    fn a_rescue_executable_survives_replacing_the_release() {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path().join(".kuvo-code");
        let bin = root.join("bin");
        fs::create_dir_all(&bin).unwrap();
        let source = bin.join(PROGRAM);
        fs::write(&source, b"first release keeper").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&source, fs::Permissions::from_mode(0o700)).unwrap();
        }
        let home = Home::new(root).unwrap();
        let target = program(&home);
        seed(&source, &target).unwrap();
        fs::write(&source, b"next release").unwrap();
        seed(&source, &target).unwrap();
        fs::remove_file(&source).unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"first release keeper");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&target).unwrap().permissions().mode() & 0o777,
                0o700
            );
        }
    }

    #[test]
    fn an_upgrade_with_a_live_old_updater_still_bootstraps_rescue() {
        let scratch = tempfile::tempdir().unwrap();
        let home = Home::new(scratch.path().join(".kuvo-code")).unwrap();
        fs::create_dir_all(home.run()).unwrap();
        let old = kuvo_os::process::ProcessIdentity::read(std::process::id())
            .unwrap()
            .unwrap();
        files::write_secret(
            &home.run().join("keeper-updater-owner"),
            &serde_json::to_vec(&old).unwrap(),
        )
        .unwrap();
        assert!(crate::updater::owns_updates(&home));
        assert!(crate::updater::needs_compat_start(&home, false));
        fs::create_dir_all(program(&home).parent().unwrap()).unwrap();
        fs::write(program(&home), b"kept binary").unwrap();
        #[cfg(windows)]
        fs::write(home.root().join("rescue/Kuvo.exe"), b"kept starter").unwrap();
        assert!(
            crate::updater::needs_compat_start(&home, false),
            "a failed registration must be retried"
        );
        files::write_secret(&home.run().join("rescue-installed"), b"").unwrap();
        assert!(!crate::updater::needs_compat_start(&home, false));
    }

    #[tokio::test]
    async fn a_rescue_tick_does_not_take_over_a_running_native_keeper() {
        let scratch = tempfile::tempdir().unwrap();
        let home = Home::new(scratch.path().join(".kuvo-code")).unwrap();
        fs::create_dir_all(home.run()).unwrap();
        fs::write(home.root().join(crate::SELECTOR), b"invalid selector").unwrap();
        let _owner = locks::try_file_lock(&home.run().join(".keeper.lock")).unwrap();
        crate::execute(
            &home,
            Environment::new(),
            crate::Command::Rescue,
            std::future::pending(),
        )
        .await
        .unwrap();
        assert!(!home.run().join("keeper-owner").exists());
        assert!(!home.run().join("box.pid").exists());
    }

    #[test]
    fn rescue_does_not_start_a_deliberately_stopped_or_removed_installation() {
        let scratch = tempfile::tempdir().unwrap();
        let home = Home::new(scratch.path().join(".kuvo-code")).unwrap();
        assert!(!allowed(&home));
        fs::create_dir_all(home.run()).unwrap();
        assert!(allowed(&home));
        for mark in ["off", "paused", "stopped", "uninstall-stop"] {
            let path = home.run().join(mark);
            fs::write(&path, b"").unwrap();
            assert!(!allowed(&home), "{mark}");
            fs::remove_file(path).unwrap();
        }
        fs::create_dir_all(home.root().join("backup/restoring")).unwrap();
        assert!(!allowed(&home));
    }

    #[test]
    fn mac_launch_agent_installs_once_repairs_and_unloads() {
        let profile = tempfile::tempdir().unwrap();
        let home = Home::new(profile.path().join("a & b").join(".kuvo-code")).unwrap();
        let program = program(&home);
        let path = profile
            .path()
            .join("Library/LaunchAgents")
            .join(format!("{LABEL}.plist"));
        let mut loaded = false;
        let mut writes = 0;
        let mut call = |args: &[&str]| -> io::Result<bool> {
            match args[0] {
                "print" => Ok(loaded),
                "bootstrap" => {
                    assert_eq!(args[1], "gui/123");
                    assert_eq!(Path::new(args[2]), path);
                    loaded = true;
                    writes += 1;
                    Ok(true)
                }
                "bootout" => {
                    assert_eq!(args[1], format!("gui/123/{LABEL}"));
                    loaded = false;
                    writes += 1;
                    Ok(true)
                }
                _ => panic!("unexpected launchctl call"),
            }
        };
        mac::install_with(profile.path(), &home, &program, "gui/123", false, &mut call).unwrap();
        let content = fs::read_to_string(&path).unwrap();
        assert!(content.contains("<key>StartInterval</key><integer>300</integer>"));
        assert!(content.contains("<key>RunAtLoad</key><true/>"));
        assert!(content.contains("a &amp; b"));
        assert!(content.contains("<string>keep</string><string>rescue</string>"));
        mac::install_with(profile.path(), &home, &program, "gui/123", false, &mut call).unwrap();
        fs::write(&path, "outdated").unwrap();
        mac::install_with(profile.path(), &home, &program, "gui/123", false, &mut call).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), content);
        assert_eq!(
            mac::uninstall_with(profile.path(), true, "gui/123", &mut call).unwrap(),
            Some(true)
        );
        assert!(path.exists());
        assert_eq!(
            mac::uninstall_with(profile.path(), false, "gui/123", &mut call).unwrap(),
            Some(true)
        );
        assert_eq!(
            mac::uninstall_with(profile.path(), false, "gui/123", &mut call).unwrap(),
            Some(false)
        );
        assert!(!path.exists());
        assert_eq!(writes, 4, "register once, replace once, unload once");
    }

    #[test]
    fn a_macs_rescue_job_goes_from_whatever_an_earlier_removal_left_of_it() {
        // (`busy`: it's at work, so launchd says it isn't done, and it's gone a moment later.)
        for (file, loaded, busy) in [(true, true, false), (true, true, true), (true, false, false), (false, true, false), (false, true, true), (false, false, false)] {
            let profile = tempfile::tempdir().unwrap();
            let path = profile.path().join("Library/LaunchAgents").join(format!("{LABEL}.plist"));
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            if file {
                fs::write(&path, "").unwrap();
            }
            let (mut there, mut looks) = (loaded, 0);
            let mut call = |args: &[&str]| -> io::Result<bool> {
                match args[0] {
                    "print" => {
                        looks += 1;
                        there &= !(busy && looks > 3);
                        Ok(there)
                    }
                    "bootout" => {
                        there &= busy;
                        Ok(!busy)
                    }
                    _ => panic!("unexpected launchctl call"),
                }
            };
            let state = format!("its file {file}, loaded {loaded}, at work {busy}");
            assert_eq!(mac::uninstall_with(profile.path(), false, "gui/123", &mut call).unwrap(), Some(file || loaded), "{state}");
            assert_eq!(mac::uninstall_with(profile.path(), false, "gui/123", &mut call).unwrap(), Some(false), "{state}");
            assert!(!path.exists() && !there, "{state}");
        }
    }

    #[test]
    fn mac_failed_unload_keeps_the_old_definition_for_retry() {
        let profile = tempfile::tempdir().unwrap();
        let home = Home::new(profile.path().join(".kuvo-code")).unwrap();
        let path = profile
            .path()
            .join("Library/LaunchAgents")
            .join(format!("{LABEL}.plist"));
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, "outdated").unwrap();
        let result = mac::install_with(
            profile.path(),
            &home,
            &program(&home),
            "gui/123",
            false,
            |args| match args[0] {
                "print" => Ok(true),
                "bootout" => Ok(false),
                _ => panic!("must retry unload before bootstrap"),
            },
        );
        assert!(result.is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "outdated");
        let result = mac::install_with(
            profile.path(),
            &home,
            &program(&home),
            "gui/123",
            true,
            |args| {
                assert_eq!(args[0], "print", "a job cannot unload itself");
                Ok(true)
            },
        );
        assert!(result.is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "outdated");
    }

    #[test]
    fn windows_rescue_registration_is_idempotent_and_repairs_drift() {
        let profile = tempfile::tempdir().unwrap();
        let task = profile.path().join("task.json");
        let sid = "S-1-5-21-123";
        let mut registrations = 0;
        let mut scheduler = |operation: &str| -> io::Result<String> {
            match operation {
                "rescue-current" => Ok(fs::read_to_string(&task).unwrap_or_else(|_| "null".into())),
                "register" => {
                    fs::write(&task, windows_job_state(sid).to_string())?;
                    registrations += 1;
                    Ok("registered".into())
                }
                _ => panic!("unexpected scheduler operation"),
            }
        };
        assert!(register_windows_job(sid, &mut scheduler).unwrap());
        assert!(!register_windows_job(sid, &mut scheduler).unwrap());
        let mut drifted = windows_job_state(sid);
        drifted["calendarEnabled"] = serde_json::Value::Bool(false);
        fs::write(&task, drifted.to_string()).unwrap();
        assert!(register_windows_job(sid, &mut scheduler).unwrap());
        assert!(!register_windows_job(sid, &mut scheduler).unwrap());
        assert_eq!(registrations, 2);
        assert_eq!(
            fs::read_to_string(task).unwrap(),
            windows_job_state(sid).to_string()
        );
    }

    #[test]
    fn windows_task_is_periodic_and_unprivileged() {
        let program = Path::new(r"C:\Users\A & B\.kuvo-code\rescue\Kuvo.exe");
        let xml = task_xml("S-1-5-21-123", program);
        assert!(!xml.contains("encoding="), "{xml}");
        assert!(xml.contains("<Interval>PT5M</Interval><Duration>P1D</Duration>"));
        assert!(xml.contains("<LogonTrigger><Enabled>true</Enabled><UserId>S-1-5-21-123</UserId>"));
        assert!(xml.contains(
            "<LogonType>InteractiveToken</LogonType><RunLevel>LeastPrivilege</RunLevel>"
        ));
        assert!(xml.contains("<MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>"));
        assert!(xml.contains(r"<Command>C:\Users\A &amp; B\.kuvo-code\rescue\Kuvo.exe</Command><Arguments>--rescue</Arguments>"));
    }

    /// A home whose rescue job runs `old`, and releases whose signed lists name their keepers.
    #[cfg(unix)]
    struct Keepers {
        _scratch: tempfile::TempDir,
        home: Home,
    }

    #[cfg(unix)]
    impl Keepers {
        const GOOD: &str =
            "#!/bin/sh\n[ \"$1 $2\" = 'keep probe' ] && echo 'kuvo-keeper probe ok'\n";

        fn new(old: &str) -> Self {
            let scratch = tempfile::tempdir().unwrap();
            let home = Home::new(scratch.path().join(".kuvo-code")).unwrap();
            fs::create_dir_all(home.run()).unwrap();
            Self::executable(&program(&home), old);
            fs::write(home.run().join("rescue-installed"), "").unwrap();
            Self {
                _scratch: scratch,
                home,
            }
        }

        fn executable(path: &Path, script: &str) {
            use std::os::unix::fs::PermissionsExt;
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, script).unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
        }

        /// The real signed archive and its installed keeper, with a fixture key.
        fn release(&self, version: &str, keeper: &str) -> crate::Release {
            use base64::{Engine as _, engine::general_purpose::STANDARD};
            use ed25519_dalek::{Signer as _, SigningKey};
            let signer = SigningKey::from_bytes(&[71; 32]);
            let program = format!("bin/{PROGRAM}");
            let list = serde_json::json!({
                "kuvo": "box/1", "launch": "rust", "version": version,
                "files": { &program: crate::manifest::sha256(keeper.as_bytes()) }
            })
            .to_string();
            let zipped = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
            let mut tar = tar::Builder::new(zipped);
            for (name, bytes) in [
                ("box.json", list.as_bytes()),
                (program.as_str(), keeper.as_bytes()),
            ] {
                let mut header = tar::Header::new_gnu();
                header.set_size(bytes.len() as u64);
                header.set_mode(0o700);
                header.set_cksum();
                tar.append_data(&mut header, name, bytes).unwrap();
            }
            let pack = tar.into_inner().unwrap().finish().unwrap();
            let hash = crate::manifest::sha256(&pack);
            let release: crate::Release = format!("versions/{version}-{}/bin", &hash[..12])
                .parse()
                .unwrap();
            let folder = release.folder(self.home.root());
            Self::executable(&folder.join("bin").join(PROGRAM), keeper);
            fs::write(folder.join("pack"), pack).unwrap();
            let descriptor =
                serde_json::json!({"url": "https://example.invalid/pack.tar.gz", "sha256": hash});
            let manifest = serde_json::json!({"kuvo": "box/1", "launch": "rust", "version": version,
                "spreads": true, "pack": descriptor, "packs": { crate::manifest::local_target().unwrap(): descriptor }
            }).to_string();
            let signature = signer.sign(&[b"kuvo-box v1\n", manifest.as_bytes()].concat());
            fs::write(folder.join("boxes.json"), serde_json::json!({
                "manifest": STANDARD.encode(manifest), "signature": STANDARD.encode(signature.to_bytes()),
                "key": STANDARD.encode(signer.verifying_key().to_bytes())
            }).to_string()).unwrap();
            release
        }

        fn adopt(&self, release: &crate::Release) -> io::Result<Adoption> {
            use base64::{Engine as _, engine::general_purpose::STANDARD};
            let signer = ed25519_dalek::SigningKey::from_bytes(&[71; 32]);
            adopt_release_keeper_with_keys(
                &self.home,
                release,
                &[STANDARD.encode(signer.verifying_key().to_bytes())],
            )
        }

        fn rescue(&self) -> String {
            fs::read_to_string(program(&self.home)).unwrap()
        }
    }

    #[cfg(unix)]
    #[test]
    fn the_rescue_job_takes_a_newer_signed_keeper_only_once_it_starts() {
        let old = format!("{}# the first keeper\n", Keepers::GOOD);
        let keepers = Keepers::new(&old);
        let home = &keepers.home;

        // A keeper that doesn't start is refused, and the rescue job keeps the old one.
        let broken = keepers.release("0.8.1", "#!/bin/sh\nexit 3\n");
        assert!(matches!(
            keepers.adopt(&broken).unwrap(),
            Adoption::Refused(_)
        ));
        assert_eq!(keepers.rescue(), old);
        assert!(!beside(home, "next").exists());
        // Refused once, never tried again.
        assert_eq!(keepers.adopt(&broken).unwrap(), Adoption::Unchanged);

        // Bytes other than the signed list says are never put in place.
        let tampered = keepers.release("0.8.2", Keepers::GOOD);
        let program_path = tampered.folder(home.root()).join("bin").join(PROGRAM);
        Keepers::executable(&program_path, &format!("{}# changed\n", Keepers::GOOD));
        // A forged local receipt cannot authorize the changed bytes.
        fs::write(
            program_path.with_file_name(".installed.json"),
            serde_json::json!({
                "files": { format!("bin/{PROGRAM}"): digest(&program_path).unwrap() }
            })
            .to_string(),
        )
        .unwrap();
        assert_eq!(
            keepers.adopt(&tampered).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        assert_eq!(keepers.rescue(), old);

        // A newer one that starts replaces it; the one before stays as the last good.
        let newer = format!("{}# 0.8.3\n", Keepers::GOOD);
        let next = keepers.release("0.8.3", &newer);
        assert_eq!(keepers.adopt(&next).unwrap(), Adoption::Replaced);
        assert_eq!(keepers.rescue(), newer);
        assert_eq!(fs::read_to_string(beside(home, "last-good")).unwrap(), old);
        assert_eq!(keepers.adopt(&next).unwrap(), Adoption::Unchanged);

        // Never an older release's keeper (a rollback selects one).
        let older = keepers.release("0.8.0", &format!("{}# 0.8.0\n", Keepers::GOOD));
        assert_eq!(keepers.adopt(&older).unwrap(), Adoption::Unchanged);
        assert_eq!(keepers.rescue(), newer);

        // One that starts where it's tried but not where it's put goes back to the last good.
        let placed_only =
            "#!/bin/sh\ncase \"$0\" in *-next) echo 'kuvo-keeper probe ok' ;; *) exit 4 ;; esac\n";
        let fickle = keepers.release("0.8.4", placed_only);
        assert!(matches!(
            keepers.adopt(&fickle).unwrap(),
            Adoption::Refused(_)
        ));
        assert_eq!(keepers.rescue(), newer);
        assert_eq!(keepers.adopt(&fickle).unwrap(), Adoption::Unchanged);
    }

    #[cfg(unix)]
    #[test]
    fn a_keeper_that_never_answers_is_stopped_and_refused() {
        let keepers = Keepers::new(Keepers::GOOD);
        let hung = keepers.release("0.8.1", "#!/bin/sh\nexec sleep 60\n");
        let started = std::time::Instant::now();
        assert!(matches!(
            keepers.adopt(&hung).unwrap(),
            Adoption::Refused(_)
        ));
        assert!(started.elapsed() < std::time::Duration::from_secs(20));
        assert_eq!(keepers.rescue(), Keepers::GOOD);
    }

    #[test]
    fn cron_checks_after_reboot_and_every_five_minutes() {
        let command = r#"cd "$HOME/.kuvo-code" 2>/dev/null && KUVO_HOME="$HOME/.kuvo-code" "$HOME/.kuvo-code/rescue/kuvo-box" keep rescue >/dev/null 2>&1 # kuvo-code: rescue keeper"#;
        assert_eq!(
            cron_lines(),
            format!("@reboot {command}\n*/5 * * * * {command}\n").into_bytes()
        );
    }
}
