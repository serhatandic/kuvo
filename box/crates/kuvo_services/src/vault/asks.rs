//! The resident owns each wait until a client answers or the tool goes away.
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::sync::{oneshot, watch};
use tokio_util::sync::CancellationToken;

use super::{
    Error, Item, Kind, Result, crypto,
    helper::millis,
    items::{new_id, one_line},
    session_asks::{VaultNeed, VaultWaiting},
};

const PATIENCE: Duration = Duration::from_secs(15 * 60);

#[derive(Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Question {
    pub id: String,
    pub at: u64,
    pub kind: AskKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    #[serde(skip)]
    pub caller_session: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bot: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bot_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub item: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub item_name: Option<String>,
    /// A command's ask (`vault_run`): the whole command, and the names of every item it gets.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub item_names: Vec<String>,
    /// Of those, the ones that ask themselves: what Always Allow lets it use from now on.
    #[serde(skip)]
    pub asking_names: Vec<String>,
    #[serde(skip)]
    pub context: Option<String>,
    /// A `mark` of what the agent wrote, as it came: a repeated call finds its own request by it.
    /// `need` and `why` are only what's shown of it.
    #[serde(skip)]
    pub words: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub detached: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub need: Option<String>,
    /// What kind of item it asked for (`vault_ask`'s `kind`: `api-key`, `sign-in`, `ssh-key`,
    /// `file` or `note`), where it said, so Give… opens that kind's sheet.
    #[serde(rename = "wantKind", skip_serializing_if = "Option::is_none")]
    pub want_kind: Option<String>,
    /// The name it asked for it by (`OPENAI_API_KEY`), where it gave one: the sheet's name.
    #[serde(rename = "wantName", skip_serializing_if = "Option::is_none")]
    pub want_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub site: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub machine: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    #[serde(skip)]
    pub group_name: Option<String>,
    pub always: bool,
}

#[derive(Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(super) enum AskKind {
    #[default]
    Use,
    Item,
}

#[derive(Clone, Copy, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(super) enum Decision {
    Once,
    Always,
    #[default]
    No,
}

#[derive(Default)]
pub(super) struct Answer {
    pub decision: Decision,
    pub item: Option<String>,
    pub by: Option<String>,
    pub receipt: Option<Receipt>,
    pub saved: Option<super::items::ItemVersion>,
}

/// A request's card once it's answered: what it was for, by name, and `words`.
fn landed_card(question: &Question, item: Option<&str>, words: &str) -> serde_json::Value {
    let title = match item.or(question.item_name.as_deref()).or(question.want_name.as_deref()) {
        Some(name) => name.to_owned(),
        None if !question.item_names.is_empty() => question.item_names.join(", "),
        None => match question.wanted_words() {
            Some(what) => format!("{} {what}", if what.ends_with("key") { "An" } else { "A" }),
            None => "A Vault item".to_owned(),
        },
    };
    serde_json::json!({ "id": question.id, "kind": "vault", "title": title, "changes": [], "words": words })
}

/// Only the open request and the informational result of an answer go on disk. In
/// particular, restored bytes never authorize a command or grant access to a secret.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Kept {
    question: Question,
    #[serde(default)]
    caller_session: Option<String>,
    #[serde(default)]
    asking_names: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    words: Option<String>,
    #[serde(default)]
    told: Option<String>,
    #[serde(default)]
    context: Option<String>,
    #[serde(default)]
    group_name: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Disk {
    version: u32,
    entries: Vec<Kept>,
}

impl Question {
    /// As `save` writes them: one that isn't is damaged, and never left out in silence.
    fn valid_record(&self) -> bool {
        self.bot.as_deref().is_some_and(|id| !id.trim().is_empty())
            && self.session.as_deref().is_some_and(|id| !id.trim().is_empty())
            && self.id.strip_prefix("q_").is_some_and(|id| {
                id.len() == 10 && id.bytes().all(|ch| ch.is_ascii_alphanumeric())
            })
    }
}

type Revision = [u8; 32];

fn unread(error: io::Error) -> Error {
    Error::disk("Couldn't read the vault's requests.", error)
}

/// Decode directly from bytes so repeated fields cannot mask one another. Never carry
/// a decoder's details into the error: the record holds commands and reasons.
fn decode(bytes: &[u8]) -> Result<(Vec<Kept>, Revision)> {
    let damaged = || unread(io::Error::new(io::ErrorKind::InvalidData, "a damaged record"));
    // Serde also accepts positional arrays for structs. Check the object shapes
    // separately, never using this lossy map as the input to Disk.
    let shape: serde_json::Value = serde_json::from_slice(bytes).map_err(|_| damaged())?;
    if shape["version"].as_u64().is_some_and(|version| version > 1) {
        return Err(Error::refused(
            503,
            "The vault's requests belong to a newer version.",
        ));
    }
    if !shape["entries"].as_array().is_some_and(|entries| {
        entries.iter().all(|entry| entry["question"].is_object())
    }) {
        return Err(damaged());
    }
    drop(shape);
    let disk: Disk = serde_json::from_slice(bytes).map_err(|_| damaged())?;
    if disk.version != 1 {
        return Err(damaged());
    }
    let mut ids = BTreeSet::new();
    for entry in &disk.entries {
        if !entry.question.valid_record() || !ids.insert(&entry.question.id) {
            return Err(damaged());
        }
    }
    Ok((disk.entries, Sha256::digest(bytes).into()))
}

pub(super) struct Book {
    open: Mutex<BTreeMap<String, Open>>,
    file: Option<PathBuf>,
    /// Digest of the exact bytes loaded or last saved. Locked under open.
    revision: Mutex<Option<Revision>>,
    /// Why the requests kept before this start couldn't be read: which still wait isn't known, so
    /// the list is never said to be whole, and the file is left as it is until the next start.
    unreadable: Option<String>,
    approved: Mutex<Vec<(Question, Answer)>>,
    /// What each answered request's card says of it, for as long as its delivery takes. Only in
    /// memory: after a restart its card says that it was answered.
    landed: Mutex<BTreeMap<String, serde_json::Value>>,
    changes: watch::Sender<Vec<Question>>,
    waiting: watch::Sender<Arc<Vec<VaultWaiting>>>,
}

struct Open {
    question: Question,
    sender: Option<oneshot::Sender<Answer>>,
    answering: bool,
    live_receipt: bool,
    /// The user chose Save. A competing answer or withdrawal cannot win too.
    saving: Option<Reservation>,
    told: Option<String>,
}

/// In memory only. A receipt for an item already here cannot stand in for a new save.
struct Reservation {
    ticket: String,
    existing: BTreeSet<String>,
}

pub(super) enum Reply {
    Live,
    Detached(Question, Answer, Claim),
}

pub(super) struct Claim {
    book: Arc<Book>,
    id: String,
}

impl Drop for Claim {
    fn drop(&mut self) {
        self.book.release(&self.id);
    }
}

pub(super) struct Receipt {
    book: Arc<Book>,
    id: String,
    settled: bool,
}

impl Drop for Receipt {
    fn drop(&mut self) {
        if !self.settled {
            self.book.detach(&self.id);
        }
    }
}

impl Answer {
    pub fn acknowledge(&mut self) -> Result<()> {
        if let Some(mut receipt) = self.receipt.take() {
            receipt.book.remove(&receipt.id, None)?;
            receipt.settled = true;
        }
        Ok(())
    }
}

struct Waiting {
    book: Arc<Book>,
    id: String,
    armed: bool,
}

impl Drop for Waiting {
    fn drop(&mut self) {
        if self.armed {
            self.book.detach(&self.id);
        }
    }
}

impl Default for Book {
    fn default() -> Self {
        Self {
            open: Mutex::default(),
            file: None,
            revision: Mutex::default(),
            unreadable: None,
            approved: Mutex::default(),
            landed: Mutex::default(),
            changes: watch::channel(Vec::new()).0,
            waiting: watch::channel(Arc::new(Vec::new())).0,
        }
    }
}

impl Question {
    pub(super) fn posted(&self) -> bool {
        self.kind == AskKind::Item && self.detached
    }

    pub(super) fn durable(&self) -> bool {
        self.bot.is_some() && self.session.is_some()
    }

    /// Whether `item` is of the kind it asked for (any, where it named none): an API key asked
    /// for is never answered with a sign-in or an SSH key.
    pub fn accepts(&self, item: &Item) -> bool {
        match self.want_kind.as_deref() {
            Some("api-key") => item.kind == Kind::Key && !super::tools::ssh(item),
            Some("ssh-key") => item.kind == Kind::Key && super::tools::ssh(item),
            Some("sign-in") => item.kind == Kind::Login,
            Some("file") => item.kind == Kind::File,
            Some("note") => item.kind == Kind::Note,
            _ => true,
        }
    }

    /// The kind it asked for in words ("API key"), where it named one.
    pub fn wanted_words(&self) -> Option<&'static str> {
        Some(match self.want_kind.as_deref()? {
            "api-key" => "API key",
            "ssh-key" => "SSH key",
            "sign-in" => "sign-in",
            "file" => "file",
            "note" => "note",
            _ => return None,
        })
    }

    fn same_request(&self, other: &Self) -> bool {
        let mut one = self.clone();
        one.id = other.id.clone();
        one.at = other.at;
        one.detached = other.detached;
        one.group_name = other.group_name.clone();
        // A child and its owning conversation share the same bot request.
        one.caller_session = other.caller_session.clone();
        // What the agent wrote is compared by its mark, never by what's shown of it: whether a
        // call finds an earlier request mustn't tell that something in it was hidden.
        if one.words.is_some() && other.words.is_some() {
            one.need = other.need.clone();
            one.why = other.why.clone();
            if one.kind == AskKind::Item {
                // The mark covers the original name and site, including any hidden parts.
                one.want_name = other.want_name.clone();
                one.site = other.site.clone();
            }
        }
        &one == other
    }
}

impl Book {
    pub fn new(home: &Path) -> Self {
        let file = home.join("run/vault-asks.json");
        let loaded = kuvo_store::files::read_record(&file, |bytes| Ok(decode(bytes)))
            .map_err(unread)
            .and_then(Option::transpose);
        let (entries, revision, unreadable) = match loaded {
            Ok(Some((entries, revision))) => (entries, Some(revision), None),
            Ok(None) => (Vec::new(), None, None),
            Err(error) => (Vec::new(), None, Some(error.message.into_owned())),
        };
        let book = Self {
            file: Some(file),
            revision: Mutex::new(revision),
            unreadable,
            ..Self::default()
        };
        {
            let mut open = book.open.lock().expect("vault asks");
            for kept in entries {
                let mut question = kept.question;
                question.caller_session = kept.caller_session;
                question.asking_names = kept.asking_names;
                question.words = kept.words;
                question.context = kept.context;
                question.group_name = kept.group_name;
                open.insert(
                    question.id.clone(),
                    Open {
                        question,
                        sender: None,
                        answering: false,
                        live_receipt: false,
                        saving: None,
                        told: kept.told,
                    },
                );
            }
            book.publish(&open);
        }
        book
    }

    /// Why the requests kept before this start couldn't be read, where they couldn't: `list` then
    /// has only those asked since.
    pub fn unreadable(&self) -> Option<&str> {
        self.unreadable.as_deref()
    }

    fn save(&self, open: &BTreeMap<String, Open>) -> Result<()> {
        let Some(file) = &self.file else {
            return Ok(());
        };
        // Don't overwrite damaged or future records. (Nor ones that read again since the start:
        // this book never had them.)
        if let Some(why) = &self.unreadable {
            return Err(Error::refused(503, why.clone()));
        }
        let entries = open
            .values()
            .filter(|entry| entry.question.durable())
            .map(|entry| Kept {
                question: entry.question.clone(),
                caller_session: entry.question.caller_session.clone(),
                asking_names: entry.question.asking_names.clone(),
                words: entry.question.words.clone(),
                // Across restart an interrupted save is informational only.
                // Never restore a ticket as permission, or reopen a possibly committed save.
                told: entry.told.clone().or_else(|| entry.saving.as_ref().map(|_| interrupted_key())),
                context: entry.question.context.clone(),
                group_name: entry.question.group_name.clone(),
            })
            .collect();
        let bytes = serde_json::to_vec(&Disk {
            version: 1,
            entries,
        })
        .expect("vault asks serialize");
        // A second resident may have saved since this one started. Hold the writer lock
        // across the comparison and replacement, including when the file didn't exist yet.
        let failed = |error| Error::disk("Couldn't keep the vault's requests.", error);
        let mut revision = self.revision.lock().map_err(|_| stopped())?;
        kuvo_store::files::create_private_dirs(file.parent().expect("run folder")).map_err(failed)?;
        let _guard = kuvo_store::locks::try_file_lock(&file.with_extension("lock")).map_err(failed)?;
        let current = kuvo_store::files::read_record(file, |raw| Ok(Revision::from(Sha256::digest(raw))))
            .map_err(unread)?;
        if current != *revision {
            return Err(Error::refused(503, "The vault's saved requests changed. Your change wasn't saved."));
        }
        kuvo_store::files::write_secret(file, &bytes).map_err(failed)?;
        *revision = Some(Sha256::digest(&bytes).into());
        Ok(())
    }

    pub fn list(&self) -> Vec<Question> {
        self.changes.borrow().clone()
    }

    pub fn events(&self) -> watch::Receiver<Vec<Question>> {
        self.changes.subscribe()
    }

    pub fn waiting(&self) -> watch::Receiver<Arc<Vec<VaultWaiting>>> {
        self.waiting.subscribe()
    }

    /// Publish directly into the durable, detached reply path. A bot gets
    /// the request ID now and the existing Vault delivery when answered.
    pub(super) fn post_item(&self, question: Question, cancel: &CancellationToken) -> Result<String> {
        if cancel.is_cancelled() || !question.durable() || question.kind != AskKind::Item {
            return Err(unanswered());
        }
        self.open_request(Self::prepare(question)?, None)
    }

    fn prepare(mut question: Question) -> Result<Question> {
        question.id = new_id("q_")?;
        question.at = millis();
        for value in [&mut question.why, &mut question.need]
            .into_iter()
            .flatten()
        {
            *value = one_line(value, 300);
        }

        Ok(question)
    }

    fn open_request(&self, question: Question, sender: Option<oneshot::Sender<Answer>>) -> Result<String> {
        let durable = question.durable();
        let mut open = self.open.lock().map_err(|_| stopped())?;
        if let Some((id, entry)) = open.iter_mut().find(|(_, entry)| {
            entry.sender.is_none()
                && !entry.answering
                && entry.told.is_none()
                && entry.question.same_request(&question)
        }) {
            entry.sender = sender;
            let id = id.clone();
            self.publish(&open);
            Ok(id)
        } else {
            let id = question.id.clone();
            if open.contains_key(&id) || (durable && !question.valid_record()) {
                return Err(Error::refused(503, "Couldn't keep the vault's requests."));
            }
            open.insert(
                id.clone(),
                Open {
                    question,
                    sender,
                    answering: false,
                    live_receipt: false,
                    saving: None,
                    told: None,
                },
            );
            if durable && let Err(error) = self.save(&open) {
                open.remove(&id);
                return Err(error);
            }
            self.publish(&open);
            Ok(id)
        }
    }

    pub async fn ask(
        self: &Arc<Self>,
        question: Question,
        cancel: &CancellationToken,
    ) -> Result<Answer> {
        // Only a person's answer is ever an answer: a call that stops before one says so, and
        // never that they gave nothing or said no.
        if cancel.is_cancelled() {
            return Err(unanswered());
        }
        let question = Self::prepare(question)?;
        let durable = question.durable();
        if let Ok(mut approved) = self.approved.lock()
            && let Some(index) = approved
                .iter()
                .position(|(saved, _)| saved.same_request(&question))
        {
            return Ok(approved.swap_remove(index).1);
        }
        let (sender, receiver) = oneshot::channel();
        let id = self.open_request(question, Some(sender))?;
        let mut waiting = Waiting {
            book: self.clone(),
            id: id.clone(),
            armed: true,
        };
        tokio::select! {
            biased;
            value = receiver => match value {
                Ok(mut answer) => {
                    // The waiter has the answer, but the request remains on disk
                    // until the tool has applied it. A dropped receipt reopens it.
                    answer.receipt = Some(Receipt { book: self.clone(), id: id.clone(), settled: false });
                    waiting.armed = false;
                    Ok(answer)
                }
                // Withdrawn (by the agent, or its bot deleted): the card's gone with it. One
                // still open is still waiting for the person, whatever let its waiter go.
                Err(_) if self.still_open(&id) => Err(if durable { pending(&id) } else { unanswered() }),
                Err(_) => Ok(Answer::default()),
            },
            _ = cancel.cancelled() => Err(if durable { pending(&id) } else { unanswered() }),
            _ = tokio::time::sleep(PATIENCE), if durable => Err(pending(&id)),
        }
    }

    /// Serialize the user's choice against both reply paths, withdrawal and a
    /// second resident. The client must receive success before it can send a key.
    pub fn reserve_key(self: &Arc<Self>, id: &str, ticket: String, existing: BTreeSet<String>, runtime: tokio::runtime::Handle) -> Result<()> {
        let mut open = self.open.lock().map_err(|_| stopped())?;
        let entry = open.get_mut(id).filter(|e| !e.answering && e.told.is_none()).ok_or_else(gone)?;
        entry.answering = true;
        entry.saving = Some(Reservation { ticket: ticket.clone(), existing });
        if let Err(error) = self.save(&open) {
            if let Some(entry) = open.get_mut(id) {
                entry.answering = false;
                entry.saving = None;
            }
            return Err(error);
        }
        // A lost acknowledgement must not leave a live card blocked forever.
        let (book, id) = (Arc::downgrade(self), id.to_owned());
        runtime.spawn(async move {
            tokio::time::sleep(Duration::from_secs(120)).await;
            if let Some(book) = book.upgrade() {
                book.expire_key(&id, &ticket);
            }
        });
        Ok(())
    }

    fn expire_key(&self, id: &str, ticket: &str) {
        let Ok(mut open) = self.open.lock() else { return };
        let Some(entry) = open.get_mut(id).filter(|e| e.saving.as_ref().map(|save| save.ticket.as_str()) == Some(ticket)) else { return };
        entry.saving = None;
        entry.told = Some(interrupted_key());
        entry.sender.take();
        if !entry.question.durable() {
            open.remove(id);
        }
        self.publish(&open);
    }

    pub fn release_key(&self, id: &str, ticket: &str) -> Result<()> {
        let mut open = self.open.lock().map_err(|_| stopped())?;
        let entry = open.get_mut(id).filter(|e| e.saving.as_ref().map(|save| save.ticket.as_str()) == Some(ticket)).ok_or_else(gone)?;
        let saving = entry.saving.take();
        if let Err(error) = self.save(&open) {
            if let Some(entry) = open.get_mut(id) { entry.saving = saving; }
            return Err(error);
        }
        open.get_mut(id).ok_or_else(gone)?.answering = false;
        self.publish(&open);
        Ok(())
    }

    pub fn reply(
        self: &Arc<Self>,
        id: &str,
        session: Option<&str>,
        answer: Answer,
    ) -> Result<Reply> {
        self.reply_with_ticket(id, session, answer, None)
    }

    pub fn reply_with_ticket(
        self: &Arc<Self>,
        id: &str,
        session: Option<&str>,
        answer: Answer,
        ticket: Option<&str>,
    ) -> Result<Reply> {
        let mut open = self.open.lock().map_err(|_| stopped())?;
        let claim = || Claim {
            book: self.clone(),
            id: id.to_owned(),
        };
        let entry = open
            .get_mut(id)
            .filter(|entry| {
                entry.answering == ticket.is_some()
                    && entry.saving.as_ref().map(|save| save.ticket.as_str()) == ticket
                    && entry.told.is_none()
                    && session
                        .is_none_or(|session| entry.question.session.as_deref() == Some(session))
            })
            .ok_or_else(gone)?;
        if let Some(save) = &entry.saving
            && answer.item.as_ref().is_none_or(|id| save.existing.contains(id))
        {
            return Err(Error::refused(409, "Choose the saved item on the request to give it access."));
        }
        entry.saving = None;
        if let Some(sender) = entry.sender.take() {
            entry.answering = true;
            entry.live_receipt = true;
            match sender.send(answer) {
                Ok(()) => return Ok(Reply::Live),
                Err(answer) if entry.question.durable() => {
                    entry.live_receipt = false;
                    return Ok(Reply::Detached(entry.question.clone(), answer, claim()));
                }
                Err(_) => {
                    open.remove(id);
                    self.publish(&open);
                    return Err(gone());
                }
            }
        }
        entry.answering = true;
        Ok(Reply::Detached(entry.question.clone(), answer, claim()))
    }

    /// Whether the request is still on its card, unanswered.
    fn still_open(&self, id: &str) -> bool {
        self.open.lock().is_ok_and(|open| {
            open.get(id)
                .is_some_and(|entry| !entry.answering && entry.told.is_none())
        })
    }

    pub fn finish(&self, id: &str, text: String, after_save: impl FnOnce()) -> Result<()> {
        let mut open = self.open.lock().map_err(|_| stopped())?;
        let entry = open.get_mut(id).ok_or_else(gone)?;
        entry.told = Some(text);
        if let Err(error) = self.save(&open) {
            if let Some(entry) = open.get_mut(id) {
                entry.told = None;
            }
            return Err(error);
        }
        // No worker can read the delivery before its transient consent is installed.
        after_save();
        self.publish(&open);
        Ok(())
    }

    // Consents for a later, identical invocation are deliberately only in memory.
    // A restored question can be answered by a real client, but a disk record
    // can never be turned into a permission by itself.
    pub fn approve_retry(&self, question: Question, answer: Answer) {
        if question.context.is_some()
            && let Ok(mut approved) = self.approved.lock()
        {
            approved.retain(|(previous, _)| !previous.same_request(&question));
            approved.push((question, answer));
        }
    }

    pub fn release(&self, id: &str) {
        if let Ok(mut open) = self.open.lock()
            && let Some(entry) = open.get_mut(id)
        {
            entry.answering = false;
        }
    }

    /// Keeps what came of `question` for its card: `words`, and the item's name, never its value.
    pub fn land(&self, question: &Question, item: Option<&str>, words: &str) {
        if let Ok(mut landed) = self.landed.lock() {
            landed.insert(question.id.clone(), landed_card(question, item, words));
        }
    }

    /// The answered card as its conversation keeps it (`kuvo.proposal` on the answer's message).
    pub fn landed(&self, question: &Question) -> serde_json::Value {
        let kept = self.landed.lock().ok().and_then(|landed| landed.get(&question.id).cloned());
        kept.unwrap_or_else(|| landed_card(question, None, "Answered."))
    }

    pub fn deliveries(&self) -> Vec<(Question, String)> {
        self.open
            .lock()
            .map(|open| {
                open.values()
                    .filter_map(|entry| Some((entry.question.clone(), entry.told.clone()?)))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Called by the bot deletion journal, not by a turn's cancellation or
    /// an uncertain directory reading (a bot may also be moving between computers).
    pub fn withdraw_bot(&self, bot: &str) -> Result<()> {
        let mut open = self.open.lock().map_err(|_| stopped())?;
        if open.values().any(|entry| entry.question.bot.as_deref() == Some(bot) && entry.saving.is_some()) {
            return Err(Error::refused(409, "A Vault save is in progress. Try again in a moment."));
        }
        let ids: Vec<_> = open
            .iter()
            .filter(|(_, entry)| entry.question.bot.as_deref() == Some(bot))
            .map(|(id, _)| id.clone())
            .collect();
        let removed: Vec<_> = ids
            .into_iter()
            .filter_map(|id| open.remove_entry(&id))
            .collect();
        if !removed.is_empty() {
            if let Err(error) = self.save(&open) {
                open.extend(removed);
                return Err(error);
            }
            self.publish(&open);
        }
        if let Ok(mut approved) = self.approved.lock() {
            approved.retain(|(question, _)| question.bot.as_deref() != Some(bot));
        }
        Ok(())
    }

    pub fn cancel_for(&self, session: &str, id: &str) -> bool {
        self.remove(id, Some(session)).is_ok()
    }

    pub fn remove(&self, id: &str, session: Option<&str>) -> Result<()> {
        let mut open = self.open.lock().map_err(|_| stopped())?;
        if !open.get(id).is_some_and(|entry| {
            entry.saving.is_none() && session.is_none_or(|session| {
                entry.question.session.as_deref() == Some(session)
                    && !entry.answering
                    && entry.told.is_none()
            })
        }) {
            return Err(gone());
        }
        let entry = open.remove(id).expect("checked");
        if entry.question.durable()
            && let Err(error) = self.save(&open)
        {
            open.insert(id.into(), entry);
            return Err(error);
        }
        if let Ok(mut landed) = self.landed.lock() {
            landed.remove(id);
        }
        self.publish(&open);
        Ok(())
    }

    fn detach(&self, id: &str) {
        let Ok(mut open) = self.open.lock() else {
            return;
        };
        let Some(entry) = open.get_mut(id) else {
            return;
        };
        if entry.question.durable() {
            entry.sender = None;
            if entry.live_receipt {
                entry.live_receipt = false;
                entry.answering = false;
            }
            self.publish(&open);
        } else {
            open.remove(id);
            self.publish(&open);
        }
    }

    fn publish(&self, open: &BTreeMap<String, Open>) {
        let mut list: Vec<_> = open
            .values()
            .filter(|entry| entry.told.is_none())
            .map(|entry| {
                let mut question = entry.question.clone();
                question.detached = entry.sender.is_none() && !entry.live_receipt;
                question
            })
            .collect();
        list.sort_by_key(|question| question.at);
        let waiting = Arc::new(
            list.iter()
                .filter_map(|ask| {
                    Some(VaultWaiting {
                        id: ask.id.clone(),
                        session: ask.session.clone()?,
                        at: ask.at,
                        posted: ask.posted(),
                        need: match ask.kind {
                            AskKind::Use => VaultNeed::Use,
                            AskKind::Item => VaultNeed::Item,
                        },
                        title: super::session_asks::title(ask),
                        why: ask.why.clone(),
                        group: ask.group.clone(),
                        group_name: ask.group_name.clone(),
                    })
                })
                .collect(),
        );
        // A session woken by a waiting notice reads its cards from list().
        // Make the same requests available before waking that reader.
        self.changes.send_replace(list);
        self.waiting.send_replace(waiting);
    }
}

pub(super) fn context(value: &serde_json::Value) -> String {
    hex::encode(Sha256::digest(super::signed::stringify(value).as_bytes()))
}

/// What tells one agent's `words` from another's without keeping them: keyed, so the mark on disk
/// can't be used to try guesses.
pub(super) fn mark(key: &crypto::Key, words: &str) -> String {
    hex::encode(*crypto::hmac(&**key, &[b"kuvo-vault-ask-words\0", words.as_bytes()]))
}

fn is_false(value: &bool) -> bool {
    !*value
}

fn interrupted_key() -> String {
    "Kuvo couldn't confirm the Vault save. No access was given. Ask again if you still need the item.".into()
}

fn stopped() -> Error {
    Error::refused(503, "The vault's asks stopped.")
}
fn gone() -> Error {
    Error::refused(404, "That vault ask is no longer waiting.")
}
fn unanswered() -> Error {
    Error::refused(
        409,
        "The request stopped before the user answered it: nothing was given or refused. Ask again if you still need it.",
    )
}
fn pending(id: &str) -> Error {
    Error::refused(
        409,
        format!(
            "Still waiting for the user (request {id}). You can carry on with other work; if you no longer need this, use vault_withdraw."
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn the_request_is_listed_when_the_session_is_told_to_read_it() {
        use std::{sync::OnceLock, task::{Context, Wake, Waker}};

        // Read at the wake itself, before the publisher can take another step.
        struct Reader {
            book: Arc<Book>,
            ids: OnceLock<Vec<String>>,
        }
        impl Wake for Reader {
            fn wake(self: Arc<Self>) {
                self.ids.get_or_init(|| self.book.list().into_iter().map(|ask| ask.id).collect());
            }
        }

        let book = Arc::new(Book::default());
        let reader = Arc::new(Reader { book: book.clone(), ids: OnceLock::new() });
        let mut waiting = book.waiting();
        let question = Question { session: Some("ses_root".into()), ..Question::default() };
        let cancel = CancellationToken::new();
        let request = std::pin::pin!(book.ask(question, &cancel));
        {
            let waker = Waker::from(reader.clone());
            let mut notice = std::pin::pin!(waiting.changed());
            assert!(notice.as_mut().poll(&mut Context::from_waker(&waker)).is_pending());
            assert!(futures_util::poll!(request).is_pending());
            notice.await.unwrap();
        }
        assert_eq!(reader.ids.get().unwrap(), &[waiting.borrow()[0].id.clone()]);
    }

    #[tokio::test(start_paused = true)]
    async fn bot_item_request_survives_the_wait_and_resident_restart() {
        let home = tempfile::tempdir().unwrap();
        let book = Arc::new(Book::new(home.path()));
        let mut changes = book.events();
        let waiting = tokio::spawn({
            let book = book.clone();
            async move {
                book.ask(
                    Question {
                        kind: AskKind::Item,
                        session: Some("ses_root".into()),
                        caller_session: Some("ses_child".into()),
                        bot: Some("bot_scout".into()),
                        need: Some("a key".into()),
                        group: Some("grp_fixture".into()),
                        group_name: Some("Team".into()),
                        ..Question::default()
                    },
                    &CancellationToken::new(),
                )
                .await
            }
        });
        changes.changed().await.unwrap();
        let id = book.list()[0].id.clone();
        tokio::time::advance(Duration::from_secs(16 * 60)).await;
        assert!(waiting.await.unwrap().is_err());
        assert_eq!(book.list()[0].id, id);
        drop(changes);
        drop(book);
        let book = Book::new(home.path());
        assert_eq!(book.list()[0].caller_session.as_deref(), Some("ses_child"));
        assert_eq!(book.list()[0].group.as_deref(), Some("grp_fixture"));
        assert_eq!(book.list()[0].group_name.as_deref(), Some("Team"));
        assert!(!book.cancel_for("ses_other", &id));
        assert!(book.cancel_for("ses_root", &id));
        assert!(Book::new(home.path()).list().is_empty());
    }

    /// #5845: only the person's answer answers a request. A call that stops before one (before it
    /// asked, or while a conversation's request waits) is told that, never that nothing was given;
    /// a bot's request stays on its card, kept across a restart, until it's answered once.
    #[tokio::test(start_paused = true)]
    async fn a_request_is_answered_only_by_the_persons_answer() {
        let home = tempfile::tempdir().unwrap();
        let book = Arc::new(Book::new(home.path()));
        let mut changes = book.events();
        let item = |bot: Option<&str>| Question {
            kind: AskKind::Item,
            session: Some("ses_root".into()),
            bot: bot.map(str::to_owned),
            want_kind: Some("api-key".into()),
            need: Some("a key".into()),
            ..Question::default()
        };
        let stopped = |result: Result<Answer>| {
            let Err(error) = result else { panic!("a call that stopped was answered as if the person had") };
            assert!(!error.message.contains("didn't give"), "{}", error.message);
            error.message
        };

        // Already stopped: nobody is asked, and it isn't told it was refused.
        let cancel = CancellationToken::new();
        cancel.cancel();
        assert!(stopped(book.ask(item(Some("bot_scout")), &cancel).await).contains("before the user answered"));
        assert!(book.list().is_empty());

        // A conversation's request (no bot) whose call stops: its card goes, and it's told so.
        let cancel = CancellationToken::new();
        let task = tokio::spawn({
            let (book, cancel) = (book.clone(), cancel.clone());
            async move { book.ask(item(None), &cancel).await }
        });
        changes.changed().await.unwrap();
        cancel.cancel();
        assert!(stopped(task.await.unwrap()).contains("before the user answered"));
        assert!(book.list().is_empty());

        // A bot's request whose call stops: still waiting, on its card and after a restart.
        let cancel = CancellationToken::new();
        let task = tokio::spawn({
            let (book, cancel) = (book.clone(), cancel.clone());
            async move { book.ask(item(Some("bot_scout")), &cancel).await }
        });
        changes.wait_for(|list| !list.is_empty()).await.unwrap();
        let id = book.list()[0].id.clone();
        cancel.cancel();
        assert!(stopped(task.await.unwrap()).contains("Still waiting for the user"));
        drop(changes);
        drop(book);
        let book = Arc::new(Book::new(home.path()));
        assert_eq!(book.list()[0].id, id);
        assert_eq!(book.list()[0].want_kind.as_deref(), Some("api-key"));
        // Answered once; a second answer finds nothing waiting.
        let reply = book.reply(&id, Some("ses_root"), Answer { decision: Decision::No, ..Answer::default() }).unwrap();
        assert!(matches!(reply, Reply::Detached(..)));
        assert!(book.reply(&id, Some("ses_root"), Answer::default()).is_err());
    }

    /// A journal that's damaged or a newer version's: never read as no requests, and never written
    /// into, not even once it reads again (this run never had what's in it).
    #[tokio::test(start_paused = true)]
    async fn an_unreadable_journal_is_said_and_left_as_it_is() {
        const DAMAGED: &str = "Couldn't read the vault's requests.";
        let kept = |id: &str, bot: &str| {
            format!(r#"{{"question":{{"id":"{id}","at":1,"kind":"item","session":"ses_root",{bot}"always":false}}}}"#)
        };
        let whole = kept("q_abcdefghij", r#""bot":"bot_scout","#);
        let entry: serde_json::Value = serde_json::from_str(&whole).unwrap();
        let journal = |entries: &str| format!(r#"{{"version":1,"entries":[{entries}]}}"#);
        let question = |bot: Option<&str>| Question {
            kind: AskKind::Item,
            session: Some("ses_root".into()),
            bot: bot.map(str::to_owned),
            ..Question::default()
        };
        let home = tempfile::tempdir().unwrap();
        let file = home.path().join("run/vault-asks.json");
        assert_eq!(Book::new(home.path()).unreadable(), None, "no file yet: no requests");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        for (bytes, why) in [
            (r#"{"version":1,"entries":[{"quest"#.to_owned(), DAMAGED),
            (String::new(), DAMAGED),
            (r#"{"entries":[]}"#.to_owned(), DAMAGED),
            (r#"[1,[]]"#.to_owned(), DAMAGED),
            (journal(&format!("[{}]", entry["question"])), DAMAGED),
            // One entry amiss: the whole one beside it isn't passed off as all there is.
            (journal(&format!("{whole},{}", kept("other", r#""bot":"bot_scout","#))), DAMAGED),
            (journal(&format!("{whole},{}", kept("q_bcdefghijk", ""))), DAMAGED),
            // Read the bytes directly: a JSON map would keep only the last occurrence.
            (format!(r#"{{"version":1,"entries":[{whole}],"entries":[]}}"#), DAMAGED),
            (r#"{"version":2,"version":1,"entries":[]}"#.to_owned(), DAMAGED),
            (journal(&whole.replace(r#""at":1"#, r#""at":2,"at":1"#)), DAMAGED),
            (journal(&whole.replace("ses_root", "")), DAMAGED),
            (journal(&whole.replace("bot_scout", " ")), DAMAGED),
            (journal(&whole.replace(r#""at":1"#, r#""at":1,"unknown":true"#)), DAMAGED),
            (journal(&whole.replacen('{', r#"{"words":"a1","words":"b2","#, 1)), DAMAGED),
            (journal(&format!("{whole},{}", whole.replace("ses_root", "ses_other"))), DAMAGED),
            (r#"{"version":2,"entries":{"newer":"shape"}}"#.to_owned(), "The vault's requests belong to a newer version."),
        ] {
            std::fs::write(&file, &bytes).unwrap();
            let book = Arc::new(Book::new(home.path()));
            assert_eq!(book.unreadable(), Some(why), "{bytes}");
            let Err(refused) = book.ask(question(Some("bot_scout")), &CancellationToken::new()).await else {
                panic!("a request that can't be kept was answered: {bytes}");
            };
            assert_eq!(refused.message, why);
            assert_eq!(std::fs::read_to_string(&file).unwrap(), bytes);

            // Mended while this runs: still not this book's to write over.
            let mended = journal(&whole);
            std::fs::write(&file, &mended).unwrap();
            assert!(book.ask(question(Some("bot_scout")), &CancellationToken::new()).await.is_err());
            assert_eq!(std::fs::read_to_string(&file).unwrap(), mended);

            // A conversation's own request is never kept on disk: it's asked as ever.
            let mut changes = book.events();
            changes.borrow_and_update();
            let asked = tokio::spawn({
                let book = book.clone();
                async move { book.ask(question(None), &CancellationToken::new()).await }
            });
            changes.changed().await.unwrap();
            assert_eq!(book.list().len(), 1);
            asked.abort();
            let _ = asked.await;

            let book = Book::new(home.path());
            assert_eq!((book.unreadable(), book.list()[0].id.as_str()), (None, "q_abcdefghij"));
        }
    }

    /// The mark of what an agent wrote is part of a whole journal, as is its absence (one kept by an
    /// older version): after a restart a repeated call finds its request by it, whatever is shown,
    /// and a later save keeps it.
    #[tokio::test(start_paused = true)]
    async fn a_restarted_journal_is_whole_and_finds_a_repeated_call_by_its_mark() {
        let home = tempfile::tempdir().unwrap();
        let file = home.path().join("run/vault-asks.json");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        let older = r#"{"question":{"id":"q_abcdefghij","at":1,"kind":"item","session":"ses_root","bot":"bot_scout","need":"a key","always":false}}"#;
        std::fs::write(&file, format!(r#"{{"version":1,"entries":[{older}]}}"#)).unwrap();
        let question = |need: &str, words: &str| Question {
            kind: AskKind::Item,
            session: Some("ses_root".into()),
            bot: Some("bot_scout".into()),
            need: Some(need.into()),
            words: Some(words.into()),
            ..Question::default()
        };
        // Asks, and stops waiting once the request is out: what the call is told, with its id.
        let stopped = async |book: &Arc<Book>, question: Question| {
            let (mut changes, cancel) = (book.events(), CancellationToken::new());
            let (answer, ()) = tokio::join!(book.ask(question, &cancel), async {
                changes.changed().await.unwrap();
                cancel.cancel();
            });
            let Err(error) = answer else { panic!("answered by nobody") };
            error.message.into_owned()
        };

        let book = Arc::new(Book::new(home.path()));
        assert_eq!(book.unreadable(), None);
        let first = stopped(&book, question("a key", "a1")).await;
        assert!(!first.contains("q_abcdefghij"), "one without a mark is never taken for a repeated call");
        drop(book);

        let book = Arc::new(Book::new(home.path()));
        assert_eq!((book.unreadable(), book.list().len()), (None, 2));
        assert_eq!(stopped(&book, question("•••", "a1")).await, first);
        assert_ne!(stopped(&book, question("a key", "b2")).await, first);
        drop(book);

        let book = Arc::new(Book::new(home.path()));
        assert_eq!((book.unreadable(), book.list().len()), (None, 3));
        assert_eq!(stopped(&book, question("a key", "a1")).await, first);
    }

    #[tokio::test(start_paused = true)]
    async fn a_late_journal_survives_a_stale_withdrawal_and_a_new_request() {
        let home = tempfile::tempdir().unwrap();
        let file = home.path().join("run/vault-asks.json");
        let empty = Arc::new(Book::new(home.path()));
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        let first = r#"{"question":{"id":"q_abcdefghij","at":1,"kind":"item","session":"ses_root","bot":"bot_scout","always":false}}"#;
        let second = first.replace("q_abcdefghij", "q_bcdefghijk").replace("ses_root", "ses_other");
        let original = format!(r#"{{"version":1,"entries":[{first}]}}"#);
        std::fs::write(&file, &original).unwrap();
        let stale = Arc::new(Book::new(home.path()));
        let recovered = format!(r#"{{"version":1,"entries":[{first},{second}]}}"#);
        let changed = original.replace("ses_root", "ses_changed");
        for bytes in ["{", changed.as_str(), recovered.as_str()] {
            std::fs::write(&file, bytes).unwrap();
            assert!(!stale.cancel_for("ses_root", "q_abcdefghij"));
            assert_eq!(stale.list()[0].id, "q_abcdefghij");
            assert_eq!(std::fs::read(&file).unwrap(), bytes.as_bytes());
        }
        for book in [empty, stale] {
            let question = Question {
                session: Some("ses_new".into()),
                bot: Some("bot_scout".into()),
                ..Question::default()
            };
            let Err(error) = book.ask(question, &CancellationToken::new()).await else {
                panic!("an unexpected request was answered");
            };
            assert_eq!(error.status, 503);
            assert_eq!(std::fs::read(&file).unwrap(), recovered.as_bytes());
        }
        // A fresh reader can withdraw each request independently, including after its own save.
        let current = Book::new(home.path());
        let other_writer = kuvo_store::locks::try_file_lock(&file.with_extension("lock")).unwrap();
        assert!(!current.cancel_for("ses_root", "q_abcdefghij"));
        assert_eq!(std::fs::read(&file).unwrap(), recovered.as_bytes());
        drop(other_writer);
        assert!(current.cancel_for("ses_root", "q_abcdefghij"));
        let remaining = Book::new(home.path()).list();
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].id, "q_bcdefghijk");
        assert!(current.cancel_for("ses_other", "q_bcdefghijk"));
        assert!(Book::new(home.path()).list().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn deleting_one_bot_withdraws_only_its_requests() {
        let home = tempfile::tempdir().unwrap();
        let book = Arc::new(Book::new(home.path()));
        let mut changes = book.events();
        let task = |bot: &'static str, session: &'static str| {
            tokio::spawn({
                let book = book.clone();
                async move {
                    book.ask(
                        Question {
                            bot: Some(bot.into()),
                            session: Some(session.into()),
                            group: Some("grp_team".into()),
                            kind: AskKind::Item,
                            ..Question::default()
                        },
                        &CancellationToken::new(),
                    )
                    .await
                }
            })
        };
        let first = task("bot_first", "ses_first");
        changes.changed().await.unwrap();
        let second = task("bot_second", "ses_second");
        changes.changed().await.unwrap();
        book.withdraw_bot("bot_first").unwrap();
        assert!(first.await.unwrap().unwrap().decision == Decision::No);
        assert_eq!(book.list()[0].bot.as_deref(), Some("bot_second"));
        second.abort();
        let _ = second.await;
        drop(book);
        assert_eq!(
            Book::new(home.path()).list()[0].bot.as_deref(),
            Some("bot_second")
        );
    }

    #[tokio::test(start_paused = true)]
    async fn live_answer_does_not_remove_a_request_until_the_tool_acknowledges_it() {
        let home = tempfile::tempdir().unwrap();
        let book = Arc::new(Book::new(home.path()));
        let mut changes = book.events();
        let task = tokio::spawn({
            let book = book.clone();
            async move {
                book.ask(
                    Question {
                        bot: Some("bot_scout".into()),
                        session: Some("ses_root".into()),
                        kind: AskKind::Item,
                        ..Question::default()
                    },
                    &CancellationToken::new(),
                )
                .await
            }
        });
        changes.changed().await.unwrap();
        let id = book.list()[0].id.clone();
        assert!(matches!(
            book.reply(&id, None, Answer::default()).unwrap(),
            Reply::Live
        ));
        let mut received = task.await.unwrap().unwrap();
        let reopened = Book::new(home.path());
        assert_eq!(reopened.list()[0].id, id);
        drop(reopened);
        received.acknowledge().unwrap();
        assert!(Book::new(home.path()).list().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn restored_request_can_record_a_late_answer_until_delivery() {
        let home = tempfile::tempdir().unwrap();
        let book = Arc::new(Book::new(home.path()));
        let mut changes = book.events();
        let cancel = CancellationToken::new();
        let task = tokio::spawn({
            let book = book.clone();
            let cancel = cancel.clone();
            async move {
                book.ask(
                    Question {
                        bot: Some("bot_scout".into()),
                        session: Some("ses_root".into()),
                        kind: AskKind::Item,
                        ..Question::default()
                    },
                    &cancel,
                )
                .await
            }
        });
        changes.changed().await.unwrap();
        let id = book.list()[0].id.clone();
        cancel.cancel();
        assert!(task.await.unwrap().is_err());
        drop(book);
        let book = Arc::new(Book::new(home.path()));
        let reply = book
            .reply(
                &id,
                Some("ses_root"),
                Answer {
                    decision: Decision::No,
                    ..Answer::default()
                },
            )
            .unwrap();
        assert!(matches!(reply, Reply::Detached(..)));
        assert!(
            book.reply(&id, Some("ses_root"), Answer::default())
                .is_err()
        );
        // Failed durable closure must not publish transient consent or hide the request.
        let file = home.path().join("run/vault-asks.json");
        let before = std::fs::read(&file).unwrap();
        kuvo_store::files::write_secret(&file, br#"{"version":2,"entries":[]}"#).unwrap();
        let installed = std::cell::Cell::new(false);
        assert!(
            book.finish(&id, "Not saved".into(), || installed.set(true))
                .is_err()
        );
        assert!(!installed.get());
        assert_eq!(book.list()[0].id, id);
        kuvo_store::files::write_secret(&file, &before).unwrap();
        book.finish(&id, "The user declined.".into(), || {})
            .unwrap();
        drop(reply);
        assert!(book.list().is_empty());
        drop(book);
        let book = Book::new(home.path());
        assert_eq!(book.deliveries()[0].0.id, id);
        assert_eq!(book.deliveries()[0].1, "The user declined.");
        book.remove(&id, None).unwrap();
        assert!(Book::new(home.path()).deliveries().is_empty());
    }
}
