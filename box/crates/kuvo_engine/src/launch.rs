//! The pinned OpenCode: where its program is, and the environment it runs in (the computer's one
//! server is started with them, `kuvo_agents::opencode::Server`).

use std::{ffi::OsString, fs, io, path::{Path, PathBuf}};

use kuvo_os::platform::{Environment, Platform, env_value, join_path};
use serde::Deserialize;

const ENGINE_EXE: &str = if cfg!(windows) {
    "opencode.exe"
} else {
    "opencode"
};

#[derive(Deserialize)]
struct Pin {
    version: String,
}

pub fn pinned_version() -> String {
    serde_json::from_str::<Pin>(include_str!("../../../src/shared/engine-pin.json"))
        .expect("checked-in engine pin")
        .version
}

pub(crate) fn executable(home: &Path, version: &str) -> PathBuf {
    home.join("engine").join(version).join(ENGINE_EXE)
}

/// The pinned OpenCode as the box runs it: its program, and its environment without Kuvo Code's
/// tools (its server is given those).
pub fn agent_program(home: &Path, env: Environment) -> io::Result<(PathBuf, Environment)> {
    let mut env = environment(home, env)?;
    env.retain(|name, _| !name.to_string_lossy().eq_ignore_ascii_case("OPENCODE_CONFIG_CONTENT"));
    Ok((executable(home, &pinned_version()), env))
}

fn environment(home: &Path, mut env: Environment) -> io::Result<Environment> {
    let platform = Platform::current();
    if cfg!(windows) {
        // Cmd includes per-drive working directories as entries such as "=C:".
        // OpenCode and its workspace already start from absolute paths.
        env.retain(|name, _| !name.as_encoded_bytes().starts_with(b"="));
    }
    let mut set = |key: &str, value: OsString| {
        if cfg!(windows) {
            env.retain(|name, _| !name.to_string_lossy().eq_ignore_ascii_case(key));
        }
        env.insert(key.into(), value);
    };
    for (key, sub) in [
        ("XDG_DATA_HOME", "data"),
        ("XDG_CONFIG_HOME", "config"),
        ("XDG_STATE_HOME", "state"),
        ("XDG_CACHE_HOME", "cache"),
        ("TMPDIR", "tmp"),
        ("TEMP", "tmp"),
        ("TMP", "tmp"),
        ("npm_config_cache", "cache/npm"),
        ("BUN_INSTALL", "cache/bun"),
        ("KUVO_INTEGRATIONS", "integrations"),
        ("KUVO_BOTS", "bots"),
        ("KUVO_WAKES", "wakes"),
    ] {
        let destination = home.join(sub);
        fs::create_dir_all(&destination)?;
        set(key, destination.into_os_string());
    }
    fs::create_dir_all(home.join("workspace"))?;
    set("KUVO_HOME", home.as_os_str().to_owned());
    set("OPENCODE_CLIENT", "desktop".into());

    let mac = fs::read_to_string(home.join("box/kind")).is_ok_and(|kind| kind.trim() == "mac");
    if !mac {
        for candidate in ["box/opencode.json", "keys/settings.json"] {
            let settings = home.join(candidate);
            if settings.is_file() {
                set("OPENCODE_CONFIG", settings.into_os_string());
                break;
            }
        }
    }

    let bin = home.join("bin");
    let path = join_path(
        platform,
        std::iter::once(bin.as_os_str()).chain(env_value(platform, &env, "PATH")),
    );
    env.retain(|name, _| {
        ![
            "BUN_BE_BUN",
            "BUN_RUNTIME_TRANSPILER_CACHE_PATH",
            "KUVO_AGENTS_PASSWORD",
            "PATH",
        ]
        .iter()
        .any(|key| name.to_string_lossy().eq_ignore_ascii_case(key))
    });
    env.insert("PATH".into(), path);
    Ok(env)
}
