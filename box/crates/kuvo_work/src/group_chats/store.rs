//! One sealed snapshot per group chat and one sealed receipt per peer delivery.
//! The actor serializes changes. The disk lock also fences an overlapping
//! resident during restart, including the version check before replacement.
use super::{PeerJournal, Reply, GroupChat, GroupChatError, GroupChatId, GroupChatStore};
use kuvo_store::{files, locks::LineLock};
use serde::{Deserialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};
use std::{
    fs, io,
    path::{Path, PathBuf},
    time::Duration,
};

const VERSION: u64 = 1;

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
        Ok(self.folder(id.as_str())?.join("group_chat.json"))
    }

    // Peer keys and remote delivery IDs never become path components.
    fn journal_path(&self, journal: &PeerJournal) -> Reply<PathBuf> {
        let key = serde_json::to_vec(&(&journal.peer, journal.direction, &journal.mail.delivery))?;
        let name = hex::encode(Sha256::digest(key));
        Ok(self.folder("peer")?.join(format!("{name}.json")))
    }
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

fn check(version: u64) -> Reply<()> {
    if version != VERSION {
        return Err(GroupChatError::Version(version));
    }
    Ok(())
}

fn read<T: DeserializeOwned>(path: &Path) -> Reply<Option<T>> {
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
    check(serde_json::from_slice::<Header>(&bytes)?.kuvo)?;
    Ok(Some(serde_json::from_slice(&bytes)?))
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
            if present(&self.group_chat_path(&id)?)? {
                ids.push(id);
            }
        }
        ids.sort();
        Ok(ids)
    }

    fn load(&self, id: &GroupChatId) -> Reply<GroupChat> {
        let path = self.group_chat_path(id)?;
        let record: GroupChat = read(&path)?.ok_or(GroupChatError::Missing)?;
        if &record.group_chat.id != id {
            return Err(GroupChatError::Conflict);
        }
        // A crash after rename can leave the new name visible before its
        // directory barrier. Seal before the actor can replay any effects.
        files::seal_file(&path)?;
        Ok(record)
    }

    fn save(&self, group_chat: &GroupChat, previous_revision: Option<u64>) -> Reply<()> {
        check(group_chat.kuvo.into())?;
        let path = self.group_chat_path(&group_chat.group_chat.id)?;
        let _guard = lock(&path)?;
        let Some(current) = read::<GroupChat>(&path)? else {
            if previous_revision.is_some() {
                return Err(GroupChatError::Missing);
            }
            return Ok(files::write_new(&path, &serde_json::to_vec(group_chat)?)?);
        };
        // A previous publication may have reached rename but failed the
        // directory barrier. Only an identical retry can seal it in place.
        if current == *group_chat {
            return Ok(files::seal_file(&path)?);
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
        let folder = self.folder("peer")?;
        let mut names = files::list_checked(&folder)?;
        names.sort();
        let mut journals = vec![];
        for name in names {
            if files::is_write_draft(&name) || !name.to_string_lossy().ends_with(".json") {
                continue;
            }
            let path = folder.join(name);
            let journal: PeerJournal = read(&path)?.ok_or(GroupChatError::Missing)?;
            if self.journal_path(&journal)? != path {
                return Err(GroupChatError::Conflict);
            }
            files::seal_file(&path)?;
            journals.push(journal);
        }
        Ok(journals)
    }

    fn save_journal(&self, journal: &PeerJournal) -> Reply<()> {
        check(journal.kuvo.into())?;
        check(journal.mail.kuvo.into())?;
        let path = self.journal_path(journal)?;
        let _guard = lock(&path)?;
        let Some(mut current) = read::<PeerJournal>(&path)? else {
            return Ok(files::write_new(&path, &serde_json::to_vec(journal)?)?);
        };
        // Only the acknowledgement may advance. A repeated enqueue must
        // never undo a received ack, even if it carries the original digest.
        let acknowledged = current.acknowledged;
        current.acknowledged = journal.acknowledged;
        if current != *journal {
            return Err(GroupChatError::Conflict);
        }
        if acknowledged || !journal.acknowledged {
            return Ok(files::seal_file(&path)?);
        }
        Ok(files::write_atomic(&path, &serde_json::to_vec(journal)?)?)
    }
}
