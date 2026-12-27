//! The terminal’s own OpenCode.

use super::*;

pub const MINIMUM: &str = "2.2.6";
pub(super) const PACKAGE: &str = "@opencode/cli";

pub(super) fn definition(home: &Path) -> Option<Definition> {
    let managed = rental::executable(home);
    let executable = if kuvo_os::rental::rented(home) && managed.is_file() {
        managed
    } else {
        on_this_computer()?
    };
    Some(Definition {
        name: "OpenCode".into(),
        executable,
        npm_package: Some(PACKAGE.into()),
        native: Some(Native {
            args: vec!["upgrade".into()],
            markers: vec!["/.opencode/bin/".into(), "\\.opencode\\bin\\".into()],
            dist_tag: None,
        }),
        early: None,
    })
}

/// On your PATH, else where its maker's installer puts it. That one adds its folder only to the settings
/// of a shell it knows, and those needn't be the ones a login reads (bash on a Mac).
fn on_this_computer() -> Option<PathBuf> {
    use kuvo_os::platform::{Account, Platform};
    let env = crate::login_path::environment();
    let home = Account::current().and_then(|account| account.home_folder(Platform::current(), &env));
    let folders: Vec<_> = home.ok().map(|home| home.join(".opencode/bin")).into_iter().collect();
    whole::find("opencode", &env, &folders).map(|found| found.path().to_owned())
}

pub(super) fn is_computer(definition: &Definition) -> bool {
    definition.name == "OpenCode"
}

/// The first slice only checks the CLI surface, without starting a server or reading
/// the user's credentials. The complete HTTP/event compatibility proof belongs to slice 2.
pub(super) async fn compatibility(
    executable: &Path,
    version: Option<&str>,
    folder: &Path,
) -> (Option<String>, bool) {
    check_commands(executable, version, folder, None).await
}

pub(super) async fn check_commands(
    executable: &Path,
    version: Option<&str>,
    folder: &Path,
    starting: Option<&CancellationToken>,
) -> (Option<String>, bool) {
    let Some(version) = version else {
        return (
            Some("OpenCode didn’t report a version. Check for updates in Settings › Updates.".into()),
            true,
        );
    };
    if compare_versions(version, MINIMUM).is_lt() {
        return (
            Some(format!(
                "OpenCode {version} is too old. Install version {MINIMUM} or newer from Settings › Updates."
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
            Some("Kuvo couldn’t create a folder to check OpenCode. Check available space and try again.".into()),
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
        let limit = if starting.is_some() {
            Limit::Starting(if command == "serve" { "serve --help" } else { "api --help" })
        } else {
            Limit::Within(Duration::from_secs(5))
        };
        let result = run_until(
            executable,
            &[command.into(), "--help".into()],
            env.clone(),
            Some(scratch.path()),
            limit,
            starting.cloned().unwrap_or_default(),
        )
        .await;
        if result.as_ref().is_none_or(|ran| ran.timed_out) {
            return (
                Some("OpenCode didn’t answer the compatibility check. Try again.".into()),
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
                    "OpenCode is missing compatible commands. Check for updates in Settings › Updates."
                        .into(),
                ),
                false,
            );
        }
    }
    (None, false)
}

#[derive(Debug)]
pub(super) struct IncompatibleApi;

impl std::fmt::Display for IncompatibleApi {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("OpenCode didn’t answer the compatibility check. Check for updates in Settings › Updates.")
    }
}

impl std::error::Error for IncompatibleApi {}

/// Check the v2 HTTP surface on an isolated disposable account before the
/// selected executable gets access to a native database. No credentials or
/// project settings are inherited, and no mutation routes are called.
pub(super) async fn probe_api(executable: &Path, version: &str, home: &Path, cancel: &tokio_util::sync::CancellationToken) -> io::Result<()> {
    use crate::opencode::server::{Record, loopback_serve_args, retire_auxiliary_record};
    use std::net::{TcpListener, Ipv4Addr};
    let folder = home.join("run/agents/opencode-probe");
    files::private_folder(&folder)?;
    let lock_file = folder.join("service.lock");
    let _lock = tokio::task::spawn_blocking(move || kuvo_store::locks::file_lock(&lock_file)).await??;
    let record_file = folder.join("server.json");
    retire_auxiliary_record(home, &record_file, None).await?;
    let scratch = tempfile::tempdir_in(&folder)?;
    let mut env = crate::login_path::environment();
    env.retain(|name, _| ["PATH", "PATHEXT", "SystemRoot", "WINDIR", "COMSPEC"].iter()
        .any(|key| name.eq_ignore_ascii_case(std::ffi::OsStr::new(key))));
    for key in ["XDG_DATA_HOME", "XDG_CONFIG_HOME", "XDG_STATE_HOME", "XDG_CACHE_HOME",
        "HOME", "USERPROFILE", "APPDATA", "LOCALAPPDATA", "TEMP", "TMP", "TMPDIR"] {
        env.insert(key.into(), scratch.path().as_os_str().to_owned());
    }
    let mut secret = [0u8; 24];
    getrandom::fill(&mut secret).map_err(io::Error::other)?;
    let password = hex::encode(secret);
    for key in ["OPENCODE_PASSWORD", "OPENCODE_SERVER_PASSWORD"] {
        env.insert(key.into(), password.clone().into());
    }
    for key in ["OPENCODE_USERNAME", "OPENCODE_SERVER_USERNAME"] {
        env.insert(key.into(), "opencode".into());
    }
    for key in ["OPENCODE_DISABLE_AUTOUPDATE", "OPENCODE_DISABLE_MODELS_FETCH"] {
        env.insert(key.into(), "1".into());
    }
    env.insert("OPENCODE_DB".into(), ":memory:".into());
    env.insert("OPENCODE_CONFIG_CONTENT".into(), r#"{"permission":{"*":"deny"}}"#.into());
    let port = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?.local_addr()?.port();
    let mut spawn = Spawn::new(executable, env);
    spawn.args = loopback_serve_args(port);
    spawn.cwd = Some(scratch.path().to_owned());
    spawn.priority = kuvo_os::process::Priority::Background;
    if cancel.is_cancelled() { return Err(io::ErrorKind::Interrupted.into()); }
    let mut child = spawn.spawn_recoverable(&format!("kuvo-opencode-{password}"))?;
    let record = Record::probe(child.identity(), port, password.clone(), version.to_owned(), executable.to_owned());
    files::write_atomic(&record_file, &serde_json::to_vec(&record)?)?;
    let stalled = crate::moving::startup_stalled(Some(child.identity().clone()));
    let probe = async {
        // The process watchdog covers the whole exchange, including a slow body
        // after the listener has opened. Only an incompatible API is remembered.
        let client = reqwest::Client::builder().no_proxy().redirect(reqwest::redirect::Policy::none())
            .build().map_err(io::Error::other)?;
        let incompatible = || io::Error::new(io::ErrorKind::InvalidData, IncompatibleApi);
        let transport = |error: reqwest::Error| match error.status().map(|s| s.as_u16()) {
            Some(404 | 405) => incompatible(),
            _ if error.is_timeout() => io::Error::new(io::ErrorKind::TimedOut, error),
            _ => io::Error::new(io::ErrorKind::ConnectionReset, error),
        };
        let request = |path: &'static str| {
            let get = client.get(format!("http://127.0.0.1:{port}/{path}"))
                .basic_auth("opencode", Some(&password));
            async move { get.send().await.and_then(reqwest::Response::error_for_status) }
        };
        let read = |reply: reqwest::Response| async move {
            let bytes = reply.bytes().await.map_err(transport)?;
            serde_json::from_slice::<serde_json::Value>(&bytes).map_err(|_| incompatible())
        };
        let first = loop {
            match request("api/session?limit=1").await {
                Ok(response) => break response,
                // OpenCode binds the port before the API is ready. It can
                // already answer 503 while loading the first session store.
                Err(error) if error.is_connect() || error.status() == Some(reqwest::StatusCode::SERVICE_UNAVAILABLE) => {
                    if child.has_exited()? {
                        return Err(io::Error::new(io::ErrorKind::BrokenPipe, error));
                    }
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
                Err(error) => return Err(transport(error)),
            }
        };
        if !read(first).await?["data"].is_array() { return Err(incompatible()); }
        for path in ["api/credential", "api/integration", "api/provider", "api/model"] {
            let answer = read(request(path).await.map_err(transport)?).await?;
            if !answer["data"].is_array() { return Err(incompatible()); }
        }
        let schema = read(request("openapi.json").await.map_err(transport)?).await?;
        for (path, method) in [
            ("/api/experimental/session/import", "post"),
            ("/api/experimental/session/{sessionID}/export", "get")
        ] {
            if !schema["paths"][path][method].is_object() { return Err(incompatible()); }
        }
        let events = request("api/event").await.map_err(transport)?;
        if !events.status().is_success() || !events.headers().get(reqwest::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok()).is_some_and(|value| value.starts_with("text/event-stream")) {
            return Err(incompatible());
        }
        Ok(())
    };
    let result = tokio::select! {
        answer = probe => answer,
        () = cancel.cancelled() => Err(io::ErrorKind::Interrupted.into()),
        () = stalled => Err(io::Error::new(io::ErrorKind::TimedOut, "OpenCode timed out during its compatibility check")),
    };
    tokio::task::spawn_blocking(move || child.stop(Duration::ZERO, |_| {})).await??;
    files::remove_file_synced(&record_file)?;
    result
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

pub async fn install_computer_opencode(home: &Path, cancel: &tokio_util::sync::CancellationToken, told: &super::Told<'_>) -> InstallResult {
    if kuvo_os::rental::rented(home) {
        let Some(result) = cancel.run_until_cancelled(rental::install(home, false)).await else { return InstallResult::default() };
        return InstallResult {
            installed: result.message.is_none(),
            version: result.version,
            message: result.message,
            ran_installer: result.updated,
            ..InstallResult::default()
        };
    }
    let mut result = install(
        crate::accounts::AgentKind::OpenCode,
        Installer::here(crate::accounts::AgentKind::OpenCode).expect("OpenCode has an installer"),
        &home.join("tmp"),
        home,
        cancel,
        told,
        || definition(home).map(|found| found.executable),
    )
    .await;
    if !result.installed {
        return result;
    }
    // (What its installer wrote included, which an install that goes on after a restart still hides.)
    let Some(found) = whole::halves_too(|| definition(home)) else {
        return InstallResult {
            installed: false,
            message: Some("OpenCode isn't on PATH after installation.".into()),
            ..result
        };
    };
    let stamp = file_stamp(&found.executable);
    let value = maintenance(&found, super::Newest::Read, &home.join("run/agents/program-cache")).await;
    result.version = value.installed.or(result.version);
    result.message = value.compatibility;
    if result.version.is_none() {
        whole::unsettle(home, &found.executable);
        return InstallResult::failed("OpenCode", Why::Damaged, Installer::here(crate::accounts::AgentKind::OpenCode).expect("OpenCode has an installer"), "");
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

    result
}

/// The maker publishes the standalone Windows executable in its native npm release.
/// Install it in the user's program directory, with a user-only PATH entry.
#[cfg(windows)]
pub(super) async fn install_windows(home: &Path) -> InstallResult {
    let one = one_at_a_time("OpenCode");
    let _one = one.lock().await;
    let result = async {
        crate::login_path::refresh(home).await;
        if let Some(found) = definition(home) {
            return Ok(found.executable);
        }
        use kuvo_os::platform::{Account, Platform, env_value};
        let env = crate::login_path::environment();
        let account = Account::current()?;
        let user = account.home_folder(Platform::current(), &env)?;
        let bin = user.join(".opencode/bin");
        let path = bin.join("opencode.exe");
        let package = windows_package().ok_or_else(|| io::Error::other("OpenCode has no release for this computer."))?;
        let version = npm_latest(&package, true, None).await.unwrap_or_else(|last| last).ok_or_else(|| io::Error::other("OpenCode's newest release couldn't be checked."))?;
        files::private_folder(&home.join("tmp"))?;
        let scratch = tempfile::tempdir_in(home.join("tmp"))?;
        let downloaded = releases::download(scratch.path(), &home.join("tmp"), &package, &version).await?;
        std::fs::create_dir_all(&bin)?;
        // Do not overwrite a program outside the PATH discovery.
        let half = path.is_file() && !whole::counts("opencode", &path, &env);
        if half || !path.is_file() {
            let mut output = tempfile::NamedTempFile::new_in(&bin)?;
            io::copy(&mut std::fs::File::open(downloaded)?, output.as_file_mut())?;
            output.as_file().sync_all()?;
            if half { output.persist(&path) } else { output.persist_noclobber(&path) }.map_err(|error| error.error)?;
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
        definition(home).map(|found| found.executable).ok_or_else(|| io::Error::other("OpenCode isn't on PATH after installation."))
    }.await;
    match result {
        // The caller reads the version as part of the compatibility check.
        Ok(_) => InstallResult { installed: true, ..InstallResult::default() },
        Err(error) => match Why::of(&error) {
            Some(why) => InstallResult::failed("OpenCode", why, Installer::WindowsOpenCode, &error.to_string()),
            None => InstallResult { message: Some(error.to_string()), ..InstallResult::default() },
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
