//! Retired source backups still belong to the move that placed them in trash.

use std::{
    io,
    path::{Component, Path, PathBuf},
};

use kuvo_store::{files, format::ObjectFormat};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::{Journal, Kind, read_json};
use crate::reach::Millis;

const LEFT: ObjectFormat = ObjectFormat::additive("Move cleanup entry");
pub(super) const KEEP_FOR: Millis = 7 * 24 * 3_600_000;
pub(super) const ASK_EVERY: Millis = 3_600_000;

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Backup {
    pub id: String,
    pub thing: String,
    kind: Kind,
    pub to: String,
    at: Millis,
    pub sessions: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trash: Option<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ran_at: Option<Millis>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub lane: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub left: Vec<kuvo_agents::session_store::carry::LeftOf>,
    #[serde(flatten)]
    extra: Map<String, Value>,
}

pub(super) fn read(run: &Path) -> io::Result<Vec<Backup>> {
    let Some(Value::Array(rows)) = read_json(&run.join("moves/left.json"))? else {
        return Ok(vec![]);
    };
    rows.into_iter()
        .map(|entry| {
            let fields = LEFT.decode(entry).map_err(io::Error::other)?.fields;
            Ok(serde_json::from_value(fields.into())?)
        })
        .collect()
}

fn save(run: &Path, rows: Vec<Backup>) -> io::Result<()> {
    let path = run.join("moves/left.json");
    if rows.is_empty() {
        return files::remove_file_synced(&path);
    }
    let rows = rows
        .into_iter()
        .map(|row| {
            let Value::Object(fields) = serde_json::to_value(row)? else {
                unreachable!()
            };
            Ok(LEFT.encode(fields))
        })
        .collect::<Result<Vec<_>, serde_json::Error>>()?;
    files::write_atomic_through(&path, &serde_json::to_vec(&rows)?, run)
}

fn reserve_trash(run: &Path, record: &mut Journal, backup: &Path, at: Millis) -> io::Result<()> {
    if record.extra.get("trash").and_then(Value::as_str).is_none() {
        let target = run.parent().expect("resident has a home").join("trash")
            .join(format!("{at}-{}", std::process::id()))
            .join(backup.file_name().ok_or_else(|| io::Error::other("The backup has no name"))?);
        let name = target.to_str().ok_or_else(|| io::Error::other("The trash path is not UTF-8"))?;
        record.extra.insert("trash".into(), name.into());
        record.save(run)?;
    }
    Ok(())
}

/// Keep the transcript beside a bot, never over a file in its folder. Reserve
/// that location before writing so recovery goes back to the same place.
pub(super) fn conversation(run: &Path, record: &mut Journal, backup: &Path, at: Millis) -> io::Result<PathBuf> {
    if record.kind != Some(Kind::Bot) {
        return Ok(backup.join("conversation"));
    }
    reserve_trash(run, record, backup, at)?;
    let target = Path::new(record.extra["trash"].as_str().ok_or(io::ErrorKind::InvalidData)?);
    if !in_trash(&run.parent().unwrap().join("trash"), target) || target.file_name() != backup.file_name() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(target.with_extension("conversation"))
}

/// Record the complete backup before retiring any session.
pub(super) fn mark_kept(run: &Path, record: &mut Journal, backup: &Path, at: Millis) -> io::Result<()> {
    reserve_trash(run, record, backup, at)?;
    if record.extra.get("kept") == Some(&Value::Bool(true)) { return Ok(()); }
    record.extra.insert("kept".into(), true.into());
    record.save(run)
}

/// A restart finds the same entry even after the backup was renamed.
pub(super) fn keep(run: &Path, record: &Journal, backup: &Path, at: Millis) -> io::Result<()> {
    let home = run.parent().expect("resident has a home");
    let trash_root = home.join("trash");
    let target = record.extra.get("trash").and_then(Value::as_str).map(PathBuf::from)
        .ok_or_else(|| io::Error::other("The move has no trash path"))?;
    if !in_trash(&trash_root, &target) {
        return Err(io::Error::other(
            "The move backup is outside its trash folder",
        ));
    }
    let folder = target.parent().expect("trash entry has a folder");
    if backup.try_exists()? {
        files::create_private_dirs(folder)?;
        files::replace_synced(backup, &target)?;
    }
    if !target.try_exists()? {
        return Err(io::Error::other(
            "The retired original's backup went missing",
        ));
    }
    let mut rows = read(run)?;
    if rows.iter().any(|row| row.id == record.id) {
        return Ok(());
    }
    rows.push(Backup {
        id: record.id.clone(),
        thing: record.thing.clone(),
        kind: record.kind.unwrap_or(Kind::Chat),
        to: record.peer.clone(),
        at,
        sessions: record.sessions.clone(),
        trash: Some(target),
        ran_at: None,
        lane: record.lane,
        left: record.left_of.clone(),
        extra: record.extra.get("botProof").map(|v| ("botProof".to_owned(), v.clone())).into_iter().collect(),
    });
    save(run, rows)
}

pub(super) fn note_ran(run: &Path, id: &str, from: &str, at: Millis) -> io::Result<()> {
    let mut rows = read(run)?;
    if let Some(row) = rows
        .iter_mut()
        .find(|row| row.id == id && row.to == from && row.ran_at.is_none())
    {
        row.ran_at = Some(at.max(row.at));
        save(run, rows)?;
    }
    Ok(())
}

pub(super) fn forget(run: &Path, id: &str) -> io::Result<()> {
    if let Some(backup) = forget_entry(run, id)? {
        remove_trash(run, &backup)?;
    }
    Ok(())
}

/// Keep the retry record until an expired backup has actually been removed.
pub(super) fn expire(run: &Path, backup: &Backup) -> io::Result<()> {
    remove_trash(run, backup)?;
    forget_entry(run, &backup.id).map(|_| ())
}

fn forget_entry(run: &Path, id: &str) -> io::Result<Option<Backup>> {
    let mut rows = read(run)?;
    let Some(index) = rows.iter().position(|row| row.id == id) else {
        return Ok(None);
    };
    let row = rows.remove(index);
    save(run, rows)?;
    Ok(Some(row))
}

fn remove_trash(run: &Path, backup: &Backup) -> io::Result<()> {
    let trash_root = run.parent().expect("resident has a home").join("trash");
    if let Some(path) = backup.trash.as_deref().filter(|path| in_trash(&trash_root, path)) {
        if backup.kind == Kind::Bot {
            // A writer may have kept the file open past the decision. Never
            // erase changes, unreadable folders or old unproven bot originals.
            let proof = backup.extra.get("botProof").and_then(Value::as_str);
            if let Some(proof) = proof {
                if path.try_exists()? && !super::archive::bot_matches(path, &backup.thing, proof).unwrap_or(false) {
                    return Ok(());
                }
                files::remove_tree_synced(&path.with_extension("conversation"))?;
            } else if path.file_name().is_some_and(|name| name == backup.thing.as_str()) {
                return Ok(());
            }
        }
        files::remove_tree_synced(path)?;
        if let Some(parent) = path.parent().filter(|parent| *parent != trash_root) {
            let _ = files::remove_empty_dir_synced(parent);
        }
    }
    Ok(())
}

fn in_trash(root: &Path, path: &Path) -> bool {
    path.strip_prefix(root).is_ok_and(|tail| {
        !tail.as_os_str().is_empty()
            && tail
                .components()
                .all(|part| matches!(part, Component::Normal(_)))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_move_keeps_the_files_of_its_conversations_until_what_it_left_goes() {
        let home = tempfile::tempdir().unwrap();
        let run = home.path().join("run");
        std::fs::create_dir_all(run.join("moves")).unwrap();
        assert!(super::super::keeping(&run).unwrap().is_empty());
        let left = Backup {
            id: "mov_one".into(),
            thing: "ses_moved".into(),
            kind: Kind::Chat,
            to: "there".into(),
            at: 1,
            sessions: vec!["ses_moved".into(), "ses_side".into()],
            trash: None,
            ran_at: None,
            lane: true,
            left: Vec::new(),
            extra: Map::new(),
        };
        save(&run, vec![left]).unwrap();
        let kept = super::super::keeping(&run).unwrap();
        assert_eq!(kept.iter().map(String::as_str).collect::<Vec<_>>(), ["ses_moved", "ses_side"]);

        // One under way that can't be read may be of any conversation.
        std::fs::write(run.join("moves/mov_two.json"), "{").unwrap();
        assert!(super::super::keeping(&run).is_err());
        std::fs::remove_file(run.join("moves/mov_two.json")).unwrap();
        for damaged in ["{", "{}"] {
            std::fs::write(run.join("moves/left.json"), damaged).unwrap();
            assert!(super::super::keeping(&run).is_err(), "{damaged}");
        }
    }
}
