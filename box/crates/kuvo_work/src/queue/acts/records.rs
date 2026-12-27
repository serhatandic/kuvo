//! Durable receipts and ordinary tracked Work Queue requests.

use crate::queue::{saved::ACT, store::{Error, Store}};
use kuvo_store::{
    files,
    format::{Fields, ObjectFormat},
    locks::file_lock_within,
    messages::{Messages, done::{self, Claim, Made, OWNER}},
    work_queue::{self, change},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{io, path::{Path, PathBuf}, sync::Arc, time::Duration};

const REQUEST: ObjectFormat = ObjectFormat::additive("Work Queue forwarded request");
const ANSWER: ObjectFormat = ObjectFormat::additive("Work Queue forwarded answer");
const RECEIPTS: ObjectFormat = ObjectFormat::additive("Work Queue forwarded action receipts");
const MEMORY: i64 = 600_000;
const CLOCK_AHEAD: i64 = 60_000;

pub(in crate::queue) use kuvo_peers::forward_ledger::Answer as Reply;

/// A running write answers all its resends. A busy queue can't save a receipt, but
/// a resend already in flight must still get the same refusal. A new call for a
/// waiting write keeps its operation id and gets a fresh mail time (Acts::request_answer).
#[derive(Default)]
pub(in crate::queue) struct MainActs {
    running: std::collections::HashSet<String>,
    refused: std::collections::BTreeMap<(i64, String), Reply>,
}

impl MainActs {
    pub fn begin(&mut self, sender: &str, act: &Act, now: i64) -> Option<((i64, String), Option<Reply>)> {
        let id = format!("{sender} {}", act.id);
        if !self.running.insert(id.clone()) {
            return None;
        }
        while self.refused.first_key_value().is_some_and(|((at, _), _)| now.saturating_sub(*at) > MEMORY) {
            self.refused.pop_first();
        }
        let key = (act.at, id);
        let refused = self.refused.get(&key).cloned();
        Some((key, refused))
    }

    pub fn finish(&mut self, key: (i64, String), refused: Option<Reply>) {
        self.running.remove(&key.1);
        if let Some(answer) = refused {
            self.refused.insert(key, answer);
        }
    }
}

#[derive(Deserialize, Serialize)]
pub(in crate::queue) struct Act {
    pub id: String,
    pub at: i64,
    pub item: String,
    pub method: Method,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub area: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operation: Option<String>,
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "UPPERCASE")]
pub(in crate::queue) enum Method {
    Get,
    Patch,
    Delete,
    Post,
}

pub(in crate::queue) enum RequestKind<'a> {
    LabelRestore,
    LabelEdit,
    Marketplace,
    Library,
    SessionWrite {
        session: &'a str,
        kind: &'static str,
    },
    Archive {
        session: &'a str,
        action: &'a str,
    },
    /// A write made on the main (#5340).
    Main,
}

/// Where a request's note, its answer and its receipt are kept, on both computers.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::queue) enum Kept {
    /// In the Work Queue's database: a request about the Work Queue, whose receipt is saved with
    /// what it changed.
    Queue,
    /// In files of their own beside it: every other request goes this way too, and works while the
    /// Work Queue is still being opened or can't be read.
    Files,
}

impl Act {
    pub fn kept(&self) -> Kept {
        match self.kind() {
            Some(RequestKind::Main | RequestKind::LabelEdit | RequestKind::LabelRestore) => Kept::Queue,
            _ => Kept::Files,
        }
    }

    pub fn parse(raw: &Value) -> Option<Self> {
        if !legacy(raw) {
            return None;
        }
        let act: Self = serde_json::from_value(raw.clone()).ok()?;
        (valid_id(&act.id)
            && short(&act.item)
            && act.kind().is_some()
            && act.operation.as_ref().is_none_or(|id| {
                (1..=80).contains(&id.len())
                    && id
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
            }))
        .then_some(act)
    }

    /// What a main on this version is sent: the mail itself says when it's from, and a write on
    /// the main is always a POST.
    pub fn mailed(&self) -> Result<Value, serde_json::Error> {
        let mut said = serde_json::to_value(self)?;
        if matches!(self.kind(), Some(RequestKind::Main)) && let Some(said) = said.as_object_mut() {
            said.remove("at");
            said.remove("method");
        }
        Ok(said)
    }

    /// One that came in `envelope`, whole or as `mailed` says it.
    pub fn from_mail(envelope: &Value) -> Option<Self> {
        let mut raw = envelope["workQueue"].get("act")?.clone();
        if raw["area"] == crate::queue::items::MAIN_AREA && let Some(said) = raw.as_object_mut() {
            said.entry("at").or_insert_with(|| envelope["at"].clone());
            said.entry("method").or_insert_with(|| "POST".into());
        }
        Self::parse(&raw)
    }

    pub fn kind(&self) -> Option<RequestKind<'_>> {
        // (Another computer's items were read and changed on the computer that kept them, before
        // the Work Queue lived on the main: those acts are gone, #5340.)
        if let Some(area) = self.area.as_deref() {
            if area == crate::queue::items::MAIN_AREA {
                return (matches!(self.method, Method::Post)
                    && self.action.is_none()
                    && matches!(self.item.as_str(), "route" | "tool" | "link"))
                .then_some(RequestKind::Main);
            }
            if area == "marketplace" && self.action.is_none() {
                // The Marketplace service checks the item and method, and whether a shared
                // change is addressed to the main computer.
                return matches!(self.method, Method::Get | Method::Post)
                    .then_some(RequestKind::Marketplace);
            }
            if area == "library" && self.action.is_none() {
                return (matches!(self.method, Method::Get | Method::Post)
                    && kuvo_services::library::peers::is_valid_peer_item(&self.item))
                .then_some(RequestKind::Library);
            }
            if area != "ownership" || self.action.is_some() {
                return None;
            }
            return match (self.method, self.item.as_str()) {
                (Method::Post, crate::queue::labels::EDIT_ROUTE) => Some(RequestKind::LabelEdit),
                (Method::Post, crate::queue::labels::RESTORE_ROUTE) => {
                    Some(RequestKind::LabelRestore)
                }
                (Method::Post, route) => {
                    if let Some((session, kind)) = session_write(route) {
                        return Some(RequestKind::SessionWrite { session, kind });
                    }
                    let (session, action) =
                        route.strip_prefix("kuvo/peer-archive/")?.split_once('/')?;
                    let suffix = session.strip_prefix("ses")?;
                    if !(1..=95).contains(&suffix.len())
                        || !suffix
                            .bytes()
                            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
                        || !matches!(action, "unarchive" | "delete" | "delete-all")
                    {
                        return None;
                    }
                    Some(RequestKind::Archive { session, action })
                }
                _ => None,
            };
        }
        None
    }

    pub fn receipt(&self) -> ReceiptRef {
        ReceiptRef {
            id: self.id.clone(),
            at: self.at,
            kept: self.kept(),
        }
    }

    pub fn current(&self, now: i64) -> bool {
        now.saturating_sub(self.at) <= MEMORY && self.at.saturating_sub(now) <= CLOCK_AHEAD
    }
}

// The same narrow owner-write surface as ownership/write.ts.
pub(super) fn session_write(route: &str) -> Option<(&str, &'static str)> {
    let (session, kind, limit) = if let Some(tail) = route.strip_prefix("kuvo/sessions/") {
        let (session, action) = tail.split_once("/queue/")?;
        if !matches!(action, "hold" | "resume" | "reorder") {
            return None;
        }
        (session, "sessionQueue", 80)
    } else {
        let tail = route.strip_prefix("kuvo/wakes/")?;
        let (session, action) = tail.split_once('/').unwrap_or((tail, ""));
        if !matches!(action, "" | "pause" | "cancel") {
            return None;
        }
        (session, "sessionSchedules", 60)
    };
    let suffix = session.strip_prefix("ses_")?;
    ((1..=limit).contains(&suffix.len())
        && suffix
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-')))
    .then_some((session, kind))
}

fn short(text: &str) -> bool {
    !text.is_empty() && text.encode_utf16().count() <= 300
}

pub(in crate::queue) fn valid_id(id: &str) -> bool {
    id.strip_prefix("wqa_").is_some_and(|id| {
        (16..=40).contains(&id.len())
            && id
                .bytes()
                .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, b'_' | b'-'))
    })
}

// COMPAT(2027-03-11): Read the old act receipt format. Goes when supported upgrades, restores and rollbacks no longer need the old records.
fn legacy(value: &Value) -> bool {
    value
        .get("formatVersion")
        .is_none_or(|version| matches!(version.as_f64(), Some(0.0 | 1.0)))
}

#[derive(Deserialize, Serialize)]
pub(in crate::queue) struct Spool {
    pub to: String,
    pub act: Act,
}

impl Spool {
    pub fn write(&self, store: &Store) -> Result<(), Error> {
        match self.act.kept() {
            Kept::Queue => store.put_change(change::FORWARD, &self.act.id, self),
            Kept::Files => write(&request_path(store, &self.act.id), REQUEST, self),
        }
    }

    pub fn read(store: &Store, id: &str, kept: Kept) -> Result<Option<Self>, Error> {
        let note = match kept {
            Kept::Queue => store.kept_change(change::FORWARD, id)?,
            Kept::Files => REQUEST.read(&request_path(store, id))?.map(|record| Value::Object(record.fields)),
        };
        Ok(note.filter(|note| note.get("scopedAct").is_none()).and_then(|note| serde_json::from_value(note).ok()))
    }

    pub fn matches(&self, to: &str, id: &str) -> bool {
        self.to == to && self.act.id == id
    }
}

fn request_path(store: &Store, id: &str) -> PathBuf {
    store.root.join("forward").join(format!("{id}.json"))
}

fn answer_path(store: &Store, id: &str) -> PathBuf {
    store.root.join("forward").join(format!("{id}.answer.json"))
}

fn write(path: &Path, format: ObjectFormat, value: &impl Serialize) -> Result<(), Error> {
    let fields = serde_json::to_value(value).and_then(serde_json::from_value::<Fields>).map_err(io::Error::other)?;
    let bytes = serde_json::to_vec(&format.encode(fields)).map_err(io::Error::other)?;
    Ok(files::write_atomic(path, &bytes)?)
}

pub(in crate::queue) fn keep_answer(store: &Store, key: &str, raw: &Value, kept: Kept) -> Result<(), Error> {
    let Some(id) = raw["id"].as_str().filter(|id| valid_id(id)) else {
        return Ok(());
    };
    if !Spool::read(store, id, kept)?.is_some_and(|spool| spool.matches(key, id)) {
        return Ok(());
    }
    let Ok(answer) = serde_json::from_value::<Reply>(raw.clone()) else {
        return Ok(());
    };
    match kept {
        Kept::Queue => store.put_change(change::ANSWER, id, &answer),
        Kept::Files => write(&answer_path(store, id), ANSWER, &answer),
    }
}

pub(in crate::queue) fn forget(store: &Store, id: &str, kept: Kept) {
    let forgotten = match kept {
        Kept::Queue => store.change(|| {
            store.remove_change(change::FORWARD, id)?;
            store.remove_change(change::ANSWER, id)
        }),
        Kept::Files => {
            // (The request first: an answer alone waits for nothing.)
            [request_path(store, id), answer_path(store, id)].into_iter().try_for_each(|path| match std::fs::remove_file(path) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error.into()),
                _ => Ok(()),
            })
        }
    };
    if let Err(error) = forgotten {
        eprintln!("Work Queue: an answered request couldn't be let go: {error}");
    }
}

pub(in crate::queue) struct Receipt {
    pub answer: Option<Reply>,
}

pub(in crate::queue) struct ReceiptRef {
    pub id: String,
    pub at: i64,
    pub kept: Kept,
}

/// Claim before changing anything. A receipt without an outcome survives process exit.
pub(in crate::queue) fn receipt(
    store: &Store,
    peer: &str,
    act: &ReceiptRef,
    now: i64,
    answer: Option<Reply>,
) -> Result<Option<Receipt>, Error> {
    let key = format!("{peer} {}", act.id);
    let until = |before: Option<i64>| before.unwrap_or_else(|| now.max(act.at).saturating_add(MEMORY));
    let answered = |answer: Option<Value>| -> Result<Option<Receipt>, Error> {
        let answer = answer.map(serde_json::from_value).transpose().map_err(io::Error::other)?;
        Ok(Some(Receipt { answer }))
    };
    let encoded = |answer: Option<Reply>| answer.map(serde_json::to_value).transpose().map_err(io::Error::other);
    match act.kept {
        Kept::Queue => store.change(|| {
            let before = store.receipt(ACT, &key)?.filter(|receipt| receipt.at.is_some_and(|until| until >= now));
            let until = until(before.as_ref().and_then(|receipt| receipt.at));
            if answer.is_none() && let Some(before) = before {
                return answered(before.answer);
            }
            store.forget_acts_until(now)?;
            store.put_receipt(ACT, &key, work_queue::Receipt { digest: String::new(), answer: encoded(answer)?, at: Some(until) })?;
            Ok(None)
        }),
        Kept::Files => in_receipts(store, |entries| {
            entries.retain(|_, entry| entry["until"].as_i64().is_some_and(|until| until >= now));
            if answer.is_none() && let Some(before) = entries.get(&key) {
                return answered(before.get("answer").filter(|answer| !answer.is_null()).cloned());
            }
            let until = until(entries.get(&key).and_then(|entry| entry["until"].as_i64()));
            entries.insert(key.clone(), json!({"until": until, "answer": encoded(answer)?}));
            Ok(None)
        }),
    }
}

/// Takes back a claim with no outcome kept: the act is made afresh when it comes again.
pub(in crate::queue) fn forget_receipt(store: &Store, peer: &str, act: &ReceiptRef) -> Result<(), Error> {
    let key = format!("{peer} {}", act.id);
    match act.kept {
        Kept::Queue => store.remove_receipt(ACT, &key),
        Kept::Files => in_receipts(store, |entries| {
            entries.remove(&key);
            Ok(())
        }),
    }
}

/// Reads the receipts kept in a file, and saves what `make` changed before it answers. One that
/// can't be read refuses, as nothing says then whether a request was made already.
fn in_receipts<T>(store: &Store, make: impl FnOnce(&mut Fields) -> Result<T, Error>) -> Result<T, Error> {
    let _lock = file_lock_within(&store.root.join(".acted-edit.lock"), Duration::from_secs(3))?;
    let file = store.root.join("acted.json");
    let before = RECEIPTS.read(&file)?.map(|record| record.fields).unwrap_or_default();
    let mut entries = before.clone();
    let made = make(&mut entries)?;
    if entries != before {
        let bytes = serde_json::to_vec(&RECEIPTS.encode(entries)).map_err(io::Error::other)?;
        files::write_atomic_through(&file, &bytes, store.root.parent().expect("Work Queue under run"))?;
    }
    Ok(made)
}

// A named owner write has a longer-lived decision than its individual forwarded act.
pub(in crate::queue) struct Mutation {
    messages: Arc<Messages>,
    key: String,
    digest: String,
    made: Made,
}

impl Mutation {
    pub fn new(
        run: &Path,
        setup: &str,
        operation: &str,
        path: &str,
        value: &Value,
    ) -> Self {
        use kuvo_peers::forward_ledger::fingerprint;
        Self {
            messages: Messages::of(run.parent().unwrap_or(run)),
            key: fingerprint(&json!([setup, operation])),
            digest: fingerprint(&json!({"path":path,"method":"POST","value":value})),
            made: Made::of(operation),
        }
    }

    /// On disk before anything is done. None: it's this caller's to do.
    pub fn claim(&self) -> Result<Option<Reply>, Error> {
        let (key, digest, made) = (self.key.clone(), self.digest.clone(), self.made);
        let claimed = self.messages.change_blocking(move |db| done::claim(db, OWNER, &key, Some(&digest), made))
            .map_err(|error| io::Error::new(error.kind(), format!("Nothing was changed: {}", done::not_begun(&error))))?;
        Ok(match claimed {
            Claim::New => None,
            Claim::Other => Some(Reply::refused("That operation id is already in use.")),
            Claim::Refused(why) => Some(Reply::refused(why)),
            Claim::Known(row) => Some(match row.answer {
                Some(answer) => serde_json::from_value(answer).map_err(io::Error::other)?,
                None => Reply::refused(
                    "The owner has claimed this operation. Check the record before trying again.",
                ),
            }),
        })
    }

    pub fn decide(&self, answer: &Reply, now: i64) -> Result<(), Error> {
        let (key, digest, made) = (self.key.clone(), self.digest.clone(), self.made);
        let answer = serde_json::to_value(answer).map_err(io::Error::other)?;
        Ok(self.messages.change_blocking(move |db| done::answer(db, OWNER, &key, Some(&digest), &answer, now, made))?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn act(area: &str, item: &str) -> Act {
        Act {
            id: "wqa_0123456789abcdef".into(), at: 1_000, item: item.into(), method: Method::Post, action: None,
            name: None, area: Some(area.into()), body: None, operation: None,
        }
    }

    /// A write on the main goes without what the mail says already, and is read as it was made;
    /// one from a computer that still says it, and a request about something else, as before.
    #[test]
    fn a_write_on_the_main_is_mailed_without_what_the_mail_says() {
        let mail = |act: &Value| json!({"at": 1_000, "workQueue": {"act": act}});
        for (area, item, goes) in [(crate::queue::items::MAIN_AREA, "tool", true), ("marketplace", "options/scout", false)] {
            let act = act(area, item);
            let whole = serde_json::to_value(&act).unwrap();
            let mailed = act.mailed().unwrap();
            assert_eq!(mailed.get("at").is_none() && mailed.get("method").is_none(), goes, "{area}");
            for said in [&whole, &mailed] {
                let read = Act::from_mail(&mail(said)).unwrap();
                assert_eq!(serde_json::to_value(&read).unwrap(), whole);
            }
        }
        let mut other = act("marketplace", "options/scout").mailed().unwrap();
        other.as_object_mut().unwrap().remove("at");
        assert!(Act::from_mail(&mail(&other)).is_none(), "only a write on the main is said shorter");
    }

    /// A request about something else is known and answered once also while the Work Queue isn't
    /// open, in the files the released versions have; one about the Work Queue waits for it.
    #[test]
    fn only_requests_about_the_work_queue_need_it_open() {
        let home = tempfile::tempdir().unwrap();
        let store = Store::deferred(home.path());
        for (area, item) in [("marketplace", "options/scout"), ("ownership", "kuvo/peer-archive/ses_a/unarchive"), ("computers", "key")] {
            let act = act(area, item);
            let given = act.receipt();
            let spool = Spool { to: "peer".into(), act };
            spool.write(&store).unwrap();
            assert!(home.path().join("run/work-queue/forward/wqa_0123456789abcdef.json").exists());
            let answer = json!({"id": given.id, "status": 200, "value": {"done": area}});
            keep_answer(&store, "another", &answer, given.kept).unwrap();
            assert!(!answer_path(&store, &given.id).exists(), "only the computer asked answers");
            keep_answer(&store, "peer", &answer, given.kept).unwrap();
            assert!(answer_path(&store, &given.id).exists());
            forget(&store, &given.id, given.kept);
            assert_eq!(std::fs::read_dir(home.path().join("run/work-queue/forward")).unwrap().count(), 0);

            assert!(receipt(&store, area, &given, 1_000, None).unwrap().is_none(), "claimed");
            assert!(receipt(&store, area, &given, 1_001, None).unwrap().is_some_and(|before| before.answer.is_none()), "claimed, its outcome unknown");
            let reply = Reply { status: 200, value: json!({"done": area}) };
            receipt(&store, area, &given, 1_002, Some(reply)).unwrap();
            let before = receipt(&store, area, &given, 1_003, None).unwrap().unwrap();
            assert_eq!(before.answer.unwrap().value["done"], area);
        }
        // Each goes by its own time, however many there are.
        let given = act("library", "hide").receipt();
        receipt(&store, "later", &given, 1_002 + MEMORY, None).unwrap();
        let kept = RECEIPTS.read(&home.path().join("run/work-queue/acted.json")).unwrap().unwrap().fields;
        assert_eq!(kept.keys().collect::<Vec<_>>(), ["later wqa_0123456789abcdef"]);

        for (area, item) in [(crate::queue::items::MAIN_AREA, "tool"), ("ownership", crate::queue::labels::EDIT_ROUTE), ("ownership", crate::queue::labels::RESTORE_ROUTE)] {
            let act = act(area, item);
            let given = act.receipt();
            assert_eq!(given.kept, Kept::Queue, "{item}");
            assert!(matches!(Spool { to: "peer".into(), act }.write(&store), Err(Error::Starting)));
            assert!(matches!(receipt(&store, "peer", &given, 1_000, None), Err(Error::Starting)));
        }
    }

    #[test]
    fn a_change_too_old_to_know_of_is_refused_and_says_so() {
        let home = tempfile::tempdir().unwrap();
        let change = |days: i64| {
            let made = kuvo_store::now_ms() - days * 86_400_000;
            let operation = format!("msg_{:012x}ABCDEFGHIJKLMN", (made << 12) & 0xffff_ffff_ffff);
            Mutation::new(&home.path().join("run"), "setup", &operation, "kuvo/sessions/ses_a/queue/hold", &json!({}))
        };
        assert!(change(29).claim().unwrap().is_none(), "it's done");
        let refused = change(31).claim().unwrap().unwrap();
        assert_eq!((refused.status, refused.value["message"].as_str()), (409, Some(kuvo_store::age::TOO_OLD)));
    }

    #[test]
    fn receipts_that_cant_be_read_refuse_rather_than_do_it_again() {
        let home = tempfile::tempdir().unwrap();
        let store = Store::new(home.path());
        let file = home.path().join("run/work-queue/acted.json");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        for said in ["{", r#"{"formatVersion":2}"#] {
            std::fs::write(&file, said).unwrap();
            assert!(receipt(&store, "peer", &act("library", "hide").receipt(), 1, None).is_err());
            assert_eq!(std::fs::read_to_string(&file).unwrap(), said);
        }
    }
}
