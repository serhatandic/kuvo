//! COMPAT(2027-03-11): Until the last beta of 0.8.0, a group chat was a file and so was each mail about one.
//! As Kuvo starts, what's only there, or newer there, is written into the database. The files stay as they
//! are, so a beta that's gone back to finds its own chats. Goes, with `earlier`, once every computer that
//! ran a beta has started this: 0.7.2 and before never wrote these.
use super::{
    Direction, GroupChat, GroupChatError, GroupChatId, GroupChatMail, GroupChatTool, MailKind, PeerJournal, Reply, Response, ToolOutcome, earlier, peer, service,
    store::{self, Store},
};
use kuvo_store::files;
use rusqlite::{OptionalExtension, Transaction};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::Path,
};

const CHAT: [(&str, u64); 2] = [("group_chat-v2.json", 2), ("group_chat.json", 1)];
const MAIL: [(&str, u64); 4] = [("peer-v2", 2), ("peer-v2-files", 2), ("peer-v2-manage", 2), ("peer", 1)];

/// How many chats couldn't be written. They stay in their files, and are tried again at the next start.
pub fn bring(home: &Path, store: &Store) -> Reply<usize> {
    let root = home.join("group_chats");
    for name in files::list_checked(&root)? {
        let Some(id) = name.to_str().and_then(|name| name.parse::<GroupChatId>().ok()) else { continue };
        if let Err(error) = bring_chat(&root, &id, store) {
            eprintln!("The group chat {id} stays in its earlier file: {error}");
            store.left.lock().unwrap().insert(id);
        }
    }
    for (folder, version) in MAIL {
        let folder = root.join(folder);
        let paths: Vec<_> = files::list_checked(&folder)?.into_iter()
            .filter(|name| !files::is_write_draft(name) && name.to_string_lossy().ends_with(".json"))
            .map(|name| folder.join(name))
            .collect();
        // (Many at once: each change waits for the disk.)
        for paths in paths.chunks(500) {
            let found = paths.iter().filter_map(|path| match saved_mail(path, version) {
                Ok(mail) => Some((path, mail?)),
                Err(error) => {
                    eprintln!("The group chat mail {} stays in its earlier file: {error}", path.display());
                    None
                }
            }).collect::<Vec<_>>();
            let over = store.change(|db| {
                let mut over = vec![];
                for (path, mail) in &found {
                    if reads(mail) || bring_mail(db, mail)? {
                        over.push(*path);
                    }
                }
                Ok(over)
            })?;
            for path in over {
                files::remove_file_synced(path)?;
            }
        }
    }
    Ok(store.left.lock().unwrap().len())
}

fn bring_chat(root: &Path, id: &GroupChatId, store: &Store) -> Reply<()> {
    let Some(mut chat) = CHAT.iter().find_map(|(file, version)| saved_chat(&root.join(id.as_str()).join(file), *version).transpose()).transpose()? else {
        return Ok(());
    };
    if chat.group_chat.id != *id {
        return Err(GroupChatError::Conflict);
    }
    chat.receipts.retain(|receipt| !matches!(&receipt.response, Response::Tool(tool) if matches!(tool.outcome, ToolOutcome::Read { .. })));
    let folder = root.join(id.as_str());
    let deleted = store.change(|db| {
        let kept: Option<(u64, String)> = db
            .query_row("SELECT revision, body FROM chats WHERE id = ?1", [id.as_str()], |row| Ok((row.get(0)?, row.get(1)?)))
            .optional()
            .map_err(store::sql)?;
        if let Some((revision, body)) = kept {
            if serde_json::from_str::<GroupChat>(&body).is_ok_and(|kept| kept.deleted) {
                return Ok(true);
            }
            // A beta that was gone back to went on with the file. One it deleted stays deleted.
            if chat.deleted {
                chat.revision = chat.revision.max(revision + 1);
            } else if revision >= chat.revision {
                return Ok(false);
            } else if let Some(replaced) = store::chat(db, id)? {
                files::write_atomic(&folder.join(format!("replaced-{revision}.json")), &serde_json::to_vec(&replaced)?)?;
            }
            db.execute("DELETE FROM rows WHERE chat = ?1", [id.as_str()]).map_err(store::sql)?;
        }
        store::write(db, &chat, None).map(|()| chat.deleted)
    })?;
    if deleted {
        store.forget()?;
        erase_chat(root, id)?;
    }
    Ok(())
}

fn saved_chat(path: &Path, version: u64) -> Reply<Option<GroupChat>> {
    let Some(bytes) = saved(path, version)? else { return Ok(None) };
    Ok(Some(if version == 1 { earlier::read(&bytes)? } else { serde_json::from_slice(&bytes)? }))
}

fn saved_mail(path: &Path, version: u64) -> Reply<Option<PeerJournal>> {
    let Some(bytes) = saved(path, version)? else { return Ok(None) };
    let mail = if version == 1 { earlier_mail(&bytes)? } else { serde_json::from_slice::<PeerJournal>(&bytes)? };
    if path.file_name().and_then(|name| name.to_str()) != Some(name(&mail)?.as_str()) {
        return Err(GroupChatError::Conflict);
    }
    Ok(Some(mail))
}

/// What an agent read isn't kept any more: a copy of it would be all that's left of a deleted chat.
fn reads(mail: &PeerJournal) -> bool {
    match &mail.mail.body {
        MailKind::Action { call } => matches!(call.tool, GroupChatTool::GroupChatRead(_)),
        MailKind::Receipt { receipt, .. } => matches!(receipt.outcome, ToolOutcome::Read { .. }),
        _ => false,
    }
}

/// Whether it was emptied since, and Kuvo stopped before its file was gone.
fn bring_mail(db: &Transaction, mail: &PeerJournal) -> Reply<bool> {
    let Some(kept) = store::kept(db, mail)? else {
        let short = if mail.acknowledged && mail.direction == Direction::Outgoing { peer::shortened(mail) } else { None };
        return store::put_mail(db, short.as_ref().unwrap_or(mail)).map(|()| false);
    };
    if mail.acknowledged && !kept.acknowledged || !mail.unsent && kept.unsent {
        store::put_mail(db, mail)?;
    }
    Ok(matches!(kept.mail.body, MailKind::Ack { .. } | MailKind::Refused { .. })
        && kept.digest != service::digest(&kept.mail)? && kept.mail != mail.mail)
}

/// Both computers read the same mail into the same bytes, so the digest is made again from those. An
/// unanswered delivery then still matches itself.
fn earlier_mail(bytes: &[u8]) -> Reply<PeerJournal> {
    let mut value: serde_json::Value = serde_json::from_slice(bytes)?;
    value["kuvo"] = 2.into();
    earlier::mail(&mut value["mail"]);
    let mut mail: PeerJournal = serde_json::from_value(value)?;
    mail.digest = service::digest(&mail.mail)?;
    Ok(mail)
}

fn name(mail: &PeerJournal) -> Reply<String> {
    let GroupChatMail { delivery, .. } = &mail.mail;
    Ok(format!("{}.json", hex::encode(Sha256::digest(serde_json::to_vec(&(&mail.peer, mail.direction, delivery))?))))
}

fn saved(path: &Path, version: u64) -> Reply<Option<Vec<u8>>> {
    #[derive(Deserialize)]
    struct Header {
        kuvo: u64,
    }
    let Some(bytes) = files::read(path)? else { return Ok(None) };
    match serde_json::from_slice::<Header>(&bytes)?.kuvo {
        found if found == version => Ok(Some(bytes)),
        found => Err(GroupChatError::Version(found)),
    }
}

/// Whether something of that deleted chat is still in its folder.
pub(super) fn remains(home: &Path, id: &GroupChatId) -> bool {
    home.join("group_chats").join(id.as_str()).symlink_metadata().is_ok()
}

pub(super) fn erase(home: &Path, id: &GroupChatId) -> Reply<()> {
    erase_chat(&home.join("group_chats"), id)
}

fn erase_chat(root: &Path, id: &GroupChatId) -> Reply<()> {
    Ok(files::remove_tree_synced(&root.join(id.as_str()))?)
}

/// The files of a mail that was emptied.
pub(super) fn erase_mail(root: &Path, mail: &PeerJournal) -> Reply<()> {
    for (folder, _) in MAIL {
        let path = root.join(folder).join(name(mail)?);
        if fs::symlink_metadata(&path).is_ok() {
            files::remove_file_synced(&path)?;
        }
    }
    Ok(())
}
