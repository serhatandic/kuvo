//! The user's login PATH for newly started coding agents and account probes. Keep the value
//! separate from the process environment: changing that environment while other threads are
//! spawning processes is not safe. Each read starts from the original inherited environment.

use std::{
    ffi::{OsStr, OsString},
    path::{Path, PathBuf},
    sync::{
        RwLock,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use crate::opencode::from_agents;
use kuvo_os::platform::{Account, Environment, Platform, current_login_environment, env_value, join_path};

static OPENCODE_ENV: RwLock<Option<Environment>> = RwLock::new(None);
static PATH: RwLock<Option<OsString>> = RwLock::new(None);
/// The Kuvo home whose `opencode` the agents get (`opencode::from_agents`).
static HOME: RwLock<Option<PathBuf>> = RwLock::new(None);
static REFRESH: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
/// One task at a time puts the agents' `kuvo-wake` in its place, once it couldn't be at first.
static WAKE_TRIED_AGAIN: AtomicBool = AtomicBool::new(false);

/// Read the shell before starting the resident's agents, and when Accounts is refreshed.
pub async fn refresh(box_home: &std::path::Path) {
    let _reading = REFRESH.lock().await;
    let bin = box_home.join("bin");
    // A login profile can put the image's programs first again on resume.
    let rental = kuvo_os::rental::rented(box_home);
    let tools = box_home.join("tools/opencode");
    let path = tokio::task::spawn_blocking(move || {
        let platform = Platform::current();
        let env: Environment = std::env::vars_os().collect();
        let account = Account::current().ok()?;
        let home = account.home_folder(platform, &env).ok()?;
        // A disposable home must never run the real user's login profile (some shells reset
        // HOME themselves). A fixture can instead supply its own shell inside that home.
        if home != account.home
            && !env_value(platform, &env, "SHELL")
                .is_some_and(|shell| std::path::Path::new(shell).starts_with(&home))
        {
            return None;
        }
        let found = current_login_environment(
            &account, &env, Duration::from_secs(2), Duration::from_secs(1)
        ).ok()??;
        let path = found.get(OsStr::new("PATH"))?.clone();
        let captured = found.into_iter().filter(|(name, _)| {
            ["XDG_DATA_HOME", "XDG_CONFIG_HOME", "XDG_STATE_HOME", "OPENCODE_DB",
             "OPENCODE_CONFIG", "OPENCODE_CONFIG_DIR"].iter()
                .any(|key| name.eq_ignore_ascii_case(key))
        }).collect();
        *OPENCODE_ENV.write().unwrap_or_else(|p| p.into_inner()) = Some(captured);
        // Kuvo's own scripts (such as kuvo-wake) stay ahead of the shell's commands.
        if rental {
            let owned = [tools, home.join(".local/bin"), home.join(".codex/bin"),
                home.join(".claude/local")];
            return Some(join_path(platform, std::iter::once(bin.as_os_str())
                .chain(owned.iter().map(|dir| dir.as_os_str()))
                .chain(std::iter::once(path.as_os_str()))));
        }
        Some(join_path(platform, [bin.as_os_str(), path.as_os_str()]))
    })
    .await
    .ok()
    .flatten();
    if let Some(path) = path {
        *PATH.write().unwrap_or_else(|poison| poison.into_inner()) = Some(path);
    }
    let home = box_home.to_owned();
    *HOME.write().unwrap_or_else(|poison| poison.into_inner()) = Some(home.clone());
    let _ = tokio::task::spawn_blocking(move || {
        if let Err(error) = from_agents::keep(&home, crate::program_updates::opencode_definition(&home).is_some()) {
            eprintln!("The agents' opencode command couldn't be kept: {error}");
        }
    }).await;
    if cfg!(windows) && !WAKE_TRIED_AGAIN.load(Ordering::Acquire) && let Err(error) = keep_wake(box_home).await {
        // (Another program, like a virus scanner, holds the one before. Nothing waits for it: that one
        // speaks to this version too, which reads the words.)
        eprintln!("The agents' kuvo-wake is still the one before, and is tried again: {error}");
        WAKE_TRIED_AGAIN.store(true, Ordering::Release);
        let home = box_home.to_owned();
        tokio::spawn(async move {
            while keep_wake(&home).await.is_err() {
                tokio::time::sleep(Duration::from_secs(10)).await;
            }
            eprintln!("The agents' kuvo-wake is this version's now.");
            WAKE_TRIED_AGAIN.store(false, Ordering::Release);
        });
    }
}

async fn keep_wake(home: &Path) -> std::io::Result<()> {
    let home = home.to_owned();
    tokio::task::spawn_blocking(move || from_agents::keep_wake(&home)).await?
}

/// The environment an agent starts with: the shell's, and its PATH as agents have it.
pub fn agent_environment() -> Environment {
    let mut env = environment();
    // (The person's own folders for OpenCode, as `KUVO_OWN_<name>` keeps what the launcher found.)
    if let Some(captured) = OPENCODE_ENV.read().unwrap_or_else(|poison| poison.into_inner()).as_ref() {
        for (name, value) in captured {
            if cfg!(windows) && name.to_string_lossy().starts_with("XDG_") {
                continue;
            }
            env.insert(format!("KUVO_OWN_{}", name.to_string_lossy()).into(), value.clone());
        }
    }
    for_agent(&mut env);
    env
}

/// Give `env` the PATH agents have: Kuvo's `opencode` for them before the person's.
pub fn for_agent(env: &mut Environment) {
    #[cfg(windows)]
    kuvo_os::git::long_paths(env);
    let home = HOME.read().unwrap_or_else(|poison| poison.into_inner()).clone();
    if let Some(home) = home {
        let path = from_agents::first(&home, env_value(Platform::current(), env, "PATH").unwrap_or_default());
        env.retain(|name, _| !name.eq_ignore_ascii_case(OsStr::new("PATH")));
        env.insert("PATH".into(), path);
    }
}

/// The PATH for an agent whose shell reads the person's profile after it got its environment, to
/// be set again after that. None where the order doesn't matter: there's no OpenCode.
#[cfg(unix)]
pub(crate) fn agent_path() -> Option<String> {
    let home = HOME.read().unwrap_or_else(|poison| poison.into_inner()).clone()?;
    // (Only with the shell's own PATH read: the box's alone may lack the person's folders.)
    let path = PATH.read().unwrap_or_else(|poison| poison.into_inner()).clone()?;
    from_agents::folder(&home).join("opencode").is_file()
        .then(|| from_agents::first(&home, &path).into_string().ok())?
}

/// The person's shell for a command an agent gave Kuvo to run.
pub fn agent_shell(mut env: Environment, folder: &std::path::Path, source: &str) -> std::io::Result<kuvo_os::process::Spawn> {
    for_agent(&mut env);
    #[cfg(unix)]
    if let Some(home) = HOME.read().unwrap_or_else(|poison| poison.into_inner()).as_ref() {
        let shell = env.get(OsStr::new("SHELL")).cloned().unwrap_or_else(|| "/bin/sh".into());
        return kuvo_os::platform::user_shell_spawn(env, folder, &from_agents::ahead(home, &shell, source));
    }
    kuvo_os::platform::user_shell_spawn(env, folder, source)
}

/// The environment for a new native process, with the last successful shell reading.
pub fn environment() -> Environment {
    let mut env: Environment = std::env::vars_os().collect();
    // (A box can be started from an agent's shell. Its own programs are the person's.)
    if let Some(path) = env_value(Platform::current(), &env, "PATH").map(from_agents::without) {
        env.retain(|name, _| !name.eq_ignore_ascii_case(OsStr::new("PATH")));
        env.insert("PATH".into(), path);
    }
    apply(&mut env);
    env
}

/// Apply the current PATH to an existing agent's launch environment without losing its other
/// settings. OpenCode's own executable is absolute, but the commands it runs use this PATH.
pub fn apply(env: &mut Environment) {
    if let Some(path) = PATH
        .read()
        .unwrap_or_else(|poison| poison.into_inner())
        .as_ref()
    {
        env.retain(|name, _| !name.eq_ignore_ascii_case(OsStr::new("PATH")));
        env.insert("PATH".into(), path.clone());
    }
}

/// Native XDG and OpenCode overrides from the login shell, combined with the
/// launch environment. Do not import unrelated login-shell sign-ins.
pub fn opencode_environment(mut inherited: Environment) -> Environment {
    if let Some(captured) = OPENCODE_ENV.read().unwrap_or_else(|p| p.into_inner()).as_ref() {
        for (name, value) in captured {
            // Shell profiles may supply overrides; absent keys retain the
            // inherited/saved native path because shell capture is deliberately
            // scrubbed of non-essential variables.
            #[cfg(windows)]
            if name.to_string_lossy().starts_with("XDG_") {
                continue; // inherited keeper XDG values already have their saved path.
            }
            inherited.retain(|key, _| !key.eq_ignore_ascii_case(name)
                && !key.eq_ignore_ascii_case(&format!("KUVO_OWN_{}", name.to_string_lossy())));
            inherited.insert(name.clone(), value.clone());
        }
    }
    apply(&mut inherited);
    inherited
}
