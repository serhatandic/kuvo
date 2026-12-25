//! `kuvo-box install-app <release>`: the desktop app put on this computer from an unpacked release,
//! which `install.sh` downloaded and checked. Said in a terminal, in plain words. The layout is
//! `kuvo_installed_app`'s (`docs/architecture/linux-app.md`). This computer's own Kuvo isn't part of
//! it: the app sets that up as it first opens.

use std::{
    ffi::OsStr,
    io,
    path::{Path, PathBuf},
    process::ExitCode,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use kuvo_installed_app::{
    App,
    linux::{Command, Entries, Failure, Installed, RELEASE, put},
};
use kuvo_keeper::{
    manifest::{claimed_version, local_target, update_keys},
    staging, stone,
};
use kuvo_os::platform::{Account, Platform, effective_user_id};
use kuvo_store::home::Home;

use crate::linux_system::{self, Packages};

/// How long another install has to finish.
const WAITING: Duration = Duration::from_secs(60);
/// How long the open app has to end.
const CLOSING: Duration = Duration::from_secs(20);

const DAMAGED: &str = "This copy of Kuvo is damaged, so nothing was installed. Run the command again to download a new one.";

/// Why nothing was installed, in words, and the number it ends with.
struct Stopped(String, u8);

impl<E: std::error::Error> From<E> for Stopped {
    fn from(error: E) -> Self {
        Self(format!("Kuvo couldn’t be installed: {error}. Nothing was changed."), 1)
    }
}

fn stopped(words: impl Into<String>) -> Stopped {
    Stopped(words.into(), 1)
}

pub fn run(release: &OsStr, older: bool) -> ExitCode {
    match install(Path::new(release), older) {
        Ok(()) => ExitCode::SUCCESS,
        Err(Stopped(words, code)) => {
            eprintln!("{words}");
            ExitCode::from(code)
        }
    }
}

/// Whether a desktop install in WSL goes on: only for a test.
fn in_wsl() -> bool {
    Platform::current() == Platform::Wsl && std::env::var_os("KUVO_TEST_WSL_DESKTOP").is_none()
}

fn install(release: &Path, older: bool) -> Result<(), Stopped> {
    if effective_user_id() == Some(0) {
        return Err(stopped("Kuvo is installed for one person, not for the whole computer. Run this as yourself, without sudo."));
    }
    if in_wsl() {
        return Err(Stopped("Kuvo’s app doesn’t run inside WSL. Install Kuvo on Windows (https://kuvo.run/download), then add WSL from there.".into(), 4));
    }
    let release = release.canonicalize()?;
    let account = Account::current()?;
    let home = account.home_folder(Platform::Linux, &std::env::vars_os().collect())?.canonicalize()?;
    let version = checked(&release.join(RELEASE), &account, &home)?;
    if let Some(lacks) = linux_system::lacks(&release.join(kuvo_installed_app::PROGRAM))? {
        return Err(stopped(format!("{}\n\nNothing was installed.", linux_system::lacks_words(&lacks, Packages::here()))));
    }

    let app = App::in_home(&home);
    let Some(lock) = app.lock(WAITING)? else {
        return Err(stopped("Kuvo is being installed or removed already. Wait until that’s done, then try again."));
    };
    super::finish_earlier_removal(kuvo_setup::leaving::finish_left_held(&home.join(".kuvo-code")));
    let data = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from);
    let entries = Entries::new(&home, data.as_deref());
    let unversioned = std::fs::read(app.folder().join(RELEASE).join("boxes.json")).ok().and_then(|envelope| claimed_version(&envelope));
    let stop = Arc::new(AtomicBool::new(false));
    let _watching = watch(&stop)?;
    let installed = put(&app, &entries, &release, &version, unversioned.as_deref(), older, &stop).map_err(failure)?;
    // (The version that's open ends, so the new one opens in its place.)
    let open = app.is_open();
    let closed = app.close(CLOSING)?;
    app.tidy();
    drop(lock);
    say(&installed, &version, &app, &home);
    if open && !closed {
        println!("Kuvo is still open. Close it and open it again for the new version.");
    } else if open && !has_a_screen() {
        println!("Kuvo was open there, and was closed. Open it again for the new version.");
    } else if has_a_screen() {
        match opened(&app) {
            Ok(()) => println!("Opening Kuvo…"),
            Err(error) => println!("Kuvo couldn’t be opened from here ({error}). Open it from your apps."),
        }
    }
    Ok(())
}

/// The release's version, once its signature and its pack are checked.
fn checked(release: &Path, account: &Account, home: &Path) -> Result<String, Stopped> {
    let scratch = home != account.home.canonicalize()?;
    let key = scratch.then(|| std::env::var("KUVO_TEST_RELEASE_KEY").ok()).flatten();
    let keys = update_keys(key.as_deref());
    let home = Home::new(home.join(".kuvo-code"))?;
    let signed = staging::check_install_media(&home, release, &keys).map_err(|_| stopped(DAMAGED))?;
    if let Some(behind) = stone::required_first(&home, &signed, &keys)
        && !kuvo_setup::leaving::resumes(home.root())
        && !super::install_fresh::pending(&home)?
    {
        let url = behind.installer_download_url(local_target()?);
        return Err(stopped(format!("{behind} Run curl -fsSL {url} | sh -s -- --older")));
    }
    Ok(signed.version().to_owned())
}

/// Sets `stop` where the person stops this (Ctrl-C, or its terminal closed), so what it had done is
/// undone. For as long as what's given back is there.
fn watch(stop: &Arc<AtomicBool>) -> io::Result<tokio::runtime::Runtime> {
    use tokio::signal::unix::{SignalKind, signal};
    let runtime = crate::runtime()?;
    let inside = runtime.enter();
    for kind in [SignalKind::interrupt(), SignalKind::terminate(), SignalKind::hangup()] {
        let (mut asked, stop) = (signal(kind)?, stop.clone());
        runtime.spawn(async move {
            if asked.recv().await.is_some() {
                stop.store(true, Ordering::Relaxed);
            }
        });
    }
    drop(inside);
    Ok(runtime)
}

fn failure(failure: Failure) -> Stopped {
    match failure {
        Failure::Newer(there) => Stopped(format!("A newer Kuvo ({there}) is installed here, so nothing was changed. To go back to this one anyway, run: curl -fsSL https://kuvo.run/install.sh | sh -s -- --older"), 3),
        Failure::NotOurs(folder) => stopped(format!("{} is there already and isn’t Kuvo’s, so nothing was installed. Move it away, then run this again.", folder.display())),
        Failure::Broke(_, error) if error.kind() == io::ErrorKind::StorageFull || error.kind() == io::ErrorKind::QuotaExceeded => {
            stopped("There isn’t enough space for Kuvo on this disk. Free some up, then run this again. Nothing was changed.")
        }
        Failure::Broke(_, error) if error.kind() == io::ErrorKind::Interrupted => Stopped("Stopped. Nothing was changed.".into(), 130),
        Failure::Broke(what, error) => stopped(format!("Kuvo’s install couldn’t {what}: {error}. Nothing was changed.")),
    }
}

fn say(installed: &Installed, version: &str, app: &App, home: &Path) {
    match installed.before.as_deref() {
        None => println!("Kuvo {version} is installed."),
        Some(before) if before == version => println!("Kuvo {version} is installed again. Your sessions and settings are as they were."),
        Some(before) => println!("Kuvo was updated from {before} to {version}. Your sessions and settings are as they were."),
    }
    let shown = |path: &Path| path.strip_prefix(home).map_or_else(|_| path.display().to_string(), |inside| format!("~/{}", inside.display()));
    match &installed.command {
        Command::Ours(command) => {
            let on_path = std::env::var_os("PATH").is_some_and(|path| std::env::split_paths(&path).any(|folder| Some(folder.as_path()) == command.parent()));
            println!("  Open it from your apps, or with: {}", if on_path { "kuvo".to_owned() } else { shown(command) });
        }
        Command::Another(command) => println!("  Open it from your apps, or with: {}\n  ({} is another program’s, and stays.)", shown(&app.launcher()), shown(command)),
    }
    println!("  Remove it with: curl -fsSL https://kuvo.run/install.sh | sh -s -- --uninstall");
    if let Some((note, command)) = linux_system::cron_words("this computer") {
        println!("\n{note}{}", if command.is_empty() { String::new() } else { format!("\n  {command}") });
    }
}

/// Whether the person here sees what's opened: a desktop, and not one at the other end of SSH.
fn has_a_screen() -> bool {
    let set = |name| std::env::var_os(name).is_some_and(|value| !value.is_empty());
    (set("WAYLAND_DISPLAY") || set("DISPLAY")) && !set("SSH_CONNECTION")
}

/// Opens the app, which goes on once this has ended and its terminal is closed.
fn opened(app: &App) -> io::Result<()> {
    let spawn = kuvo_os::process::Spawn::new(app.launcher(), std::env::vars_os().collect());
    let mut open = spawn.spawn_outliving(&format!("kuvo-open-{}", std::process::id()))?;
    open.leave_running_on_drop();
    Ok(())
}
