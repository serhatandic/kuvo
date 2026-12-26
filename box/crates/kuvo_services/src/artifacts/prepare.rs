//! Startup preparation for artifacts and library: reading saved conversations for citations
//! (`artifacts/citations-v1.json`) and one-time library backfill (`library/backfill.json`),
//! matching `box/src/link/artifacts/prepare.ts`.

use std::{
    collections::HashMap,
    fs::{self, File},
    io::{self, BufReader, Cursor, Read},
    marker::PhantomData,
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};

use serde::de::{DeserializeSeed, MapAccess, SeqAccess, Visitor};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use super::store::ShownCitation;

#[derive(Clone, Debug)]
pub struct SavedSessionHeader {
    pub folder: PathBuf,
    pub id: String,
    pub parent_id: Option<String>,
    pub directory: Option<String>,
    pub metadata: Option<Value>,
}

pub(crate) fn read_saved_session_headers(sessions_dir: &Path) -> Vec<SavedSessionHeader> {
    fs::read_dir(sessions_dir).into_iter().flatten().flatten().filter_map(|entry| {
        let folder = entry.path();
        if !folder.is_dir() { return None; }
        let val: Value = serde_json::from_str(&kuvo_store::files::text_of(&folder.join("session.json"))?).ok()?;
        let id = val.get("id")?.as_str()?.to_owned();
        Some(SavedSessionHeader {
            folder, id,
            parent_id: val.get("parentID").and_then(Value::as_str).map(str::to_owned),
            directory: val.pointer("/location/directory").and_then(Value::as_str).map(str::to_owned),
            metadata: val.get("metadata").cloned(),
        })
    }).collect()
}

/// COMPAT(2027-03-11): Fold the rows into the caller's small result, never hold an entire conversation
/// in memory. A malformed legacy array contributes nothing (as before); the
/// caller's accumulator is not published until the whole file has been read.
/// Goes when supported upgrades, restores and rollbacks no longer need the old records.
pub(crate) fn fold_saved_messages<A: Default>(
    folder: &Path,
    mut each: impl FnMut(&mut A, Value),
) -> A {
    let mut found = A::default();
    // The current transcript database is authoritative even if a legacy rollback
    // array remains beside it. Its small artifacts column already contains what
    // these two readers need, without all the tool results and inline pictures.
    let current = folder.join("messages-v1.sqlite");
    if current.is_file() {
        if let Ok(conn) = kuvo_store::sqlite::open_agent_index(&current, std::time::Duration::from_secs(1))
            && let Ok(mut stmt) = conn.prepare("SELECT artifacts FROM message WHERE artifacts IS NOT NULL ORDER BY position")
            && let Ok(rows) = stmt.query_map([], |row| row.get::<_, String>(0))
        {
            for row in rows.filter_map(Result::ok).filter_map(|body| serde_json::from_str(&body).ok()) {
                each(&mut found, row);
            }
        }
        return found;
    }
    let sqlite_path = folder.join("transcript-v1.sqlite");
    if sqlite_path.is_file()
        && let Ok(conn) = kuvo_store::sqlite::open_agent_index(&sqlite_path, std::time::Duration::from_secs(1))
        && let Ok(mut stmt) = conn.prepare("SELECT body FROM messages ORDER BY seq ASC")
        && let Ok(rows) = stmt.query_map([], |row| row.get::<_, String>(0))
    {
        for row in rows.filter_map(Result::ok).filter_map(|body| serde_json::from_str(&body).ok()) {
            each(&mut found, row);
        }
        return found;
    }
    let Ok(file) = File::open(folder.join("messages.json")) else { return found };
    let mut json = serde_json::Deserializer::from_reader(BufReader::new(LossyUtf8::new(file)));
    match (FoldRows(&mut each, PhantomData, true)).deserialize(&mut json) {
        Ok(found) if json.end().is_ok() => found,
        _ => A::default(),
    }
}

/// COMPAT(2027-03-11): Legacy files were read with from_utf8_lossy. Keep that behavior without
/// buffering the whole file, including a code point split at a read boundary.
/// Goes when supported upgrades, restores and rollbacks no longer need the old records.
struct LossyUtf8<R> {
    source: R,
    tail: Vec<u8>,
    decoded: Cursor<Vec<u8>>,
}
impl<R: Read> LossyUtf8<R> {
    fn new(source: R) -> Self {
        Self { source, tail: Vec::new(), decoded: Cursor::new(Vec::new()) }
    }
}
impl<R: Read> Read for LossyUtf8<R> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() { return Ok(0); }
        loop {
            let n = self.decoded.read(out)?;
            if n != 0 { return Ok(n); }
            let mut raw = [0; 8192];
            let kept = self.tail.len();
            raw[..kept].copy_from_slice(&self.tail);
            let read = self.source.read(&mut raw[kept..])?;
            let mut end = kept + read;
            if end == 0 { return Ok(0); }
            self.tail.clear();
            if read != 0
                && let Some(last) = raw[..end].utf8_chunks().last()
                && std::str::from_utf8(last.invalid()).is_err_and(|e| e.error_len().is_none())
            {
                end -= last.invalid().len();
                self.tail.extend_from_slice(last.invalid());
            }
            self.decoded.get_mut().clear();
            self.decoded.get_mut().extend_from_slice(String::from_utf8_lossy(&raw[..end]).as_bytes());
            self.decoded.set_position(0);
        }
    }
}

struct FoldRows<'a, A, F>(&'a mut F, PhantomData<fn() -> A>, bool);
impl<'de, A: Default, F: FnMut(&mut A, Value)> DeserializeSeed<'de> for FoldRows<'_, A, F> {
    type Value = A;
    fn deserialize<D: serde::Deserializer<'de>>(self, de: D) -> Result<A, D::Error> {
        de.deserialize_any(self)
    }
}
impl<'de, A: Default, F: FnMut(&mut A, Value)> Visitor<'de> for FoldRows<'_, A, F> {
    type Value = A;
    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("an array of saved messages, or an object containing one")
    }
    fn visit_seq<S: SeqAccess<'de>>(self, mut rows: S) -> Result<A, S::Error> {
        let mut found = A::default();
        while let Some(row) = rows.next_element::<Value>()? {
            (self.0)(&mut found, row);
        }
        Ok(found)
    }
    fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<A, M::Error> {
        let mut found = A::default();
        while let Some(key) = map.next_key::<String>()? {
            if self.2 && key == "messages" {
                found = map.next_value_seed(FoldRows(&mut *self.0, PhantomData, false))?;
            } else {
                // Validate even unused wrapper fields, as the old JSON reader did.
                // Drop each one immediately, rather than retaining the object.
                map.next_value::<Value>()?;
            }
        }
        Ok(found)
    }
    fn visit_unit<E: serde::de::Error>(self) -> Result<A, E> { Ok(A::default()) }
    fn visit_bool<E: serde::de::Error>(self, _: bool) -> Result<A, E> { Ok(A::default()) }
    fn visit_i64<E: serde::de::Error>(self, _: i64) -> Result<A, E> { Ok(A::default()) }
    fn visit_u64<E: serde::de::Error>(self, _: u64) -> Result<A, E> { Ok(A::default()) }
    fn visit_f64<E: serde::de::Error>(self, _: f64) -> Result<A, E> { Ok(A::default()) }
    fn visit_str<E: serde::de::Error>(self, _: &str) -> Result<A, E> { Ok(A::default()) }
}

fn file_stamp(path: &Path) -> Option<(u64, i128)> {
    let meta = fs::metadata(path).ok()?;
    let mtime = meta.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos() as i128);
    Some((meta.len(), mtime))
}

fn revision_key(stamps: &[Option<(u64, i128)>]) -> String {
    let mut hasher = Sha256::new();
    for stamp in stamps {
        match stamp {
            Some((size, mtime)) => hasher.update(format!("{size}:{mtime};").as_bytes()),
            None => hasher.update(b"-;"),
        }
    }
    hex::encode(hasher.finalize())
}

/// COMPAT(2027-03-11): A legacy conversation with none of these markers cannot contribute to a
/// citation or handover. Match escaped JSON conservatively as well; only a
/// bounded buffer and a small overlap are needed, even for very long files.
/// Goes when supported upgrades, restores and rollbacks no longer need the old records.
fn may_have(file: &Path, markers: &[&[u8]]) -> bool {
    let Ok(mut f) = File::open(file) else { return false };
    let finders: Vec<_> = markers.iter().map(|marker| memchr::memmem::Finder::new(marker)).collect();
    let keep = markers.iter().map(|marker| marker.len().saturating_sub(1)).max().unwrap_or(0);
    let (mut buf, mut overlap) = (vec![0u8; 64 * 1024], 0usize);
    loop {
        let n = match f.read(&mut buf[overlap..]) {
            Ok(0) => return false,
            Ok(n) => n,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return true, // let the actual reader try
        };
        let slice = &buf[..overlap + n];
        if finders.iter().any(|finder| finder.find(slice).is_some()) { return true; }
        let len = slice.len();
        overlap = len.min(keep);
        buf.copy_within(len - overlap..len, 0);
    }
}

fn may_have_citations(file: &Path) -> bool {
    may_have(file, &[b":codex-", b"cited-", b"\\u"])
}

pub(crate) fn may_have_handovers(folder: &Path) -> bool {
    folder.join("messages-v1.sqlite").is_file()
        || folder.join("transcript-v1.sqlite").is_file()
        || may_have(&folder.join("messages.json"), &[
            b"show_file", b"generate_image", b"cited-", b"file:",
            crate::artifacts::attachments::ATTACHED_BLOCK.start.as_bytes(), b"\\u",
        ])
}

pub fn citation_update(sessions_dir: &Path, previous: &HashMap<String, String>) -> (Vec<ShownCitation>, HashMap<String, String>) {
    let (mut shown, mut checkpoints) = (HashMap::<String, i64>::new(), HashMap::new());
    for session in read_saved_session_headers(sessions_dir) {
        let files = [
            file_stamp(&session.folder.join("session.json")),
            file_stamp(&session.folder.join("messages-v1.sqlite")),
            file_stamp(&session.folder.join("messages-v1.sqlite-wal")),
            file_stamp(&session.folder.join("transcript-v1.sqlite")),
            file_stamp(&session.folder.join("transcript-v1.sqlite-wal")),
            file_stamp(&session.folder.join("messages.json")),
        ];
        let revision = revision_key(&files);
        let changed = previous.get(&session.id).map(String::as_str) != Some(revision.as_str());
        if changed && (files[1].is_some() || files[3].is_some() || (files[5].is_some() && may_have_citations(&session.folder.join("messages.json")))) {
            let dir = session.directory.as_deref().unwrap_or("/");
            let cited: HashMap<String, i64> = fold_saved_messages(&session.folder, |shown: &mut HashMap<String, i64>, mut message| {
                // (A reply an older bridge kept with Codex's directives as words, as it reads now.)
                kuvo_agents::codex::read_kept_reply(&mut message);
                if message.get("type").and_then(Value::as_str) != Some("assistant") { return; }
                let prefix = format!("cited-{}-", message.get("id").and_then(Value::as_str).unwrap_or(""));
                let at = message.pointer("/time/completed").or_else(|| message.pointer("/time/created")).and_then(Value::as_i64).unwrap_or(0);
                for part in message.get("content").and_then(Value::as_array).into_iter().flatten() {
                    if part.get("type").and_then(Value::as_str) != Some("tool") { continue; }
                    if !part.get("id").and_then(Value::as_str).is_some_and(|id| id.starts_with(&prefix)) { continue; }
                    let Some(raw) = part.pointer("/state/input/path").and_then(Value::as_str) else { continue };
                    let path = Path::new(dir).join(raw).to_string_lossy().into_owned();
                    let entry = shown.entry(path).or_insert(i64::MIN);
                    if at > *entry { *entry = at; }
                }
            });
            for (path, at) in cited {
                let entry = shown.entry(path).or_insert(i64::MIN);
                if at > *entry { *entry = at; }
            }
        }
        checkpoints.insert(session.id, revision);
    }
    (shown.into_iter().map(|(path, at_ms)| ShownCitation { path, at_ms }).collect(), checkpoints)
}

/// What became of the checkpoints since the whole file, a line for each start that found something
/// changed: `{session: revision}`, or null for one that's gone. An earlier Kuvo reads the whole file
/// alone, and reads those conversations again.
const CITATION_CHANGES: &str = "citations-changes-v1.jsonl";
/// The whole file is written again past this, or past what it takes itself.
const MOST_CITATION_CHANGES: usize = 64 * 1024;

pub(crate) fn load_citation_checkpoints(artifacts_root: &Path) -> HashMap<String, String> {
    let mut checkpoints: HashMap<String, String> = kuvo_store::files::text_of(&artifacts_root.join("citations-v1.json"))
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default();
    let lines = std::fs::read(artifacts_root.join(CITATION_CHANGES)).unwrap_or_default();
    for line in kuvo_store::files::complete_journal_prefix(&lines).split(|byte| *byte == b'\n').filter(|line| !line.is_empty()) {
        // (Nothing waits for the disk: after a power cut the end may be anything.)
        let Ok(changes) = serde_json::from_slice::<HashMap<String, Option<String>>>(line) else { break };
        for (id, revision) in changes {
            match revision {
                Some(revision) => checkpoints.insert(id, revision),
                None => checkpoints.remove(&id),
            };
        }
    }
    checkpoints
}

pub(crate) fn save_citation_checkpoints(artifacts_root: &Path, before: &HashMap<String, String>, checkpoints: &HashMap<String, String>) {
    let mut changes: Map<String, Value> = checkpoints.iter().filter(|(id, revision)| before.get(*id) != Some(*revision))
        .map(|(id, revision)| (id.clone(), Value::String(revision.clone()))).collect();
    changes.extend(before.keys().filter(|id| !checkpoints.contains_key(*id)).map(|id| (id.clone(), Value::Null)));
    if changes.is_empty() { return; }
    let (whole, lines) = (artifacts_root.join("citations-v1.json"), artifacts_root.join(CITATION_CHANGES));
    let mut line = Value::Object(changes).to_string().into_bytes();
    line.push(b'\n');
    let kept = std::fs::read(&lines).unwrap_or_default();
    let readable = kuvo_store::files::complete_journal_prefix(&kept);
    let sound = readable.split(|byte| *byte == b'\n').all(|line| line.is_empty() || serde_json::from_slice::<Map<String, Value>>(line).is_ok());
    let most = std::fs::metadata(&whole).map_or(0, |file| (file.len() as usize).max(MOST_CITATION_CHANGES));
    if sound && readable.len() + line.len() <= most
        && kuvo_store::files::append_unflushed(&lines, readable.len() as u64, &line).is_ok()
    {
        return;
    }
    let map: Map<String, Value> = checkpoints.iter().map(|(k, v)| (k.clone(), Value::String(v.clone()))).collect();
    if kuvo_store::files::write_secret(&whole, Value::Object(map).to_string().as_bytes()).is_ok() {
        // (Left there, they'd only have those conversations read again.)
        let _ = std::fs::remove_file(&lines);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_start_saves_the_conversations_that_changed_since_the_last() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path();
        let (whole, lines) = (root.join("citations-v1.json"), root.join(CITATION_CHANGES));
        let all: HashMap<String, String> = (0..500).map(|n| (format!("ses_{n}"), format!("r{n}"))).collect();
        save_citation_checkpoints(root, &HashMap::new(), &all);
        assert_eq!(load_citation_checkpoints(root), all);
        let before = std::fs::read(&whole).unwrap();
        let mut now = all.clone();
        now.insert("ses_3".into(), "later".into());
        now.insert("ses_new".into(), "first".into());
        now.remove("ses_4");
        save_citation_checkpoints(root, &all, &now);
        assert_eq!(load_citation_checkpoints(root), now);
        assert_eq!(std::fs::read(&whole).unwrap(), before);
        assert!(std::fs::metadata(&lines).unwrap().len() < 100);
        save_citation_checkpoints(root, &now, &now);
        assert!(std::fs::metadata(&lines).unwrap().len() < 100, "nothing changed");

        // A line cut short isn't there: those conversations are read again, and the next goes in its place.
        let line = std::fs::read(&lines).unwrap();
        std::fs::write(&lines, &line[..line.len() - 3]).unwrap();
        assert_eq!(load_citation_checkpoints(root), all);
        save_citation_checkpoints(root, &all, &now);
        assert_eq!(load_citation_checkpoints(root), now);
        // A damaged one is let go with all after it.
        std::fs::write(&lines, b"{\"ses_3\": \n{\"ses_3\":\"other\"}\n").unwrap();
        assert_eq!(load_citation_checkpoints(root), all);
        save_citation_checkpoints(root, &all, &now);
        assert!(!lines.exists());
        assert_eq!(load_citation_checkpoints(root), now);
        // The lines have an end.
        for n in 0..3000 {
            let was = now.clone();
            now.insert("ses_3".into(), format!("a later revision, the {n}th"));
            save_citation_checkpoints(root, &was, &now);
            assert!(std::fs::metadata(&lines).map_or(0, |file| file.len()) <= MOST_CITATION_CHANGES as u64);
        }
        assert_eq!(load_citation_checkpoints(root), now);
    }
}
