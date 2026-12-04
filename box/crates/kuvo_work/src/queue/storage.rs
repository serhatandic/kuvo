//! Per-owner headers and one independently published file per item. The header is
//! the commit point of the legacy conversion: until it is published, the old
//! document (not any staged item files) is authoritative.
use super::store::{self, Error, QUEUE};
use kuvo_store::{
    files,
    format::{Fields, ObjectFormat},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::{Path, PathBuf},
};

const HEADER: ObjectFormat = ObjectFormat {
    family: QUEUE.family,
    current: 2,
};

pub(super) fn owner_files(folder: &Path) -> Result<Vec<PathBuf>, Error> {
    owner_paths(store::queue_files_checked(folder)?)
}

pub(super) fn owner_paths(paths: Vec<PathBuf>) -> Result<Vec<PathBuf>, Error> {
    let owners: BTreeSet<_> = paths
        .iter()
        .filter_map(|path| {
            path.file_stem()
                .and_then(|name| name.to_str())
                .filter(|owner| store::owner_id(owner))
        })
        .collect();
    for path in &paths {
        if let Some((owner, _)) = path
            .file_stem()
            .and_then(|name| name.to_str())
            .and_then(|name| name.split_once('~'))
            && store::owner_id(owner)
            && !owners.contains(owner)
        {
            return Err(invalid(path));
        }
    }
    Ok(paths
        .into_iter()
        .filter(|path| {
            path.file_stem()
                .and_then(|name| name.to_str())
                .is_some_and(store::owner_id)
        })
        .collect())
}

fn owner_path(folder: &Path, owner: &str) -> PathBuf {
    folder.join(format!("{owner}.json"))
}

fn item_path(folder: &Path, owner: &str, id: &str) -> PathBuf {
    // The IDs are case-sensitive, including on case-insensitive filesystems.
    folder.join(format!("{owner}~{}.json", hex::encode(id)))
}

fn item_files(folder: &Path, owner: &str) -> Result<Vec<PathBuf>, Error> {
    let prefix = format!("{owner}~");
    Ok(store::queue_files_checked(folder)?
        .into_iter()
        .filter(|path| {
            path.file_stem()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with(&prefix))
        })
        .collect())
}

fn invalid(path: &Path) -> Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("Invalid Work Queue storage at {}", path.display()),
    )
    .into()
}

fn header(path: &Path, owner: &str) -> Result<Option<kuvo_store::format::Object>, Error> {
    let bad = || {
        Error::Migration(format!(
            "{owner}'s Work Queue file can't be read, so nothing was changed. Its bytes are kept at {}; restore the file before trying again.",
            path.display()
        ))
    };
    let Some(record) = (match HEADER.read(path) {
        Ok(record) => record,
        Err(error @ kuvo_store::format::Error::Unsupported { .. }) => return Err(error.into()),
        Err(_) => return Err(bad()),
    }) else {
        return Ok(None);
    };
    if record.version == 2 {
        // Omit the legacy array entirely: older ancillary readers such as
        // the backup exporter must refuse, rather than save an empty owner.
        if record.fields.contains_key("items")
            || record.fields.get("owner").and_then(Value::as_str) != Some(owner)
        {
            return Err(bad());
        }
    } else if !record
        .fields
        .get("items")
        .and_then(Value::as_array)
        .is_some_and(|rows| rows.iter().all(store::valid_item))
    {
        return Err(bad());
    }
    Ok(Some(record))
}

fn read_item(path: &Path, owner: &str) -> Result<Option<Value>, Error> {
    let Some(record) = QUEUE.read(path)? else {
        return Err(invalid(path));
    };
    let items = record
        .fields
        .get("items")
        .and_then(Value::as_array)
        .ok_or_else(|| invalid(path))?;
    if record.fields.get("owner").and_then(Value::as_str) != Some(owner) || items.len() > 1 {
        return Err(invalid(path));
    }
    let Some(item) = items.first() else {
        return Err(invalid(path));
    };
    if !store::valid_item(item)
        || item_path(path.parent().unwrap(), owner, item["id"].as_str().unwrap()) != path
    {
        return Err(invalid(path));
    }
    Ok(Some(item.clone()))
}

pub(super) fn read_owner(path: &Path, owner: &str) -> Result<Option<Fields>, Error> {
    let Some(mut record) = header(path, owner)? else {
        if !item_files(path.parent().unwrap(), owner)?.is_empty() {
            return Err(invalid(path));
        }
        return Ok(None);
    };
    if record.version == 2 {
        let mut rows = Vec::new();
        for file in item_files(path.parent().unwrap(), owner)? {
            if let Some(row) = read_item(&file, owner)? {
                rows.push(row);
            }
        }
        record.fields.insert("items".into(), rows.into());
    }
    Ok(Some(record.fields))
}

fn map_rows(rows: &[Value]) -> Result<BTreeMap<&str, &Value>, Error> {
    let mut keyed = BTreeMap::new();
    for row in rows {
        let id = row["id"]
            .as_str()
            .filter(|_| store::valid_item(row))
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "Invalid Work Queue item"))?;
        if keyed.insert(id, row).is_some() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Duplicate Work Queue item in owner file",
            )
            .into());
        }
    }
    Ok(keyed)
}

fn write_item(folder: &Path, owner: &str, item: &Value) -> Result<(), Error> {
    let id = item["id"]
        .as_str()
        .filter(|_| store::valid_item(item))
        .ok_or_else(|| invalid(folder))?;
    store::write(
        &item_path(folder, owner, id),
        QUEUE,
        Fields::from_iter([
            ("owner".into(), owner.into()),
            ("items".into(), json!([item])),
        ]),
    )?;
    Ok(())
}

fn write_header(path: &Path, owner: &str, mut fields: Fields) -> Result<(), Error> {
    fields.insert("owner".into(), owner.into());
    fields.remove("items");
    store::write(path, HEADER, fields)?;
    Ok(())
}

/// Called with the queue writer lock. A failed conversion can be retried from
/// the unchanged owner document. No old writer can run once the trial is over.
pub(super) fn upgrade_folder(folder: &Path) -> Result<(), Error> {
    for path in owner_files(folder)? {
        let owner = path.file_stem().unwrap().to_str().unwrap();
        let Some(record) = header(&path, owner)? else {
            continue;
        };
        if record.version < 2 {
            upgrade_owner(&path, owner, record.fields)?;
        }
    }
    Ok(())
}

fn upgrade_owner(path: &Path, owner: &str, fields: Fields) -> Result<(), Error> {
    let folder = path.parent().unwrap();
    let rows = store::array(fields.get("items"));
    // Legacy reads and duplicate repair keep the first row within an owner.
    // Preserve that same visible winner rather than making the queue uneditable.
    let mut seen = BTreeSet::new();
    // Clean leftovers from a conversion interrupted before the header commit.
    for file in item_files(folder, owner)? {
        files::remove_file_synced(&file)?;
    }
    for row in rows {
        let id = row["id"].as_str().expect("validated legacy row");
        if seen.insert(id) {
            write_item(folder, owner, row)?;
        }
    }
    write_header(path, owner, fields)
}

pub(super) fn save_owner(
    path: &Path,
    owner: &str,
    fields: Fields,
    split: bool,
) -> Result<(), Error> {
    let before = read_owner(path, owner)?;
    let folder = path.parent().unwrap();
    if !split && !header(path, owner)?.is_some_and(|record| record.version == 2) {
        if store::array(fields.get("items")).is_empty() {
            files::remove_file_synced(path)?;
            store::wrote();
        } else {
            let run = path
                .ancestors()
                .find(|path| path.file_name().is_some_and(|name| name == "run"))
                .unwrap_or(folder);
            files::write_atomic_through(
                path,
                &serde_json::to_vec(&QUEUE.encode(fields)).map_err(io::Error::other)?,
                run,
            )?;
            store::wrote();
        }
        return Ok(());
    }
    let rows = store::array(fields.get("items"));
    let old = before
        .as_ref()
        .map(|f| store::array(f.get("items")))
        .unwrap_or_default();
    if before.is_none() {
        // A transition already fences the new owner. Publish its header
        // before any shard so a cut after the first write can be replayed.
        let patch = OwnerPatch::between(&[], rows)?;
        write_header(path, owner, fields)?;
        return apply_patch(folder, owner, &patch);
    }
    if !header(path, owner)?.is_some_and(|record| record.version == 2) {
        // A legacy owner remains authoritative until its header commits.
        map_rows(rows)?;
        for file in item_files(folder, owner)? {
            files::remove_file_synced(&file)?;
        }
        for row in rows {
            write_item(folder, owner, row)?;
        }
        write_header(path, owner, fields)?;
        return Ok(());
    }
    let patch = OwnerPatch::between(old, rows)?;
    apply_patch(folder, owner, &patch)?;
    Ok(())
}

#[derive(Debug, Serialize, Deserialize)]
pub(super) struct OwnerPatch {
    put: Vec<Value>,
    remove: Vec<String>,
}

impl OwnerPatch {
    pub(super) fn between(before: &[Value], after: &[Value]) -> Result<Self, Error> {
        let old = map_rows(before)?;
        let new = map_rows(after)?;
        Ok(Self {
            put: new
                .iter()
                .filter(|(id, row)| old.get(*id) != Some(*row))
                .map(|(_, row)| (*row).clone())
                .collect(),
            remove: old
                .keys()
                .filter(|id| !new.contains_key(*id))
                .map(|id| (*id).to_owned())
                .collect(),
        })
    }
    pub(super) fn empty(&self) -> bool {
        self.put.is_empty() && self.remove.is_empty()
    }
    pub(super) fn validate(&self) -> Result<(), Error> {
        map_rows(&self.put)?;
        let mut ids = BTreeSet::new();
        if self
            .remove
            .iter()
            .any(|id| !store::item_id(id) || !ids.insert(id))
        {
            return Err(
                io::Error::new(io::ErrorKind::InvalidData, "Invalid Work Queue removal").into(),
            );
        }
        Ok(())
    }
}

/// Idempotent replay. A new owner header is published before its first item;
/// the surrounding copy transition journal fences any incomplete replay.
pub(super) fn apply_patch(folder: &Path, owner: &str, patch: &OwnerPatch) -> Result<(), Error> {
    patch.validate()?;
    if !store::owner_id(owner) {
        return Err(invalid(folder));
    }
    let path = owner_path(folder, owner);
    match header(&path, owner)? {
        Some(record) if record.version < 2 => upgrade_owner(&path, owner, record.fields)?,
        None if patch.put.is_empty() => return Ok(()),
        None => write_header(&path, owner, Fields::new())?,
        _ => {}
    }
    for row in &patch.put {
        write_item(folder, owner, row)?;
    }
    for id in &patch.remove {
        files::remove_file_synced(&item_path(folder, owner, id))?;
        store::wrote();
    }
    // Keep an empty owner header as a format fence, except on authority retirement.
    Ok(())
}

pub(super) fn remove_owner(path: &Path, owner: &str) -> Result<(), Error> {
    for file in item_files(path.parent().unwrap(), owner)? {
        files::remove_file_synced(&file)?;
    }
    files::remove_file_synced(path)?;
    store::wrote();
    Ok(())
}

pub(super) fn seal_item(folder: &Path, owner: &str, id: &str) -> Result<(), Error> {
    let path = owner_path(folder, owner);
    if header(&path, owner)?.is_some_and(|record| record.version == 2) {
        files::seal_file(&item_path(folder, owner, id))?;
    } else {
        files::seal_file(&path)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::queue::{migration, store::Store};

    #[test]
    fn an_interrupted_conversion_restarts_from_the_legacy_owner_not_its_staged_files() {
        let home = tempfile::tempdir().unwrap();
        let store = Store::new(home.path());
        let folder = store.root.join("queues");
        let path = folder.join("usr_you.json");
        let row = json!({"id":"wqi_00000000000000000001","title":"Kept","status":"done"});
        store::write(
            &path,
            QUEUE,
            Fields::from_iter([
                ("owner".into(), "usr_you".into()),
                ("items".into(), json!([row])),
            ]),
        )
        .unwrap();
        files::write_atomic(
            &store.root.join("model.json"),
            br#"{"formatVersion":1,"model":3}"#,
        )
        .unwrap();
        let mut stale = row.clone();
        stale["title"] = "Stale".into();
        write_item(&folder, "usr_you", &stale).unwrap();
        assert_eq!(store.kept().unwrap()[0].title, "Kept");
        let _lock =
            store::exclusive(&store.root.join(".lock"), std::time::Duration::from_secs(3)).unwrap();
        migration::upgrade_storage_locked(&store.root).unwrap();
        assert_eq!(
            read_owner(&path, "usr_you").unwrap().unwrap()["items"],
            json!([row])
        );
        assert_eq!(store.kept().unwrap()[0].title, "Kept");
        assert_eq!(
            files::read_json::<Value>(&store.root.join("model.json"))
                .unwrap()
                .unwrap()["itemFilesReady"],
            true
        );
    }

    #[test]
    fn a_legacy_duplicate_keeps_the_first_visible_item_and_can_be_edited() {
        let home = tempfile::tempdir().unwrap();
        let store = Store::new(home.path());
        let path = store.root.join("queues/usr_you.json");
        let first = json!({"id":"wqi_00000000000000000001","title":"First","status":"todo"});
        let duplicate =
            json!({"id":"wqi_00000000000000000001","title":"Duplicate","status":"todo"});
        store::write(
            &path,
            QUEUE,
            Fields::from_iter([
                ("owner".into(), "usr_you".into()),
                ("items".into(), json!([first, duplicate])),
            ]),
        )
        .unwrap();
        migration::migrate(&store.root).unwrap();
        assert_eq!(store.kept().unwrap()[0].title, "First");
        let _lock =
            store::exclusive(&store.root.join(".lock"), std::time::Duration::from_secs(3)).unwrap();
        migration::upgrade_storage_locked(&store.root).unwrap();
        let rows = read_owner(&path, "usr_you").unwrap().unwrap();
        assert_eq!(rows["items"], json!([first]));
        let mut changed = first;
        changed["title"] = "Edited".into();
        super::super::copies::files::save_local_owner(
            &store,
            "usr_you",
            store::array(rows.get("items")),
            &[changed],
        )
        .unwrap();
        assert_eq!(store.kept().unwrap()[0].title, "Edited");
    }
}
