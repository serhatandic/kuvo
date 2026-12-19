//! The user's login PATH for newly started coding agents and account probes. Keep the value
//! separate from the process environment: changing that environment while other threads are
//! spawning processes is not safe. Each read starts from the original inherited environment.

use std::{
    ffi::{OsStr, OsString},
    sync::RwLock,
    time::Duration,
};

use kuvo_os::platform::{Account, Environment, Platform, current_login_environment, env_value, join_path};

static OPENCODE_ENV: RwLock<Option<Environment>> = RwLock::new(None);
static PATH: RwLock<Option<OsString>> = RwLock::new(None);
static REFRESH: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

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
                home.join(".grok/bin"), home.join(".claude/local")];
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
}

/// The environment for a new native process, with the last successful shell reading.
pub fn environment() -> Environment {
    let mut env = std::env::vars_os().collect();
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
