//! The terminal's own OpenCode. Maintenance is separate from the private conversation
//! server until the shared store and migration slices are ready.

use super::*;

/// Slice 1 rollout switch. False restores the previous private-program Accounts/install
/// path. Neither setting changes the private server's executable or data paths.
pub const COMPUTER_OPENCODE_MAINTENANCE: bool = true;
pub const MINIMUM: &str = "2.2.6";
const PACKAGE: &str = "@opencode/cli";
pub const OPENCODE_INSTALL: &str = if cfg!(windows) {
    "Install OpenCode"
} else {
    "curl -fsSL https://opencode.ai/v2/install | bash"
};

pub(super) fn definition() -> Option<Definition> {
    Some(Definition {
        name: "OpenCode".into(),
        executable: which("opencode")?,
        npm_package: Some(PACKAGE.into()),
        native: Some(Native {
            args: vec!["upgrade".into()],
            markers: vec!["/.opencode/bin/".into(), "\\.opencode\\bin\\".into()],
            dist_tag: None,
        }),
        release_root: None,
    })
}

pub(super) fn is_computer(definition: &Definition) -> bool {
    definition.name == "OpenCode" && definition.release_root.is_none()
}

/// The first slice only checks the CLI surface, without starting a server or reading
/// the user's credentials. The complete HTTP/event compatibility proof belongs to slice 2.
pub(super) async fn compatibility(
    executable: &Path,
    version: Option<&str>,
    folder: &Path,
) -> (Option<String>, bool) {
    let Some(version) = version else {
        return (
            Some("OpenCode didn't report a version. Update OpenCode.".into()),
            true,
        );
    };
    if compare_versions(version, MINIMUM).is_lt() {
        return (
            Some(format!(
                "OpenCode {MINIMUM} or newer is required. Update OpenCode."
            )),
            false,
        );
    }
    // Even help commands run in disposable paths, never the native store.
    let scratch = (|| -> io::Result<tempfile::TempDir> {
        files::private_folder(folder)?;
        tempfile::tempdir_in(folder)
    })()
    .ok();
    let Some(scratch) = scratch else {
        return (
            Some("OpenCode's compatibility couldn't be checked.".into()),
            true,
        );
    };
    let mut env = crate::login_path::environment();
    // Do not let native config, DB or sign-in overrides leak into the check.
    env.retain(|name, _| {
        ["PATH", "PATHEXT", "SystemRoot", "WINDIR", "COMSPEC"]
            .iter()
            .any(|key| name.eq_ignore_ascii_case(std::ffi::OsStr::new(key)))
    });
    for key in [
        "XDG_DATA_HOME",
        "XDG_CONFIG_HOME",
        "XDG_STATE_HOME",
        "XDG_CACHE_HOME",
        "HOME",
        "USERPROFILE",
        "APPDATA",
        "LOCALAPPDATA",
        "TEMP",
        "TMP",
        "TMPDIR",
    ] {
        env.insert(key.into(), scratch.path().as_os_str().to_owned());
    }
    env.insert("OPENCODE_DB".into(), ":memory:".into());
    for command in ["serve", "api"] {
        let result = run_in(
            executable,
            &[command.into(), "--help".into()],
            env.clone(),
            Some(scratch.path()),
            Duration::from_secs(5),
        )
        .await;
        if result.as_ref().is_none_or(|ran| ran.timed_out) {
            return (
                Some("OpenCode's compatibility couldn't be checked just now.".into()),
                true,
            );
        }
        if !result.is_some_and(|ran| {
            let text = format!("{} {}", ran.stdout, ran.stderr);
            ran.success
                && match command {
                    "serve" => text.contains("--hostname") && text.contains("--port"),
                    _ => text.contains("GET") || text.to_ascii_lowercase().contains("operation"),
                }
        }) {
            return (
                Some(
                    "OpenCode doesn't provide the compatible command interface. Update OpenCode."
                        .into(),
                ),
                false,
            );
        }
    }
    (None, false)
}

pub(super) fn upgrade_from_v1(
    definition: &Definition,
    installed: Option<&str>,
    mut updater: Updater,
) -> Updater {
    if installed.is_some_and(|version| compare_versions(version, "2.0.0").is_lt())
        && updater
            .command
            .as_ref()
            .is_some_and(|command| command.get(1).is_some_and(|arg| arg == "upgrade"))
    {
        updater.command = Some(vec![
            definition.executable.to_string_lossy().into_owned(),
            "upgrade".into(),
            "--major".into(),
        ]);
        updater.shown = Some("opencode upgrade --major".into());
    }
    updater
}

pub async fn install_computer_opencode(home: &Path) -> InstallResult {
    #[cfg(unix)]
    let mut result = install(
        "OpenCode",
        OPENCODE_INSTALL,
        &home.join("tmp"),
        home,
        || definition().map(|found| found.executable),
    )
    .await;
    #[cfg(windows)]
    let mut result = install_windows(home).await;
    if !result.installed {
        return result;
    }
    let Some(found) = definition() else {
        return InstallResult {
            installed: false,
            message: Some("OpenCode isn't on PATH after installation.".into()),
            ..result
        };
    };
    let stamp = file_stamp(&found.executable);
    let value = maintenance(&found, true, &home.join("run/agents/program-cache")).await;
    result.version = value.installed;
    result.message = value.compatibility;
    if result.version.is_none() {
        result.installed = false;
        return result;
    }
    if result.message.is_none() {
        let root = home.to_owned();
        let staged = tokio::task::spawn_blocking(move || {
            let stamp = stamp.ok_or_else(|| io::Error::other("OpenCode disappeared."))?;
            store::stage_checked(
                &root,
                "opencode",
                &found.executable,
                found.npm_package.as_deref(),
                &stamp,
            )
        })
        .await;
        if !matches!(staged, Ok(Ok(_))) {
            result.message =
                Some("OpenCode is installed, but Kuvo couldn't prepare its program.".into());
        }
    }

    // Keep the current conversation runtime usable until history and credentials
    // can move together. Use exactly the existing private provisioning path.
    if kuvo_store::home::opencode_executable(home).is_none() {
        let private = super::install_opencode(home).await;
        if !private.installed {
            return InstallResult {
                installed: false,
                version: result.version,
                message: private.message,
            };
        }
    }
    result
}

/// The maker publishes the standalone Windows executable in its native npm release.
/// Install it in the user's program directory, with a user-only PATH entry.
#[cfg(windows)]
async fn install_windows(home: &Path) -> InstallResult {
    let one = one_at_a_time("OpenCode");
    let _one = one.lock().await;
    let result = async {
        crate::login_path::refresh(home).await;
        if let Some(found) = definition() {
            return Ok(found.executable);
        }
        use kuvo_os::platform::{Account, Platform, env_value};
        let env = crate::login_path::environment();
        let account = Account::current()?;
        let user = account.home_folder(Platform::current(), &env)?;
        let bin = user.join(".opencode/bin");
        let path = bin.join("opencode.exe");
        let package = windows_package().ok_or_else(|| io::Error::other("OpenCode has no release for this computer."))?;
        let version = npm_latest(&package, true, None).await.ok_or_else(|| io::Error::other("OpenCode's newest release couldn't be checked."))?;
        files::private_folder(&home.join("tmp"))?;
        let scratch = tempfile::tempdir_in(home.join("tmp"))?;
        let downloaded = releases::download(scratch.path(), &package, &version).await?;
        std::fs::create_dir_all(&bin)?;
        // Do not overwrite a program outside the PATH discovery.
        if !path.is_file() {
            let mut output = tempfile::NamedTempFile::new_in(&bin)?;
            io::copy(&mut std::fs::File::open(downloaded)?, output.as_file_mut())?;
            output.as_file().sync_all()?;
            output.persist_noclobber(&path).map_err(|error| error.error)?;
        }
        if !env_value(Platform::current(), &env, "PATH").is_some_and(|paths| std::env::split_paths(paths).any(|dir| dir == bin)) {
            // Never change the real user's registry while running with an isolated home.
            if user != account.home {
                return Err(io::Error::other("OpenCode's program directory isn't on the test user's PATH."));
            }
            let set_path = r#"$p = [Environment]::GetEnvironmentVariable('Path','User'); $b = Join-Path $env:USERPROFILE '.opencode\bin'; if (($p -split ';') -notcontains $b) { [Environment]::SetEnvironmentVariable('Path', (($p + ';' + $b).Trim(';')), 'User') }"#;
            let ran = run(Path::new("powershell.exe"), &["-NoProfile".into(), "-NonInteractive".into(), "-Command".into(), set_path.into()], &[], None, Duration::from_secs(15)).await;
            if !ran.is_some_and(|ran| ran.success) {
                return Err(io::Error::other("Couldn't add OpenCode to the user's PATH."));
            }
        }
        crate::login_path::refresh(home).await;
        definition().map(|found| found.executable).ok_or_else(|| io::Error::other("OpenCode isn't on PATH after installation."))
    }.await;
    match result {
        Ok(executable) => InstallResult {
            installed: true,
            version: installed_version(&executable).await,
            message: None,
        },
        Err(error) => InstallResult {
            installed: false,
            version: None,
            message: Some(error.to_string()),
        },
    }
}

/// Windows npm globals have their shims next to node_modules, not under lib/.
pub(super) fn windows_npm_prefix(definition: &Definition, package: &str) -> Option<String> {
    if !cfg!(windows)
        || !is_computer(definition)
        || !definition
            .executable
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("cmd"))
    {
        return None;
    }
    let prefix = definition.executable.parent()?;
    let mut contents = String::new();
    std::fs::File::open(&definition.executable)
        .ok()?
        .take(8192)
        .read_to_string(&mut contents)
        .ok()?;
    if !contents.replace('\\', "/").contains(package)
        || !prefix
            .join("node_modules")
            .join(package)
            .join("package.json")
            .is_file()
    {
        return None;
    }
    prefix.to_str().map(str::to_owned)
}

/// The npm shim may be unchanged across package updates. Observe the native target
/// (or v1 package manifest) as part of the same cached executable identity.
pub(super) fn windows_shim_target(executable: &Path) -> Option<PathBuf> {
    if !cfg!(windows)
        || !executable
            .file_stem()
            .is_some_and(|stem| stem.eq_ignore_ascii_case("opencode"))
        || !executable
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("cmd"))
    {
        return None;
    }
    let prefix = executable.parent()?;
    let native = prefix
        .join("node_modules")
        .join(PACKAGE)
        .join("bin/opencode.exe");
    let legacy = prefix.join("node_modules/opencode-ai/package.json");
    [native, legacy].into_iter().find(|file| file.is_file())
}

#[cfg(windows)]
fn windows_package() -> Option<String> {
    #[cfg(target_arch = "x86_64")]
    if !std::arch::is_x86_feature_detected!("avx2") {
        return Some("@opencode/cli-windows-x64-baseline".into());
    }
    releases::opencode_package()
}
