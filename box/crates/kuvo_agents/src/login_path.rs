//! The user's login PATH for newly started coding agents and account probes. Keep the value
//! separate from the process environment: changing that environment while other threads are
//! spawning processes is not safe. Each read starts from the original inherited environment.

use std::{
    ffi::{OsStr, OsString},
    sync::RwLock,
    time::Duration,
};

use kuvo_os::platform::{Account, Environment, Platform, env_value, join_path, login_environment};

static PATH: RwLock<Option<OsString>> = RwLock::new(None);
static REFRESH: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Read the shell before starting the resident's agents, and when Accounts is refreshed.
pub async fn refresh(box_home: &std::path::Path) {
    let _reading = REFRESH.lock().await;
    let bin = box_home.join("bin");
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
        let found = login_environment(
            &account,
            &env,
            Duration::from_secs(2),
            Duration::from_secs(1),
        )
        .ok()??;
        let path = env_value(platform, &found, "PATH")?;
        // Kuvo's own scripts (such as kuvo-wake) stay ahead of the shell's commands.
        Some(join_path(platform, [bin.as_os_str(), path]))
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
