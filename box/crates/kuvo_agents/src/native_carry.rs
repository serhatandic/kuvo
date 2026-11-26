//! Native conversation files that can travel with the portable transcript.
//! Claude Code and Codex can find a copied conversation by its native ID.
//! Other adapters resume from the portable history instead.

use serde_json::{Map, Value};
use std::{
    fs, io,
    path::{Component, Path, PathBuf},
};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Item {
    pub path: PathBuf,
    /// Portable path under this lane's conversation folder.
    pub name: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Files {
    pub items: Vec<Item>,
    pub memory: Option<PathBuf>,
    pub memory_shared: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Inventory {
    /// The agent hasn't made its own native conversation yet.
    Unstarted,
    /// A known native ID whose files aren't here to carry.
    Missing,
    Files(Files),
    /// The adapter can't yet carry its native format.
    Handover,
}

fn native_id(id: &str) -> bool {
    id.len() == 36 && uuid::Uuid::parse_str(id).is_ok()
}

fn project_slug(directory: &Path) -> String {
    directory
        .to_string_lossy()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

fn plain_file(path: &Path) -> bool {
    path.symlink_metadata().is_ok_and(|meta| meta.is_file())
}
fn plain_folder(path: &Path) -> bool {
    path.symlink_metadata().is_ok_and(|meta| meta.is_dir())
}

fn children(folder: &Path) -> Vec<PathBuf> {
    if !plain_folder(folder) {
        return vec![];
    }
    let mut entries: Vec<_> = fs::read_dir(folder)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .collect();
    entries.sort();
    entries
}

fn bot_memory(directory: &Path, metadata: &Value) -> Option<PathBuf> {
    let bot = metadata["kuvo"]["bot"].as_str()?;
    if directory.file_name()?.to_str()? != "workspace"
        || directory.parent()?.file_name()?.to_str()? != bot
    {
        return None;
    }
    Some(directory.parent()?.join("memory"))
}

pub(crate) fn claude_files(
    config: &Path,
    directory: &Path,
    metadata: &Value,
    state: &Map<String, Value>,
) -> Inventory {
    let Some(id) = state
        .get("claudeSession")
        .and_then(Value::as_str)
        .filter(|_| state.get("claudeStarted") == Some(&Value::Bool(true)))
    else {
        return Inventory::Unstarted;
    };
    if !native_id(id) {
        return Inventory::Missing;
    }
    let projects = config.join("projects");
    let expected = projects.join(project_slug(directory));
    let transcript = format!("{id}.jsonl");
    let folder = if plain_folder(&expected) && plain_file(&expected.join(&transcript)) {
        Some(expected.clone())
    } else {
        children(&projects)
            .into_iter()
            .find(|folder| plain_folder(folder) && plain_file(&folder.join(&transcript)))
    };
    let Some(folder) = folder else {
        return Inventory::Missing;
    };
    let mut items = vec![Item {
        path: folder.join(&transcript),
        name: transcript,
    }];
    let beside = folder.join(id);
    if beside.symlink_metadata().is_ok() {
        items.push(Item {
            path: beside,
            name: id.into(),
        });
    }
    let own = bot_memory(directory, metadata);
    let memory = if own.as_ref().is_some_and(|memory| memory.exists()) {
        None
    } else {
        let memory = expected.join("memory");
        memory.symlink_metadata().is_ok().then_some(memory)
    };
    Inventory::Files(Files {
        items,
        memory,
        memory_shared: own.is_none(),
    })
}

pub(crate) fn claude_place(config: &Path, directory: &Path, name: &str) -> Option<PathBuf> {
    let id = name.strip_suffix(".jsonl").unwrap_or(name);
    native_id(id).then(|| {
        config
            .join("projects")
            .join(project_slug(directory))
            .join(name)
    })
}

pub(crate) fn claude_memory(config: &Path, directory: &Path, metadata: &Value) -> (PathBuf, bool) {
    match bot_memory(directory, metadata) {
        Some(memory) => (memory, false),
        None => (
            config
                .join("projects")
                .join(project_slug(directory))
                .join("memory"),
            true,
        ),
    }
}

pub(crate) fn codex_files(home: &Path, state: &Map<String, Value>) -> Inventory {
    let Some(id) = state.get("codexThread").and_then(Value::as_str) else {
        return Inventory::Unstarted;
    };
    if !native_id(id) {
        return Inventory::Missing;
    }
    let Some(path) = rollout_of(home, id) else {
        return Inventory::Missing;
    };
    let name = path.file_name().expect("rollout name").to_string_lossy();
    let portable = rollout_day(&name)
        .map(|(year, month, day)| format!("{year}/{month}/{day}/{name}"))
        .unwrap_or_else(|| name.into_owned());
    Inventory::Files(Files {
        items: vec![Item {
            path,
            name: portable,
        }],
        memory: None,
        memory_shared: false,
    })
}

fn rollout_day(name: &str) -> Option<(&str, &str, &str)> {
    let (date, _) = name.strip_prefix("rollout-")?.split_once('T')?;
    let mut parts = date.split('-');
    let (year, month, day) = (parts.next()?, parts.next()?, parts.next()?);
    (year.len() == 4
        && month.len() == 2
        && day.len() == 2
        && parts.next().is_none()
        && [year, month, day]
            .into_iter()
            .all(|part| part.bytes().all(|byte| byte.is_ascii_digit())))
    .then_some((year, month, day))
}

pub(crate) fn codex_place(home: &Path, name: &str) -> Option<PathBuf> {
    // The portable lanes always use the provider's day/name, not a local
    // absolute path. A name from an older manifest is validated the same way.
    let normalized = name.replace('\\', "/");
    let relative = Path::new(&normalized);
    let components = relative.components().collect::<Vec<_>>();
    if !components
        .iter()
        .all(|part| matches!(part, Component::Normal(_)))
        || !(components.len() == 1 || components.len() == 4)
    {
        return None;
    }
    let file = relative.file_name()?.to_str()?;
    let id = file
        .strip_suffix(".jsonl")?
        .get(file.len().checked_sub(42)?..)?;
    if !file.starts_with("rollout-") || !native_id(id) {
        return None;
    }
    if components.len() == 4 {
        let (year, month, day) = rollout_day(file)?;
        let names: Vec<_> = relative
            .iter()
            .take(3)
            .map(|name| name.to_str())
            .collect::<Option<Vec<_>>>()?;
        if names != [year, month, day] {
            return None;
        }
    }
    Some(home.join("sessions").join(relative))
}

fn rollout_of(home: &Path, id: &str) -> Option<PathBuf> {
    let find = |folder: &Path| {
        children(folder).into_iter().find(|path| {
            plain_file(path)
                && path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| {
                        name.starts_with("rollout-") && name.ends_with(&format!("-{id}.jsonl"))
                    })
        })
    };
    let sessions = home.join("sessions");
    // A UUIDv7 says which day the thread began. Only read that day (and
    // neighboring days for different computer time zones) in the usual case.
    if id.as_bytes().get(14) == Some(&b'7') {
        let stamp = id.replace('-', "");
        if let Ok(ms) = i64::from_str_radix(&stamp[..12], 16) {
            for offset in [0, -86_400_000, 86_400_000] {
                if let Ok(time) = jiff::Timestamp::from_millisecond(ms + offset) {
                    let day = time.to_zoned(jiff::tz::TimeZone::system());
                    let folder = sessions
                        .join(format!("{:04}", day.year()))
                        .join(format!("{:02}", day.month()))
                        .join(format!("{:02}", day.day()));
                    if let Some(found) = find(&folder) {
                        return Some(found);
                    }
                }
            }
        }
    }
    if let Some(found) = find(&home.join("archived_sessions")) {
        return Some(found);
    }
    for year in children(&sessions).into_iter().rev() {
        for month in children(&year).into_iter().rev() {
            for day in children(&month).into_iter().rev() {
                if let Some(found) = find(&day) {
                    return Some(found);
                }
            }
        }
    }
    None
}

/// Reject non-files (including links) before a carry reads any bytes. These
/// are the actual relative names in the portable manifest, as written by
/// both residents.
pub(crate) fn plain_files(from: &Path) -> io::Result<Vec<(PathBuf, u64)>> {
    fn walk(root: &Path, at: &Path, files: &mut Vec<(PathBuf, u64)>) -> io::Result<()> {
        let path = if at.as_os_str().is_empty() {
            root.to_owned()
        } else {
            root.join(at)
        };
        let meta = path.symlink_metadata()?;
        if meta.is_file() {
            files.push((at.to_owned(), meta.len()));
        } else if meta.is_dir() {
            let mut entries = fs::read_dir(&path)?.collect::<Result<Vec<_>, _>>()?;
            entries.sort_by_key(|entry| entry.file_name());
            for entry in entries {
                let child = entry.path();
                walk(
                    root,
                    &at.join(child.file_name().expect("child name")),
                    files,
                )?;
            }
        } else {
            return Err(io::Error::other(format!(
                "Its conversation has something that isn't a plain file ({})",
                path.file_name().unwrap_or_default().to_string_lossy()
            )));
        }
        Ok(())
    }
    let mut files = vec![];
    walk(from, Path::new(""), &mut files)?;
    Ok(files)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn native_items_can_be_a_file_or_a_directory() {
        let home = tempfile::tempdir().unwrap();
        let file = home.path().join("rollout.jsonl");
        fs::write(&file, b"{}\n").unwrap();
        assert_eq!(plain_files(&file).unwrap(), vec![(PathBuf::new(), 3)]);
        assert_eq!(
            plain_files(home.path()).unwrap(),
            vec![(PathBuf::from("rollout.jsonl"), 3)]
        );
    }

    #[test]
    fn codex_rollout_can_be_on_its_day_another_day_or_archived() {
        let home = tempfile::tempdir().unwrap();
        let ms = 1_793_966_400_000i64; // 2026-11-07 12:00 UTC
        let make = |tail: &str| {
            let hex = format!("{ms:012x}");
            format!(
                "{}-{}-7{}-8{}-{}000000000",
                &hex[..8],
                &hex[8..],
                &tail[..3],
                &tail[3..6],
                &tail[..3]
            )
        };
        let ids = ["aaa111", "bbb222", "ccc333", "ddd444"].map(make);
        let day = jiff::Timestamp::from_millisecond(ms)
            .unwrap()
            .to_zoned(jiff::tz::TimeZone::system());
        let today = format!(
            "sessions/{:04}/{:02}/{:02}",
            day.year(),
            day.month(),
            day.day()
        );
        let write = |folder: &str, id: &str| {
            let folder = home.path().join(folder);
            fs::create_dir_all(&folder).unwrap();
            let file = folder.join(format!("rollout-2026-01-01T00-00-00-{id}.jsonl"));
            fs::write(&file, "{}\n").unwrap();
            file
        };
        let here = write(&today, &ids[0]);
        write(&today, &ids[1]);
        let other = write("sessions/2025/03/09", &ids[2]);
        let archived = write("archived_sessions", &ids[3]);
        assert_eq!(rollout_of(home.path(), &ids[0]), Some(here));
        assert_eq!(rollout_of(home.path(), &ids[2]), Some(other));
        assert_eq!(rollout_of(home.path(), &ids[3]), Some(archived));
        assert_eq!(rollout_of(home.path(), &make("eee555")), None);
    }

    #[test]
    fn claude_finds_a_conversation_moved_between_project_folders() {
        let home = tempfile::tempdir().unwrap();
        let config = home.path().join("claude");
        let project = home.path().join("another project");
        let native = "0198a3c2-1111-4abc-8def-000000000001";
        let old = config.join("projects/old");
        fs::create_dir_all(old.join(native)).unwrap();
        fs::write(old.join(format!("{native}.jsonl")), "{}\n").unwrap();
        let expected = config
            .join("projects")
            .join(project_slug(&project))
            .join("memory");
        fs::create_dir_all(&expected).unwrap();
        let state = json!({"claudeSession":native,"claudeStarted":true})
            .as_object()
            .unwrap()
            .clone();
        let Inventory::Files(files) = claude_files(&config, &project, &Value::Null, &state) else {
            panic!("not found")
        };
        assert_eq!(files.items.len(), 2);
        assert_eq!(files.memory, Some(expected));
        assert!(files.memory_shared);
        assert_eq!(claude_place(&config, &project, "../outside"), None);
    }
}
