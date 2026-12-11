//! OpenCode database and launch paths.

use std::{ffi::OsString, fs, io, path::{Path, PathBuf}};
use kuvo_os::platform::{Environment, Platform, env_value, join_path};

/// Native OpenCode paths (including its state, which owns the cross-process
/// OAuth refresh locks), with Kuvo-contained cache and temporary files.
pub fn native_sign_in_environment(home: &Path, inherited: Environment) -> io::Result<Environment> {
    let platform = Platform::current();
    let account = kuvo_os::platform::Account::current()?.home_folder(platform, &inherited)?;
    let data = native_xdg(home, &account, &inherited, "DATA", ".local/share")?;
    let config = native_xdg(home, &account, &inherited, "CONFIG", ".config")?;
    let state = native_xdg(home, &account, &inherited, "STATE", ".local/state")?;
    let db = env_value(platform, &inherited, "OPENCODE_DB")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from);
    // Both supported releases resolve a relative database name inside
    // XDG_DATA_HOME/opencode, not the launching process's working directory.
    let resolved = db
        .as_ref()
        .map_or_else(|| data.join("opencode.db"), |db| data.join(db));
    if db.as_deref() == Some(Path::new(":memory:"))
        || resolved
            .components()
            .any(|part| matches!(part, std::path::Component::ParentDir))
        || inside_private_home(&resolved, home)
        || inside_private_home(&resolved, &account.join(".kuvo-code"))
        || inside_private_home(&data, home)
        || inside_private_home(&config, home)
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "OpenCode needs a persistent native database.",
        ));
    }
    let mut overrides = Vec::new();
    for key in ["OPENCODE_CONFIG", "OPENCODE_CONFIG_DIR"] {
        if let Some(path) = env_value(platform, &inherited, key)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
        {
            if !path.is_absolute()
                || inside_private_home(&path, home)
                || inside_private_home(&path, &account.join(".kuvo-code"))
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "OpenCode's configuration override must be absolute.",
                ));
            }
            overrides.push((key, path));
        }
    }
    let mut env = private_environment(home, inherited)?;
    env.retain(|name, _| {
        ![
            "XDG_DATA_HOME",
            "XDG_CONFIG_HOME",
            "XDG_STATE_HOME",
            "OPENCODE_CONFIG_CONTENT",
            "OPENCODE_DB",
            "OPENCODE_CONFIG",
            "OPENCODE_CONFIG_DIR",
        ]
        .iter()
        .any(|key| name.eq_ignore_ascii_case(std::ffi::OsStr::new(key)))
    });
    env.insert(
        "XDG_DATA_HOME".into(),
        data.parent().expect("data root").into(),
    );
    env.insert(
        "XDG_CONFIG_HOME".into(),
        config.parent().expect("config root").into(),
    );
    env.insert("XDG_STATE_HOME".into(), state.parent().expect("state root").into());
    if let Some(db) = db {
        env.insert("OPENCODE_DB".into(), db.into_os_string());
    }
    for (key, path) in overrides {
        env.insert(key.into(), path.into_os_string());
    }
    Ok(env)
}

fn native_xdg(
    home: &Path,
    account: &Path,
    env: &Environment,
    kind: &str,
    fallback: &str,
) -> io::Result<PathBuf> {
    let platform = Platform::current();
    let saved = env_value(platform, env, &format!("KUVO_OWN_XDG_{kind}_HOME"));
    let inherited = env_value(platform, env, &format!("XDG_{kind}_HOME"));
    let contained = |path: &Path| {
        inside_private_home(path, home) || inside_private_home(path, &account.join(".kuvo-code"))
    };
    let candidate = match saved {
        Some(value) => (!value.is_empty()).then(|| PathBuf::from(value)),
        // COMPAT(2027-03-11): Older keepers didn't save the original XDG values. Their contained
        // inherited paths aren't the user's intended native store.
        // Goes when supported upgrades, restores and rollbacks no longer need the old records.
        None => inherited
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .filter(|path| !contained(path)),
    };
    let root = candidate.unwrap_or_else(|| account.join(fallback));
    if !root.is_absolute()
        || contained(&root)
        || root
            .components()
            .any(|part| matches!(part, std::path::Component::ParentDir))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "OpenCode's native data or configuration path is invalid.",
        ));
    }
    Ok(root.join("opencode"))
}

/// Check existing ancestors too, so a native data override pointing through a
/// symlink into Kuvo doesn't silently turn the sign-in service into a second
/// writer of the private database.
fn inside_private_home(path: &Path, home: &Path) -> bool {
    let canonical_home = fs::canonicalize(home).unwrap_or_else(|_| home.to_owned());
    path.starts_with(home)
        || path
            .ancestors()
            .find_map(|part| fs::canonicalize(part).ok())
            .is_some_and(|part| part.starts_with(canonical_home))
}

pub fn private_environment(home: &Path, mut env: Environment) -> io::Result<Environment> {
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

    // The server projects Kuvo's settings at each start; a leftover
    // OPENCODE_CONFIG must not make it read the old computer settings.
    env.retain(|name, _| !name.to_string_lossy().eq_ignore_ascii_case("OPENCODE_CONFIG"));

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

/// Kuvo's old private OpenCode store, which the one-time move takes its conversations and sign-ins
/// from: `private_environment`'s data folder with the inherited `OPENCODE_DB`, or the move's own
/// copy of it once begun. `auth.json` alone is nothing to move. Reads only; makes nothing.
pub fn has_private_store(home: &Path, inherited: &Environment) -> io::Result<bool> {
    let name = env_value(Platform::current(), inherited, "OPENCODE_DB")
        .filter(|value| !value.is_empty())
        .map_or_else(|| PathBuf::from("opencode.db"), PathBuf::from);
    Ok(home.join("data/opencode").join(name).try_exists()?
        || home.join("data/opencode-migration/private.db").try_exists()?)
}

/// The v1 file is in OpenCode's native data directory even with an OPENCODE_DB override.
pub fn native_auth(home: &Path, inherited: &Environment) -> io::Result<PathBuf> {
    let account =
        kuvo_os::platform::Account::current()?.home_folder(Platform::current(), inherited)?;
    Ok(native_xdg(home, &account, inherited, "DATA", ".local/share")?.join("auth.json"))
}

/// Publish only against the v1 file Disconnect checked before changing v2.
/// Stage and sync first. The lock covers the final read through publication.
/// Compare the *name* as well, since a rename can bypass a file lock.
pub fn replace_legacy_auth(path: &Path, original: &[u8], bytes: &[u8]) -> io::Result<bool> {
    use kuvo_os::files::{open_payload, opened_file_stamp};
    use std::io::{Read, Write};

    crate::fence::check()?;
    let folder = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let mut staged = tempfile::Builder::new()
        .prefix(crate::files::DRAFT_PREFIX)
        .tempfile_in(folder)?;
    kuvo_os::files::private_file(staged.as_file())?;
    staged.write_all(bytes)?;
    staged.as_file().sync_all()?;
    #[cfg(unix)]
    let replacement = opened_file_stamp(staged.as_file())?;
    let draft = staged.into_temp_path();
    let mut file = open_payload(path)?;
    file.try_lock().map_err(io::Error::from)?;
    let mut current = Vec::new();
    file.read_to_end(&mut current)?;
    let locked = opened_file_stamp(&file)?;
    if current != original || opened_file_stamp(&open_payload(path)?)? != locked {
        return Ok(false);
    }
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        // Keep a racing replacement recoverable even if it landed in the
        // interval between the comparison and exchange.
        kuvo_os::files::exchange(&draft, path)?;
        let matches = |name: &Path, expected: &kuvo_os::files::FileStamp| {
            open_payload(name)
                .and_then(|file| opened_file_stamp(&file))
                .is_ok_and(|actual| {
                    actual.device == expected.device && actual.file == expected.file
                })
        };
        // Also catch an older writer updating the same inode without locking.
        if !matches(&draft, &locked) || !fs::read(&draft).is_ok_and(|bytes| bytes == original) {
            let saved = draft.keep().map_err(|e| e.error)?;
            if matches(path, &replacement) {
                kuvo_os::files::exchange(&saved, path)?;
                if matches(&saved, &replacement) {
                    crate::files::remove_file_synced(&saved)?;
                }
            }
            return Ok(false);
        }
    }
    #[cfg(windows)]
    kuvo_os::files::replace(&draft, path)?;
    #[cfg(unix)]
    draft.close()?;
    crate::files::sync_parent(path)?;
    Ok(true)
}

/// Resolve a native database for a read without creating any directories.
pub fn native_database(home: &Path, inherited: &Environment) -> io::Result<PathBuf> {
    let platform = Platform::current();
    let account = kuvo_os::platform::Account::current()?.home_folder(platform, inherited)?;
    let data = native_xdg(home, &account, inherited, "DATA", ".local/share")?;
    let db = env_value(platform, inherited, "OPENCODE_DB")
        .filter(|value| !value.is_empty()).map(PathBuf::from);
    let resolved = db.as_ref().map_or_else(|| data.join("opencode.db"), |db| data.join(db));
    if db.as_deref() == Some(Path::new(":memory:"))
        || resolved.components().any(|part| matches!(part, std::path::Component::ParentDir))
        || inside_private_home(&resolved, home)
        || inside_private_home(&resolved, &account.join(".kuvo-code")) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "OpenCode needs a persistent native database."));
    }
    Ok(resolved)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_private_store_is_what_the_move_would_take_and_auth_json_alone_is_nothing_to_move() {
        let scratch = tempfile::tempdir().unwrap();
        let home = scratch.path();
        let plain = Environment::new();
        let named: Environment = [("OPENCODE_DB".into(), "custom.db".into())].into_iter().collect();
        assert!(!has_private_store(home, &plain).unwrap());
        fs::create_dir_all(home.join("data/opencode")).unwrap();
        fs::write(home.join("data/opencode/auth.json"), b"{}").unwrap();
        assert!(!has_private_store(home, &plain).unwrap());
        fs::write(home.join("data/opencode/custom.db"), b"").unwrap();
        assert!(!has_private_store(home, &plain).unwrap());
        assert!(has_private_store(home, &named).unwrap());
        fs::write(home.join("data/opencode/opencode.db"), b"").unwrap();
        assert!(has_private_store(home, &plain).unwrap());
        fs::remove_file(home.join("data/opencode/opencode.db")).unwrap();
        fs::create_dir_all(home.join("data/opencode-migration")).unwrap();
        fs::write(home.join("data/opencode-migration/private.db"), b"").unwrap();
        assert!(has_private_store(home, &plain).unwrap());
        assert!(!home.join("data/opencode/opencode.db").exists());
    }
}
