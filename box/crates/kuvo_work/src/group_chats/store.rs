//! One sealed snapshot per group chat and one sealed receipt per peer delivery.
//! The version before kept both under other names. Those files are read and never
//! written, so going back to it finds its own chats as it left them.
//! The actor serializes changes. The disk lock also fences an overlapping
//! resident during restart, including the version check before replacement.
use super::{GroupChatMail, MailKind, PeerJournal, earlier, service, Reply, GroupChat, GroupChatError, GroupChatId, GroupChatStore};
use kuvo_store::{files, locks::LineLock};
use serde::{Deserialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};
use std::{
    fs, io,
    path::{Path, PathBuf},
    time::Duration,
};

const VERSION: u64 = 2;
const EARLIER: u64 = 1;
const PEER: &str = "peer-v2";
/// Journals of mail about files. A Kuvo from before them can't read those, and opens no group chat
/// over one it can't read, so they're where it doesn't look.
const PEER_FILES: &str = "peer-v2-files";

#[derive(Clone, Debug)]
pub struct Store {
    root: PathBuf,
}

impl Store {
    pub fn new(home: &Path) -> Self {
        Self {
            root: home.join("group_chats"),
        }
    }

    fn folder(&self, name: &str) -> Reply<PathBuf> {
        directory(&self.root)?;
        let path = self.root.join(name);
        directory(&path)?;
        Ok(path)
    }

    fn group_chat_path(&self, id: &GroupChatId) -> Reply<PathBuf> {
        Ok(self.folder(id.as_str())?.join("group_chat-v2.json"))
    }

    fn earlier_path(&self, id: &GroupChatId) -> Reply<PathBuf> {
        Ok(self.folder(id.as_str())?.join("group_chat.json"))
    }

    fn current(&self, id: &GroupChatId) -> Reply<Option<(GroupChat, PathBuf)>> {
        let path = self.group_chat_path(id)?;
        if let Some(record) = read(&path, VERSION)? {
            return Ok(Some((record, path)));
        }
        let path = self.earlier_path(id)?;
        let Some(bytes) = checked(&path, EARLIER)? else {
            return Ok(None);
        };
        Ok(Some((earlier::read(&bytes)?, path)))
    }

    // Peer keys and remote delivery IDs never become path components.
    fn journal_path(&self, journal: &PeerJournal) -> Reply<PathBuf> {
        let folder = if has_files(&journal.mail.body) { PEER_FILES } else { PEER };
        Ok(self.folder(folder)?.join(journal_name(journal)?))
    }

    fn current_journal(&self, journal: &PeerJournal) -> Reply<Option<PeerJournal>> {
        for folder in [PEER, PEER_FILES] {
            if let Some(saved) = read(&self.folder(folder)?.join(journal_name(journal)?), VERSION)? {
                return Ok(Some(saved));
            }
        }
        earlier_journal(&self.folder("peer")?.join(journal_name(journal)?))
    }

    /// COMPAT(2027-03-11): Writes the chats and deliveries that are only in the version before's files as this one
    /// keeps them, so nothing has to read those any more; they stay as they are. One that can't be
    /// written is still read from there, and written at the next start.
    /// Goes, with what reads them, once every computer that ran a beta has started this.
    pub fn rewrite_earlier(&self) -> Reply<()> {
        let mut done = Ok(());
        for id in self.list()? {
            done = done.and(self.rewrite_group_chat(&id));
        }
        for name in files::list_checked(&self.folder("peer")?)? {
            if !files::is_write_draft(&name) && name.to_string_lossy().ends_with(".json") {
                done = done.and(self.rewrite_journal(Path::new(&name)));
            }
        }
        done
    }

    fn rewrite_group_chat(&self, id: &GroupChatId) -> Reply<()> {
        let path = self.group_chat_path(id)?;
        if present(&path)? {
            return Ok(());
        }
        let _guard = lock(&path)?;
        if present(&path)? {
            return Ok(());
        }
        Ok(files::write_new(&path, &serde_json::to_vec(&self.load(id)?)?)?)
    }

    fn rewrite_journal(&self, name: &Path) -> Reply<()> {
        let kept = || Reply::Ok(present(&self.folder(PEER)?.join(name))? || present(&self.folder(PEER_FILES)?.join(name))?);
        if kept()? {
            return Ok(());
        }
        let journal = earlier_journal(&self.folder("peer")?.join(name))?.ok_or(GroupChatError::Missing)?;
        let path = self.journal_path(&journal)?;
        let _guard = lock(&path)?;
        if kept()? {
            return Ok(());
        }
        Ok(files::write_new(&path, &serde_json::to_vec(&journal)?)?)
    }
}

fn has_files(body: &MailKind) -> bool {
    match body {
        MailKind::Client { files, .. } => !files.is_empty(),
        MailKind::Files { .. } => true,
        _ => false,
    }
}

fn without_lead(mail: &GroupChatMail) -> GroupChatMail {
    let mut mail = mail.clone();
    if let MailKind::Start { lead, .. } = &mut mail.body {
        *lead = None;
    }
    mail
}

fn journal_name(journal: &PeerJournal) -> Reply<String> {
    let key = serde_json::to_vec(&(&journal.peer, journal.direction, &journal.mail.delivery))?;
    Ok(format!("{}.json", hex::encode(Sha256::digest(key))))
}

/// Both computers read the same mail into the same bytes, so the digest is
/// made again from those. An unanswered delivery then still matches itself.
fn earlier_journal(path: &Path) -> Reply<Option<PeerJournal>> {
    let Some(bytes) = checked(path, EARLIER)? else {
        return Ok(None);
    };
    let mut value: serde_json::Value = serde_json::from_slice(&bytes)?;
    value["kuvo"] = VERSION.into();
    earlier::mail(&mut value["mail"]);
    let mut journal: PeerJournal = serde_json::from_value(value)?;
    journal.digest = service::digest(&journal.mail)?;
    Ok(Some(journal))
}

fn directory(path: &Path) -> io::Result<()> {
    match path.symlink_metadata() {
        Ok(meta) if meta.is_dir() => Ok(()),
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Expected a group chat directory",
        )),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

fn present(path: &Path) -> io::Result<bool> {
    match path.symlink_metadata() {
        Ok(meta) if meta.is_file() => Ok(true),
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Expected a group chat file",
        )),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

fn check(version: u64, expected: u64) -> Reply<()> {
    if version != expected {
        return Err(GroupChatError::Version(version));
    }
    Ok(())
}

fn checked(path: &Path, version: u64) -> Reply<Option<Vec<u8>>> {
    // Decode only the marker first. A future body may have no fields in
    // common with today's record and must never be treated as absent.
    #[derive(Deserialize)]
    struct Header {
        kuvo: u64,
    }
    if !present(path)? {
        return Ok(None);
    }
    let bytes = fs::read(path)?;
    check(serde_json::from_slice::<Header>(&bytes)?.kuvo, version)?;
    Ok(Some(bytes))
}

fn read<T: DeserializeOwned>(path: &Path, version: u64) -> Reply<Option<T>> {
    Ok(match checked(path, version)? {
        Some(bytes) => Some(serde_json::from_slice(&bytes)?),
        None => None,
    })
}

fn lock(path: &Path) -> Reply<LineLock> {
    let folder = path
        .parent()
        .expect("group chat files live inside their own folder");
    Ok(LineLock::acquire(
        &folder.join(".lock"),
        Duration::from_secs(5),
    )?)
}

impl GroupChatStore for Store {
    fn list(&self) -> Reply<Vec<GroupChatId>> {
        directory(&self.root)?;
        let mut ids = vec![];
        for name in files::list_checked(&self.root)? {
            let Some(id) = name.to_str().and_then(|s| s.parse::<GroupChatId>().ok()) else {
                continue;
            };
            // A crash during first publication can leave a directory with
            // only drafts. Load checks the version of every published ID.
            if present(&self.group_chat_path(&id)?)? || present(&self.earlier_path(&id)?)? {
                ids.push(id);
            }
        }
        ids.sort();
        Ok(ids)
    }

    fn load(&self, id: &GroupChatId) -> Reply<GroupChat> {
        let (record, path) = self.current(id)?.ok_or(GroupChatError::Missing)?;
        if &record.group_chat.id != id {
            return Err(GroupChatError::Conflict);
        }
        // A crash after rename can leave the new name visible before its
        // directory barrier. Seal before the actor can replay any effects.
        files::seal_file(&path)?;
        Ok(record)
    }

    fn save(&self, group_chat: &GroupChat, previous_revision: Option<u64>) -> Reply<()> {
        check(group_chat.kuvo.into(), VERSION)?;
        let path = self.group_chat_path(&group_chat.group_chat.id)?;
        let _guard = lock(&path)?;
        let Some((current, saved)) = self.current(&group_chat.group_chat.id)? else {
            if previous_revision.is_some() {
                return Err(GroupChatError::Missing);
            }
            return Ok(files::write_new(&path, &serde_json::to_vec(group_chat)?)?);
        };
        // A previous publication may have reached rename but failed the
        // directory barrier. Only an identical retry can seal it in place.
        if current == *group_chat {
            return Ok(files::seal_file(&saved)?);
        }
        if current.group_chat != group_chat.group_chat
            || Some(current.revision) != previous_revision
            || group_chat.revision <= current.revision
        {
            return Err(GroupChatError::Conflict);
        }
        Ok(files::write_atomic(&path, &serde_json::to_vec(group_chat)?)?)
    }

    fn journals(&self) -> Reply<Vec<PeerJournal>> {
        let mut journals = vec![];
        let mut seen = std::collections::HashSet::new();
        for (folder, current) in [(PEER, true), (PEER_FILES, true), ("peer", false)] {
            let folder = self.folder(folder)?;
            let mut names = files::list_checked(&folder)?;
            names.sort();
            for name in names {
                if files::is_write_draft(&name)
                    || !name.to_string_lossy().ends_with(".json")
                    || !seen.insert(name.clone())
                {
                    continue;
                }
                let path = folder.join(&name);
                let journal = if current {
                    read(&path, VERSION)?
                } else {
                    earlier_journal(&path)?
                }
                .ok_or(GroupChatError::Missing)?;
                if *journal_name(&journal)? != *name {
                    return Err(GroupChatError::Conflict);
                }
                files::seal_file(&path)?;
                journals.push(journal);
            }
        }
        Ok(journals)
    }

    fn save_journal(&self, journal: &PeerJournal) -> Reply<()> {
        check(journal.kuvo.into(), VERSION)?;
        let path = self.journal_path(journal)?;
        let _guard = lock(&path)?;
        let known = present(&path)?;
        let Some(mut current) = self.current_journal(journal)? else {
            return Ok(files::write_new(&path, &serde_json::to_vec(journal)?)?);
        };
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
            return if known { Ok(files::seal_file(&path)?) } else { Ok(()) };
        }
        Ok(files::write_atomic(&path, &serde_json::to_vec(journal)?)?)
    }
}
