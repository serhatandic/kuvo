//! Reading a whole conversation at once, for what's looked for in it: its rows in stretches, each on
//! a thread and a connection of its own, so a long one is through in a moment and other reads go on.

use std::{
    io,
    path::Path,
    sync::{Arc, atomic::{AtomicUsize, Ordering}},
    time::Duration,
};

use kuvo_store::{message_scan::{MessageScan, Scanned}, sqlite};
use serde_json::Value;

use super::{MessageOrder, SessionStore, TRANSCRIPT, answers, close_ended_thinking, edit_resend, visit_legacy_retention};

/// How many rows a thread takes at a time.
const STRETCH: i64 = 256;
const MOST_THREADS: usize = 8;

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
    /// Has `scan` read the conversation's rows, on several threads and in no order, until it says
    /// it's stopped. None: there's no such conversation.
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
        let (rows, stretches, folder) = tokio::task::spawn_blocking(move || {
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
            Ok((rows, stretches(&db, &scanned)?, folder))
        })
        .await??;
        let threads = std::thread::available_parallelism().map_or(1, |cores| cores.get()).clamp(1, MOST_THREADS).min(stretches.len());
        let shared = Arc::new((rows, stretches, AtomicUsize::new(0), folder.join(TRANSCRIPT)));
        let mut reads = tokio::task::JoinSet::new();
        for _ in 0..threads {
            let shared = shared.clone();
            reads.spawn_blocking(move || {
                let (rows, stretches, next, db) = &*shared;
                let db = sqlite::open_agent_index(db, Duration::from_secs(1)).map_err(io::Error::other)?;
                let mut query = db.prepare("SELECT position, body FROM message WHERE position BETWEEN ?1 AND ?2 ORDER BY position").map_err(io::Error::other)?;
                while let Some(stretch) = stretches.get(next.fetch_add(1, Ordering::Relaxed)) {
                    let mut found = query.query(*stretch).map_err(io::Error::other)?;
                    while let Some(row) = found.next().map_err(io::Error::other)? {
                        if rows.scan.stopped() {
                            return Ok(());
                        }
                        let body = row.get_ref(1).map_err(io::Error::other)?;
                        rows.read(row.get(0).map_err(io::Error::other)?, body.as_bytes().map_err(io::Error::other)?)?;
                    }
                }
                io::Result::Ok(())
            });
        }
        while let Some(read) = reads.join_next().await {
            read??;
        }
        if edit_resend::pending(&folder) {
            return Err(settling());
        }
        Ok(Some(()))
    }
}
