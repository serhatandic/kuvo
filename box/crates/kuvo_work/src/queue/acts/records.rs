//! Durable receipts and ordinary tracked Work Queue requests.

use crate::queue::{saved::ACT, store::{Error, Store}};
use kuvo_store::{
    files,
    format::ObjectFormat,
    locks::LineLock,
    work_queue::{self, change::{ANSWER, FORWARD}},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{io, path::PathBuf, time::Duration};

const MEMORY: i64 = 600_000;
const CLOCK_AHEAD: i64 = 60_000;

pub(in crate::queue) use kuvo_peers::forward_ledger::Answer as Reply;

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

impl Act {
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
        store.put_change(FORWARD, &self.act.id, self)
    }

    pub fn read(store: &Store, id: &str) -> Result<Option<Self>, Error> {
        let kept = store.kept_change(FORWARD, id)?.filter(|kept| kept.get("scopedAct").is_none());
        Ok(kept.and_then(|kept| serde_json::from_value(kept).ok()))
    }

    pub fn matches(&self, to: &str, id: &str) -> bool {
        self.to == to && self.act.id == id
    }
}

pub(in crate::queue) fn keep_answer(store: &Store, key: &str, raw: &Value) -> Result<(), Error> {
    let Some(id) = raw["id"].as_str().filter(|id| valid_id(id)) else {
        return Ok(());
    };
    if !Spool::read(store, id)?.is_some_and(|spool| spool.matches(key, id)) {
        return Ok(());
    }
    let Ok(answer) = serde_json::from_value::<Reply>(raw.clone()) else {
        return Ok(());
    };
    store.put_change(ANSWER, id, &answer)
}

pub(in crate::queue) fn forget(store: &Store, id: &str) {
    let forgotten = store.change(|| {
        store.remove_change(FORWARD, id)?;
        store.remove_change(ANSWER, id)
    });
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
    store.change(|| {
        let before = store.receipt(ACT, &key)?.filter(|receipt| receipt.at.is_some_and(|until| until >= now));
        let until = before.as_ref().and_then(|receipt| receipt.at).unwrap_or_else(|| now.max(act.at).saturating_add(MEMORY));
        if answer.is_none() && let Some(before) = before {
            let answer = before.answer.map(serde_json::from_value).transpose().map_err(io::Error::other)?;
            return Ok(Some(Receipt { answer }));
        }
        let answer = answer.map(serde_json::to_value).transpose().map_err(io::Error::other)?;
        store.forget_acts_until(now)?;
        store.put_receipt(ACT, &key, work_queue::Receipt { digest: String::new(), answer, at: Some(until) })?;
        Ok(None)
    })
}

/// Takes back a claim with no outcome kept: the act is made afresh when it comes again.
pub(in crate::queue) fn forget_receipt(store: &Store, peer: &str, id: &str) -> Result<(), Error> {
    store.remove_receipt(ACT, &format!("{peer} {id}"))
}

// A named owner write has a longer-lived decision than its individual forwarded act.
// This is the TypeScript ownership/mutation.ts record (format and digest).
pub(in crate::queue) struct Mutation {
    path: PathBuf,
    digest: String,
}

impl Mutation {
    pub fn new(
        run: &std::path::Path,
        setup: &str,
        operation: &str,
        path: &str,
        value: &Value,
    ) -> Self {
        use kuvo_peers::forward_ledger::fingerprint;
        let key = fingerprint(&json!([setup, operation]));
        Self {
            path: run.join("owned-data/mutations").join(format!("{key}.json")),
            digest: fingerprint(&json!({"path":path,"method":"POST","value":value})),
        }
    }

    pub fn claim(&self) -> Result<Option<Reply>, Error> {
        let _lock = self.lock()?;
        let format = ObjectFormat::additive("Owned data");
        if let Some(record) = format.read(&self.path)? {
            if record.fields.get("digest").and_then(Value::as_str) != Some(self.digest.as_str()) {
                return Ok(Some(Reply::refused("That operation id is already in use.")));
            }
            let answer = record
                .fields
                .get("answer")
                .cloned()
                .map(serde_json::from_value)
                .transpose()
                .map_err(io::Error::other)?;
            return Ok(Some(answer.unwrap_or_else(|| {
                Reply::refused(
                    "The owner has claimed this operation. Check the record before trying again.",
                )
            })));
        }
        self.write(None, None)?;
        Ok(None)
    }

    pub fn decide(&self, answer: &Reply, now: i64) -> Result<(), Error> {
        let _lock = self.lock()?;
        self.write(Some(answer), Some(now))
    }

    /// (This program's writers take their turn: only another program's hold is waited on with a
    /// limit.)
    fn lock(&self) -> Result<LineLock, Error> {
        let folder = self.path.parent().expect("mutation in owned data");
        std::fs::create_dir_all(folder)?;
        let lock = folder.parent().expect("owned data").join(".mutations.lock");
        Ok(LineLock::acquire(&lock, Duration::from_secs(3))?)
    }

    fn write(&self, answer: Option<&Reply>, at: Option<i64>) -> Result<(), Error> {
        let mut fields = serde_json::Map::new();
        fields.insert("digest".into(), self.digest.clone().into());
        if let Some(answer) = answer {
            fields.insert(
                "answer".into(),
                serde_json::to_value(answer).map_err(io::Error::other)?,
            );
        }
        if let Some(at) = at {
            fields.insert("at".into(), at.into());
        }
        if let Some(folder) = self.path.parent() {
            std::fs::create_dir_all(folder)?;
        }
        let bytes = serde_json::to_vec(&ObjectFormat::additive("Owned data").encode(fields))
            .map_err(io::Error::other)?;
        files::write_atomic(&self.path, &bytes)?;
        Ok(())
    }
}
