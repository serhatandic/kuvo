//! The programs another computer is given: this computer's own when it runs
//! the same system, otherwise those in the running release's pack for its system.

use std::path::{Path, PathBuf};

use kuvo_keeper::{
    fleet::{self, Fetcher, PackError},
    manifest, staging,
};
use kuvo_store::{files, home::Home};

use super::Target;

/// The program files to copy, each with the name it gets on the other computer.
pub(super) struct Programs {
    pub(super) files: Vec<(&'static str, PathBuf)>,
    _unpacked: Option<tempfile::TempDir>,
}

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
        match [name, there]
            .map(|name| bin.join(name))
            .into_iter()
            .find(|path| path.is_file())
        {
            Some(path) => files.push((*there, path)),
            None if *required => return None,
            None => {}
        }
    }
    Some(Programs {
        files,
        _unpacked: None,
    })
}

/// The programs for a computer of `target`'s system called `name`.
pub(super) async fn find(home: &Path, target: Target, name: &str) -> Result<Programs, String> {
    let no_files = || {
        format!(
            "Kuvo Code has no files of its own to give {name} yet. Update Kuvo Code here, then try again."
        )
    };
    if target == Target::local() {
        return own(home, target).ok_or_else(no_files);
    }
    let system = target.system();
    let not_shipped = || {
        format!(
            "{name} runs {system}, and this version of Kuvo Code doesn’t come for it yet. Update Kuvo Code here when a newer version is out, then try again."
        )
    };
    let unpacked = async {
        let pack = manifest::pack_target(target.os, target.cpu).ok_or(PackError::NotShipped)?;
        let home = Home::new(home.to_owned()).map_err(|_| PackError::NoRelease)?;
        let key = fleet::trusted_key(&home);
        let pack = fleet::release_pack(&home, &key, pack, &Fetcher::default()).await?;
        tokio::task::spawn_blocking(move || unpack(&home, target, &pack.bytes))
            .await
            .map_err(|_| PackError::NoRelease)?
    };
    unpacked.await.map_err(|error| match error {
        PackError::NoRelease => no_files(),
        PackError::NotShipped => not_shipped(),
        PackError::Unreachable => format!("Kuvo Code needs to download its files for {name} ({system}) and couldn’t. Connect to the internet and try again."),
        PackError::Refused => format!("Kuvo Code’s files for {name} didn’t pass their check, so nothing was copied. Try again, and if it happens again, update Kuvo Code here."),
    })
}

/// The programs of a verified pack, in a private folder of their own while they're copied.
fn unpack(home: &Home, target: Target, bytes: &[u8]) -> Result<Programs, PackError> {
    let programs = target.programs();
    let packed: Vec<_> = programs.iter().map(|(packed, ..)| *packed).collect();
    let found = staging::pack_files(bytes, &packed).map_err(|_| PackError::Refused)?;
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
    Ok(Programs {
        files,
        _unpacked: Some(folder),
    })
}
