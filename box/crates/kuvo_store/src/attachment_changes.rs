//! One resident owns the conversation files. Its sweeps read optimistically so even
//! a slow inventory never holds up a branch. Only detaching a folder is exclusive.
use std::sync::{
    RwLock, RwLockReadGuard,
    atomic::{AtomicU64, Ordering},
};
use std::{fs, io, path::Path};

use crate::messages;

static CHANGES: RwLock<()> = RwLock::new(());
static REVISION: AtomicU64 = AtomicU64::new(0);

pub fn revision() -> u64 {
    REVISION.load(Ordering::Acquire)
}

#[must_use]
pub struct Change {
    _guard: RwLockReadGuard<'static, ()>,
}

/// Hold inside the blocking file operation, even if the caller goes away.
pub fn begin() -> Change {
    Change {
        _guard: CHANGES.read().expect("attachment changes"),
    }
}

impl Drop for Change {
    fn drop(&mut self) {
        // Publish before unlocking, including writes which started before inventory.
        REVISION.fetch_add(1, Ordering::Release);
    }
}

thread_local! {
    /// For a database's transaction on this thread: held until it's saved.
    static UNTIL_SAVED: std::cell::RefCell<Option<Change>> = const { std::cell::RefCell::new(None) };
}

/// Part of a transaction that saves `bytes`: a sweep that began before it's saved looks again.
pub(crate) fn publishing_until_saved(bytes: &[u8]) {
    if may_reference(bytes) {
        UNTIL_SAVED.with_borrow_mut(|held| _ = held.get_or_insert_with(begin));
    }
}

/// The transaction on this thread is over.
pub(crate) fn saved() {
    drop(UNTIL_SAVED.take());
}

/// A busy writer or a changed inventory means the caller must scan again.
pub fn if_unchanged<T>(before: u64, detach: impl FnOnce() -> T) -> Option<T> {
    let _guard = CHANGES.try_write().ok()?;
    (revision() == before).then(detach)
}

// The same list drives the scan and invalidation during publication. Include
// both the current queue payload and older readers' projection, and records
// retained for retries, undo, agent inboxes and forwarding to another computer.
const DIRECTORIES: &[&str] = &[
    "run/waiting", // (BETA ONLY, as is `run/queues.json`: `messages::beta_queue`.)
    "run/queue-removals",
    "run/prompt-receipts", // (BETA ONLY, as the next: `receipts::beta_files`.)
    "run/draft-receipts",
    "run/owned-data/submissions",
    "run/owned-data/outbox",
    "run/owned-data/message-receipts",
    "run/owned-data/accepted",
    "run/owned-data/mutations",
    "run/outbox/sending",
    "run/outbox/answers-owed",
    "run/replies",
    "run/agents/hold",
    "run/agents/hold/evidence",
];
const RECORDS: &[&str] = &[
    "run/queues.json",
    "groups/peer-turns.json",
    "groups/peer-work.json",
    "groups/peer-outbox.json",
    "groups/peer-memory.json",
];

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
                Some("agent.json" | "session.json" | "edit-resend-v1.json" | "messages.json")
            ) || parent.ends_with("ask-replies")
                || DIRECTORIES.iter().any(|dir| parent.ends_with(dir))
                || RECORDS.iter().any(|file| path.ends_with(file))
        }
        _ => false,
    }
}

pub(crate) fn publishing(path: &Path, bytes: &[u8]) -> Option<Change> {
    (payload(path) && may_reference(bytes)).then(begin)
}

fn contains_ci(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|part| part.eq_ignore_ascii_case(needle))
}

pub fn may_reference(bytes: &[u8]) -> bool {
    if contains_ci(bytes, b"attachments")
        || bytes.windows("%2Fses_".len()).any(|part| part == b"%2Fses_")
    {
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
    contains_ci(&decoded, b"attachments")
}

/// Read one saved payload at a time. An unreadable store stops reclamation.
/// The roster covers transcript databases separately, including older copies.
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
    if home.join(messages::FOLDER).try_exists()? {
        for input in messages::Messages::of(home).read_blocking(|db| messages::line::inputs(db, may_reference))? {
            visit(&input.replace("\\/", "/"));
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
        // A completed send or draft receipt answers retries without replaying
        // the body. Its live copy is in the queue, agent inbox or transcript.
        if let Some(parent) = path.parent() {
            let field = if parent.ends_with("run/prompt-receipts") {
                Some("answer")
            } else if parent.ends_with("run/draft-receipts") {
                Some("outcome")
            } else {
                None
            };
            if let Some(field) = field {
                let receipt: serde_json::Value = serde_json::from_slice(&bytes)?;
                if !receipt[field].is_null() {
                    return Ok(());
                }
            }
        }
        // Holder journals are newline-delimited, sometimes with nested JSON.
        visit(&text.replace("\\/", "/"));
        Ok(())
    };
    for file in RECORDS {
        inspect(&home.join(file))?;
    }
    let mut directory = |dir: &Path| {
        entries(dir, |file| {
            let path = file.path();
            if payload(&path) && file.file_type()?.is_file() {
                inspect(&path)?;
            }
            Ok(())
        })
    };
    for dir in DIRECTORIES {
        directory(&home.join(dir))?;
    }
    for root in ["agents/sessions", "groups"] {
        entries(&home.join(root), |entry| {
            if entry.file_type()?.is_dir() {
                directory(&entry.path())?;
                if root == "agents/sessions" {
                    directory(&entry.path().join("ask-replies"))?;
                }
            }
            Ok(())
        })?;
    }
    Ok(())
}
