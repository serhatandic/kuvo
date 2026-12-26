//! Branches copy the transcript prefix and its lineage, never the maker's native thread.
use super::{FORMAT, SessionStore, TRANSCRIPT, read_agent, read_header, write_messages};
use kuvo_store::files;
use serde::de::{IgnoredAny, SeqAccess, Visitor};
use serde_json::{Map, Value, json};
use std::{
    fmt, fs,
    io::{self, ErrorKind},
    path::Path,
};

impl SessionStore {
    pub async fn branch(&self, id: &str, before: &str) -> io::Result<Value> {
        self.prepare(id).await;
        let source = id.to_owned();
        let before = before.to_owned();
        let root = self.root.clone();
        let made = self.mutate_existing_with(id, move |folder| {
            kuvo_store::sqlite::close_progress(folder);
            let _change = kuvo_store::attachment_changes::begin();
            let header = read_header(folder, &source)?.ok_or_else(missing_session)?;
            if header.parent().is_some() {
                return Err(io::Error::new(
                    ErrorKind::PermissionDenied,
                    "A subagent's conversation can't be branched. Branch the conversation it works for.",
                ));
            }
            let fields = header.into_fields();
            let id = SessionStore::make_id("ses")?;
            let at = crate::turn_projection::now();
            let mut made = json!({
                "id":id,"cost":0,
                "tokens":{"input":0,"output":0,"reasoning":0,"cache":{"read":0,"write":0}},
                "time":{"created":at,"updated":at}
            }).as_object().cloned().expect("header");
            for key in ["projectID","agent","model","title","location","permissions","metadata"] {
                if let Some(value) = fields.get(key) {
                    made.insert(key.into(), value.clone());
                }
            }
            {
                let metadata = made.entry("metadata").or_insert_with(|| json!({}));
                if !metadata.is_object() { *metadata = json!({}); }
                let metadata = metadata.as_object_mut().expect("metadata");
                for key in ["kuvo.pinned", "kuvo.archived"] { metadata.remove(key); }
                let kuvo = metadata.entry("kuvo").or_insert_with(|| json!({}));
                if !kuvo.is_object() { *kuvo = json!({}); }
                let kuvo = kuvo.as_object_mut().expect("lineage");
                for key in ["branchedFrom","handoffFrom","handoffTo","startedBy","beside","carriedFrom"] {
                    kuvo.remove(key);
                }
                kuvo.insert("branchedFrom".into(), json!(source));
            }
            files::private_folder(&root)?;
            let stage = tempfile::Builder::new().prefix(".branch-").tempdir_in(&root)?;
            files::write_new(
                &stage.path().join("session.json"),
                &serde_json::to_vec(&FORMAT.encode(made.clone()))?,
            )?;
            let agent = read_agent(folder)?;
            let mut kept = Map::new();
            for key in ["kuvoInstructions"] {
                if let Some(value) = agent.get(key) { kept.insert(key.into(), value.clone()); }
            }
            if !kept.is_empty() {
                files::write_new(&stage.path().join("agent.json"), &serde_json::to_vec(&kept)?)?;
            }
            copy_before(folder, stage.path(), &source, &before)?;
            let destination = root.join(&id);
            if destination.try_exists()? { return Err(ErrorKind::AlreadyExists.into()); }
            files::replace_synced(stage.path(), &destination)?;
            Ok(Value::Object(made))
        }).await?.ok_or_else(missing_session)?;
        // (Listed again at once, not only once the folder's watch tells of it.)
        if let Some(made) = made["id"].as_str() {
            self.listed.written(made);
        }
        Ok(made)
    }
}
fn missing_session() -> io::Error {
    io::Error::new(ErrorKind::NotFound, "There's no such conversation here.")
}
fn missing_message() -> io::Error {
    io::Error::new(
        ErrorKind::NotFound,
        "That message isn't in this conversation.",
    )
}
struct Copier<'a> {
    source: &'a str,
    before: &'a str,
    to: &'a Path,
    rows: Vec<Value>,
}
impl Copier<'_> {
    fn push(&mut self, mut row: Value) -> io::Result<bool> {
        if row["id"].as_str() == Some(self.before) {
            return Ok(false);
        }
        if let Some(time) = row.get_mut("time").and_then(Value::as_object_mut) {
            time.entry("usageSession")
                .or_insert_with(|| json!(self.source));
        }
        self.rows.push(row);
        if self.rows.len() >= 128 {
            self.flush()?;
        }
        Ok(true)
    }
    fn flush(&mut self) -> io::Result<()> {
        if !self.rows.is_empty() {
            write_messages(self.to, std::mem::take(&mut self.rows))?;
        }
        Ok(())
    }
}
impl<'de> Visitor<'de> for &mut Copier<'_> {
    type Value = bool;
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("saved messages")
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<bool, A::Error> {
        while let Some(row) = seq.next_element::<Value>()? {
            if !self.push(row).map_err(serde::de::Error::custom)? {
                while seq.next_element::<IgnoredAny>()?.is_some() {}
                return Ok(true);
            }
        }
        Ok(false)
    }
}
fn copy_before(folder: &Path, to: &Path, source: &str, before: &str) -> io::Result<()> {
    let mut copy = Copier {
        source,
        before,
        to,
        rows: Vec::new(),
    };
    if folder.join(TRANSCRIPT).try_exists()? {
        let db = kuvo_store::sqlite::open_agent_index(
            &folder.join(TRANSCRIPT),
            std::time::Duration::from_secs(1),
        )
        .map_err(io::Error::other)?;
        let start: i64 = db
            .query_row(
                "SELECT position FROM message WHERE id=?1 ORDER BY position LIMIT 1",
                [before],
                |row| row.get(0),
            )
            .map_err(|error| {
                if matches!(error, rusqlite::Error::QueryReturnedNoRows) {
                    missing_message()
                } else {
                    io::Error::other(error)
                }
            })?;
        let mut query = db
            .prepare("SELECT body FROM message WHERE position < ?1 ORDER BY position")
            .map_err(io::Error::other)?;
        let mut rows = query.query([start]).map_err(io::Error::other)?;
        while let Some(row) = rows.next().map_err(io::Error::other)? {
            let body: String = row.get(0).map_err(io::Error::other)?;
            copy.push(serde_json::from_str(&body)?)?;
        }
    } else {
        let file = fs::File::open(folder.join("messages.json")).map_err(|error| {
            if error.kind() == ErrorKind::NotFound {
                missing_message()
            } else {
                error
            }
        })?;
        let mut parser = serde_json::Deserializer::from_reader(io::BufReader::new(file));
        if !serde::de::Deserializer::deserialize_seq(&mut parser, &mut copy)? {
            return Err(missing_message());
        }
        parser.end()?;
    }
    copy.flush()
}
