//! Letter delivery state in the box's run directory. The resident owns one Outbox and one
//! Receipts instance, and runs disk operations on its blocking pool.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs::{self, File},
    io,
    path::{Path, PathBuf},
};

use kuvo_store::{locks::FileLock, session_news::{self, Line}};
use kuvo_wire::{keys, mail};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

const DAY: u64 = 86_400_000;
// A receipt can still resolve a late replay after the sending window closes.
const RECEIPT_MEMORY: u64 = 2 * DAY;
pub(crate) const NOTE_MEMORY: u64 = 30 * DAY;
const RETRY_EVERY: u64 = 60_000;
/// A letter that can't be read this long after it was written isn't one still being written.
const WRITTEN_FOR: std::time::Duration = std::time::Duration::from_secs(60);
/// How long a delivered letter's mark (`.done`) is kept. It keeps the same letter from being queued
/// again, which nothing does past the 30 days a note is tried for.
const DONE_FOR: std::time::Duration = std::time::Duration::from_secs(60 * 24 * 60 * 60);

#[derive(Serialize, Deserialize)]
struct Failure {
    letter: Letter,
    why: Option<String>,
    said: bool,
}

/// The answer's identity survives the consumption of its tool reply.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct AnswerReceipt {
    incoming: Id,
    peer: String,
    at: u64,
}

/// COMPAT(2027-03-11): Durable input to the receiver's answer transaction, separate from
/// the reply's unchanged legacy JSON shape.
/// Goes when all supported peers, clients and rollback releases use the replacement.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StagedAnswer {
    answer_receipt: AnswerReceipt,
    #[serde(flatten)]
    fields: Map<String, Value>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum FailedRecord {
    Recorded(Failure),
    Legacy(Letter),
}

/// Destination and waiter facts supplied by the owner lookup and tool waiter.
pub struct FailureContext {
    pub conversation: String,
    pub computer: String,
    pub tool_waiting: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Id(String);

impl TryFrom<String> for Id {
    type Error = Error;

    fn try_from(text: String) -> Result<Self, Error> {
        if !(6..=80).contains(&text.len())
            || !text
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
        {
            return Err(Error::InvalidId);
        }
        Ok(Self(text))
    }
}

impl From<Id> for String {
    fn from(id: Id) -> Self {
        id.0
    }
}

impl Id {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Letter {
    pub to: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peer: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sent_to: Option<String>,
    #[serde(default)]
    pub wait: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answers: Option<Id>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read: Option<Map<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<Map<String, Value>>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub refused: bool,
    /// Older writers and later consumers (calls and peer mail) keep fields here.
    #[serde(flatten)]
    pub other: Map<String, Value>,
}

impl Letter {
    fn work(&self) -> bool {
        self.read.is_none() && self.note.is_none() && self.answers.is_none()
    }

    fn outside_window(&self, now: u64) -> bool {
        self.at.is_none_or(|at| now.abs_diff(at) > DAY)
    }

    // sentTo is saved before the handoff. From then on an absent receipt
    // cannot tell us that the original did not arrive.
    pub(crate) fn confirming(&self, now: u64) -> bool {
        self.sent_to.is_some() && self.work() && self.outside_window(now)
    }

    fn expiry_reason(&self) -> &'static str {
        if self.work() && self.at.is_some() {
            "It couldn't get there within 24 hours."
        } else {
            "It's too old to deliver."
        }
    }
}

/// Plain signed letter fields after the peer mail envelope has authenticated its sender.
#[derive(Debug, Clone, Deserialize)]
pub struct IncomingLetter {
    pub id: Id,
    #[serde(flatten)]
    pub letter: Letter,
}

impl IncomingLetter {
    /// Stale or malformed letters are answered without reserving a delivery ID.
    pub fn refusal(&self, now: u64) -> Option<Delivered> {
        let note = self.letter.note.is_some();
        let old = self.letter.outside_window(now);
        let session = self.letter.to.strip_prefix("ses_").is_some_and(|value| {
            (1..=60).contains(&value.len())
                && value.bytes().all(|byte| byte.is_ascii_alphanumeric())
        });
        let (why, retry) = if old {
            ("It's too old to deliver.", note)
        } else if !session || self.letter.text.trim().is_empty() {
            ("That isn't a letter.", false)
        } else {
            return None;
        };
        Some(Delivered {
            id: self.id.clone(),
            ok: false,
            why: Some(why.into()),
            retry: retry.then_some(true),
            answer: None,
            lives: None,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Delivered {
    pub id: Id,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lives: Option<String>,
}

impl Delivered {
    pub fn envelope(&self, now: u64) -> mail::Envelope {
        envelope(json!({ "delivered": self, "at": now }))
    }
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("invalid letter ID")]
    InvalidId,
    #[error("persisting delivery state at {path}: {source}")]
    Storage { path: PathBuf, source: io::Error },
    #[error("reading delivery state at {path}: {source}")]
    Json {
        path: PathBuf,
        source: serde_json::Error,
    },
    #[error("letter doesn't fit in peer mail")]
    Size,
    #[error("generating a delivery ID: {0}")]
    Random(getrandom::Error),
}

#[derive(Debug, PartialEq, Eq)]
pub enum Settlement {
    Ignored,
    Retry,
    Delivered,
    WaitingForAnswer,
    Refused,
}

pub struct Pending {
    pub id: Id,
    pub letter: Letter,
    /// The newest send behind this letter, even if it cannot go first.
    pub(crate) newest: Option<u64>,
}

pub struct Outbox {
    run: PathBuf,
    sending: PathBuf,
    replies: PathBuf,
    tries: HashMap<String, u64>,
    /// The files here that aren't letters (`Outbox::letter`), as `due` last saw them.
    others: HashSet<String>,
    /// When the old marks were last let go of (`forget_done`).
    forgot: Option<std::time::Instant>,
    _writer: FileLock,
}

impl Outbox {
    /// `run` is the resident's private run directory. Existing TypeScript records remain readable.
    pub fn open(run: &Path) -> Result<Self, Error> {
        let sending = run.join("outbox/sending");
        let replies = run.join("replies");
        for path in [&sending, &replies] {
            kuvo_store::files::create_private_dirs(path).map_err(|source| storage(path, source))?;
            kuvo_store::files::sync_folder_through(path, run).map_err(|source| storage(path, source))?;
        }
        let writer = lock(&run.join("outbox/writer.lock"))?;
        let outbox = Self {
            run: run.into(),
            sending,
            replies,
            tries: HashMap::new(),
            others: HashSet::new(),
            forgot: None,
            _writer: writer,
        };
        outbox.finish_answers()?;
        Ok(outbox)
    }

    /// Leaves a letter only if its ID hasn't already been queued or settled.
    pub fn enqueue(&mut self, id: &Id, letter: &Letter) -> Result<bool, Error> {
        if existing::<u64>(&self.done(id))?
            || existing::<FailedRecord>(&self.failed(id))?
            || existing::<Letter>(&self.waiting(id))?
            || existing::<Letter>(&self.pending(id))?
        {
            return Ok(false);
        }
        if letter.work() {
            let order = kuvo_store::send_order::begin(&self.run).map_err(|source| storage(&self.run, source))?;
            let mut saved = letter.clone();
            saved.other.insert("queueNumber".into(), json!(order.number));
            write(&self.pending(id), &saved)?;
        } else {
            write(&self.pending(id), letter)?;
        }
        Ok(true)
    }

    /// A tool stopped waiting. A request for a transcript has no recipient
    /// for its result, while a message can still go on without a waiter.
    pub(crate) fn give_up(&mut self, id: &Id) -> Result<bool, Error> {
        let pending = self.pending(id);
        let letter = match self.letter(id) {
            Ok(letter) => letter,
            // A sibling process may still be writing the pending letter; keep the
            // `.gaveup` marker for the next round instead of silently dropping it.
            Err(Error::Json { .. }) => return Ok(false),
            Err(error) => return Err(error),
        };
        if let Some(mut letter) = letter {
            if letter.read.is_some() {
                remove(&pending)?;
            } else if letter.wait {
                letter.wait = false;
                write(&pending, &letter)?;
            }
        }
        remove(&self.waiting(id))?;
        Ok(true)
    }

    pub fn cancel_try(&mut self, id: &Id) {
        self.tries.remove(id.as_str());
    }

    /// Whether a file here is known not to be a letter, so nothing here waits on it.
    pub(crate) fn is_others(&self, stem: &str) -> bool {
        self.others.contains(stem)
    }

    pub fn due(&mut self, now: u64, online: bool) -> Result<Vec<Pending>, Error> {
        let mut due = self.fronts(now, online)?;
        due.retain(|each| !each.letter.confirming(now) && self.can_try(&each.id, now));
        Ok(due)
    }

    pub(crate) fn can_try(&self, id: &Id, now: u64) -> bool {
        self.tries.get(id.as_str()).is_none_or(|last| now.saturating_sub(*last) >= RETRY_EVERY)
    }

    /// Keep the newest demand visible even during an older letter's retry
    /// interval. Only the front letter itself can go on the wire.
    pub(crate) fn fronts(&mut self, now: u64, online: bool) -> Result<Vec<Pending>, Error> {
        let mut due = Vec::new();
        self.others.clear();
        if self.forgot.is_none_or(|at| at.elapsed().as_millis() >= u128::from(DAY)) {
            self.forgot = Some(std::time::Instant::now());
            if let Err(error) = self.forget_done() {
                eprintln!("Clearing old delivery marks: {error}");
            }
        }
        for file in fs::read_dir(&self.sending).map_err(|source| storage(&self.sending, source))? {
            let path = file
                .map_err(|source| storage(&self.sending, source))?
                .path();
            let Some(stem) = path.file_stem().and_then(|name| name.to_str()) else {
                continue;
            };
            let Ok(id) = Id::try_from(stem.to_owned()) else {
                continue;
            };
            if path.extension().is_none_or(|extension| extension != "json")
                || self.reconcile(&id)?
            {
                continue;
            }
            let letter = match self.letter(&id) {
                Ok(Some(letter)) => letter,
                Ok(None) => {
                    self.others.insert(id.0);
                    continue;
                }
                Err(error @ Error::Json { .. }) => {
                    self.set_aside(&id, &error)?;
                    continue;
                }
                Err(error) => return Err(error),
            };
            if letter.confirming(now) {
                // The delivery window is closed. The only thing that can
                // still go is a question to the original destination.
                if online { due.push(Pending { id, letter, newest: None }); }
            } else if expired(&letter, now) {
                let why = letter.expiry_reason();
                self.fail(&id, letter, Some(why.to_owned()), false)?;
            } else if online {
                let newest = letter.work().then(|| letter.other.get("queueNumber")
                    .and_then(Value::as_u64).unwrap_or_default());
                due.push(Pending { id, letter, newest });
            }
        }
        // Older versions have only a timestamp. They precede numbered work.
        due.sort_by(|a, b| (a.newest.unwrap_or(0), a.letter.at, a.id.as_str())
            .cmp(&(b.newest.unwrap_or(0), b.letter.at, b.id.as_str())));
        // An earlier letter stays at the front even while waiting for a
        // retry. Reads, answers and notices have their own lifetimes.
        let mut heads = HashMap::new();
        let mut ready: Vec<Pending> = Vec::new();
        for each in due {
            if let Some(at) = each.newest {
                let pair = (each.letter.from.clone(), each.letter.to.clone());
                let first = *heads.entry(pair).or_insert(ready.len());
                if first < ready.len() {
                    ready[first].newest = ready[first].newest.max(Some(at));
                    continue;
                }
            }
            ready.push(each);
        }
        Ok(ready)
    }

    /// Records which peer a receipt may come from before returning the letter to send. The owner
    /// lookup picks the peer each round so a moved conversation can change destinations.
    pub fn attempt(
        &mut self,
        id: &Id,
        to: &[u8; 32],
        now: u64,
    ) -> Result<Option<Outgoing>, Error> {
        if self.reconcile(id)? {
            return Ok(None);
        }
        let path = self.pending(id);
        let Some(mut letter) = self.letter(id)? else {
            return Ok(None);
        };
        if expired(&letter, now) || !self.can_try(id, now) {
            return Ok(None);
        }
        // (Said as it first goes: it may be there already when it goes again, under the same id.)
        if letter.sent_to.is_none() {
            letter.text = text_at(&letter, now);
        }
        let outgoing = Outgoing {
            id: id.clone(),
            fields: letter_fields(id, &letter, now),
            now,
        };
        let peer = keys::encode(to);
        if letter.sent_to.as_ref() != Some(&peer) {
            letter.sent_to = Some(peer);
            write(&path, &letter)?;
        }
        self.tries.insert(id.0.clone(), now);
        Ok(Some(outgoing))
    }

    /// Accepts a receipt only from the authenticated static key the mail last went to.
    pub fn settle(
        &mut self,
        from: &[u8; 32],
        receipt: &Delivered,
        now: u64,
    ) -> Result<Settlement, Error> {
        if self.reconcile(&receipt.id)? {
            return Ok(Settlement::Ignored);
        }
        let path = self.pending(&receipt.id);
        let Some(mut letter) = self.letter(&receipt.id)? else {
            return Ok(Settlement::Ignored);
        };
        if letter.sent_to.as_deref() != Some(keys::encode(from).as_str()) {
            return Ok(Settlement::Ignored);
        }
        if !receipt.ok && letter.confirming(now) {
            return Ok(Settlement::Ignored);
        }
        if !receipt.ok && receipt.retry == Some(true) && !expired(&letter, now) {
            if letter.note.is_some()
                && let Some(next) = receipt.lives.as_deref().and_then(keys::decode_exact::<32>)
            {
                letter.peer = Some(keys::encode(&next));
                write(&path, &letter)?;
                if let Err(error) =
                    crate::letters::homes::remember(&self.run, [letter.to.as_str()], &next, now)
                {
                    // (This note knows its way; the next one is redirected again, and remembered then.)
                    eprintln!("Remembering where a note was redirected: {error}");
                }
            }
            return Ok(Settlement::Retry);
        }
        let id = &receipt.id;
        let result = if !receipt.ok {
            let (why, said) = if receipt.retry == Some(true) {
                (letter.expiry_reason(), false)
            } else {
                let words = receipt.why.as_deref().filter(|why| !why.is_empty());
                (
                    words.map_or("It wasn't accepted there.", |why| utf16_prefix(why, 500)),
                    words.is_some(),
                )
            };
            self.fail(id, letter, Some(why.to_owned()), said)?;
            Settlement::Refused
        } else if letter.wait && receipt.answer != Some(false) {
            relocate(&path, &self.waiting(id))?;
            Settlement::WaitingForAnswer
        } else {
            if letter.wait && receipt.answer == Some(false) {
                let reply = self.replies.join(format!("{}.json", id.as_str()));
                let note = receipt.why.as_deref().map_or(
                    "It got your message, but its answer can't come back to you here.",
                    |why| utf16_prefix(why, 500),
                );
                write(&reply, &json!({"note":note}))?;
            }
            // Keep a small tombstone. Enqueuing the same operation again will not bring it back.
            write(&self.done(id), &now)?;
            remove(&path)?;
            Settlement::Delivered
        };
        self.tries.remove(id.as_str());
        Ok(result)
    }

    /// The answer itself is also a receipt if the delivery acknowledgement went unheard.
    pub(crate) fn answer(
        &mut self,
        from: &[u8; 32],
        id: &Id,
        incoming: &Id,
        now: u64,
        reply: impl FnOnce(&Letter) -> Option<Value>,
    ) -> Result<bool, Error> {
        self.finish_answer(id)?;
        let peer = keys::encode(from);
        let received = self.answered(id);
        if let Some(saved) = read::<AnswerReceipt>(&received)? {
            kuvo_store::files::seal_file(&received).map_err(|source| storage(&received, source))?;
            return Ok(saved.peer == peer && &saved.incoming == incoming);
        }
        self.settle(
            from,
            &Delivered {
                id: id.clone(),
                ok: true,
                why: None,
                retry: None,
                answer: None,
                lives: None,
            },
            now,
        )?;
        let waiting = self.waiting(id);
        let Some(sent) = read::<Letter>(&waiting)? else {
            return Ok(false);
        };
        if sent.sent_to.as_deref() != Some(peer.as_str()) {
            return Ok(false);
        }
        let fields = reply(&sent).and_then(|value| value.as_object().cloned()).unwrap_or_default();
        let staged = StagedAnswer {
            answer_receipt: AnswerReceipt { incoming: incoming.clone(), peer, at: now },
            fields,
        };
        write(&self.answer_stage(id), &staged)?;
        self.finish_answer(id)?;
        Ok(true)
    }

    fn answer_stage(&self, id: &Id) -> PathBuf {
        self.replies.join(format!("{}.answer-stage", id.as_str()))
    }

    fn answered(&self, id: &Id) -> PathBuf {
        self.replies.join(format!("{}.answered", id.as_str()))
    }

    /// A cut before the reply's publication is replayed without another
    /// incoming letter. A cut after publication cannot recreate its consumed
    /// copy: the one staged payload was moved, not copied.
    fn finish_answer(&self, id: &Id) -> Result<(), Error> {
        let stage = self.answer_stage(id);
        let Some(answer) = read::<StagedAnswer>(&stage)? else {
            return Ok(());
        };
        kuvo_store::files::seal_file(&stage).map_err(|source| storage(&stage, source))?;
        let received = self.answered(id);
        let payload = self.replies.join(format!("{}.answer-reply", id.as_str()));
        match read::<AnswerReceipt>(&received)? {
            Some(saved) if saved != answer.answer_receipt => {
                return Err(storage(&received, io::ErrorKind::InvalidData.into()));
            }
            Some(_) => {
                // The payload was sealed before this marker. Its absence now
                // means it was published, possibly already consumed.
                kuvo_store::files::seal_file(&received).map_err(|source| storage(&received, source))?;
            }
            None => {
                if !answer.fields.is_empty() {
                    write(&payload, &answer.fields)?;
                }
                write(&received, &answer.answer_receipt)?;
            }
        }
        write(&self.done(id), &answer.answer_receipt.at)?;
        remove(&self.pending(id))?;
        remove(&self.waiting(id))?;
        if existing::<Map<String, Value>>(&payload)? {
            relocate(&payload, &self.replies.join(format!("{}.json", id.as_str())))?;
        }
        // Also seals the payload's possibly interrupted directory barrier.
        remove(&stage)
    }

    pub(crate) fn finish_answers(&self) -> Result<(), Error> {
        for file in fs::read_dir(&self.replies).map_err(|source| storage(&self.replies, source))? {
            let path = file.map_err(|source| storage(&self.replies, source))?.path();
            if let Some(stem) = path.file_name().and_then(|name| name.to_str()).and_then(|name| name.strip_suffix(".answer-stage"))
                && let Ok(id) = Id::try_from(stem.to_owned())
            {
                self.finish_answer(&id)?;
            }
        }
        Ok(())
    }

    /// Finishes terminal notices even if the previous process stopped between retiring a send
    /// and handing its notice to the local delivery queue.
    pub fn finish_failures(
        &mut self,
        own: &[u8; 32],
        now: u64,
        mut context: impl FnMut(&Id, &Letter) -> FailureContext,
    ) -> Result<(), Error> {
        for file in fs::read_dir(&self.sending).map_err(|source| storage(&self.sending, source))? {
            let path = file
                .map_err(|source| storage(&self.sending, source))?
                .path();
            if path
                .extension()
                .is_none_or(|extension| extension != "failed")
            {
                continue;
            }
            let Some(stem) = path.file_stem().and_then(|stem| stem.to_str()) else {
                continue;
            };
            let Ok(id) = Id::try_from(stem.to_owned()) else {
                continue;
            };
            self.reconcile(&id)?;
            if self
                .done(&id)
                .try_exists()
                .map_err(|source| storage(&path, source))?
            {
                remove(&path)?;
                continue;
            }
            let (letter, why, said) = match read(&path)? {
                Some(FailedRecord::Recorded(failure)) => {
                    (failure.letter, failure.why, failure.said)
                }
                Some(FailedRecord::Legacy(letter)) => (letter, None, false),
                None => continue,
            };
            let context = context(&id, &letter);
            if letter.wait && context.tool_waiting {
                let reply = self.replies.join(format!("{}.json", id.as_str()));
                write(
                    &reply,
                    &json!({"failed":why.as_deref().unwrap_or("It wasn't delivered.")}),
                )?;
            } else if let Some(sender) = letter.from.as_deref()
                && letter.note.is_none()
                && letter.answers.is_none()
                && letter.read.is_none()
                && !letter.other.contains_key("call")
            {
                let name = if context.conversation.is_empty() {
                    "that chat"
                } else {
                    &context.conversation
                };
                let computer = if context.computer.is_empty() {
                    "another computer"
                } else {
                    &context.computer
                };
                let line = format!("Your message to {name} on {computer} wasn't delivered");
                let suffix = match why.as_deref() {
                    Some(why) if said => format!(": {computer} said \"{why}\""),
                    Some(why) => format!(". {why}"),
                    None => ".".into(),
                };
                let text = format!("[Not delivered] {line}{suffix}");
                self.notice(own, now, &id, sender, &line, text, kuvo_engine::SendResult::failed(name))?;
            }
            write(&self.done(&id), &now)?;
            remove(&path)?;
        }
        Ok(())
    }

    /// The notice has its own stable ID. A crash before or after asking
    /// for the receipt can neither duplicate the notice nor resend the text.
    pub(crate) fn unconfirmed(
        &mut self, own: &[u8; 32], now: u64, pending: &Pending, context: FailureContext,
    ) -> Result<bool, Error> {
        let Pending { id, letter, .. } = pending;
        if let Some(sender) = letter.from.as_deref() {
            let name = if context.conversation.is_empty() { "that chat" } else { &context.conversation };
            let text = format!("Delivery of your message to {name} couldn't be confirmed.");
            self.notice(own, now, id, sender, &text, text.clone(), kuvo_engine::SendResult::pending(name))?;
        }
        if letter.at.is_none_or(|at| now.abs_diff(at) > RECEIPT_MEMORY) {
            write(&self.done(id), &now)?;
            remove(&self.pending(id))?;
            self.tries.remove(id.as_str());
            return Ok(false);
        }
        Ok(true)
    }

    fn notice(
        &mut self, own: &[u8; 32], now: u64, id: &Id, sender: &str,
        line: &str, text: String, result: kuvo_engine::SendResult,
    ) -> Result<(), Error> {
        // Keep the notice key used by previous releases.
        let notice_id: Id = format!(
            "ltr_{}",
            &keys::encode(&Sha256::digest(format!("{} not delivered", id.as_str())))[..22]
        ).try_into()?;
        let note = json!({
            "from":"Your other computers", "words":text, "line":line, "delivery":"queue",
            "sendResult": result,
        });
        self.enqueue(&notice_id, &Letter {
            to: sender.to_owned(), text, at: Some(now), peer: Some(keys::encode(own)),
            note: note.as_object().cloned(), from: None, sent_to: None,
            wait: false, answers: None, read: None, refused: false, other: Map::new(),
        })?;
        Ok(())
    }

    fn fail(
        &mut self,
        id: &Id,
        letter: Letter,
        why: Option<String>,
        said: bool,
    ) -> Result<(), Error> {
        // A restart between these two operations sees the terminal state before it sends.
        write(&self.failed(id), &Failure { letter, why, said })?;
        remove(&self.pending(id))?;
        self.tries.remove(id.as_str());
        Ok(())
    }

    /// The letter waiting to go under `id`. Two other kinds of mail wait in the same folder, each
    /// sent and cleared by its own part and with fields of its own: calls to another computer
    /// (`calls`) and group mail. Those are none.
    fn letter(&self, id: &Id) -> Result<Option<Letter>, Error> {
        let path = self.pending(id);
        let Some(fields) = read::<Map<String, Value>>(&path)? else {
            return Ok(None);
        };
        if fields.contains_key("call") || fields.contains_key(crate::parts::PEER_MAIL) {
            return Ok(None);
        }
        serde_json::from_value(Value::Object(fields))
            .map(Some)
            .map_err(|source| Error::Json { path, source })
    }

    /// A letter that can't be read never will be: it's kept beside the others under a name nothing
    /// tries again (`.unreadable`), and said once.
    fn set_aside(&self, id: &Id, error: &Error) -> Result<(), Error> {
        let path = self.pending(id);
        let written = fs::metadata(&path).and_then(|file| file.modified());
        if !written.is_ok_and(|at| at.elapsed().is_ok_and(|age| age >= WRITTEN_FOR)) {
            return Ok(());
        }
        relocate(&path, &path.with_extension("unreadable"))?;
        eprintln!("A message to another computer can't be read, and is set aside: {error}");
        Ok(())
    }

    /// Lets go of the marks of letters delivered long ago. One whose letter is still here stays: the
    /// letter would go a second time without it.
    fn forget_done(&self) -> Result<(), Error> {
        for file in fs::read_dir(&self.sending).map_err(|source| storage(&self.sending, source))? {
            let path = file.map_err(|source| storage(&self.sending, source))?.path();
            if !matches!(path.extension().and_then(|s| s.to_str()), Some("done" | "woken"))
                || path.with_extension("json").exists()
            {
                continue;
            }
            // (A time that can't be read, or is still to come, isn't known to be old.)
            let marked = fs::symlink_metadata(&path).and_then(|file| file.modified());
            if marked.is_ok_and(|at| at.elapsed().is_ok_and(|age| age > DONE_FOR)) {
                remove(&path)?;
            }
        }
        Ok(())
    }

    fn pending(&self, id: &Id) -> PathBuf {
        self.sending.join(format!("{}.json", id.as_str()))
    }
    fn failed(&self, id: &Id) -> PathBuf {
        self.sending.join(format!("{}.failed", id.as_str()))
    }
    fn waiting(&self, id: &Id) -> PathBuf {
        self.replies.join(format!("{}.wait", id.as_str()))
    }
    fn done(&self, id: &Id) -> PathBuf {
        self.sending.join(format!("{}.done", id.as_str()))
    }

    fn reconcile(&self, id: &Id) -> Result<bool, Error> {
        if existing::<u64>(&self.done(id))?
            || existing::<FailedRecord>(&self.failed(id))?
            || existing::<Letter>(&self.waiting(id))?
        {
            remove(&self.pending(id))?;
            return Ok(true);
        }
        Ok(false)
    }
}

/// The sessions' news a letter is made of (`Work::news_elsewhere`), as it's kept here.
fn news_in(letter: &Letter) -> Option<Vec<Line>> {
    serde_json::from_value(letter.other.get("news")?.clone()).ok()
}

/// What a letter says as it's first sent, at `now`: news that's late says when it was, and what's too old
/// is left out.
fn text_at(letter: &Letter, now: u64) -> String {
    let Some(news) = news_in(letter) else {
        return letter.text.clone();
    };
    let fresh = news.iter().filter(|line| !session_news::too_old(line.ended, now));
    fresh.map(|line| session_news::dated(&line.text, line.ended, now)).collect::<Vec<_>>().join("\n\n")
}

fn expired(letter: &Letter, now: u64) -> bool {
    if news_in(letter).is_some_and(|news| news.iter().all(|line| session_news::too_old(line.ended, now))) {
        return true;
    }
    if letter.work() { return letter.outside_window(now); }
    now.saturating_sub(letter.at.unwrap_or(now)) > memory(letter.note.is_some())
}

fn memory(note: bool) -> u64 {
    if note { NOTE_MEMORY } else { RECEIPT_MEMORY }
}

/// Peer mail capability: a letter longer than one mail comes whole, in `letterPart`s.
pub const LETTER_PARTS: &str = "letters.parts";
/// The envelope key of one part of a letter (`parts::peer_parts`, marked with the letter's id).
pub const LETTER_PART: &str = "letterPart";
/// What a computer from before `letters.parts` keeps of a letter's text or a note's words, in
/// UTF-16 units: more than that has to be cut, and the cut said, before it goes.
const OLDER_KEEPS: usize = 32_000;

/// A letter on its way: whole, for this computer's own conversations, or as mail to another.
pub struct Outgoing {
    id: Id,
    fields: Map<String, Value>,
    now: u64,
}

impl Outgoing {
    /// The letter as its receiver reads it, nothing cut.
    pub fn letter(&self) -> Option<IncomingLetter> {
        serde_json::from_value(Value::Object(self.fields.clone())).ok()
    }

    /// As mail: one if it fits, in parts to a computer that takes them (`parts`), else cut
    /// short, with what's missing and where to get it said in the text itself.
    pub fn mails(&self, parts: bool) -> Result<Vec<mail::Envelope>, Error> {
        let whole = self.one(&self.fields);
        if (parts || older_keeps(&self.fields)) && whole.encode().len() <= mail::MAX_PLAINTEXT {
            return Ok(vec![whole]);
        }
        if parts && let Some(parts) = self.parts() {
            return Ok(parts
                .into_iter()
                .map(|part| envelope(json!({ (LETTER_PART): part, "at": self.now })))
                .collect());
        }
        for max in [24_000, 6_000, 2_000] {
            let mut fields = self.fields.clone();
            shorten(&mut fields, "text", max);
            if let Some(Value::Object(note)) = fields.get_mut("note") {
                for field in ["words", "line"] {
                    shorten(note, field, max);
                }
            }
            let mail = self.one(&fields);
            if mail.encode().len() <= mail::MAX_PLAINTEXT {
                return Ok(vec![mail]);
            }
        }
        Err(Error::Size)
    }

    /// Whether `mails` sends it whole.
    fn whole(&self, parts: bool) -> bool {
        let one = self.one(&self.fields).encode().len() <= mail::MAX_PLAINTEXT;
        if parts {
            one || self.parts().is_some()
        } else {
            one && older_keeps(&self.fields)
        }
    }

    /// Whether sending as mail would cut the letter short.
    pub fn cuts(&self, parts: bool) -> bool {
        !self.whole(parts)
    }

    fn one(&self, fields: &Map<String, Value>) -> mail::Envelope {
        envelope(json!({ "letter": fields, "at": self.now }))
    }

    fn parts(&self) -> Option<Vec<Value>> {
        crate::parts::peer_parts(
            &kuvo_wire::json::ordinary(&Value::Object(self.fields.clone())),
            self.id.as_str(),
        )
    }
}

/// Whether a letter from an agent with this `text` reaches another computer whole: one that puts
/// parts together (`parts`), or an older one. (Its other fields are taken at their longest.)
pub fn goes_whole(text: &str, parts: bool) -> bool {
    let session = format!("ses_{}", "x".repeat(60));
    let letter = Letter {
        to: session.clone(),
        text: text.to_owned(),
        from: Some(session),
        at: Some(u64::MAX),
        peer: None,
        sent_to: None,
        wait: true,
        answers: None,
        read: None,
        note: None,
        refused: false,
        other: Map::from_iter([("delivery".into(), "steer".into())]),
    };
    let id = Id("x".repeat(80));
    let fields = letter_fields(&id, &letter, u64::MAX);
    Outgoing { id, fields, now: u64::MAX }.whole(parts)
}

/// The stable notice ID for a letter sent only in part, known on both its sending and receiving
/// computers so either can tell its sender and the note arrives once.
pub fn sent_in_part_id(id: &Id) -> Id {
    let digest = keys::encode(&Sha256::digest(format!("{} sent in part", id.as_str())));
    format!("ltr_part_{}", &digest[..20])
        .try_into()
        .expect("sent-in-part notice ID")
}

/// Whether text carries the marker `shorten` adds when a letter had to be cut.
pub fn cut_short(text: &str) -> bool {
    let end = " more characters didn't fit in a message to this computer. Ask its sender for the rest.]";
    text.strip_suffix(end)
        .and_then(|head| head.rsplit_once("\n\n[Cut short here: "))
        .is_some_and(|(_, count)| {
            !count.is_empty() && count.bytes().all(|byte| byte.is_ascii_digit())
        })
}

fn older_keeps(fields: &Map<String, Value>) -> bool {
    let note = fields.get("note");
    [fields.get("text"), note.and_then(|note| note.get("words")), note.and_then(|note| note.get("line"))]
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .all(|text| text.encode_utf16().count() <= OLDER_KEEPS)
}

/// The field's first `max` bytes, then a line saying how much more there was.
fn shorten(fields: &mut Map<String, Value>, field: &str, max: usize) {
    let Some(text) = fields.get(field).and_then(Value::as_str) else {
        return;
    };
    let kept = utf8_prefix(text, max);
    if kept.len() == text.len() {
        return;
    }
    let more = text[kept.len()..].chars().count();
    let cut = format!(
        "{kept}\n\n[Cut short here: {more} more characters didn't fit in a message to this computer. Ask its sender for the rest.]"
    );
    fields.insert(field.into(), cut.into());
}

fn letter_fields(id: &Id, letter: &Letter, now: u64) -> Map<String, Value> {
    let at = letter.at.unwrap_or(now);
    let mut fields = Map::new();
    fields.insert("id".into(), json!(id));
    if let Some(from) = &letter.from {
        fields.insert("from".into(), json!(from));
    }
    fields.insert("to".into(), json!(letter.to));
    fields.insert("text".into(), json!(letter.text));
    fields.insert("wait".into(), json!(letter.wait));
    if let Some(delivery) = letter
        .other
        .get("delivery")
        .and_then(Value::as_str)
        .filter(|value| matches!(*value, "now" | "steer" | "queue"))
    {
        fields.insert("delivery".into(), json!(delivery));
    }
    fields.insert(
        "at".into(),
        json!(if letter.note.is_some() || letter.answers.is_some() { now } else { at }),
    );
    if let Some(answers) = &letter.answers {
        fields.insert("answers".into(), json!(answers));
    }
    if let Some(read) = &letter.read {
        let read = if letter.answers.is_some() && read.get("askTurn") == Some(&Value::Bool(true)) {
            json!({ "askTurn": true })
        } else if read.get("stopped") == Some(&Value::Bool(true)) {
            json!({ "stopped": true })
        } else {
            read.get("query")
                .and_then(Value::as_str)
                .map_or_else(|| json!({}), |query| json!({ "query": query }))
        };
        fields.insert("read".into(), read);
    }
    if let Some(note) = &letter.note {
        fields.insert("note".into(), json!(note));
        fields.insert("made".into(), json!(at));
    }
    if letter.refused {
        fields.insert("refused".into(), json!(true));
    }
    fields
}

fn utf8_prefix(text: &str, max: usize) -> &str {
    &text[..text.floor_char_boundary(max.min(text.len()))]
}

fn utf16_prefix(text: &str, max: usize) -> &str {
    let mut units = 0;
    for (at, ch) in text.char_indices() {
        units += ch.len_utf16();
        if units > max {
            return &text[..at];
        }
    }
    text
}

fn envelope(value: Value) -> mail::Envelope {
    let Value::Object(fields) = value else {
        unreachable!("mail fields are an object")
    };
    mail::Envelope(fields)
}

/// The engine/bridge receives the same prompt ID if it already accepted a letter before a
/// restart. It must submit using its normal idempotency boundary. Only an accepted prompt may
/// become a positive delivery receipt.
pub struct Receipts {
    path: PathBuf,
    _writer: FileLock,
    clock: (u64, u64),
}

#[derive(Debug, PartialEq, Eq)]
pub enum Delivery {
    Seen,
    Submit { prompt: String },
}

impl Receipts {
    pub fn open(run: &Path) -> Result<Self, Error> {
        kuvo_store::files::create_private_dirs(run).map_err(|source| storage(run, source))?;
        kuvo_store::files::sync_folder_through(run, run.parent().unwrap_or(run)).map_err(|source| storage(run, source))?;
        let writer = lock(&run.join("letters-seen.lock"))?;
        Ok(Self {
            path: run.join("letters-seen.json"),
            _writer: writer,
            clock: (0, 0),
        })
    }

    pub fn begin(&mut self, id: &Id, note: bool, now: u64) -> Result<Delivery, Error> {
        let mut seen = self.read(now)?;
        let id = id.as_str();
        if seen.contains_key(id) || seen.contains_key(&format!("note:{id}")) {
            return Ok(Delivery::Seen);
        }
        let prefix = if note {
            format!("prompt:note:{id}:")
        } else {
            format!("prompt:{id}:")
        };
        if let Some(prompt) = seen.keys().find_map(|key| key.strip_prefix(&prefix)) {
            kuvo_store::files::seal_file(&self.path).map_err(|source| storage(&self.path, source))?;
            return Ok(Delivery::Submit {
                prompt: prompt.to_owned(),
            });
        }
        // Match the engine's ascending message IDs (48-bit clock plus a per-millisecond counter).
        let mut random = [0; 14];
        getrandom::fill(&mut random).map_err(Error::Random)?;
        self.clock = (
            now,
            if self.clock.0 == now {
                self.clock.1 + 1
            } else {
                1
            },
        );
        let prefix_hex = format!("{:012x}", ((now << 12) + self.clock.1) & 0xffff_ffff_ffff);
        let alphabet = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
        let suffix: String = random
            .into_iter()
            .map(|byte| char::from(alphabet[usize::from(byte) % alphabet.len()]))
            .collect();
        let prompt = format!("msg_{prefix_hex}{suffix}");
        seen.insert(format!("{prefix}{prompt}"), now);
        write(&self.path, &seen)?;
        Ok(Delivery::Submit { prompt })
    }

    pub(crate) fn seen(&self, id: &Id, now: u64) -> Result<bool, Error> {
        let seen = self.read(now)?;
        let seen = seen.contains_key(id.as_str()) || seen.contains_key(&format!("note:{}", id.as_str()));
        if seen {
            kuvo_store::files::seal_file(&self.path).map_err(|source| storage(&self.path, source))?;
        }
        Ok(seen)
    }

    pub fn accepted(&mut self, id: &Id, note: bool, now: u64) -> Result<(), Error> {
        let mut seen = self.read(now)?;
        let key = if note {
            format!("note:{}", id.as_str())
        } else {
            id.0.clone()
        };
        seen.insert(key, now);
        write(&self.path, &seen)
    }

    fn read(&self, now: u64) -> Result<BTreeMap<String, u64>, Error> {
        let mut seen: BTreeMap<String, u64> = read(&self.path)?.unwrap_or_default();
        seen.retain(|key, at| {
            now.saturating_sub(*at)
                <= memory(key.starts_with("note:") || key.starts_with("prompt:note:"))
        });
        Ok(seen)
    }
}

fn lock(path: &Path) -> Result<FileLock, Error> {
    kuvo_store::locks::try_file_lock(path).map_err(|source| storage(path, source))
}

fn storage(path: &Path, source: io::Error) -> Error {
    Error::Storage {
        path: path.to_owned(),
        source,
    }
}

fn read<T: DeserializeOwned>(path: &Path) -> Result<Option<T>, Error> {
    match File::open(path) {
        Ok(file) => serde_json::from_reader(file)
            .map(Some)
            .map_err(|source| Error::Json {
                path: path.to_owned(),
                source,
            }),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(source) => Err(storage(path, source)),
    }
}

fn existing<T: serde::de::DeserializeOwned>(path: &Path) -> Result<bool, Error> {
    if read::<T>(path)?.is_none() {
        return Ok(false);
    }
    kuvo_store::files::seal_file(path).map_err(|source| storage(path, source))?;
    Ok(true)
}

fn write(path: &Path, value: &impl Serialize) -> Result<(), Error> {
    let bytes = serde_json::to_vec(value).map_err(|source| Error::Json {
        path: path.to_owned(),
        source,
    })?;
    kuvo_store::files::write_atomic(path, &bytes).map_err(|source| storage(path, source))
}

fn relocate(from: &Path, to: &Path) -> Result<(), Error> {
    kuvo_store::files::replace_synced(from, to).map_err(|source| storage(from, source))
}

fn remove(path: &Path) -> Result<(), Error> {
    kuvo_store::files::remove_file_synced(path).map_err(|source| storage(path, source))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_temporary_refusal_keeps_the_next_letter_in_order() {
        let home = tempfile::tempdir().unwrap();
        let mut out = Outbox::open(home.path()).unwrap();
        let now = 1_800_000_000_000;
        let id = |c: &str| Id::try_from(format!("ltr_{}", c.repeat(22))).unwrap();
        let (first, second, other) = (id("a"), id("b"), id("c"));
        for (n, key, sender) in [(0_u64, &first, "lead"), (1, &second, "lead"), (2, &other, "other")] {
            let letter: Letter = serde_json::from_value(json!({
                "at":now+n, "to":"ses_docs", "from":sender, "text":"Message"
            })).unwrap();
            out.enqueue(key, &letter).unwrap();
        }
        let guest = [7; 32];
        out.attempt(&first, &guest, now + 3).unwrap().unwrap();
        let mut reply = Delivered { id:first.clone(), ok:false, retry:Some(true), why:None, answer:None, lives:None };
        out.settle(&guest, &reply, now + 4).unwrap();
        let ids = |out: &mut Outbox, at| out.due(at, true).unwrap().into_iter().map(|each| each.id).collect::<Vec<_>>();
        assert_eq!(ids(&mut out, now + 5), [other.clone()]);
        let waiting = out.fronts(now + 5, true).unwrap();
        assert_eq!(waiting[0].id, first);
        assert_eq!(waiting[0].newest, Some(2));
        drop(out);
        let mut out = Outbox::open(home.path()).unwrap();
        assert_eq!(ids(&mut out, now + 6), [first, other.clone()]);
        reply.ok = true;
        out.settle(&guest, &reply, now + 7).unwrap();
        assert_eq!(ids(&mut out, now + 8), [second, other]);
    }

    #[test]
    fn ask_turn_mail_cost() {
        let now = 1_800_000_000_000;
        let id = Id::try_from(format!("ltr_{}", "a".repeat(22))).unwrap();
        let session = format!("ses_{}", "b".repeat(26));
        let to = format!("ses_{}", "c".repeat(26));
        let history = "Earlier work. ".repeat(10_000);
        let rows: Vec<_> = (0..2_000).map(|i| json!({"session":format!("ses_{i}"),"state":"working"})).collect();
        let sent = |letter: Value| {
            let mut letter: Letter = serde_json::from_value(letter).unwrap();
            // None of the sender's local state can ride along with a turn receipt.
            letter.other.insert("history".into(), json!(history));
            letter.other.insert("sessions".into(), json!(rows));
            let fields = letter_fields(&id, &letter, now);
            let mail = Outgoing { id: id.clone(), fields, now }.mails(true).unwrap();
            assert_eq!(mail.len(), 1);
            mail[0].encode().len()
        };
        let news = |ask: &str, tracked: bool| {
            let line = "Pick asks something";
            let text = format!("[Session asks] \"Pick\" (address {session}) asks (ask {ask}): Which size?\n- Small\n- Large\nAnswer with answer_ask.");
            let mut letter = json!({"to":to,"text":text,"note":{"from":"Its sessions","line":line,"words":line,"delivery":"steer"}});
            if tracked { letter["note"]["askTurn"] = json!(session); }
            sent(letter)
        };
        let before = news(&"f".repeat(170), false);
        let after = news("ab123456", true);
        let reply = sent(json!({"to":session, "answers":id, "read":{"askTurn":true}, "text":"ended"}));
        let ack = Delivered { id, ok: true, why: None, retry: None, answer: None, lives: None }.envelope(now).encode().len();
        println!("news {before} -> {after}, turn receipt {reply}, delivery acknowledgement {ack}");
        assert_eq!((before, after, reply, ack), (595, 476, 231, 96));
    }

    #[test]
    fn a_received_answer_survives_the_cut_and_is_not_filed_again_after_consumption() {
        let run = tempfile::tempdir().unwrap();
        let id = Id::try_from("ltr_waited01".to_owned()).unwrap();
        let incoming = Id::try_from("ltr_answer01".to_owned()).unwrap();
        let peer = [8; 32];
        let sent: Letter = serde_json::from_value(json!({
            "to": "ses_destination", "from": "ses_source", "text": "What happened?",
            "wait": true, "sentTo":keys::encode(&peer), "at":1
        })).unwrap();

        let mut outbox = Outbox::open(run.path()).unwrap();
        outbox.enqueue(&id, &sent).unwrap();
        outbox.settle(&peer, &Delivered { id:id.clone(), ok:true, why:None, retry:None, answer:None, lives:None }, 2).unwrap();
        let marker = outbox.done(&id);
        // A cut after keeping the reply and before retiring the waiting letter.
        write(&outbox.answer_stage(&id), &StagedAnswer {
            answer_receipt: AnswerReceipt { incoming:incoming.clone(), peer:keys::encode(&peer), at:2 },
            fields: json!({"text":"Done.", "to":"ses_source"}).as_object().unwrap().clone(),
        }).unwrap();
        fs::create_dir(&marker).unwrap();
        assert!(outbox.finish_answer(&id).is_err());
        assert!(outbox.answer_stage(&id).is_file());
        assert!(outbox.waiting(&id).is_file());
        drop(outbox);
        fs::remove_dir(&marker).unwrap();

        let mut outbox = Outbox::open(run.path()).unwrap();
        let reply = run.path().join("replies/ltr_waited01.json");
        assert_eq!(read::<Value>(&reply).unwrap().unwrap()["text"], "Done.");
        assert!(!outbox.waiting(&id).exists());
        assert!(!outbox.answer_stage(&id).exists());
        assert!(!outbox.enqueue(&id, &sent).unwrap());

        // The tool took the reply just before another retry of that letter.
        remove(&reply).unwrap();
        drop(outbox);
        let mut outbox = Outbox::open(run.path()).unwrap();
        assert!(outbox.answer(&peer, &id, &incoming, 3, |_| panic!("already settled")).unwrap());
        assert!(!outbox.answer(&[9;32], &id, &incoming, 3, |_| panic!("wrong sender")).unwrap());
        assert!(!reply.exists());
        assert!(!outbox.enqueue(&id, &sent).unwrap());
    }

    #[test]
    fn a_received_answer_also_settles_an_unheard_delivery_receipt() {
        let run = tempfile::tempdir().unwrap();
        let id = Id::try_from("ltr_unheard1".to_owned()).unwrap();
        let incoming = Id::try_from("ltr_answer02".to_owned()).unwrap();
        let peer = [8; 32];
        let sent: Letter = serde_json::from_value(json!({
            "to": "ses_destination", "from": "ses_source", "text": "What happened?",
            "wait": true, "sentTo":keys::encode(&peer), "at":1
        })).unwrap();
        let mut outbox = Outbox::open(run.path()).unwrap();
        outbox.enqueue(&id, &sent).unwrap();
        assert!(outbox.answer(&peer, &id, &incoming, 2, |_| Some(json!({"text":"Done."}))).unwrap());
        let reply = run.path().join("replies/ltr_unheard1.json");
        assert_eq!(read::<Value>(&reply).unwrap().unwrap()["text"], "Done.");
        remove(&reply).unwrap();
        drop(outbox);
        let mut outbox = Outbox::open(run.path()).unwrap();
        assert!(outbox.answer(&peer, &id, &incoming, 3, |_| panic!("already settled")).unwrap());
        assert!(!reply.exists());
        assert!(!outbox.enqueue(&id, &sent).unwrap());
    }

    /// Whether anything in the outbox still has to be looked at again (`Letters::run`).
    fn waits(outbox: &Outbox) -> bool {
        fs::read_dir(&outbox.sending).unwrap().any(|file| {
            let path = file.unwrap().path();
            path.extension().is_some_and(|extension| extension == "json")
                && !outbox.is_others(path.file_stem().unwrap().to_str().unwrap())
        })
    }

    /// A call and a group chat's mail wait in the same folder as the letters. A receipt for one,
    /// however late, isn't the letters' to read, and neither keeps the letters looking again.
    #[test]
    fn a_call_and_group_mail_beside_the_letters_are_left_to_their_own_parts() {
        use crate::calls::{Calls, Lead, Request, Tool};
        let run = tempfile::tempdir().unwrap();
        let peer = [8; 32];
        let mut outbox = Outbox::open(run.path()).unwrap();
        let mut calls = Calls::open(run.path());
        let request = Request {
            tool: Tool::ListSessions,
            args: Map::new(),
            lead: Lead { name: "Lead".into(), free: false, rules: vec![], bot: None, start: None },
        };
        let call = calls.enqueue(peer, "ses_source".into(), request, true, false, 1).unwrap();
        let group = Id::try_from("ltr_groupmail1".to_owned()).unwrap();
        write(&outbox.pending(&group), &json!({(crate::parts::PEER_MAIL):{"kind":"memory"}, "peer":keys::encode(&peer), "at":1})).unwrap();
        let before = [&call, &group].map(|id| fs::read(outbox.pending(id)).unwrap());

        assert!(waits(&outbox));
        assert!(outbox.due(2, true).unwrap().is_empty());
        assert!(!waits(&outbox), "neither is looked at again until something changes");
        for id in [&call, &group] {
            let receipt = Delivered { id: id.clone(), ok: true, why: None, retry: None, answer: None, lives: None };
            assert_eq!(outbox.settle(&peer, &receipt, 3).unwrap(), Settlement::Ignored);
            assert!(outbox.attempt(id, &peer, 3).unwrap().is_none());
        }
        assert_eq!([&call, &group].map(|id| fs::read(outbox.pending(id)).unwrap()), before);
    }

    #[test]
    fn a_letter_that_cannot_be_read_is_set_aside_once_and_the_others_go() {
        let run = tempfile::tempdir().unwrap();
        let mut outbox = Outbox::open(run.path()).unwrap();
        let broken = outbox.sending.join("ltr_broken001.json");
        fs::write(&broken, r#"{"to":"ses_target","at":1}"#).unwrap();
        let good = Id::try_from("ltr_whole0001".to_owned()).unwrap();
        let letter: Letter = serde_json::from_value(json!({"to":"ses_target", "text":"Hi", "at":1})).unwrap();
        outbox.enqueue(&good, &letter).unwrap();

        // (Just written, it may be a file still being written.)
        assert_eq!(outbox.due(2, true).unwrap().len(), 1);
        assert!(broken.exists());
        File::options().write(true).open(&broken).unwrap()
            .set_modified(std::time::SystemTime::now() - 2 * WRITTEN_FOR).unwrap();
        let due = outbox.due(2, true).unwrap();
        assert_eq!(due.iter().map(|each| each.id.as_str()).collect::<Vec<_>>(), ["ltr_whole0001"]);
        assert!(!broken.exists());
        assert_eq!(fs::read_to_string(broken.with_extension("unreadable")).unwrap(), r#"{"to":"ses_target","at":1}"#);
        // The rest of the outbox goes on, with nothing left to look at again.
        remove(&outbox.pending(&good)).unwrap();
        assert!(outbox.due(3, true).unwrap().is_empty());
        assert!(!waits(&outbox));
    }

    #[test]
    fn delivery_marks_go_after_sixty_days_and_never_while_their_letter_is_here() {
        let run = tempfile::tempdir().unwrap();
        let mut outbox = Outbox::open(run.path()).unwrap();
        let day = std::time::Duration::from_secs(24 * 60 * 60);
        let mark = |name: &str, days: u32| {
            let path = outbox.sending.join(format!("{name}.done"));
            fs::write(&path, "1").unwrap();
            File::options().write(true).open(&path).unwrap()
                .set_modified(std::time::SystemTime::now() - day * days).unwrap();
            path
        };
        let (old, recent) = (mark("ltr_old000001", 61), mark("ltr_recent001", 59));
        let ahead = mark("ltr_ahead0001", 0);
        File::options().write(true).open(&ahead).unwrap()
            .set_modified(std::time::SystemTime::now() + day * 90).unwrap();
        let held = mark("ltr_held00001", 61);
        let failed = outbox.sending.join("ltr_failed001.failed");
        fs::copy(&old, &failed).unwrap();
        // (A letter whose mark was written as the box stopped, before the letter itself went.)
        fs::write(held.with_extension("json"), r#"{"to":"ses_target","text":"Hi","at":1}"#).unwrap();

        assert!(outbox.due(2, true).unwrap().is_empty(), "the delivered letter isn't sent again");
        assert!(!old.exists());
        assert!(recent.exists() && ahead.exists() && held.exists() && failed.exists());
        assert!(!held.with_extension("json").exists());
    }

    #[test]
    fn give_up_defers_while_pending_letter_json_is_incomplete() {
        let run = tempfile::tempdir().unwrap();
        let id = Id::try_from("ltr_partial01".to_owned()).unwrap();
        let mut outbox = Outbox::open(run.path()).unwrap();
        let pending = run.path().join("outbox/sending/ltr_partial01.json");
        fs::write(&pending, "{").unwrap();

        assert!(!outbox.give_up(&id).unwrap());

        fs::write(
            &pending,
            r#"{"to":"ses_target","text":"Hi","wait":true,"at":1}"#,
        )
        .unwrap();
        assert!(outbox.give_up(&id).unwrap());
        let updated: Letter = read(&pending).unwrap().unwrap();
        assert!(!updated.wait);
    }
}
