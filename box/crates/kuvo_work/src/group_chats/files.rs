//! The files that come with a message. Each stays on the computer it was attached on, named by its
//! SHA-256. A member's computer brings its own copy the way a project is copied: in parts, on from
//! where it stopped, and whole or not at all.
use super::{service::GroupChats, service::digest, *};
use crate::work::placements::{NotBrought, pack};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use kuvo_protocol::routes::types::{
    GetKuvoGroupChatsIdStatus200PageMessagesItemFilesItem as Shown, PostKuvoGroupChatsIdSendRequestFilesItem as Sent,
};
use kuvo_wire::keys::encode;
use std::{collections::HashSet, path::PathBuf, time::Duration};

/// As with a message to a session on another computer.
const MOST_FILE: u64 = 50 * 1024 * 1024;
const MOST_MESSAGE: u64 = 100 * 1024 * 1024;
/// How long a computer that isn't connected at this moment is waited for, as this one starts or
/// the connection comes back.
const COMES_BACK: Duration = Duration::from_secs(20);

/// A file as a client gives it.
pub(super) struct Given {
    uri: String,
    name: String,
}

impl From<Sent> for Given {
    fn from(sent: Sent) -> Self {
        let named = || {
            let path = url::Url::parse(&sent.uri).ok()?.to_file_path().ok()?;
            Some(path.file_name()?.to_string_lossy().into_owned())
        };
        let name = sent.name.clone().or_else(named).unwrap_or_else(|| "attachment".into());
        Self { uri: sent.uri, name }
    }
}

impl Given {
    fn read(self) -> Reply<(String, Vec<u8>)> {
        let name = self.name;
        let unread = || refused(format!("“{name}” couldn’t be read, so nothing was sent."));
        if let Some((head, data)) = self.uri.strip_prefix("data:").and_then(|rest| rest.split_once(',')) {
            let bytes = head.ends_with(";base64").then(|| STANDARD.decode(data).ok()).flatten().ok_or_else(unread)?;
            fits(&name, bytes.len() as u64)?;
            return Ok((name, bytes));
        }
        let path = url::Url::parse(&self.uri).ok().filter(|uri| uri.scheme() == "file").and_then(|uri| uri.to_file_path().ok())
            .ok_or_else(unread)?;
        let file = std::fs::metadata(&path).map_err(|_| unread())?;
        if !file.is_file() {
            return Err(refused(format!("“{name}” isn’t a file, so nothing was sent.")));
        }
        fits(&name, file.len())?;
        let bytes = std::fs::read(&path).map_err(|_| unread())?;
        Ok((name, bytes))
    }
}

fn refused(words: String) -> GroupChatError {
    GroupChatError::Refused(words)
}

fn fits(name: &str, size: u64) -> Reply<()> {
    rules::require(size <= MOST_FILE, &format!("“{name}” is over 50 MB, the most a file in a group chat can have. Nothing was sent."))
}

fn is_on(text: &mut String, name: &str, computer: &str) {
    if !text.is_empty() {
        text.push('\n');
    }
    text.push_str(&format!("{name} is on {computer}."));
}

/// A message's words, or its files' names where it has no words.
pub(super) fn said(message: &Message) -> String {
    if message.text.trim().is_empty() && !message.files.is_empty() {
        return names(message.files.iter().map(|file| file.name.as_str()));
    }
    message.text.clone()
}

fn names<'a>(all: impl Iterator<Item = &'a str>) -> String {
    let mut all: Vec<_> = all.collect();
    match all.pop() {
        Some(last) if !all.is_empty() => format!("{} and {last}", all.join(", ")),
        last => last.unwrap_or_default().to_owned(),
    }
}

/// As the host shows it: which computer has it is still that one's key.
pub(super) fn shown(file: &SharedFile) -> Shown {
    let kinded = kuvo_store::file_kinds::by_name(&file.name)
        .unwrap_or_else(|| kuvo_store::file_kinds::kinded(kuvo_store::file_kinds::Kind::Other, "File"));
    let kind = serde_json::to_value(kinded.kind).ok().and_then(|kind| kind.as_str().map(str::to_owned)).unwrap_or_default();
    Shown {
        id: file.id.clone(),
        name: file.name.clone(),
        size: file.size.into(),
        kind,
        kind_label: kinded.label,
        computer: file.computer.clone(),
        path: None,
        uri: None,
    }
}

/// Says each file in the page as its member reads it: where it is on this computer, or why it
/// isn't. Answers with those that are here.
pub(crate) fn as_read(page: &mut ReadPage) -> Vec<PathBuf> {
    let mut here = vec![];
    for message in &mut page.messages {
        for file in message.files.drain(..) {
            message.attachments.push(match (file.path, file.missing.first()) {
                (Some(path), _) => {
                    here.push(PathBuf::from(&path));
                    path
                }
                (None, Some(missing)) => format!(
                    "{} can’t be opened: {}. If that changes, group_chat_read from before this message gets it.",
                    file.name, missing.why
                ),
                (None, None) => file.name,
            });
        }
    }
    here
}

impl GroupChat {
    /// Notes who can't open what, and says it in the chat once for each reason.
    pub(super) fn got_files(&mut self, member: &MemberId, got: Vec<GotFile>) {
        let mut changed: Vec<(Option<String>, Vec<String>)> = vec![];
        for GotFile { message, file, why } in got {
            let Some(file) = self.messages.iter_mut().find(|m| m.sequence == message)
                .and_then(|m| m.files.iter_mut().find(|f| f.id == file)) else { continue };
            let had = file.missing.iter().find(|m| m.member == *member).map(|m| m.why.clone());
            if had == why {
                continue;
            }
            file.missing.retain(|m| m.member != *member);
            file.missing.extend(why.clone().map(|why| MissingFile { member: member.clone(), why }));
            match changed.iter_mut().find(|(other, _)| *other == why) {
                Some((_, files)) => files.push(file.name.clone()),
                None => changed.push((why, vec![file.name.clone()])),
            }
        }
        let name = self.name_of(member).to_owned();
        for (why, files) in changed {
            let files = names(files.iter().map(String::as_str));
            let text = match why {
                Some(why) => format!("{name} couldn’t open {files}: {why}."),
                None => format!("{name} has {files} now."),
            };
            self.post(MessageKind::Notice, Some(member.clone()), text);
        }
    }
}

impl GroupChats {
    fn computer_name(&self, key: &str) -> Option<String> {
        view::computers(&self.0.reader).into_iter().find(|c| c.key == key).map(|c| c.name)
    }

    /// Whether that computer takes files with a message. One that's away counts as it last was.
    pub(super) fn takes_files(&self, key: &str) -> bool {
        let view = self.0.reader.view();
        key == view.roster.local().id
            || view.roster.members.iter().any(|m| encode(&m.key) == key && view.advertises(&m.key, FILES_FEATURE))
    }

    /// Keeps what's given here, as it is now, for every member to open. All of it, or nothing.
    pub(super) async fn share(&self, given: Vec<Given>) -> Reply<Vec<SharedFile>> {
        if given.is_empty() {
            return Ok(vec![]);
        }
        let engine = self.native()?.engine().clone();
        let read = tokio::task::spawn_blocking(move || {
            let mut all = 0;
            let mut read = vec![];
            for each in given {
                let (name, bytes) = each.read()?;
                all += bytes.len() as u64;
                rules::require(all <= MOST_MESSAGE, "These files together are over 100 MB, the most a message can have. Nothing was sent.")?;
                read.push((name, bytes));
            }
            Ok::<_, GroupChatError>(read)
        })
        .await
        .map_err(std::io::Error::other)??;
        let mut shared: Vec<SharedFile> = vec![];
        for (name, bytes) in read {
            let size = bytes.len() as u64;
            let id = engine.share_attachment(&name, bytes).await?;
            // (The same one twice is one file.)
            if !shared.iter().any(|file| file.id == id) {
                shared.push(SharedFile { id, name, size, computer: self.here(), missing: vec![], path: None });
            }
        }
        Ok(shared)
    }

    /// What was given, in words for an older group chat's computer: at least where it is.
    pub(super) fn name_files(&self, text: &mut String, given: &[Given]) {
        let here = self.computer_name(&self.here()).unwrap_or_default();
        for file in given {
            is_on(text, &file.name, &here);
        }
    }

    /// The answer to a message of the person's that this computer took already.
    pub(super) fn sent_before(&self, group_chat: &GroupChatRef, origin: &str, operation: &str) -> Option<ClientReceipt> {
        let chat = self.0.actor.watch(group_chat).ok()?.borrow().clone();
        chat.receipts.iter().find(|r| r.origin == format!("client/{origin}") && r.operation == operation)
            .and_then(|r| match &r.response {
                Response::Client(receipt) => Some(receipt.clone()),
                _ => None,
            })
    }

    /// Makes the page readable for a member on an older computer, which can't bring files: it
    /// reads where they are, and the chat says that it can't open them.
    pub(super) async fn leave_files(&self, page: &mut ReadPage, member: &MemberId, computer: &str) -> Reply<()> {
        if self.takes_files(computer) {
            return Ok(());
        }
        let name = self.computer_name(computer).unwrap_or_else(|| "its computer".into());
        let mut files = vec![];
        for message in &mut page.messages {
            for file in std::mem::take(&mut message.files) {
                let on = self.computer_name(&file.computer).unwrap_or_else(|| "another computer".into());
                is_on(&mut message.text, &file.name, &on);
                files.push(GotFile { message: message.sequence, file: file.id, why: Some(format!("{name} needs a newer Kuvo")) });
            }
        }
        if !files.is_empty() {
            self.submit(page.group_chat.clone(), Command::Files { member: member.clone(), files }).await?;
        }
        Ok(())
    }

    /// Brings the page's files to `conversation` here, says in the page where each one is, and
    /// tells the chat which of them that member can't open.
    pub(super) async fn bring_files(&self, page: &mut ReadPage, member: &MemberId, conversation: &str) {
        let mut got = vec![];
        let mut away = HashSet::new();
        for message in &mut page.messages {
            for file in &mut message.files {
                let had = file.missing.iter().find(|m| m.member == *member).map(|m| m.why.clone());
                let brought = if away.contains(&file.computer) { Err(NotBrought::Away) } else { self.bring_file(file, conversation).await };
                let why = match brought {
                    Ok(path) => {
                        file.path = Some(path.to_string_lossy().into_owned());
                        None
                    }
                    Err(why) => {
                        // (Its other files needn't be waited for.)
                        if why == NotBrought::Away {
                            away.insert(file.computer.clone());
                        }
                        Some(self.why(why, &file.computer))
                    }
                };
                file.missing = why.iter().map(|why| MissingFile { member: member.clone(), why: why.clone() }).collect();
                if had != why {
                    got.push(GotFile { message: message.sequence, file: file.id.clone(), why });
                }
            }
        }
        // (The member knows either way. Untold, the chat hears it when this is read again.)
        let _ = self.say_files(&page.group_chat, member, got).await;
    }

    async fn say_files(&self, group_chat: &GroupChatRef, member: &MemberId, files: Vec<GotFile>) -> Reply<()> {
        if files.is_empty() {
            return Ok(());
        }
        let member = member.clone();
        if group_chat.host == self.here() {
            return self.submit(group_chat.clone(), Command::Files { member, files }).await.map(drop);
        }
        let id = digest(&("files", group_chat, &member, &files, self.now()))?;
        self.enqueue(group_chat.host.clone(), id, MailKind::Files { group_chat: group_chat.clone(), member, files })
    }

    /// Whether that computer can be asked for a file. One that went away only now is waited for.
    async fn reach(&self, computer: &str) -> bool {
        let mut reader = self.0.reader.clone();
        let Some(key) = reader.view().roster.members.iter().find(|m| encode(&m.key) == computer).map(|m| m.key) else { return false };
        let there = async {
            loop {
                {
                    let view = reader.view();
                    if view.wakes_by_itself(&key) || view.relay_connected && !view.away(&key) && view.confirmed_announcement(computer).is_some() {
                        break true;
                    }
                    if view.away_since(&key).is_some_and(|since| reader.now() - since > COMES_BACK.as_millis() as i64) {
                        break false;
                    }
                }
                if reader.changed().await.is_err() {
                    break false;
                }
            }
        };
        let linked = async {
            // (Attached a moment after the chats go on, as Kuvo starts.)
            while self.native().is_ok_and(|native| !native.work.placements.linked()) {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        };
        tokio::time::timeout(COMES_BACK, async { tokio::join!(there, linked).0 }).await.unwrap_or(false)
    }

    fn why(&self, why: NotBrought, computer: &str) -> String {
        let here = self.computer_name(&self.here()).unwrap_or_default();
        let Some(on) = self.computer_name(computer) else {
            return "the computer it was on isn’t one of yours any more".into();
        };
        match why {
            NotBrought::Away if !self.0.reader.view().relay_connected => format!("{here} is offline"),
            NotBrought::Away => format!("{on} is off or offline"),
            NotBrought::Gone => format!("it was removed or changed on {on}"),
            NotBrought::TooBig => "it’s over 50 MB".into(),
            NotBrought::Failed => format!("it couldn’t be copied to {here}"),
        }
    }

    /// That file in the conversation's own folder here. One brought before stays as it is.
    async fn bring_file(&self, file: &SharedFile, conversation: &str) -> Result<PathBuf, NotBrought> {
        if !pack::valid_id(&file.id) {
            return Err(NotBrought::Gone);
        }
        if file.size > MOST_FILE {
            return Err(NotBrought::TooBig);
        }
        let native = self.native().map_err(|_| NotBrought::Failed)?;
        let engine = native.engine();
        let folder = engine.attachments_of(conversation).ok_or(NotBrought::Failed)?.join(&file.id[..12]);
        let target = folder.join(kuvo_engine::attachment_name(&file.name));
        let one = native.bringing(&folder);
        let _one = one.lock().await;
        if tokio::fs::metadata(&target).await.is_ok_and(|there| there.is_file()) {
            return Ok(target);
        }
        let part = if file.computer == self.here() {
            let from = native.shared(&file.id).ok_or(NotBrought::Gone)?;
            let (part, id) = (folder.join(format!("{}.part", file.id)), file.id.clone());
            let to = part.clone();
            let whole = tokio::task::spawn_blocking(move || {
                std::fs::create_dir_all(to.parent().expect("in its folder"))?;
                std::fs::copy(from, &to)?;
                pack::verified(&to, &id)
            });
            match whole.await {
                Ok(Ok(true)) => part,
                Ok(Ok(false)) => return Err(NotBrought::Gone),
                _ => return Err(NotBrought::Failed),
            }
        } else {
            if !self.reach(&file.computer).await {
                return Err(NotBrought::Away);
            }
            let built = pack::Built { id: file.id.clone(), size: file.size };
            // (In a folder of its own: what another pull left in one is removed, by its name.)
            native.work.placements.bring_file(&file.computer, &built, &folder.join(&file.id)).await?
        };
        engine.keep_brought(&part, &target).await.map_err(|_| NotBrought::Failed)?;
        let _ = tokio::fs::remove_dir(folder.join(&file.id)).await;
        Ok(target)
    }

    /// The messages' files as a client on this computer opens them.
    pub(super) fn show_files(&self, detail: &mut GroupChatDetail) {
        let here = self.here();
        for message in detail.page.iter_mut().flat_map(|page| &mut page.messages) {
            for file in message.files.iter_mut().flatten() {
                let path = (file.computer == here).then(|| self.0.native.as_ref()?.shared(&file.id)).flatten();
                file.uri = path.as_ref().and_then(|path| url::Url::from_file_path(path).ok()).map(String::from);
                file.path = path.map(|path| path.to_string_lossy().into_owned());
                file.computer = self.computer_name(&file.computer).unwrap_or_else(|| "another computer".into());
            }
        }
    }

    /// The messages in words alone, for an older computer.
    pub(super) fn show_without_files(&self, detail: &mut GroupChatDetail) {
        for message in detail.page.iter_mut().flat_map(|page| &mut page.messages) {
            for file in message.files.take().into_iter().flatten() {
                let on = self.computer_name(&file.computer).unwrap_or_else(|| "another computer".into());
                is_on(&mut message.text, &file.name, &on);
            }
        }
    }
}
