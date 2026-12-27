//! A rental can inherit a system OpenCode that its unprivileged account
//! cannot replace. Keep one native program in the rental's own tools folder.
//! Accounts, the updater and the launch gate all resolve that same file.
use super::*;

pub(super) fn executable(home: &Path) -> PathBuf {
    home.join("tools/opencode").join(if cfg!(windows) {
        "opencode.exe"
    } else {
        "opencode"
    })
}

pub(crate) fn needs_install(home: &Path, version: Option<&str>) -> bool {
    !executable(home).is_file() || too_old(version)
}

fn too_old(version: Option<&str>) -> bool {
    version.is_none_or(|version| compare_versions(version, opencode::MINIMUM).is_lt())
}

pub(super) async fn install(home: &Path, update: bool) -> UpdateResult {
    let one = one_at_a_time("OpenCode");
    let _one = one.lock().await;
    let Ok(_permit) = kuvo_os::rental::enter_quiet() else {
        return UpdateResult::failed(
            "The sandbox can’t run programs right now. Check its status in Computers and try again.",
        );
    };
    let before = match opencode_definition(home) {
        Some(found) => {
            match kept_installed_version(&found.executable, &home.join("run/agents/program-cache"))
            {
                Some(version) => Some(version),
                None => installed_version(&found.executable).await,
            }
        }
        None => None,
    };
    let path = executable(home);
    let managed = path.is_file();
    if !update && managed && !too_old(before.as_deref()) {
        return UpdateResult {
            version: before,
            ..Default::default()
        };
    }
    let Some(package) = releases::opencode_package() else {
        return UpdateResult::failed(
            "OpenCode has no release for this computer. Choose another coding agent in Accounts.",
        );
    };
    // Use the same release channel as Accounts. If the lookup fails
    // during initial setup we can still request the known minimum directly.
    let latest = npm_latest(opencode::PACKAGE, true, None).await.unwrap_or_else(|last| last);
    let target = match latest.filter(|version| !too_old(Some(version))) {
        Some(version) => version,
        None if !managed || too_old(before.as_deref()) => opencode::MINIMUM.to_owned(),
        None => {
            return UpdateResult {
                version: before,
                ..UpdateResult::failed(
                    "Kuvo couldn’t find a compatible OpenCode release. Try again later.",
                )
            };
        }
    };
    if managed
        && before
            .as_ref()
            .is_some_and(|old| compare_versions(old, &target).is_gt())
    {
        return UpdateResult {
            version: before,
            ..UpdateResult::failed(
                "The available OpenCode release is older than the installed one. Try again later.",
            )
        };
    }
    if managed && before.as_ref() == Some(&target) {
        // An update requested for a failed compatibility check must not
        // report success merely because the version number is current.
        if prepare_computer_opencode(home).await.is_err() {
            return UpdateResult {
                version: before,
                target: Some(target),
                ..UpdateResult::failed(
                    "The latest OpenCode didn’t pass its startup check. Choose another coding agent in Accounts or check for updates later.",
                )
            };
        }
        return UpdateResult {
            version: before,
            target: Some(target),
            ..Default::default()
        };
    }
    let bin = path.parent().unwrap();
    let prepare = async {
        files::private_folder(bin)?;
        let scratch = tempfile::tempdir_in(bin)?;
        let downloaded = releases::download(scratch.path(), &home.join("tmp"), &package, &target).await?;
        let (problem, _) =
            opencode::compatibility(&downloaded, Some(&target), scratch.path()).await;
        if problem.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Incompatible OpenCode commands",
            ));
        }
        // Publish only the checked executable, without changing the image or
        // disturbing a running server's staged copy.
        std::fs::rename(downloaded, &path)
    };
    if let Err(error) = prepare.await {
        let reason = match error.kind() {
            io::ErrorKind::PermissionDenied => {
                "Kuvo couldn’t save OpenCode. Check write access to the sandbox’s Kuvo folder and try again."
            }
            io::ErrorKind::StorageFull => {
                "The sandbox has no room for OpenCode. Free some space and try again."
            }
            io::ErrorKind::InvalidData => {
                "Kuvo couldn’t verify this OpenCode release. Try again later."
            }
            _ if error.get_ref().is_some_and(|source| {
                source
                    .downcast_ref::<reqwest::Error>()
                    .is_some_and(|error| !error.is_decode())
            }) =>
            {
                "Kuvo couldn’t download the OpenCode update. Check the sandbox’s connection and try again."
            }
            _ => "Kuvo couldn’t prepare the OpenCode release. Try again later.",
        };
        return UpdateResult {
            version: before,
            target: Some(target),
            ..UpdateResult::failed(reason)
        };
    }
    UpdateResult {
        updated: true,
        version: Some(target.clone()),
        target: Some(target),
        ..Default::default()
    }
}
