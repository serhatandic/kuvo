//! COMPAT(2027-03-11): Signed installer handoff for an identified released machine.
//! Goes once no supported upgrade, repair or rollback can reach this older installation.

#[cfg(target_os = "linux")]
mod legacy;

use std::{
    ffi::OsStr,
    fs, io,
    path::Path,
    process::{Command, ExitCode, Stdio},
};

use kuvo_keeper::{
    manifest::{SignedRelease, local_target, update_keys},
    staging::{self, MAX_ENVELOPE},
};
use kuvo_os::platform::{Account, Platform};
use kuvo_store::{
    files,
    home::Home,
    layout::{self, Layout},
    locks,
};
use serde_json::{Value, json};

#[cfg(not(target_os = "linux"))]
use crate::install_checks::check_stopped;
use crate::install_checks::{check_processes_stopped, installation_busy, regular, wait_for_resident};

const JOURNAL: &str = "released-machine.json";
/// COMPAT(2027-03-11): The released TypeScript machine versions this move takes a machine from (PROTOCOL.md, "For
/// released Macs"). A machine whose `box-version` names another isn't a released one, so the
/// move refuses it rather than guess at its layout.
/// Goes once no supported upgrade, repair or rollback can reach this older installation.
const RELEASED_MACHINE_VERSIONS: [&str; 2] = ["0.7.2", "0.8.0-beta.1"];

/// `hold`: stop before the new keeper starts and say who this computer is, for its Mac to bring
/// it into its setup (`member` then starts it).
pub fn run(source: &OsStr, identity: &OsStr, hold: bool) -> ExitCode {
    report(upgrade(Path::new(source), identity, hold))
}

/// The second half of a held update: the membership its Mac sent on stdin (none where it stays as
/// it is), then the new keeper.
pub fn member(identity: &OsStr) -> ExitCode {
    report(join_and_start(identity))
}

enum Outcome {
    Started(bool),
    Held(Option<kuvo_setup::BroughtComputer>),
    Joined { started: bool, joined: bool, message: Option<String> },
}

fn report(result: Result<Outcome, Box<dyn std::error::Error>>) -> ExitCode {
    match result {
        Ok(Outcome::Started(started)) => {
            println!("{}", json!({"result":"done", "started":started}));
            ExitCode::SUCCESS
        }
        Ok(Outcome::Held(computer)) => {
            println!("{}", json!({"result":"held", "computer":computer}));
            ExitCode::SUCCESS
        }
        Ok(Outcome::Joined { started, joined, message }) => {
            println!("{}", json!({"result":"done", "started":started, "joined":joined, "message":message}));
            ExitCode::SUCCESS
        }
        Err(error)
            if error
                .downcast_ref::<io::Error>()
                .is_some_and(|error| error.kind() == io::ErrorKind::WouldBlock) =>
        {
            println!("{}", json!({"result":"waits", "message":error.to_string()}));
            ExitCode::from(4)
        }
        Err(error) => {
            println!(
                "{}",
                json!({"result":"failed", "message":error.to_string()})
            );
            ExitCode::FAILURE
        }
    }
}

/// This account's saved installation, by the identity its Mac saved: its home and profile.
fn saved_home(identity: &OsStr) -> Result<(String, Home, std::path::PathBuf), Box<dyn std::error::Error>> {
    let identity = identity
        .to_str()
        .filter(|value| value.len() == 32 && value.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .ok_or_else(|| io::Error::other("The saved machine identity is invalid."))?;
    let account = Account::current()?;
    let platform = Platform::current();
    let profile = account
        .home_folder(platform, &std::env::vars_os().collect())?
        .canonicalize()?;
    let home = Home::new(profile.join(".kuvo-code"))?;
    let wrong = || io::Error::other("This account does not hold the saved installation.");
    if !fs::symlink_metadata(home.root())?.is_dir() {
        return Err(wrong().into());
    }
    let id = home.root().join("machine-id");
    let id_info = fs::symlink_metadata(&id)?;
    if !id_info.is_file() || id_info.len() > 64 || fs::read_to_string(id)?.trim() != identity {
        return Err(wrong().into());
    }
    Ok((identity.to_owned(), home, profile))
}

fn upgrade(source: &Path, identity: &OsStr, hold: bool) -> Result<Outcome, Box<dyn std::error::Error>> {
    if !source.is_absolute() {
        return Err(io::Error::other("Send the full path to the release folder.").into());
    }
    let (identity, home, profile) = saved_home(identity)?;
    let identity = identity.as_str();
    let platform = Platform::current();
    let wrong = || io::Error::other("This account does not hold the saved installation.");
    let installer = home.updates().join("install");
    for folder in [
        home.updates(),
        installer.clone(),
        home.run(),
        home.settings(),
        home.root().join("engine"),
        home.root().join("versions"),
    ] {
        regular(&folder, true)?;
    }
    for file in [kuvo_store::link::PATH, kuvo_store::link::FILE, kuvo_store::link::RECEIPT] {
        regular(&home.root().join(file), false)?;
    }
    regular(&home.root().join(layout::FILE), false)?;
    if kuvo_os::mac_box::mac_home(home.root())
        || home.run().join("off").exists()
    {
        return Err(wrong().into());
    }

    let envelope = staging::read_release(&source.join("boxes.json"), MAX_ENVELOPE)?;
    let test_key = kuvo_keeper::prepare_command::is_scratch(&home)?
        .then(|| std::env::var("KUVO_TEST_RELEASE_KEY").ok())
        .flatten();
    let keys = update_keys(test_key.as_deref());
    let signed = SignedRelease::verify(&envelope, &keys)?;
    if !signed.launches_rust() {
        return Err(io::Error::other("The selected release does not start Rust.").into());
    }
    // (A released machine runs a version before 0.8.0: it takes 0.8.0 first, never one past it.)
    kuvo_keeper::stone::admit(&home, &signed, &keys)?;
    let selection = signed
        .reference(signed.pack_for(local_target()?)?)
        .target()?;
    let target = selection.to_string();
    let attempt = json!({"formatVersion":1, "identity":identity, "selection":target});
    let journal = installer.join(JOURNAL);
    let lock = home.updates().join(".install-media.lock");
    regular(&lock, false)?;
    files::create_private_dirs(&home.updates())?;
    let _guard = locks::try_file_lock(&lock)?;
    regular(&journal, false)?;
    let saved: Option<Value> = files::read(&journal)?
        .map(|bytes| serde_json::from_slice(&bytes))
        .transpose()?;
    if saved.as_ref().is_some_and(|saved| saved != &attempt) {
        return Err(io::Error::other("A different installation move is still pending.").into());
    }
    let selected = fs::read_link(home.bin()).is_ok_and(|path| path == Path::new(&target));
    let installed = files::text_of(&home.bin().join("box-version"));
    if saved.is_none() {
        let layout = layout::inspect(&home)?;
        if layout == Layout::Current && selected {
            return Ok(Outcome::Started(false));
        }
        if !matches!(
            layout,
            Layout::Unmarked
                | Layout::Older { version: 0 | 1 }
                | Layout::Interrupted {
                    version: 0,
                    upgrading_to: 1
                }
        ) || installed
            .as_deref()
            .is_some_and(|version| !RELEASED_MACHINE_VERSIONS.contains(&version.trim()))
            || fs::symlink_metadata(home.bin()).is_ok_and(|entry| !entry.is_dir())
            || !home.run().join(kuvo_store::link::NAME).is_file() && !home.bin().join("kuvo-start").is_file()
        {
            return Err(io::Error::other(
                "This installation does not need the released-machine move.",
            )
            .into());
        }
    }
    #[cfg(target_os = "linux")]
    let launch = Some(locks::ReleasedLaunch::acquire(&home.run())?);
    #[cfg(not(target_os = "linux"))]
    let launch = None;
    if !selected {
        if home.run().join("update-trial").exists() {
            return Err(installation_busy().into());
        }
        // Every released version this takes (`RELEASED_MACHINE_VERSIONS`): its own workers, by its records.
        #[cfg(target_os = "linux")]
        let workers = Some(legacy::Workers::inspect(&home)?);
        #[cfg(not(target_os = "linux"))]
        check_stopped(&home)?;
        if saved.is_none() {
            staging::prepare_install_selection(&home, &signed, source, &envelope)?;
            files::write_secret(&journal, &serde_json::to_vec(&attempt)?)?;
        }
        #[cfg(target_os = "linux")]
        if let Some(workers) = workers {
            workers.stop(&home)?;
        }
        check_processes_stopped(&home)?;
        kuvo_move::open_with_released_launch(
            &home,
            platform,
            Some(&profile),
            launch.as_ref(),
            |_| {},
        )?;
        staging::select_initial(&home, &selection)?;
    }
    drop(launch);
    if hold {
        return Ok(Outcome::Held(kuvo_setup::installer::brought::hold(home.root())?));
    }
    start_installed(&home, &profile, &journal, &installer).map(Outcome::Started)
}

fn join_and_start(identity: &OsStr) -> Result<Outcome, Box<dyn std::error::Error>> {
    let (_, home, profile) = saved_home(identity)?;
    let installer = home.updates().join("install");
    let journal = installer.join(JOURNAL);
    regular(&journal, false)?;
    let saved: Value = files::read(&journal)?
        .map(|bytes| serde_json::from_slice(&bytes))
        .transpose()?
        .ok_or_else(|| io::Error::other("No held installation is waiting here."))?;
    if saved["selection"].as_str().map(Path::new) != fs::read_link(home.bin()).ok().as_deref() {
        return Err(io::Error::other("The held installation changed.").into());
    }
    let mut given = Vec::new();
    io::Read::read_to_end(&mut io::Read::take(io::stdin(), 1 << 20), &mut given)?;
    let (joined, message) = match serde_json::from_slice::<kuvo_setup::installer::brought::Brought>(&given) {
        Ok(kuvo_setup::installer::brought::Brought::Member { doc, relay }) => {
            match kuvo_setup::installer::brought::adopt(home.root(), doc, &relay) {
                Ok(()) => (true, None),
                Err(error) => (false, Some(error.to_string())),
            }
        }
        _ => (false, None),
    };
    let started = start_installed(&home, &profile, &journal, &installer)?;
    Ok(Outcome::Joined { started, joined, message })
}

/// The new keeper, as the installed release starts it, then the installation's staging cleared.
fn start_installed(
    home: &Home,
    profile: &Path,
    journal: &Path,
    installer: &Path,
) -> Result<bool, Box<dyn std::error::Error>> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    // A WSL machine's keeper is its Windows task's: registered again for the saved keeper.
    #[cfg(target_os = "linux")]
    let task = if home.run().join("wsl-task").exists() {
        runtime.block_on(kuvo_keeper::wsl_task::WslTask::for_home(&home))?
    } else {
        None
    };
    #[cfg(not(target_os = "linux"))]
    let task: Option<std::convert::Infallible> = None;
    #[cfg(target_os = "linux")]
    if let Some(task) = &task {
        runtime.block_on(task.register(&home))?;
    }
    if task.is_none() {
        let launched = Command::new("/bin/sh")
            .arg(kuvo_keeper::shell_keeper(&home.bin()))
            .arg("box")
            .env("HOME", profile)
            .current_dir(home.root())
            .stdin(Stdio::null())
            .status()?;
        if !launched.success() {
            return Err(io::Error::other("The installed keeper couldn’t start.").into());
        }
    }
    runtime.block_on(wait_for_resident(home))?;
    // The media its Mac sent, kept while this didn't finish, goes with the journal.
    let media = installer.join("media");
    if fs::symlink_metadata(&media).is_ok_and(|entry| entry.is_dir()) {
        files::remove_tree_synced(&media)?;
    }
    files::remove_file_synced(journal)?;
    if let Err(error) = files::remove_empty_dir_synced(installer)
        && error.kind() != io::ErrorKind::DirectoryNotEmpty
    {
        return Err(error.into());
    }
    Ok(true)
}

