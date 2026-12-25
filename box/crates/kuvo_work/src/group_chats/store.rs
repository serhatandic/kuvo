//! Every group chat of this computer and its mail with others, in one database. What grows as a chat
//! goes on is a row each, so saving writes what changed and never the whole chat.
//! The actor serializes changes. A transaction also fences an overlapping resident during restart,
//! including the revision check before anything is written.
use super::{Direction, GroupChat, GroupChatError, GroupChatId, GroupChatMail, GroupChatStore, MailKind, Message, MessageKind, PeerJournal, Reply, old_files};
use kuvo_store::{attachment_changes, files, format, sqlite};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use serde::{Serialize, de::DeserializeOwned};
use std::{
    collections::HashSet,
    io,
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard},
    time::Duration,
};

const VERSION: u32 = 2;
const FILE: &str = "group_chats-1.sqlite";
const BUSY: Duration = Duration::from_secs(5);
const STEPS: &[fn(&Connection) -> rusqlite::Result<()>] = &[|db| {
    // `place` is a row's index in its list. A mail's digest is the one it came or left with, also once its
    // body lost what nothing needs any more.
    db.execute_batch(
        "CREATE TABLE chats (id TEXT PRIMARY KEY, revision INTEGER NOT NULL, body TEXT NOT NULL);
         CREATE TABLE rows (chat TEXT NOT NULL, list TEXT NOT NULL, place INTEGER NOT NULL, body TEXT NOT NULL, PRIMARY KEY (chat, list, place));
         CREATE TABLE mail (peer TEXT NOT NULL, direction TEXT NOT NULL, delivery TEXT NOT NULL, digest TEXT NOT NULL,
             acknowledged INTEGER NOT NULL, unsent INTEGER NOT NULL, body TEXT NOT NULL, PRIMARY KEY (peer, direction, delivery));",
    )
}];

const UNREADABLE: &str = "This message can’t be read.";

pub struct Store {
    path: PathBuf,
    db: Mutex<Option<Connection>>,
    /// Those that are still only in a file (`old_files`).
    pub(super) left: Mutex<HashSet<GroupChatId>>,
}

impl Store {
    pub fn new(home: &Path) -> Self {
        Self { path: home.join("group_chats").join(FILE), db: Mutex::default(), left: Mutex::default() }
    }

    /// Before anything else at a start: a database that's damaged is kept beside the new one that takes
    /// its place. Its path then.
    pub fn set_damaged_aside(&self) -> Reply<Option<PathBuf>> {
        let sound = (|| -> Result<bool, sqlite::Error> {
            let db = open(&self.path)?;
            let said: String = db.query_row("PRAGMA quick_check(1)", [], |row| row.get(0))?;
            *self.lock() = Some(db);
            Ok(said == "ok")
        })();
        match sound {
            Ok(true) => return Ok(None),
            Ok(false) => {}
            Err(sqlite::Error::Sql(error) | sqlite::Error::Open { source: error, .. }) if sqlite::is_damaged(&error) => {}
            Err(error) => return Err(failed(error)),
        }
        *self.lock() = None;
        let aside = self.path.with_file_name(format!("group_chats-1.damaged-{}.sqlite", kuvo_store::now_ms_u64()));
        for end in ["-wal", "-shm", ""] {
            let beside = |path: &Path| PathBuf::from(format!("{}{end}", path.display()));
            match std::fs::rename(beside(&self.path), beside(&aside)) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error.into()),
                _ => {}
            }
        }
        files::sync_parent(&self.path)?;
        self.with(|_| Ok(()))?;
        Ok(Some(aside))
    }

    fn lock(&self) -> MutexGuard<'_, Option<Connection>> {
        self.db.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn with<T>(&self, work: impl FnOnce(&mut Connection) -> Reply<T>) -> Reply<T> {
        let mut db = self.lock();
        let db = match &mut *db {
            Some(db) => db,
            none => none.insert(open(&self.path).map_err(failed)?),
        };
        work(db)
    }

    pub(super) fn change<T>(&self, work: impl FnOnce(&Transaction) -> Reply<T>) -> Reply<T> {
        attachment_changes::saving(|| self.with(|db| {
            let change = db.transaction_with_behavior(TransactionBehavior::Immediate).map_err(sql)?;
            let done = work(&change)?;
            // (A Kuvo that was replaced meanwhile writes nothing over what the new one read.)
            kuvo_store::fence::check()?;
            change.commit().map_err(sql)?;
            Ok(done)
        }))
    }

    /// Leaves nothing in the log of what was taken out.
    pub(super) fn forget(&self) -> Reply<()> {
        self.with(|db| sqlite::empty_log(db).map(drop).map_err(sql))
    }
}

fn open(path: &Path) -> Result<Connection, sqlite::Error> {
    if !path.try_exists()? {
        // (An empty file is a new database. SQLite gives the files beside it the same access.)
        files::private_folder(path.parent().expect("the database has its folder"))?;
        match files::write_new(path, b"") {
            Err(error) if error.kind() != io::ErrorKind::AlreadyExists => return Err(error.into()),
            _ => {}
        }
    }
    let db = sqlite::open_wal(path, BUSY, "group chats", STEPS)?;
    db.query_row("PRAGMA secure_delete=ON", [], |_| Ok(()))?;
    // (Kuvo may have stopped before what was deleted left the log.)
    sqlite::empty_log(&db)?;
    Ok(db)
}

fn failed(error: sqlite::Error) -> GroupChatError {
    match error {
        sqlite::Error::Format(format::Error::Unsupported { found, .. }) if found.parse::<u64>().is_ok() => {
            GroupChatError::Version(found.parse().unwrap_or_default())
        }
        sqlite::Error::ReadLease(error) => error.into(),
        error => io::Error::other(error).into(),
    }
}

pub(super) fn sql(error: rusqlite::Error) -> GroupChatError {
    io::Error::other(error).into()
}

/// It's here and can't be opened now: what's for it waits.
pub(super) fn unopened() -> GroupChatError {
    GroupChatError::Unavailable("This group chat couldn’t be opened.".into())
}

/// As it's saved. It may name a conversation's files, which then stay.
fn saved(value: &impl Serialize) -> Reply<String> {
    let text = serde_json::to_string(value)?;
    attachment_changes::publishing_until_saved(text.as_bytes());
    Ok(text)
}

fn check(version: u32) -> Reply<()> {
    if version != VERSION {
        return Err(GroupChatError::Version(version.into()));
    }
    Ok(())
}

/// The lists of a chat that get longer as it goes on.
macro_rules! each_list {
    ($do:ident) => {
        $do!(messages, results, checks, outbox, partings, receipts)
    };
}

/// The chat without those.
fn head(chat: &GroupChat) -> Reply<String> {
    let mut head = chat.clone();
    macro_rules! empty {
        ($($list:ident),*) => { $(head.$list = vec![];)* };
    }
    each_list!(empty);
    saved(&head)
}

fn rows<T: DeserializeOwned>(db: &Connection, id: &GroupChatId, list: &str, unreadable: impl Fn(&[T]) -> Option<T>) -> Reply<Vec<T>> {
    let mut query = db.prepare_cached("SELECT place, body FROM rows WHERE chat = ?1 AND list = ?2 ORDER BY place").map_err(sql)?;
    let mut found = query.query(params![id.as_str(), list]).map_err(sql)?;
    let mut all = vec![];
    while let Some(row) = found.next().map_err(sql)? {
        if row.get::<_, usize>(0).map_err(sql)? != all.len() {
            return Err(io::Error::other(format!("Some {list} of {} are missing.", id.as_str())).into());
        }
        let read = serde_json::from_str(row.get_ref(1).and_then(|body| Ok(body.as_str()?)).map_err(sql)?);
        all.push(match read {
            Ok(one) => one,
            Err(error) => unreadable(&all).ok_or(error)?,
        });
    }
    Ok(all)
}

/// Its row stays as it is, so whoever can read it finds it.
fn unreadable(before: &[Message]) -> Option<Message> {
    let last = before.last();
    Some(Message {
        sequence: last.map_or(1, |m| m.sequence + 1),
        at: last.map_or(0, |m| m.at),
        kind: MessageKind::Notice,
        author: None,
        text: UNREADABLE.into(),
        reply_to: None,
        mentions: vec![],
        attachments: vec![],
        files: vec![],
        result_id: None,
        answers: None,
        turn: None,
    })
}

pub(super) fn chat(db: &Connection, id: &GroupChatId) -> Reply<Option<GroupChat>> {
    let head = db
        .query_row("SELECT body FROM chats WHERE id = ?1", [id.as_str()], |row| row.get::<_, String>(0))
        .optional()
        .map_err(sql)?;
    let Some(head) = head else { return Ok(None) };
    let mut chat: GroupChat = serde_json::from_str(&head)?;
    check(chat.kuvo)?;
    if chat.group_chat.id != *id {
        return Err(GroupChatError::Conflict);
    }
    chat.messages = rows(db, id, "messages", unreadable)?;
    macro_rules! fill {
        ($_messages:ident, $($list:ident),*) => { $(chat.$list = rows(db, id, stringify!($list), |_| None)?;)* };
    }
    each_list!(fill);
    Ok(Some(chat))
}

fn write_rows<T: Serialize + PartialEq>(db: &Transaction, id: &GroupChatId, list: &str, was: &[T], now: &[T]) -> Reply<()> {
    let mut put = db.prepare_cached("INSERT OR REPLACE INTO rows (chat, list, place, body) VALUES (?1, ?2, ?3, ?4)").map_err(sql)?;
    for (place, row) in now.iter().enumerate().filter(|(place, row)| was.get(*place) != Some(*row)) {
        put.execute(params![id.as_str(), list, place, saved(row)?]).map_err(sql)?;
    }
    if now.len() < was.len() {
        db.execute("DELETE FROM rows WHERE chat = ?1 AND list = ?2 AND place >= ?3", params![id.as_str(), list, now.len()]).map_err(sql)?;
    }
    Ok(())
}

/// `was` is what's kept.
pub(super) fn write(db: &Transaction, now: &GroupChat, was: Option<&GroupChat>) -> Reply<()> {
    let id = &now.group_chat.id;
    db.execute("INSERT OR REPLACE INTO chats (id, revision, body) VALUES (?1, ?2, ?3)", params![id.as_str(), now.revision, head(now)?]).map_err(sql)?;
    macro_rules! differing {
        ($($list:ident),*) => { $(write_rows(db, id, stringify!($list), was.map_or(&[], |was| &was.$list), &now.$list)?;)* };
    }
    each_list!(differing);
    Ok(())
}

fn way(direction: Direction) -> &'static str {
    match direction {
        Direction::Incoming => "in",
        Direction::Outgoing => "out",
    }
}

/// One whose body can't be read stays as it is, and is known by its digest: it's neither taken twice nor
/// sent again.
fn mail(row: &rusqlite::Row) -> rusqlite::Result<PeerJournal> {
    let (peer, direction, delivery): (_, String, String) = (row.get(0)?, row.get(1)?, row.get(2)?);
    let direction = if direction == "out" { Direction::Outgoing } else { Direction::Incoming };
    let body = serde_json::from_str::<MailKind>(row.get_ref(6)?.as_str()?);
    if let Err(error) = &body {
        eprintln!("Kuvo could not read the group chat mail {delivery}, so it’s left out: {error}");
    }
    Ok(PeerJournal {
        kuvo: VERSION,
        peer,
        direction,
        digest: row.get(3)?,
        acknowledged: row.get::<_, bool>(4)? || body.is_err() && direction == Direction::Outgoing,
        unsent: row.get::<_, bool>(5)? && body.is_ok(),
        mail: GroupChatMail { kuvo: 1, body: body.unwrap_or(MailKind::Ack { delivery: delivery.clone() }), delivery },
    })
}

const MAIL: &str = "SELECT peer, direction, delivery, digest, acknowledged, unsent, body FROM mail";

pub(super) fn kept(db: &Connection, journal: &PeerJournal) -> Reply<Option<PeerJournal>> {
    db.query_row(
        &format!("{MAIL} WHERE peer = ?1 AND direction = ?2 AND delivery = ?3"),
        params![journal.peer, way(journal.direction), journal.mail.delivery],
        mail,
    )
    .optional()
    .map_err(sql)
}

pub(super) fn put_mail(db: &Connection, journal: &PeerJournal) -> Reply<()> {
    db.execute(
        "INSERT OR REPLACE INTO mail (peer, direction, delivery, digest, acknowledged, unsent, body) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![journal.peer, way(journal.direction), journal.mail.delivery, journal.digest, journal.acknowledged, journal.unsent,
            saved(&journal.mail.body)?],
    )
    .map(drop)
    .map_err(sql)
}

fn without_lead(mail: &GroupChatMail) -> GroupChatMail {
    let mut mail = mail.clone();
    if let MailKind::Start { lead, .. } = &mut mail.body {
        *lead = None;
    }
    mail
}

impl GroupChatStore for Store {
    fn list(&self) -> Reply<Vec<GroupChatId>> {
        self.with(|db| {
            let mut query = db.prepare_cached("SELECT id FROM chats ORDER BY id").map_err(sql)?;
            let ids = query.query_map([], |row| row.get::<_, String>(0)).map_err(sql)?.collect::<Result<Vec<_>, _>>().map_err(sql)?;
            ids.iter().map(|id| id.parse().map_err(|_| GroupChatError::Conflict)).collect()
        })
    }

    fn load(&self, id: &GroupChatId) -> Reply<GroupChat> {
        let read = self.with(|db| {
            // (Its rows as they are together, whoever writes meanwhile.)
            let db = db.transaction().map_err(sql)?;
            chat(&db, id)
        })?;
        read.ok_or_else(|| if self.left.lock().unwrap().contains(id) { unopened() } else { GroupChatError::Missing })
    }

    fn save(&self, group_chat: &GroupChat, previous_revision: Option<u64>) -> Reply<()> {
        check(group_chat.kuvo)?;
        self.change(|db| match chat(db, &group_chat.group_chat.id)? {
            None if previous_revision.is_some() => Err(GroupChatError::Missing),
            None => write(db, group_chat, None),
            // (An identical retry: it was saved, and only that wasn't known.)
            Some(current) if current == *group_chat => Ok(()),
            Some(current) if current.group_chat != group_chat.group_chat
                || Some(current.revision) != previous_revision
                || group_chat.revision <= current.revision => Err(GroupChatError::Conflict),
            Some(current) => write(db, group_chat, Some(&current)),
        })?;
        if group_chat.deleted { self.forget() } else { Ok(()) }
    }

    fn save_since(&self, group_chat: &GroupChat, saved: &GroupChat) -> Reply<()> {
        check(group_chat.kuvo)?;
        self.change(|db| {
            let kept: Option<u64> = db
                .query_row("SELECT revision FROM chats WHERE id = ?1", [group_chat.group_chat.id.as_str()], |row| row.get(0))
                .optional()
                .map_err(sql)?;
            let kept = kept.ok_or(GroupChatError::Missing)?;
            if kept != saved.revision || saved.group_chat != group_chat.group_chat || group_chat.revision <= kept {
                return Err(GroupChatError::Conflict);
            }
            write(db, group_chat, Some(saved))
        })?;
        if group_chat.deleted { self.forget() } else { Ok(()) }
    }

    fn journals(&self) -> Reply<Vec<PeerJournal>> {
        self.with(|db| {
            let mut query = db.prepare_cached(MAIL).map_err(sql)?;
            query.query_map([], mail).map_err(sql)?.collect::<Result<_, _>>().map_err(sql)
        })
    }

    fn save_journal(&self, journal: &PeerJournal) -> Reply<()> {
        check(journal.kuvo)?;
        self.change(|db| {
            let Some(mut current) = kept(db, journal)? else { return put_mail(db, journal) };
            // Only the acknowledgement may advance, and until then whether it left this computer. A
            // repeated enqueue must never undo a received ack, even if it carries the original digest.
            let (acknowledged, unsent) = (current.acknowledged, current.unsent);
            // A new session's start gains what its leader may do as it leaves, once.
            if unsent && !journal.unsent && without_lead(&current.mail) == without_lead(&journal.mail) {
                (current.mail, current.digest) = (journal.mail.clone(), journal.digest.clone());
            }
            current.acknowledged = journal.acknowledged;
            current.unsent = journal.unsent;
            if current != *journal {
                return Err(GroupChatError::Conflict);
            }
            if acknowledged || !journal.acknowledged && unsent == journal.unsent {
                return Ok(());
            }
            put_mail(db, journal)
        })
    }

    fn shorten_journal(&self, journal: &PeerJournal) -> Reply<()> {
        check(journal.kuvo)?;
        self.change(|db| put_mail(db, journal))
    }

    fn empty_journal(&self, journal: &PeerJournal) -> Reply<()> {
        self.shorten_journal(journal)?;
        old_files::erase_mail(self.path.parent().expect("the database has its folder"), journal)?;
        self.forget()
    }
}
