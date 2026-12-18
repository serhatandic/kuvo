//! The user's setup-wide subagents. The local file is both the migration marker
//! and the accepted copy used by the coding agents.
use crate::{files, locks::OwnedLock, settings};
use serde_json::{Map, Value, json};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

pub const FILE: &str = "box/subagents-v1.json";
/// One-time local additions not yet acknowledged by the main computer.
pub const IMPORT: &str = "run/subagents-import-v1.json";

pub fn reserved(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "build" | "plan" | "general" | "explore" | "compaction" | "title" | "summary"
    )
}

pub fn read(home: &Path) -> io::Result<Option<Map<String, Value>>> {
    let file = home.join(FILE);
    if file
        .symlink_metadata()
        .is_ok_and(|meta| meta.file_type().is_symlink())
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "The subagent library isn't a Kuvo file",
        ));
    }
    files::read(&file)?
        .map(|bytes| {
            let agents = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
            validate(&agents)?;
            Ok(agents)
        })
        .transpose()
}

pub fn validate(agents: &Map<String, Value>) -> io::Result<()> {
    for (name, entry) in agents {
        if reserved(name) || name.is_empty() || !entry.is_object() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Invalid subagent",
            ));
        }
        serde_json::from_value::<settings::Agent>(entry.clone()).map_err(io::Error::other)?;
        if entry["mode"] != "subagent" {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Only subagents can be saved here",
            ));
        }
    }
    Ok(())
}

pub fn write(home: &Path, agents: &Map<String, Value>) -> io::Result<()> {
    validate(agents)?;
    files::write_secret(&home.join(FILE), &serde_json::to_vec_pretty(agents)?)
}

/// Import once, using an already-running engine's listing if available, then
/// the saved settings (which win over a possibly stale server listing).
pub fn initialize(home: &Path, mac: bool, listed: Option<Value>) -> io::Result<Map<String, Value>> {
    if let Some(agents) = read(home)? {
        return Ok(agents);
    }
    let _lock = OwnedLock::acquire(
        &home.join("run/.subagents-migration.lock"),
        std::time::Duration::from_secs(15),
    )?;
    if let Some(agents) = read(home)? {
        return Ok(agents);
    }
    let settings = settings::load(home, mac)?.unwrap_or_default();
    let file = if mac && std::env::var_os("KUVO_HOME").is_none_or(|given| Path::new(&given) == home)
    {
        std::env::var_os("KUVO_ENGINE_CONFIG")
            .filter(|given| !given.is_empty())
            .map_or_else(
                || settings::desktop_file(home),
                |dir| PathBuf::from(dir).join("opencode/opencode.json"),
            )
    } else {
        settings::desktop_file(home)
    };
    let mut agents = Map::new();
    if let Some(folder) = file.parent() {
        for subfolder in ["agent", "agents"] {
            for entry in fs::read_dir(folder.join(subfolder)).into_iter().flatten() {
                let path = entry?.path();
                if path.extension().is_some_and(|ext| ext == "md")
                    && let Some(name) = path
                        .file_stem()
                        .and_then(|name| name.to_str())
                        .filter(|name| !reserved(name))
                {
                    let text = fs::read_to_string(&path)?;
                    let text = text.replace("\r\n", "\n");
                    let mut fields = Map::new();
                    let mut permissions = Vec::new();
                    let body = if let Some((front, body)) = text
                        .strip_prefix("---\n")
                        .and_then(|text| text.split_once("\n---\n"))
                    {
                        for line in front.lines() {
                            if let Some((key, value)) = line.split_once(':') {
                                let value = value.trim().trim_matches(['\'', '"']);
                                if matches!(key, "description" | "model" | "mode") {
                                    fields.insert(key.into(), json!(value));
                                } else if matches!(key, "hidden" | "disabled") && value == "true" {
                                    fields.insert(key.into(), json!(true));
                                } else if matches!(key, "permissions" | "permission" | "tools") {
                                    // Do not invent rules from a partial YAML parse. An
                                    // unavailable native role is imported disabled until
                                    // its permissions can be checked in Settings.
                                    fields.insert("disabled".into(), json!(true));
                                    fields.insert(
                                        "migrationNeedsPermissionsReview".into(),
                                        json!(true),
                                    );
                                } else if matches!(
                                    key.trim(),
                                    "edit"
                                        | "shell"
                                        | "bash"
                                        | "read"
                                        | "webfetch"
                                        | "websearch"
                                        | "subagent"
                                ) && matches!(value, "allow" | "ask" | "deny")
                                {
                                    let action = if key.trim() == "bash" {
                                        "shell"
                                    } else {
                                        key.trim()
                                    };
                                    permissions.push(
                                        json!({"action":action,"resource":"*","effect":value}),
                                    );
                                }
                            }
                        }
                        body
                    } else {
                        &text
                    };
                    if !permissions.is_empty() {
                        fields.insert("permissions".into(), json!(permissions));
                    }
                    fields.insert("system".into(), json!(body.trim()));
                    agents.insert(name.into(), Value::Object(fields));
                }
            }
        }
    }
    if let Some(listed) = listed {
        for row in listed
            .as_array()
            .or_else(|| listed["data"].as_array())
            .into_iter()
            .flatten()
        {
            if let Some(name) = row["id"].as_str()
                && !reserved(name)
                && matches!(row["mode"].as_str(), Some("subagent" | "all"))
                && row["hidden"] != true
            {
                let mut entry = row.as_object().cloned().unwrap_or_default();
                entry.remove("id");
                entry.remove("name");
                if entry.get("system").is_none()
                    && let Some(prompt) = entry.get("prompt").cloned()
                {
                    entry.insert("system".into(), prompt);
                }
                agents.insert(name.into(), Value::Object(entry));
            }
        }
    }
    for layer in [
        settings::read_opencode(&file)?,
        settings::read_opencode(&file.with_extension("jsonc"))?,
        Some(settings),
    ]
    .into_iter()
    .flatten()
    {
        for key in ["agent", "agents"] {
            if let Some(configured) = layer.get(key).and_then(Value::as_object) {
                for (name, entry) in configured {
                    if !reserved(name) && entry.is_object() {
                        if entry["hidden"] == true {
                            agents.remove(name);
                        } else {
                            let mut entry = entry.clone();
                            if entry.get("system").is_none()
                                && let Some(prompt) = entry.get("prompt").cloned()
                            {
                                entry["system"] = prompt;
                            }
                            agents.insert(name.clone(), entry);
                        }
                    }
                }
            }
        }
    }
    agents.retain(|_, entry| entry["hidden"] != true);
    // Existing custom modes become subagents; there is no mode menu.
    for entry in agents.values_mut() {
        entry["mode"] = json!("subagent");
        if entry.get("permissions").is_none()
            && (entry.get("permission").is_some() || entry.get("tools").is_some())
        {
            entry["disabled"] = json!(true);
            entry["migrationNeedsPermissionsReview"] = json!(true);
        }
    }
    // Keep the local migration until the setup has accepted it. In particular,
    // the main's first replicated copy must not erase a member's old definitions.
    if !agents.is_empty() {
        files::write_secret(&home.join(IMPORT), &serde_json::to_vec(&agents)?)?;
    }
    write(home, &agents)?;
    Ok(agents)
}

/// The native server must not independently load the migrated Markdown roles.
/// Retain originals, including links, in a private folder beside the library.
pub(crate) fn archive_opencode_markdown(home: &Path) -> io::Result<()> {
    let marker = home.join("box/opencode-subagents-archived-v1");
    if marker.is_file() {
        return Ok(());
    }
    let config = home.join("config/opencode");
    if config.is_dir() && !config.canonicalize()?.starts_with(home.canonicalize()?) {
        return Err(io::Error::other(
            "OpenCode's old subagents are outside Kuvo's folder",
        ));
    }
    for name in ["agent", "agents"] {
        let source = config.join(name);
        // COMPAT(2027-03-11): Stage imported definitions from the earlier OpenCode library. Goes when supported upgrades, restores and rollbacks no longer need the old records.
        let target = home.join("box/legacy-opencode-subagents-v1").join(name);
        // A link itself can be kept without editing the folder it points to.
        if source
            .symlink_metadata()
            .is_ok_and(|meta| meta.file_type().is_symlink())
        {
            if target.symlink_metadata().is_ok() {
                return Err(io::Error::other(
                    "An archived OpenCode roles folder already exists",
                ));
            }
            files::private_folder(target.parent().expect("archive folder"))?;
            fs::rename(&source, &target)?;
            continue;
        }
        if !source.is_dir() {
            continue;
        }
        for entry in fs::read_dir(&source)? {
            let path = entry?.path();
            if path.extension().is_none_or(|ext| ext != "md") {
                continue;
            }
            let destination = target.join(path.file_name().expect("entry name"));
            if destination.symlink_metadata().is_ok() {
                return Err(io::Error::other("An archived OpenCode role already exists"));
            }
            files::private_folder(&target)?;
            fs::rename(path, destination)?;
        }
    }
    files::write_atomic(&marker, b"")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn imports_existing_file_and_running_list_once_even_after_computer_settings_migrated() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        settings::initialize(home, false).unwrap();
        let legacy = home.join("config/opencode/opencode.json");
        files::write_atomic(&legacy, br#"{"agents":{"reviewer":{"mode":"subagent","system":"Review."},"notes":{"mode":"all","description":"Find notes."},"plan":{"mode":"primary"}}}"#).unwrap();
        let listed = json!({"data":[{"id":"from-list","mode":"subagent","system":"Read."},{"id":"general","mode":"subagent"}]});
        let imported = initialize(home, false, Some(listed)).unwrap();
        assert_eq!(
            imported
                .keys()
                .map(String::as_str)
                .collect::<std::collections::BTreeSet<_>>(),
            std::collections::BTreeSet::from(["reviewer", "notes", "from-list"])
        );
        assert_eq!(imported["notes"]["mode"], "subagent");
        assert_eq!(imported["reviewer"]["system"], "Review.");
        files::write_atomic(&legacy, br#"{"agents":{"late":{"mode":"subagent"}}}"#).unwrap();
        let mut kept = imported.clone();
        kept.remove("reviewer");
        write(home, &kept).unwrap();
        assert_eq!(initialize(home, false, None).unwrap(), kept);
    }

    #[test]
    fn migrating_markdown_preserves_originals_outside_opencodes_role_folders() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("config/opencode/agents/reviewer.md");
        let text = b"---\ndescription: Review.\nmode: subagent\n---\nReview the results.";
        files::write_atomic(&path, text).unwrap();
        let agents = initialize(home.path(), false, None).unwrap();
        assert_eq!(agents["reviewer"]["system"], "Review the results.");
        // The role can be deleted before OpenCode is used; its old file won't bring it back.
        write(home.path(), &Map::new()).unwrap();
        settings::project_opencode(home.path()).unwrap();
        assert!(!path.exists());
        assert_eq!(
            fs::read(
                home.path()
                    .join("box/legacy-opencode-subagents-v1/agents/reviewer.md")
            )
            .unwrap(),
            text
        );
        assert!(initialize(home.path(), false, None).unwrap().is_empty());
    }

    #[test]
    fn invalid_or_built_in_entries_are_not_saved() {
        let home = tempfile::tempdir().unwrap();
        for value in [
            json!({"plan":{"mode":"subagent"}}),
            json!({"reviewer":{"mode":"primary"}}),
            json!({"reviewer":{"mode":"subagent","permissions":"invalid"}}),
        ] {
            assert!(write(home.path(), value.as_object().unwrap()).is_err());
        }
        assert!(read(home.path()).unwrap().is_none());
    }
}
