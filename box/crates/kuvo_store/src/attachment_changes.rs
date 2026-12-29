//! One resident owns the conversation files. Its sweeps read optimistically so even
//! a slow inventory never holds up a branch. Only detaching a folder is exclusive.
use std::{cell::RefCell, fs, io, path::Path, sync::Mutex, time::Duration};
use tokio::sync::Notify;

use crate::{format, messages, sqlite, wakes, work_queue};

struct Changes {
    writing: usize,
    revision: u64,
}

static CHANGES: Mutex<Changes> = Mutex::new(Changes { writing: 0, revision: 0 });
static IDLE: Notify = Notify::const_new();

pub fn revision() -> u64 {
    CHANGES.lock().expect("attachment changes").revision
}

#[must_use]
pub struct Change(());

/// Hold inside the blocking file operation, even if the caller goes away.
pub fn begin() -> Change {
    CHANGES.lock().expect("attachment changes").writing += 1;
    Change(())
}

impl Drop for Change {
    fn drop(&mut self) {
        let mut changes = CHANGES.lock().expect("attachment changes");
        changes.revision += 1;
        changes.writing -= 1;
        if changes.writing == 0 {
            IDLE.notify_waiters();
        }
    }
}

thread_local! {
    /// For a database's transaction on this thread: held until it's saved.
    static UNTIL_SAVED: RefCell<Option<Change>> = const { RefCell::new(None) };
}

/// Part of a transaction that saves `bytes`: a sweep that began before it's saved looks again.
pub fn publishing_until_saved(bytes: &[u8]) {
    if may_reference(bytes) {
        UNTIL_SAVED.with_borrow_mut(|held| _ = held.get_or_insert_with(begin));
    }
}

/// Runs a whole transaction, also one that fails, for `publishing_until_saved`.
pub fn saving<T>(transaction: impl FnOnce() -> T) -> T {
    struct Saved;
    impl Drop for Saved {
        fn drop(&mut self) {
            drop(UNTIL_SAVED.take());
        }
    }
    let _saved = Saved;
    transaction()
}

/// A busy writer or a changed inventory means the caller must scan again.
pub fn if_unchanged<T>(before: u64, detach: impl FnOnce() -> T) -> Option<T> {
    let changes = CHANGES.lock().expect("attachment changes");
    (changes.writing == 0 && changes.revision == before).then(detach)
}

/// A new inventory can account for a racing publication once it has finished.
/// Never hold the lock while waiting. A branch can start nested writes.
pub async fn wait_for_writers() {
    loop {
        let idle = IDLE.notified();
        if CHANGES.lock().expect("attachment changes").writing == 0 {
            return;
        }
        idle.await;
    }
}

// The same list drives the scan and invalidation during publication. Include
// both the current queue payload and older readers' projection, and records
// retained for retries, undo, agent inboxes and forwarding to another computer.
const DIRECTORIES: &[&str] = &[
    "run/waiting", // (The bridge's, as is `run/queues.json`: `messages::bridge_queue`.)
    "run/queue-removals",
    "run/owned-data/submissions",
    "run/owned-data/outbox",
    "run/owned-data/message-receipts",
    "run/owned-data/accepted",
    "run/owned-data/mutations",
    "run/outbox/sending",
    "run/outbox/answers-owed",
    "run/replies",
    // What a bot's job was, and its wake-ups: for its Undo, and for Redo.
    "run/proposals",
    "run/undone",
    "run/agents/hold",
    "run/agents/hold/evidence",
    // (A beta's, as is `group_chat*.json`: some may not be in the database.)
    "group_chats/peer",
    "group_chats/peer-v2",
    "group_chats/peer-v2-files",
    "group_chats/peer-v2-manage",
];
const RECORDS: &[&str] = &[
    "run/queues.json",
    "groups/peer-turns.json",
    "groups/peer-work.json",
    "groups/peer-outbox.json",
    "groups/peer-memory.json",
];

/// The databases that keep such text, each with how it's read in its first version and in those
/// after it. Whatever writes one of these columns says so to `publishing_until_saved`.
const DATABASES: &[(&str, &[&str])] = &[
    (
        "group_chats/group_chats-1.sqlite",
        &["SELECT body FROM chats UNION ALL SELECT body FROM rows UNION ALL SELECT body FROM mail"],
    ),
    (work_queue::FILE, &[
        // COMPAT(0.8.0-beta.104): [review 2027-01-26] an update from that release can be on trial.
        "SELECT json FROM item UNION ALL SELECT json FROM change",
        "SELECT json FROM item UNION ALL SELECT json FROM change UNION ALL SELECT json FROM note UNION ALL SELECT json FROM event
         UNION ALL SELECT json FROM part UNION ALL SELECT json FROM version UNION ALL SELECT json FROM said WHERE json IS NOT NULL",
    ]),
];
const BUSY: Duration = Duration::from_secs(5);

fn payload(path: &Path) -> bool {
    let Some(parent) = path.parent() else {
        return false;
    };
    let name = path.file_name().and_then(|n| n.to_str());
    match path.extension().and_then(|ext| ext.to_str()) {
        Some("journal") => {
            parent.ends_with("run/agents/hold") || parent.ends_with("run/agents/hold/evidence")
        }
        Some("answer-reply") => parent.ends_with("run/replies"),
        Some("json") => {
            matches!(
                name,
                Some("agent.json" | "session.json" | "edit-resend-v1.json" | "messages.json" | "group_chat.json" | "group_chat-v2.json" | "bot.json" | "job.json")
            ) || parent.ends_with("ask-replies")
                || DIRECTORIES.iter().any(|dir| parent.ends_with(dir))
                || RECORDS.iter().any(|file| path.ends_with(file))
        }
        _ => false,
    }
}

pub(crate) fn publishing(path: &Path, bytes: &[u8]) -> Option<Change> {
    let memory = path.ends_with("MEMORY.md")
        || path.ancestors().any(|folder| folder.ends_with("memory") || folder.ends_with("trash/notes"));
    ((payload(path) || memory) && may_reference(bytes)).then(begin)
}

/// Whether it has something under a folder of that name, not just the word: each message of a
/// group chat has a field called that.
fn in_attachments(bytes: &[u8]) -> bool {
    const FOLDER: &[u8] = b"attachments";
    bytes.windows(FOLDER.len() + 1).any(|part| matches!(part[FOLDER.len()], b'/' | b'\\') && part[..FOLDER.len()].eq_ignore_ascii_case(FOLDER))
}

pub fn may_reference(bytes: &[u8]) -> bool {
    if in_attachments(bytes) {
        return true;
    }
    let hex = |b: u8| -> Option<u8> {
        Some(match b {
            b'0'..=b'9' => b - b'0',
            b'a'..=b'f' => b - b'a' + 10,
            b'A'..=b'F' => b - b'A' + 10,
            _ => return None,
        })
    };
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let (Some(high), Some(low)) = (
                bytes.get(i + 1).copied().and_then(hex),
                bytes.get(i + 2).copied().and_then(hex),
            )
        {
            decoded.push((high << 4) | low);
            i += 3;
        } else {
            decoded.push(bytes[i]);
            i += 1;
        }
    }
    in_attachments(&decoded)
}

/// Read one saved payload at a time. An unreadable store stops reclamation.
/// The roster covers conversations' transcripts separately, databases and arrays.
pub fn saved_payloads(home: &Path, mut visit: impl FnMut(&str)) -> io::Result<()> {
    fn entries(dir: &Path, mut each: impl FnMut(fs::DirEntry) -> io::Result<()>) -> io::Result<()> {
        let files = match fs::read_dir(dir) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            other => other?,
        };
        for file in files {
            each(file?)?;
        }
        Ok(())
    }
    for (file, texts) in DATABASES {
        in_database(&home.join(file), texts, &mut visit).map_err(io::Error::other)?;
    }
    if home.join(messages::FOLDER).try_exists()? {
        for input in messages::Messages::of(home).read_blocking(|db| messages::line::inputs(db, may_reference))? {
            visit(&input.replace("\\/", "/"));
        }
    }
    for all in wakes::from_files::saved(home).map_err(io::Error::other)? {
        let text = serde_json::to_string(&all)?;
        if may_reference(text.as_bytes()) {
            visit(&text);
        }
    }
    let mut inspect = |path: &Path| -> io::Result<()> {
        let Some(bytes) = crate::files::read(path)? else {
            return Ok(());
        };
        if !may_reference(&bytes) {
            return Ok(());
        }
        let text = String::from_utf8_lossy(&bytes);
        // Holder journals are newline-delimited, sometimes with nested JSON.
        visit(&text.replace("\\/", "/"));
        Ok(())
    };
    for file in RECORDS {
        inspect(&home.join(file))?;
    }
    // (`but`: a conversation's array is read with its database. A group chat's is all it has.)
    let mut directory = |dir: &Path, but: &str| {
        entries(dir, |file| {
            let path = file.path();
            if payload(&path) && file.file_name() != but && file.file_type()?.is_file() {
                inspect(&path)?;
            }
            Ok(())
        })
    };
    for dir in DIRECTORIES {
        directory(&home.join(dir), "")?;
    }
    for (root, but) in [("agents/sessions", "messages.json"), ("groups", ""), ("group_chats", "")] {
        entries(&home.join(root), |entry| {
            if entry.file_type()?.is_dir() {
                directory(&entry.path(), but)?;
                if root == "agents/sessions" {
                    directory(&entry.path().join("ask-replies"), "")?;
                }
            }
            Ok(())
        })?;
    }
    bot_payloads(home, &mut visit)
}

/// A bot is moved whole to trash/<batch>/<bot> before its conversation goes.
/// Individual notes in trash/notes/<id> can be restored too. Stay inside the
/// memory folders, never following links or walking a bot's project.
fn bot_payloads(home: &Path, visit: &mut impl FnMut(&str)) -> io::Result<()> {
    use kuvo_os::files::{EntryKind, PinnedDirectory};
    use std::io::Read;
    #[derive(Clone, Copy)]
    enum At { Bots, Trash, Batch, Notes, Bot, Memory }
    // Scan even long notes without loading them into memory. Carry a whole
    // attachment reference across reads (a session name is at most 124
    // bytes, including when its path is percent-encoded or JSON-escaped).
    fn inspect(mut file: fs::File, visit: &mut impl FnMut(&str)) -> io::Result<()> {
        let mut bytes = vec![0; 64 * 1024];
        let mut held = 0;
        loop {
            let n = file.read(&mut bytes[held..])?;
            if n == 0 { return Ok(()); }
            let end = held + n;
            if may_reference(&bytes[..end]) {
                visit(&String::from_utf8_lossy(&bytes[..end]).replace("\\/", "/"));
            }
            held = end.min(4096);
            bytes.copy_within(end - held..end, 0);
        }
    }

    // Keep handles for one path only, even with thousands of bots.
    fn scan(dir: PinnedDirectory, at: At, depth: usize, visit: &mut impl FnMut(&str)) -> io::Result<()> {
        if depth > 64 { return Err(io::ErrorKind::InvalidData.into()); }
        for (name, kind) in dir.entries()? {
            // Open the exact name returned by the directory. Unix notes can
            // include colons or non-UTF-8 bytes. Never follow links.
            if kind == EntryKind::Directory {
                let next = match at {
                    At::Trash if name == "notes" => At::Notes,
                    At::Trash => At::Batch,
                    At::Bots => At::Bot,
                    At::Batch if name.as_encoded_bytes().starts_with(b"bot_") => At::Bot,
                    At::Notes | At::Memory => At::Memory,
                    At::Bot if name == "memory" => At::Memory,
                    _ => continue,
                };
                scan(dir.open_dir(&name)?, next, depth + 1, visit)?;
            } else if kind == EntryKind::File && match at {
                At::Bot => name == "MEMORY.md" || payload(Path::new(&name)),
                At::Memory => true,
                _ => false,
            } {
                inspect(dir.open_entry_allowing_links(&name)?, visit)?;
            }
        }
        Ok(())
    }
    for (root, at) in [("bots", At::Bots), ("trash", At::Trash)] {
        match PinnedDirectory::open(&home.join(root)) {
            Ok(dir) => scan(dir, at, 0, visit)?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

fn in_database(path: &Path, texts: &[&str], visit: &mut impl FnMut(&str)) -> Result<(), sqlite::Error> {
    if !path.try_exists()? {
        return Ok(());
    }
    let db = sqlite::open_saved(path, BUSY)?;
    // (Its version and its text of one moment: it can be going on to the next version.)
    let db = db.unchecked_transaction()?;
    let found: i64 = db.pragma_query_value(None, "user_version", |row| row.get(0))?;
    // (0: it's just being made, and nothing is saved in it yet.)
    let Some(texts) = (format::check_version("Saved text", Some(&found.into()), 0, texts.len() as u32)? as usize).checked_sub(1).map(|at| texts[at]) else {
        return Ok(());
    };
    let mut query = db.prepare(texts)?;
    let mut rows = query.query([])?;
    while let Some(row) = rows.next()? {
        let text = row.get_ref(0)?.as_bytes().map_err(rusqlite::Error::from)?;
        if may_reference(text) {
            visit(&String::from_utf8_lossy(text).replace("\\/", "/"));
        }
    }
    Ok(())
}
