//! The programs another computer is given: this computer's own when it runs
//! the same system, otherwise those in the running release's pack for its system.

use std::path::{Path, PathBuf};

use kuvo_keeper::{
    fleet::{self, Fetcher, PackError, VerifiedPack},
    manifest, staging,
};
use kuvo_store::{files, home::Home};

use super::Target;

/// The program files to copy, each with the name it gets on the other computer.
pub(super) struct Programs {
    pub(super) files: Vec<(&'static str, PathBuf)>,
    _unpacked: Option<tempfile::TempDir>,
}

/// The record of the release the programs came from, at the root of its pack and beside a
/// Windows home's `bin`: the installation there is named by it.
pub(super) const RECORD: &str = "box.json";
/// The release's signed record, beside a Windows home's `bin` too: its first release keeps it, and
/// it says which pack that computer runs.
pub(super) const SIGNED: &str = staging::SIGNED;

/// A program: its place in a pack, its name on the other computer, and whether it must be there.
type Program = (&'static str, &'static str, bool);

impl Target {
    pub(super) fn local() -> Self {
        Self {
            os: std::env::consts::OS,
            cpu: std::env::consts::ARCH,
        }
    }

    fn programs(self) -> &'static [Program] {
        if self.os == "windows" {
            &[
                ("bin/kuvo-starter.exe", "Kuvo.exe", true),
                ("bin/libunwind.dll", "libunwind.dll", false),
                (RECORD, RECORD, true),
                ("bin/kuvo-box.exe", "kuvo-box.exe", true),
            ]
        } else {
            &[("bin/kuvo-box", "kuvo-box", true)]
        }
    }

    fn system(self) -> String {
        let os = match self.os {
            "macos" => "macOS",
            "linux" => "Linux",
            _ => "Windows",
        };
        let cpu = if self.cpu == "aarch64" {
            "ARM64"
        } else {
            "x86-64"
        };
        format!("{os} on {cpu}")
    }
}

/// This computer's own programs, when it can give them to a computer of `target`'s system.
pub(super) fn own(home: &Path, target: Target) -> Option<Programs> {
    if target != Target::local() {
        return None;
    }
    let bin = home.join("bin");
    let mut files = Vec::new();
    for (packed, there, required) in target.programs() {
        let name = packed.strip_prefix("bin/").unwrap_or(packed);
        let places = if *packed == RECORD {
            [home.join(RECORD), home.join(RECORD)]
        } else {
            [name, there].map(|name| bin.join(name))
        };
        match places.into_iter().find(|path| path.is_file()) {
            Some(path) => files.push((*there, path)),
            None if *required => return None,
            None => {}
        }
    }
    // (A Windows computer's signed record, as its running release keeps it, in a private folder
    // of its own while it's copied: only where it's the release of the programs given, which stay
    // those it was installed with as it updates. Without one, it's given its programs all the same.)
    let given = files::read(&home.join(RECORD)).ok().flatten()
        .and_then(|record| serde_json::from_slice::<serde_json::Value>(&record).ok())
        .and_then(|record| record["version"].as_str().map(str::to_owned));
    let mut unpacked = None;
    if target.os == "windows"
        && let Ok(home) = Home::new(home.to_owned())
        && let Some(signed) = fleet::installed(&home).ok().and_then(|(_, selected)| fleet::installed_envelope(&home, &selected?))
        && given.is_some() && manifest::claimed_version(signed.as_bytes()) == given
        && let Ok(folder) = files::create_private_dirs(&home.run()).and_then(|()| tempfile::Builder::new().prefix(".ssh-add-").tempdir_in(home.run()))
        && files::write_secret(&folder.path().join(SIGNED), signed.as_bytes()).is_ok()
    {
        files.push((SIGNED, folder.path().join(SIGNED)));
        unpacked = Some(folder);
    }
    Some(Programs {
        files,
        _unpacked: unpacked,
    })
}

/// The programs for a computer of `target`'s system called `name`.
pub(super) async fn find(home: &Path, target: Target, name: &str) -> Result<Programs, String> {
    if target == Target::local() {
        return own(home, target).ok_or_else(|| no_files(name));
    }
    let verified = pack(home, target, name).await?;
    let home = Home::new(home.to_owned()).map_err(|_| no_files(name))?;
    tokio::task::spawn_blocking(move || unpack(&home, target, &verified))
        .await
        .map_err(|_| no_files(name))?
        .map_err(|error| said(error, target, name))
}

/// The running release's verified pack for a computer of `target`'s system called `name`.
pub(super) async fn pack(home: &Path, target: Target, name: &str) -> Result<VerifiedPack, String> {
    let verified = async {
        let pack = manifest::pack_target(target.os, target.cpu).ok_or(PackError::NotShipped)?;
        let home = Home::new(home.to_owned()).map_err(|_| PackError::NoRelease)?;
        let key = fleet::trusted_keys(&home);
        fleet::release_pack(&home, &key, pack, &Fetcher::default()).await
    };
    verified.await.map_err(|error| said(error, target, name))
}

fn no_files(name: &str) -> String {
    format!(
        "Kuvo Code has no files of its own to give {name} yet. Update Kuvo Code here, then try again."
    )
}

/// Why `name` can't be given its files, in words.
fn said(error: PackError, target: Target, name: &str) -> String {
    let system = target.system();
    match error {
        PackError::NoRelease => no_files(name),
        PackError::NotShipped => format!(
            "{name} runs {system}, and this version of Kuvo Code doesn’t come for it yet. Update Kuvo Code here when a newer version is out, then try again."
        ),
        PackError::Unreachable => format!(
            "Kuvo Code needs to download its files for {name} ({system}) and couldn’t. Connect to the internet and try again."
        ),
        PackError::Refused => format!(
            "Kuvo Code’s files for {name} didn’t pass their check, so nothing was copied. Try again, and if it happens again, update Kuvo Code here."
        ),
    }
}

/// The programs of a verified pack, in a private folder of their own while they're copied.
fn unpack(home: &Home, target: Target, verified: &VerifiedPack) -> Result<Programs, PackError> {
    let programs = target.programs();
    let packed: Vec<_> = programs.iter().map(|(packed, ..)| *packed).collect();
    let found = staging::pack_files(&verified.bytes, &packed).map_err(|_| PackError::Refused)?;
    let run = home.run();
    let folder = files::create_private_dirs(&run)
        .and_then(|()| {
            tempfile::Builder::new()
                .prefix(".ssh-add-")
                .tempdir_in(&run)
        })
        .map_err(|_| PackError::NoRelease)?;
    let mut files = Vec::new();
    for ((_, there, required), bytes) in programs.iter().zip(found) {
        match bytes {
            Some(bytes) => {
                let path = folder.path().join(there);
                files::write_secret(&path, &bytes).map_err(|_| PackError::NoRelease)?;
                files.push((*there, path));
            }
            None if *required => return Err(PackError::Refused),
            None => {}
        }
    }
    // (A Windows computer keeps the signed record its pack was checked against.)
    if target.os == "windows" {
        let path = folder.path().join(SIGNED);
        files::write_secret(&path, verified.envelope.as_bytes()).map_err(|_| PackError::NoRelease)?;
        files.push((SIGNED, path));
    }
    Ok(Programs {
        files,
        _unpacked: Some(folder),
    })
}
