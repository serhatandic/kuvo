//! Work Queue and in-flight session work that keeps a computer from joining
//! another setup. A running resident keeps lock files and empty lists in these
//! folders, so only kept numbers, items, labels and pending exchanges count.

use std::{collections::HashSet, fs, io, time::SystemTime};

use serde_json::Value;

use crate::{Error, storage::Files};

const QUEUE: &str = "run/work-queue";
/// How long a forwarded queue request is waited for, then sent again.
const FORWARD_WAIT: u64 = 20_000;
const FORWARD_FILE_WAIT: u64 = 60_000;
const FORWARD_AGAIN: u64 = 5_000;

pub(super) fn has_queue_or_session_work(files: &Files, now: u64) -> Result<bool, Error> {
    Ok(numbers_in_use(files)?
        || kept_items(files)?
        || labels_kept(files)?
        || files.read::<Value>(&format!("{QUEUE}/categories.json"))?.is_some_and(|value| !value.is_null())
        || unanswered_asks(files)?
        || waiting_forwards(files, now)?
        || files
            .read::<Value>("run/work/wakes.json")?
            .is_some_and(|wakes| wakes.as_object().is_some_and(|wakes| !wakes.is_empty()))
        || background_work(files)?)
}

fn numbers_in_use(files: &Files) -> Result<bool, Error> {
    let Some(numbers) = files.read::<Value>(&format!("{QUEUE}/numbers.json"))? else {
        return Ok(false);
    };
    let filled = |field: &str| match &numbers[field] {
        Value::Array(rows) => !rows.is_empty(),
        Value::Object(rows) => !rows.is_empty(),
        _ => false,
    };
    let asking = numbers["asking"]["id"].is_string()
        && numbers["asking"]["count"].is_number()
        && numbers["asking"]["since"].is_number();
    Ok(numbers["next"].as_u64().is_some_and(|next| next > 1)
        || asking
        || ["leases", "used", "given", "granted"].into_iter().any(filled))
}

/// Format 1 keeps an owner's rows in `<owner>.json` under `items`. Format 2 keeps
/// only a header there (no `items`) and each row in `<owner>~<hex id>.json`. An
/// item file counts only beside a format 2 header: under a format 1 one the old
/// document is still authoritative (a conversion was interrupted), and one with
/// no header at all belongs to no queue (it's set aside on the next edit).
///
/// The running box may write the folder meanwhile (converting it to format 2, or
/// handing an item from one owner to another), and this check doesn't hold its
/// lock: "no work" is answered only if no file changed during the scan.
fn kept_items(files: &Files) -> Result<bool, Error> {
    // (A change journaled but not yet written to the item files is kept work too.)
    if files.read::<Value>(&format!("{QUEUE}/copy-transition.json"))?.is_some() {
        return Ok(true);
    }
    let folder = format!("{QUEUE}/queues");
    let before = queue_stamp(files, &folder)?;
    if kept_in(files, &folder)? {
        return Ok(true);
    }
    if queue_stamp(files, &folder)? != before {
        return Err(Error::Invalid("Work Queue store"));
    }
    Ok(false)
}

/// Each file's name and identity: a replaced or rewritten file has a new one.
fn queue_stamp(files: &Files, folder: &str) -> Result<Vec<(String, u64, u64, Option<SystemTime>)>, Error> {
    let mut stamp = Vec::new();
    for name in files.names(folder)? {
        let path = files.path(&format!("{folder}/{name}"));
        match fs::symlink_metadata(&path) {
            Ok(meta) => stamp.push((name, meta.len(), file_id(&meta), meta.modified().ok())),
            Err(error) if error.kind() == io::ErrorKind::NotFound => stamp.push((name, 0, 0, None)),
            Err(source) => return Err(Error::File { action: "reading", path, source }),
        }
    }
    stamp.sort();
    Ok(stamp)
}

#[cfg(unix)]
fn file_id(meta: &fs::Metadata) -> u64 {
    std::os::unix::fs::MetadataExt::ino(meta)
}

#[cfg(not(unix))]
fn file_id(_: &fs::Metadata) -> u64 {
    0
}

fn kept_in(files: &Files, folder: &str) -> Result<bool, Error> {
    let mut headers = HashSet::new();
    let mut item_files = Vec::new();
    for name in files.names(folder)? {
        let Some(stem) = name.strip_suffix(".json") else {
            continue;
        };
        if let Some((owner, _)) = stem.split_once('~') {
            item_files.push((owner.to_owned(), name.clone()));
            continue;
        }
        let Some(queue) = files.read::<Value>(&format!("{folder}/{name}"))? else {
            continue;
        };
        if legacy_version(&queue) {
            if holds_items(&queue)? {
                return Ok(true);
            }
        } else if queue["formatVersion"] == 2 && queue.get("items").is_none() {
            headers.insert(stem.to_owned());
        } else {
            return Err(Error::Invalid("Work Queue store"));
        }
    }
    for (owner, name) in item_files {
        if !headers.contains(&owner) {
            continue;
        }
        if let Some(item) = files.read::<Value>(&format!("{folder}/{name}"))?
            && holds_items(&item)?
        {
            return Ok(true);
        }
    }
    Ok(false)
}

fn holds_items(queue: &Value) -> Result<bool, Error> {
    let items = queue["items"]
        .as_array()
        .ok_or(Error::Invalid("Work Queue store"))?;
    if items.iter().any(|item| item["id"].is_string()) {
        return Ok(true);
    }
    if !items.is_empty() {
        return Err(Error::Invalid("Work Queue item"));
    }
    Ok(false)
}

fn labels_kept(files: &Files) -> Result<bool, Error> {
    let Some(labels) = files.read::<Value>(&format!("{QUEUE}/labels.json"))? else {
        return Ok(false);
    };
    Ok(["labels", "removed"]
        .into_iter()
        .any(|field| labels[field].as_array().is_some_and(|rows| !rows.is_empty())))
}

fn unanswered_asks(files: &Files) -> Result<bool, Error> {
    let Some(asks) = files.read::<Value>("run/work/asks.json")? else {
        return Ok(false);
    };
    let Some(asks) = asks["asks"].as_array() else {
        return Ok(true);
    };
    Ok(asks.iter().any(|ask| {
        !ask.is_object()
            || ask["answered"] != true
            || (ask["late"] == true && ask["toldLate"] != true)
    }))
}

// COMPAT(2027-03-11): Read queues from before the per-item format while bringing in work. Goes when supported upgrades, restores and rollbacks no longer need the old records.
fn legacy_version(record: &Value) -> bool {
    matches!(record.get("formatVersion"), None | Some(Value::Null))
        || record["formatVersion"] == 0
        || record["formatVersion"] == 1
}

/// A forwarded request still waits while its spool is unknown or its act is in time.
fn pending_forward(spool: Option<&Value>, now: u64) -> bool {
    let Some(spool) = spool.filter(|value| value.is_object()) else {
        return true;
    };
    let scoped = spool.get("scopedAct").is_some();
    if scoped && (spool.get("act").is_some() || !spool["scopedAct"].is_object()) {
        return true;
    }
    let act = if scoped { &spool["scopedAct"] } else { &spool["act"] };
    let records = [spool, act, if scoped { &spool["grant"] } else { &Value::Null }];
    if !records
        .iter()
        .all(|record| !record.is_object() || legacy_version(record))
    {
        return true;
    }
    let Some(at) = act["at"].as_u64() else {
        return false;
    };
    let wait = if act["action"] == "file" || act["area"] == "backup" {
        FORWARD_FILE_WAIT
    } else if (act["area"] == "setup" || act["area"] == "addComputer") && act["method"] != "GET" {
        2 * FORWARD_WAIT + FORWARD_AGAIN
    } else {
        FORWARD_WAIT
    };
    now.saturating_sub(at) <= wait + FORWARD_AGAIN
}

fn waiting_forwards(files: &Files, now: u64) -> Result<bool, Error> {
    let folder = format!("{QUEUE}/forward");
    let names: HashSet<String> = files.names(&folder)?.into_iter().collect();
    for name in &names {
        let Some(id) = name
            .strip_suffix(".json")
            .filter(|id| !id.ends_with(".answer"))
            .filter(|id| {
                id.strip_prefix("wqa_").is_some_and(|rest| {
                    (16..=40).contains(&rest.len())
                        && rest
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
                })
            })
        else {
            continue;
        };
        let answer = format!("{id}.answer.json");
        let waiting = if names.contains(&answer) {
            files
                .read::<Value>(&format!("{folder}/{answer}"))?
                .is_none_or(|answer| !legacy_version(&answer))
        } else {
            pending_forward(files.read::<Value>(&format!("{folder}/{name}"))?.as_ref(), now)
        };
        if waiting {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Background commands, subagents or tasks a session still has running.
fn background_work(files: &Files) -> Result<bool, Error> {
    let Some(places) = files.read::<Value>("run/work/background.json")? else {
        return Ok(false);
    };
    Ok(places.as_object().is_some_and(|places| {
        places.values().any(|place| {
            place["sessions"].as_object().is_some_and(|sessions| {
                sessions.values().any(|work| {
                    ["commands", "subagents", "tasks"]
                        .into_iter()
                        .any(|kind| work[kind].as_array().is_some_and(|rows| !rows.is_empty()))
                })
            })
        })
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const QUEUES: &str = "run/work-queue/queues";

    fn home() -> (tempfile::TempDir, Files) {
        let dir = tempfile::tempdir().unwrap();
        let files = Files::new(dir.path().to_path_buf());
        std::fs::create_dir_all(files.path(QUEUES)).unwrap();
        (dir, files)
    }

    fn put(files: &Files, name: &str, value: Value) {
        std::fs::write(files.path(&format!("{QUEUES}/{name}")), value.to_string()).unwrap();
    }

    /// Saved as the box saves it: a header without rows, then one file per row.
    fn header(files: &Files, owner: &str) {
        put(files, &format!("{owner}.json"), json!({"formatVersion": 2, "owner": owner}));
    }

    fn item_file(files: &Files, owner: &str, id: &str) {
        put(
            files,
            &format!("{owner}~{}.json", hex::encode(id)),
            json!({"formatVersion": 1, "owner": owner,
                   "items": [{"id": id, "owner": owner, "title": "Kept", "status": "todo"}]}),
        );
    }

    #[test]
    fn a_per_item_queue_with_only_empty_owners_keeps_no_work() {
        let (_dir, files) = home();
        header(&files, "usr_you");
        header(&files, "ses_emptied");
        assert!(!has_queue_or_session_work(&files, 0).unwrap());
    }

    #[test]
    fn a_per_item_queue_with_an_item_keeps_work() {
        let (_dir, files) = home();
        header(&files, "ses_emptied");
        header(&files, "usr_you");
        item_file(&files, "usr_you", "wqi_aaaaaaaaaaaaaaaaaaaa");
        assert!(has_queue_or_session_work(&files, 0).unwrap());
    }

    #[test]
    fn an_ownerless_leftover_item_file_is_not_kept_work() {
        let (_dir, files) = home();
        header(&files, "usr_you");
        // (Its owner's header is gone: the item lives on in the queue it was handed to.)
        item_file(&files, "ses_gone", "wqi_bbbbbbbbbbbbbbbbbbbb");
        assert!(!has_queue_or_session_work(&files, 0).unwrap());
    }

    #[test]
    fn whole_file_queues_are_still_read() {
        let (_dir, files) = home();
        put(&files, "usr_you.json", json!({"formatVersion": 1, "owner": "usr_you", "items": []}));
        put(&files, "ses_old.json", json!({"owner": "ses_old", "items": []}));
        assert!(!has_queue_or_session_work(&files, 0).unwrap());

        put(
            &files,
            "ses_old.json",
            json!({"owner": "ses_old", "items": [{"id": "wqi_cccccccccccccccccccc", "title": "Kept"}]}),
        );
        assert!(has_queue_or_session_work(&files, 0).unwrap());
    }

    #[test]
    fn rows_staged_under_a_whole_file_owner_are_not_read_twice_or_instead() {
        let (_dir, files) = home();
        // (An interrupted conversion: the old document is still the queue.)
        put(&files, "usr_you.json", json!({"formatVersion": 1, "owner": "usr_you", "items": []}));
        item_file(&files, "usr_you", "wqi_dddddddddddddddddddd");
        assert!(!has_queue_or_session_work(&files, 0).unwrap());
    }

    #[test]
    fn a_change_journaled_but_not_yet_written_is_kept_work() {
        let (_dir, files) = home();
        header(&files, "usr_you");
        std::fs::write(
            files.path("run/work-queue/copy-transition.json"),
            json!({"OwnItems": {"patches": {"usr_you": {"put": [{"id": "wqi_eeeeeeeeeeeeeeeeeeee", "title": "Kept"}], "remove": []}}}}).to_string(),
        )
        .unwrap();
        assert!(has_queue_or_session_work(&files, 0).unwrap());
    }

    #[test]
    fn an_unreadable_owner_still_refuses_to_answer() {
        let (_dir, files) = home();
        put(&files, "usr_you.json", json!({"formatVersion": 2, "owner": "usr_you", "items": []}));
        assert!(has_queue_or_session_work(&files, 0).is_err());
        put(&files, "usr_you.json", json!({"formatVersion": 3, "owner": "usr_you"}));
        assert!(has_queue_or_session_work(&files, 0).is_err());
        put(&files, "usr_you.json", json!({"formatVersion": 1, "owner": "usr_you"}));
        assert!(has_queue_or_session_work(&files, 0).is_err());
    }
}
