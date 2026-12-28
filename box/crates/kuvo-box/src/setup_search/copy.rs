//! Only the rental publishes. An acknowledged batch is also a restart point. Comparing
//! revisions after a lost reply costs a digest when current, and only the differing
//! groups of IDs on a gap. A reconnect never unconditionally replaces the file.

use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::Path,
};

use kuvo_engine::search_copy::{self, Catalog, Header};
use kuvo_peers::copy_delta::{apply, between, digest};
use kuvo_store::sqlite;
use kuvo_wire::keys::{decode, encode};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;

/// A single long Unicode text can be larger. The memory mail limit still applies.
const BATCH: usize = 256 * 1024;
const MAX: usize = 8 * 1024 * 1024;
type Versions = BTreeMap<String, u64>;

#[derive(Serialize, Deserialize)]
pub(super) enum Send {
    Check(String),
    Missing(Vec<u8>),
    Change { base: String, revision: String, complete: bool, gone: Vec<String>, rows: Vec<Row> },
}

#[derive(Serialize, Deserialize)]
pub(super) struct Row {
    header: Header,
    words: Words,
}

#[derive(Serialize, Deserialize)]
enum Words {
    Whole(String),
    Delta(Value),
}

#[derive(Serialize, Deserialize)]
pub(super) enum Reply {
    At { revision: String, complete: bool },
    Groups(BTreeMap<u8, String>),
    Have(Versions),
}

pub(super) fn pack(value: &impl Serialize) -> io::Result<String> {
    let bytes = serde_json::to_vec(value)?;
    if bytes.len() > MAX {
        return Err(invalid());
    }
    Ok(encode(&zstd::bulk::compress(&bytes, 3)?))
}

pub(super) fn unpack<T: DeserializeOwned>(value: &Value) -> io::Result<T> {
    let bytes = value.as_str().and_then(decode).ok_or_else(invalid)?;
    Ok(serde_json::from_slice(&zstd::bulk::decompress(&bytes, MAX)?)?)
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "Search revisions disagree")
}

fn revision(versions: &Versions) -> String {
    digest(&serde_json::to_vec(versions).expect("session revisions"))
}

fn slot(id: &str) -> u8 {
    use sha2::{Digest, Sha256};
    Sha256::digest(id)[0]
}

fn groups(versions: &Versions) -> BTreeMap<u8, String> {
    let mut groups = BTreeMap::<u8, Versions>::new();
    for (id, version) in versions {
        groups.entry(slot(id)).or_default().insert(id.clone(), *version);
    }
    groups.into_iter().map(|(key, rows)| (key, revision(&rows))).collect()
}

/// The sender keeps no durable ledger. The holder's actual rows decide what to resume.
pub(super) struct Plan {
    pub(super) catalog: Catalog,
    pub(super) have: Versions,
    pub(super) complete: bool,
}

impl Plan {
    pub(super) fn check(&self) -> Send {
        Send::Check(revision(&self.catalog.ready))
    }

    pub(super) fn resume(&mut self, reply: Reply) -> io::Result<Option<Send>> {
        let other = match reply {
            Reply::At { revision: at, complete } => {
                if at != revision(&self.catalog.ready) {
                    return Err(invalid());
                }
                self.have = self.catalog.ready.clone();
                self.complete = complete;
                return Ok(None);
            }
            Reply::Have(rows) => {
                self.have.extend(rows);
                return Ok(None);
            }
            Reply::Groups(groups) => groups,
        };
        let ours = groups(&self.catalog.ready);
        let missing: BTreeSet<_> = other.keys().copied().filter(|key| other.get(key) != ours.get(key)).collect();
        self.have = self
            .catalog
            .ready
            .iter()
            .filter(|(id, _)| {
                let key = slot(id);
                !missing.contains(&key) && other.contains_key(&key)
            })
            .map(|(id, rev)| (id.clone(), *rev))
            .collect();
        Ok((!missing.is_empty()).then(|| Send::Missing(missing.into_iter().collect())))
    }

    /// No payload at all for a round that changed nothing. An empty first index has
    /// a receipt too, so a missing file never looks like a successful empty search.
    pub(super) fn next(
        &mut self,
        mut read: impl FnMut(&str, u64, Option<u64>) -> io::Result<Option<(String, Option<String>)>>,
    ) -> io::Result<Option<Send>> {
        let gone: Vec<_> =
            self.have.keys().filter(|id| !self.catalog.headers.contains_key(*id)).take(1024).cloned().collect();
        let mut rows = Vec::new();
        let mut bytes = 0;
        for (id, updated) in &self.catalog.ready {
            if self.have.get(id) == Some(updated) {
                continue;
            }
            let Some((text, old)) = read(id, *updated, self.have.get(id).copied())? else { return Err(invalid()) };
            let header = self.catalog.headers[id].clone();
            bytes += text.len() + header.id.len() + 64;
            let delta =
                old.filter(|_| self.have.contains_key(id)).and_then(|old| between(old.as_bytes(), text.as_bytes()));
            let words = delta.map_or(Words::Whole(text), Words::Delta);
            rows.push(Row { header, words });
            if bytes >= BATCH || rows.len() == 256 {
                break;
            }
        }
        let base = revision(&self.have);
        for id in &gone {
            self.have.remove(id);
        }
        for row in &rows {
            self.have.insert(row.header.id.clone(), row.header.updated);
        }
        let complete = self.catalog.headers.len() == self.catalog.ready.len() && self.catalog.ready == self.have;
        if gone.is_empty() && rows.is_empty() && complete == self.complete {
            return Ok(None);
        }
        self.complete = complete;
        Ok(Some(Send::Change { base, revision: revision(&self.have), complete, gone, rows }))
    }

    pub(super) fn accepts(&self, reply: &Reply) -> bool {
        matches!(reply, Reply::At {revision: at, complete} if *complete == self.complete && *at == revision(&self.have))
    }
}

fn versions(db: &Connection) -> rusqlite::Result<Versions> {
    db.prepare("SELECT session,updated FROM conversation JOIN header USING(session) JOIN words USING(n)")?
        .query_map([], |row| Ok((row.get(0)?, row.get::<_, i64>(1)? as u64)))?
        .collect()
}

#[derive(Default)]
pub(super) struct Receipt {
    pub(super) revision: String,
    pub(super) complete: bool,
    pub(super) since: i64,
}

pub(super) fn receipt(db: &Connection) -> rusqlite::Result<Receipt> {
    Ok(db
        .query_row("SELECT revision,complete,since FROM receipt WHERE id=1", [], |row| {
            Ok(Receipt { revision: row.get(0)?, complete: row.get(1)?, since: row.get(2)? })
        })
        .optional()?
        .unwrap_or_default())
}

/// Check text digests once when a rental reconnects. A damaged row is missing from
/// the inventory, so repairing it doesn't cost the other conversations.
pub(super) fn damaged(db: &Connection) -> rusqlite::Result<Vec<String>> {
    let mut query = db.prepare(
        "SELECT session,text,digest FROM conversation LEFT JOIN header USING(session) LEFT JOIN words USING(n)",
    )?;
    let mut rows = query.query([])?;
    let mut missing = Vec::new();
    while let Some(row) = rows.next()? {
        let text = row.get_ref(1)?.as_bytes().ok();
        let saved = row.get_ref(2)?.as_str().ok();
        if text.is_none() || text.map(digest).as_deref() != saved {
            missing.push(row.get(0)?);
        }
    }
    Ok(missing)
}

pub(super) fn complete(db: &Connection) -> rusqlite::Result<bool> {
    let stamp = receipt(db)?;
    Ok(stamp.complete && stamp.revision == revision(&versions(db)?))
}

pub(super) fn accept(db: &mut Connection, message: Send, since: i64) -> rusqlite::Result<Reply> {
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let stamp = receipt(&tx)?;
    let mut erased = false;
    if matches!(message, Send::Check(_)) {
        let bad = damaged(&tx)?;
        if !bad.is_empty() {
            search_copy::remove(&tx, &bad)?;
            tx.execute("UPDATE receipt SET complete=0", [])?;
            erased = true;
        }
    }
    let mut have = versions(&tx)?;
    let at = revision(&have);
    let reply = match message {
        Send::Check(wanted) => {
            let complete = !erased && stamp.complete && stamp.revision == at && wanted == at;
            if !complete && stamp.complete && !erased {
                tx.execute("UPDATE receipt SET complete=0", [])?;
            } else if complete && since > stamp.since {
                // Coming back to a former holder whose saved contents still match.
                tx.execute("UPDATE receipt SET since=?1", [since])?;
            }
            if wanted == at {
                Reply::At { revision: at, complete }
            } else if have.is_empty() {
                Reply::Have(have)
            } else {
                Reply::Groups(groups(&have))
            }
        }
        Send::Missing(slots) => {
            let slots: BTreeSet<u8> = slots.into_iter().collect();
            have.retain(|id, _| slots.contains(&slot(id)));
            Reply::Have(have)
        }
        Send::Change { base, revision: next, complete, gone, rows } => {
            if at != base {
                return Ok(Reply::Groups(groups(&have)));
            }
            erased = !gone.is_empty();
            search_copy::remove(&tx, &gone)?;
            for row in rows {
                let text = match row.words {
                    Words::Whole(text) => text,
                    Words::Delta(delta) => {
                        let old: String = tx.query_row(
                            "SELECT text FROM conversation JOIN words USING(n) WHERE session=?1",
                            [&row.header.id],
                            |row| row.get(0),
                        )?;
                        apply(old.as_bytes(), delta)
                            .and_then(|bytes| String::from_utf8(bytes).ok())
                            .ok_or(rusqlite::Error::InvalidQuery)?
                    }
                };
                search_copy::put(&tx, &row.header, &text, &digest(text.as_bytes()))?;
            }
            if revision(&versions(&tx)?) != next {
                return Err(rusqlite::Error::InvalidQuery);
            }
            let since = if complete { since.max(stamp.since) } else { stamp.since };
            tx.execute("INSERT OR REPLACE INTO receipt VALUES (1,?1,?2,?3)", params![next, complete, since])?;
            Reply::At { revision: next, complete }
        }
    };
    tx.commit()?;
    if erased {
        sqlite::empty_log(db)?;
    }
    Ok(reply)
}

pub(super) fn with<T>(path: &Path, work: impl FnOnce(&mut Connection) -> rusqlite::Result<T>) -> io::Result<T> {
    let mut db = search_copy::open(path)?;
    match work(&mut db) {
        Err(error) if sqlite::is_damaged(&error) => {
            sqlite::remove_damaged(path, db)?;
            Err(io::Error::other(error))
        }
        result => result.map_err(io::Error::other),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn intact(db: &Connection) -> rusqlite::Result<bool> {
        Ok(complete(db)? && damaged(db)?.is_empty())
    }

    // Fixed synthetic text with a mixture of common words, file names and numbers.
    fn text(mut state: u64, size: usize) -> String {
        use std::fmt::Write;
        let mut text = String::with_capacity(size + 64);
        while text.len() < size {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
            write!(text, "File {} was read on line {}. Item {:x} is ready.\n", state >> 48, state >> 52, state as u32)
                .unwrap();
        }
        text.truncate(size);
        text
    }

    fn catalog(count: usize) -> Catalog {
        let headers: BTreeMap<_, _> = (0..count)
            .map(|n| {
                let id = format!("ses_{n:020}");
                let header: Header =
                    serde_json::from_value(json!({"id":id,"title":"Test fixture","parent":"","updated":n+1})).unwrap();
                (id, header)
            })
            .collect();
        let ready = headers.iter().map(|(id, h): (&String, &Header)| (id.clone(), h.updated)).collect();
        Catalog { headers, ready }
    }

    fn start(count: usize) -> Plan {
        Plan { catalog: catalog(count), have: Versions::new(), complete: false }
    }

    // Both directions at relay_send: packed and numbered frames with their sealing and
    // address overhead, and the two quiet delivery markers around each memory call.
    fn exchange(db: &mut Connection, packet: Send, bytes: &mut usize) -> Reply {
        let packed = pack(&packet).unwrap();
        let reply = accept(db, unpack(&json!(packed)).unwrap(), 41).unwrap();
        let answer = pack(&reply).unwrap();
        let id = "wqa_0123456789012345678901";
        let at = 1800000000000i64;
        for body in [
            json!({"act":{"id":id,"at":at,"method":"POST","area":"search","item":"copy","body":{"batch":packed}}}),
            json!({"acted":{"id":id,"status":200,"value":answer}}),
        ] {
            let address = 17;
            *bytes += 2 * (address + b"kuvo-fence:".len() + 16);
            for mut mail in kuvo_peers::parts::memory_work_queue_mails(body, at).unwrap() {
                mail.0.insert("n".into(), (at * 1000).into());
                *bytes += address + mail.packed_frame_size().unwrap();
            }
        }
        unpack(&json!(answer)).unwrap()
    }

    fn reconnect(plan: &mut Plan, db: &mut Connection, bytes: &mut usize) {
        let reply = exchange(db, plan.check(), bytes);
        if let Some(ask) = plan.resume(reply).unwrap() {
            let reply = exchange(db, ask, bytes);
            assert!(plan.resume(reply).unwrap().is_none());
        }
    }

    #[test]
    fn an_empty_copy_needs_a_receipt_and_a_bad_batch_never_advances_it() {
        let home = tempfile::tempdir().unwrap();
        let file = home.path().join("search-index/sandbox-test.sqlite");
        let mut db = search_copy::open(&file).unwrap();
        let mut plan = start(0);
        reconnect(&mut plan, &mut db, &mut 0);
        assert!(!complete(&db).unwrap());
        let empty = plan.next(|_, _, _| unreachable!()).unwrap().unwrap();
        assert!(plan.accepts(&exchange(&mut db, empty, &mut 0)));
        assert!(complete(&db).unwrap());
        let mut plan = start(1);
        reconnect(&mut plan, &mut db, &mut 0);
        assert!(!complete(&db).unwrap());
        let mut batch = plan.next(|_, _, _| Ok(Some((text(1, 2000), None)))).unwrap().unwrap();
        let Send::Change { revision, .. } = &mut batch else { unreachable!() };
        revision.clear();
        assert!(accept(&mut db, batch, 42).is_err());
        assert!(versions(&db).unwrap().is_empty());
        assert!(!complete(&db).unwrap());
        assert_eq!(receipt(&db).unwrap().since, 41);
    }

    #[test]
    fn a_sandbox_stopped_halfway_resumes_and_sends_only_the_new_turn_after_that() {
        let home = tempfile::tempdir().unwrap();
        let file = home.path().join("search-index/sandbox-fixture.sqlite");
        let mut db = search_copy::open(&file).unwrap();
        let mut plan = start(200);
        let mut first = 0;
        reconnect(&mut plan, &mut db, &mut first);
        let read = |_: &str, at, _: Option<u64>| Ok(Some((text(at, if at == 1 { 390_000 } else { 30_000 }), None)));
        let packet = plan.next(read).unwrap().unwrap();
        // The reply is lost, then the guest stops. No sender state survives.
        exchange(&mut db, packet, &mut first);
        assert!(!intact(&db).unwrap());
        let sent = plan.have;
        assert!(!sent.is_empty() && sent.len() < 200);
        drop(db);
        let mut db = search_copy::open(&file).unwrap();
        let mut resumed = start(200);
        let mut repair = 0;
        reconnect(&mut resumed, &mut db, &mut repair);
        assert_eq!(resumed.have, sent);
        while let Some(packet) = resumed
            .next(|id, at, base| {
                assert!(!sent.contains_key(id), "resent an acknowledged conversation");
                read(id, at, base)
            })
            .unwrap()
        {
            assert!(resumed.accepts(&exchange(&mut db, packet, &mut first)));
        }
        assert!(intact(&db).unwrap());
        assert_eq!(versions(&db).unwrap().len(), 200);
        let mut wake = 0;
        let mut resumed = start(200);
        reconnect(&mut resumed, &mut db, &mut wake);
        assert!(resumed.next(|_, _, _| panic!("unchanged wake read a conversation")).unwrap().is_none());
        let mut idle = 0;
        for _ in 0..60 {
            if let Some(packet) = resumed.next(read).unwrap() {
                exchange(&mut db, packet, &mut idle);
            }
        }
        assert_eq!(idle, 0);
        let id = resumed.have.first_key_value().unwrap().0.clone();
        resumed.catalog.headers.get_mut(&id).unwrap().updated = 400;
        resumed.catalog.ready.insert(id.clone(), 400);
        let old = text(1, 390_000);
        let mut new = old.clone();
        new.insert_str(300_000, &text(888, 2_000));
        let packet = resumed.next(|_, _, _| Ok(Some((new.clone(), Some(old.clone()))))).unwrap().unwrap();
        assert!(
            matches!(&packet, Send::Change { rows, .. } if rows.len()==1 && matches!(rows[0].words, Words::Delta(_)))
        );
        let mut turn = 0;
        assert!(resumed.accepts(&exchange(&mut db, packet, &mut turn)));
        let saved: String = db
            .query_row("SELECT text FROM words JOIN conversation USING(n) WHERE session=?1", [&id], |row| row.get(0))
            .unwrap();
        assert!(saved == new);
        eprintln!(
            "Search mail bytes, 200 first {first}, reconnect during first {repair}, 2 KB turn {turn}, idle hour {idle}, unchanged wake {wake}"
        );
        assert!(first < 4_000_000 && repair < 4096 && turn < 4096 && wake < 1024);
        db.execute("UPDATE words SET text='damaged' WHERE n=1", []).unwrap();
        assert!(!intact(&db).unwrap());
        let mut again = start(200);
        reconnect(&mut again, &mut db, &mut 0);
        assert_eq!(again.have.len(), 199);
    }

    #[test]
    fn one_more_turn_does_not_send_the_other_thousands_of_session_ids() {
        let mut plan = start(5000);
        plan.have = plan.catalog.ready.clone();
        plan.complete = true;
        let id = plan.have.first_key_value().unwrap().0.clone();
        plan.catalog.ready.insert(id.clone(), 9999);
        plan.catalog.headers.get_mut(&id).unwrap().updated = 9999;
        let packet = plan
            .next(|only, _, base| {
                assert_eq!(base, Some(1));
                assert_eq!(only, id);
                let old = text(123, 398_000);
                Ok(Some((format!("{old}{}", text(777, 2_000)), Some(old))))
            })
            .unwrap()
            .unwrap();
        assert!(pack(&packet).unwrap().len() < 2048);
    }
}
