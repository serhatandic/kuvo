//! A bounded, private tail of finished holders' output for diagnosing delivery.

use super::{Record, valid_id};
use std::{
    collections::BTreeSet,
    fs, io,
    io::{Read, Seek, SeekFrom, Write},
    path::Path,
    time::{Duration, SystemTime},
};

const MAX_BYTES: u64 = 128_000_000;
const MAX_JOURNALS: usize = 16;

#[test]
fn a_cut_journal_is_only_evidence_after_its_holder_dies() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path();
    let id = "a0f7f8ca58ab";
    let name = format!("{id}.journal");
    assert!(!retain(dir, id).unwrap());
    for bytes in ["", r#"{"seq":1,"data":"par"#] {
        fs::write(dir.join(&name), bytes).unwrap();
        assert_eq!(retain(dir, id).unwrap(), !bytes.is_empty());
        if !bytes.is_empty() {
            assert_eq!(fs::read_to_string(dir.join("evidence").join(&name)).unwrap(), bytes);
        }
    }
}
const MAX_AGE: Duration = Duration::from_secs(7 * 24 * 60 * 60);

/// The sessions currently named by a holder; lifecycle events remember changes
/// without accumulating the history in every subsequent log record.
pub(super) fn sessions(record: &Record) -> BTreeSet<String> {
    let mut sessions = BTreeSet::new();
    if let Some(session) = record
        .meta
        .get("session")
        .and_then(serde_json::Value::as_str)
    {
        sessions.insert(session.to_owned());
    }
    if let Ok(turns) = record.turns() {
        sessions.extend(turns.into_values().map(|turn| turn.session));
    }
    sessions
}

pub(super) fn report(
    lifecycle: &Path,
    record: &Record,
    sessions: &BTreeSet<String>,
    event: &str,
    details: serde_json::Value,
) {
    let mut line = serde_json::json!({
        // Keep the full timestamp for the journal, rather than a numeric epoch.
        "at": jiff::Timestamp::now().to_string(),
        "event": event,
        "id": record.id,
        "holder": record.pid,
        "child": record.child,
        "bridge": record.bridge,
        "provider": record.meta.get("provider"),
        "sessions": sessions,
        "generation": record.generation,
    });
    if let Some(fields) = details.as_object() {
        line.as_object_mut()
            .expect("lifecycle event is an object")
            .extend(fields.clone());
    }
    if !lifecycle.exists() {
        let _ = kuvo_store::files::create_empty_unflushed(lifecycle);
    }
    if let Ok(mut file) = fs::OpenOptions::new().read(true).append(true).open(lifecycle) {
        // Several holders append here. Leave a torn diagnostic on a line of its own.
        let mut end = [0];
        let cut = file.seek(SeekFrom::End(-1)).is_ok() && file.read_exact(&mut end).is_ok() && end != [b'\n'];
        let separator = if cut { "\n" } else { "" };
        let _ = file.write_all(format!("{separator}{line}\n").as_bytes());
    }
}

/// No live records, controller keys or sockets are retained here. A stale
/// holder's journal is useful too, even when it could not report its own exit.
pub(super) fn retain(folder: &Path, id: &str) -> io::Result<bool> {
    let source = folder.join(format!("{id}.journal"));
    let metadata = match fs::metadata(&source) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    let evidence = folder.join("evidence");
    kuvo_store::files::private_folder(&evidence)?;
    let destination = evidence.join(format!("{id}.journal"));
    if metadata.len() > 0 && metadata.len() <= MAX_BYTES {
        fs::rename(&source, &destination)?;
    }

    // Do not add an idle timer for diagnostics. Prune whenever a holder leaves
    // (including a stale holder found after a crash).
    // Compare file modification times as SystemTime without losing precision.
    let now = SystemTime::now();
    let mut journals = fs::read_dir(&evidence)?
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let name = entry.file_name();
            if !valid_id(name.to_str()?.strip_suffix(".journal")?) {
                return None;
            }
            let metadata = entry.metadata().ok()?;
            let modified = metadata.modified().ok()?;
            metadata
                .is_file()
                .then_some((modified, metadata.len(), entry.path()))
        })
        .collect::<Vec<_>>();
    journals.sort_unstable_by(|a, b| b.0.cmp(&a.0).then_with(|| a.2.cmp(&b.2)));
    let mut count = 0;
    let mut bytes = 0u64;
    for (modified, size, path) in journals {
        if now.duration_since(modified).is_ok_and(|age| age > MAX_AGE)
            || count >= MAX_JOURNALS
            || bytes.saturating_add(size) > MAX_BYTES
        {
            let _ = fs::remove_file(path);
        } else {
            count += 1;
            bytes += size;
        }
    }
    Ok(destination.exists())
}
