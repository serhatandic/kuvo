//! Reading a whole conversation at once, for what's looked for in it: its rows in stretches, each on
//! a thread and a connection of its own, so a long one is through in a moment and other reads go on.

use std::{
    io,
    path::Path,
    sync::{Arc, atomic::{AtomicBool, AtomicUsize, Ordering}},
    time::Duration,
};

use kuvo_os::threads::own_thread;
use kuvo_store::{message_scan::{MessageScan, Scanned}, sqlite};
use memchr::memmem;
use serde_json::Value;

use super::{MessageOrder, SessionStore, TRANSCRIPT, answers, close_ended_thinking, edit_resend, visit_legacy_retention};

/// How many rows a thread takes at a time.
const STRETCH: i64 = 256;
const MOST_THREADS: usize = 8;
/// How many bytes of a conversation's rows are read back at most for what the person wrote last.
const READ_BACK: usize = 32 << 20;

/// Has a scan's threads stop as whoever waits for them goes, or as one of them fails.
struct Over(Arc<AtomicBool>);

impl Drop for Over {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

fn settling() -> io::Error {
    io::Error::new(io::ErrorKind::WouldBlock, "A message edit is being settled.")
}

/// The rows as a page of the conversation has them, for `scan` where it wants them.
struct Rows {
    session: String,
    answers: Vec<answers::Answer>,
    scan: Arc<dyn MessageScan>,
}

impl Rows {
    fn read(&self, position: i64, body: &[u8]) -> io::Result<()> {
        if self.scan.wants(position, body) {
            let mut row: Value = serde_json::from_slice(body)?;
            // (It waits for its agent: a page leaves it out too.)
            if row["metadata"]["kuvo"]["steerPending"] == true {
                return Ok(());
            }
            close_ended_thinking(&mut row);
            crate::codex::read_kept_reply(&mut row);
            if !self.answers.is_empty() && answers::candidate(&row) {
                answers::show(&mut row, &self.session, &self.answers);
            }
            self.scan.take(position, row);
        }
        Ok(())
    }
}

/// The stretches of positions to read, newest first.
fn stretches(db: &Path, scanned: &Scanned) -> io::Result<Vec<(i64, i64)>> {
    if let Scanned::Only(ranges) = scanned {
        return Ok(ranges.clone());
    }
    let db = sqlite::open_agent_index(db, Duration::from_secs(1)).map_err(io::Error::other)?;
    let (first, last): (Option<i64>, Option<i64>) = db
        .query_row("SELECT (SELECT min(position) FROM message), (SELECT max(position) FROM message)", [], |row| Ok((row.get(0)?, row.get(1)?)))
        .map_err(io::Error::other)?;
    let (Some(first), Some(last)) = (first, last) else { return Ok(Vec::new()) };
    let first = match scanned {
        Scanned::After(after) => first.max(after + 1),
        _ => first,
    };
    let mut stretches = Vec::new();
    let mut to = last;
    while to >= first {
        let from = first.max(to - STRETCH + 1);
        stretches.push((from, to));
        to = from - 1;
    }
    Ok(stretches)
}

impl SessionStore {
    /// A steer during the same turn counts as new input. Look only at row
    /// identities and types, even when megabytes of output follow it.
    pub(crate) async fn latest_input(&self, id: &str) -> io::Result<Option<String>> {
        use rusqlite::OptionalExtension;
        let Some(folder) = self.folder(id) else { return Ok(None) };
        tokio::task::spawn_blocking(move || {
            let transcript = folder.join(TRANSCRIPT);
            if !transcript.try_exists()? { return Ok(None); }
            let db = sqlite::open_agent_index(&transcript, Duration::from_secs(1)).map_err(io::Error::other)?;
            db.query_row("SELECT id FROM message WHERE json_extract(coalesce(insight, body), '$.type') = 'user'
                ORDER BY position DESC LIMIT 1", [], |row| row.get(0)).optional().map_err(io::Error::other)
        }).await?
    }

    /// The user rows of this conversation that `takes` takes, `most` of them, newest first. It reads
    /// back from the newest row only until it has them, and never more than [`READ_BACK`].
    pub async fn last_user_rows(&self, id: &str, most: usize, takes: impl Fn(&Value) -> bool + Send + 'static) -> io::Result<Vec<Value>> {
        self.user_rows(id, most, MessageOrder::NewestFirst, takes).await
    }

    pub(super) async fn user_rows(&self, id: &str, most: usize, order: MessageOrder, takes: impl Fn(&Value) -> bool + Send + 'static) -> io::Result<Vec<Value>> {
        if self.edit_pending(id) {
            return Err(settling());
        }
        let Some(transcript) = self.folder(id).map(|folder| folder.join(TRANSCRIPT)) else { return Ok(Vec::new()) };
        tokio::task::spawn_blocking(move || {
            // (An older release's transcript is in no database before its first page is read.)
            if !transcript.exists() {
                return Ok(Vec::new());
            }
            let db = sqlite::open_agent_index(&transcript, Duration::from_secs(1)).map_err(io::Error::other)?;
            let mut statement = db.prepare(match order {
                MessageOrder::NewestFirst => "SELECT body FROM message ORDER BY position DESC",
                // A long task's tool output mustn't exhaust the budget before
                // the next message. Insight has the type without the output.
                MessageOrder::OldestFirst => "SELECT body FROM message
                    WHERE json_extract(coalesce(insight, body), '$.type') = 'user' ORDER BY position",
            }).map_err(io::Error::other)?;
            let mut rows = statement.query([]).map_err(io::Error::other)?;
            let (mut found, mut read) = (Vec::new(), 0);
            while found.len() < most && read < READ_BACK && let Some(row) = rows.next().map_err(io::Error::other)? {
                let body = row.get_ref(0).and_then(|body| Ok(body.as_bytes()?)).map_err(io::Error::other)?;
                read += body.len();
                if memmem::find(body, br#""user""#).is_none() {
                    continue;
                }
                let row: Value = serde_json::from_slice(body)?;
                // (One that waits for its agent isn't on any page.)
                if row["type"] == "user" && row["metadata"]["kuvo"]["steerPending"] != true && takes(&row) {
                    found.push(row);
                }
            }
            if matches!(order, MessageOrder::OldestFirst) && read >= READ_BACK && found.len() < most {
                // An incomplete count can't place a message among the first few.
                return Err(io::Error::other("Couldn't read the beginning of this conversation."));
            }
            Ok(found)
        }).await.map_err(io::Error::other)?
    }

    /// Has `scan` read the conversation's rows, on several threads and in no order, until it says
    /// it's stopped. None: there's no such conversation. (On threads of its own: `scan` may wait
    /// for what needs the box's shared ones.)
    pub async fn scan_messages(&self, id: &str, scanned: Scanned, scan: Arc<dyn MessageScan>) -> io::Result<Option<()>> {
        if self.edit_pending(id) {
            return Err(settling());
        }
        // (An older release's transcript is taken into the database by its first page.)
        if self.message_page(id, None, 1, MessageOrder::NewestFirst).await?.is_none() {
            return Ok(None);
        }
        let Some(folder) = self.folder(id) else { return Ok(None) };
        let session = id.to_owned();
        let (rows, stretches, folder) = own_thread("kuvo-scan", move || {
            let db = folder.join(TRANSCRIPT);
            let answers = answers::answers(&folder, &session)?;
            let rows = Rows { session, answers, scan };
            if !db.try_exists()? {
                let mut position = 0;
                let mut failed = None;
                visit_legacy_retention(&folder, &mut |each: &[Value]| {
                    for row in each {
                        position += 1;
                        let within = match &scanned {
                            Scanned::All => true,
                            Scanned::After(after) => position > *after,
                            Scanned::Only(ranges) => ranges.iter().any(|(from, to)| (*from..=*to).contains(&position)),
                        };
                        if within && !rows.scan.stopped() && let Err(error) = rows.read(position, row.to_string().as_bytes()) {
                            failed = Some(error);
                        }
                    }
                })?;
                return failed.map_or(Ok((rows, Vec::new(), folder)), Err);
            }
            io::Result::Ok((rows, stretches(&db, &scanned)?, folder))
        })
        .await??;
        let threads = std::thread::available_parallelism().map_or(1, |cores| cores.get()).clamp(1, MOST_THREADS).min(stretches.len());
        let shared = Arc::new((rows, stretches, AtomicUsize::new(0), folder.join(TRANSCRIPT)));
        let over = Over(Arc::default());
        let mut reads = tokio::task::JoinSet::new();
        for _ in 0..threads {
            let (shared, over) = (shared.clone(), over.0.clone());
            reads.spawn(own_thread("kuvo-scan", move || {
                let (rows, stretches, next, db) = &*shared;
                let db = sqlite::open_agent_index(db, Duration::from_secs(1)).map_err(io::Error::other)?;
                let mut query = db.prepare("SELECT position, body FROM message WHERE position BETWEEN ?1 AND ?2 ORDER BY position").map_err(io::Error::other)?;
                while let Some(stretch) = stretches.get(next.fetch_add(1, Ordering::Relaxed)) {
                    let mut found = query.query(*stretch).map_err(io::Error::other)?;
                    while let Some(row) = found.next().map_err(io::Error::other)? {
                        if over.load(Ordering::Relaxed) || rows.scan.stopped() {
                            return Ok(());
                        }
                        let body = row.get_ref(1).map_err(io::Error::other)?;
                        rows.read(row.get(0).map_err(io::Error::other)?, body.as_bytes().map_err(io::Error::other)?)?;
                    }
                }
                io::Result::Ok(())
            }));
        }
        while let Some(read) = reads.join_next().await {
            read???;
        }
        if edit_resend::pending(&folder) {
            return Err(settling());
        }
        Ok(Some(()))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::READ_BACK;
    use crate::session_store::SessionStore;

    const ID: &str = "ses_written";

    #[tokio::test]
    async fn the_last_user_rows_are_read_back_to_and_no_further() {
        let temp = tempfile::tempdir().unwrap();
        let store = SessionStore::new(temp.path().to_owned());
        let header = json!({ "id": ID, "time": { "created": 1 }, "location": { "directory": temp.path() } });
        store.create(header.as_object().unwrap().clone()).await.unwrap();
        let user = |n: usize| json!({ "type": "user", "id": format!("msg_{n}"), "text": format!("Part {n}") });
        let step = |n: usize, output: &str| json!({ "type": "assistant", "id": format!("msg_{n}"), "content": [{ "type": "tool", "name": "user", "state": { "output": output } }] });
        let last = async |most| -> Vec<String> {
            let rows = store.last_user_rows(ID, most, |row| row["id"] != "msg_3").await.unwrap();
            rows.iter().map(|row| row["id"].as_str().unwrap().to_owned()).collect()
        };
        assert!(last(3).await.is_empty());
        let mut waits = user(5);
        waits["metadata"] = json!({ "kuvo": { "steerPending": true } });
        store.write_messages(ID, vec![user(1), user(2), user(3), user(4), step(9, ""), waits]).await.unwrap();
        assert_eq!(last(2).await, ["msg_4", "msg_2"]);
        assert_eq!(last(9).await, ["msg_4", "msg_2", "msg_1"]);
        let long = "x".repeat(READ_BACK / 8);
        let steps: Vec<Value> = (10..19).map(|n| step(n, &long)).collect();
        store.write_messages(ID, steps).await.unwrap();
        store.write_messages(ID, vec![user(20)]).await.unwrap();
        assert_eq!(last(9).await, ["msg_20"], "what's further back isn't read");
        let first = store.user_rows(ID, 5, super::MessageOrder::OldestFirst, |_| true).await.unwrap();
        assert_eq!(first[4]["id"], "msg_20", "the long task doesn't hide an early job change");
    }
}
