//! What this box told you lately (PROTOCOL.md, "kuvo/notices"): each notice it made (a run's news,
//! a question, a permission, a bot's message), kept a little while in
//! `run/notices/told.json` for its clients to show as their own notifications, so the box alone
//! decides what's news, how it's said and whether it belongs in the bell.

pub mod failures;
pub use kuvo_engine::mask;
pub mod news;
pub mod notify;
pub mod words;

use std::{
    io,
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
    time::Duration,
};

use kuvo_store::locks::{FileLock, file_lock_within};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// A notice (PROTOCOL.md, "Notifications"): what it's about (`category`, for its buttons), where
/// it opens (`thread`, `data.session` or `data.group`) and what answering takes back
/// (`data.request`).
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Notice {
    #[serde(default)]
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subtitle: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    pub category: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread: Option<String>,
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub data: Map<String, Value>,
}

impl Notice {
    /// Shown, but nothing waits for it.
    pub(crate) fn without_sound(mut self) -> Self {
        self.data.insert("quiet".to_owned(), "1".into());
        self
    }

    fn mark_destination(&mut self) {
        if kuvo_protocol::notices::system_only(&self.category) {
            self.data.insert("bell".into(), Value::String("0".into()));
        }
    }

    /// Its kind as the published analytics list words it (`data.analyticsKind`), so the app
    /// says which kind you clicked without sorting notices itself.
    fn mark_analytics_kind(&mut self) {
        use kuvo_telemetry::values::Word as _;
        let kind = kuvo_telemetry::classify::notification(&self.category).text();
        self.data.insert("analyticsKind".into(), Value::String(kind.into()));
    }
}

/// A notice told: its id, when (ms since 1970), the notice, and `by: "agent"` for what a bot said
/// of its own accord.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Told {
    pub id: String,
    pub at: i64,
    pub notice: Notice,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<String>,
}

// How long each is kept: news for clients that follow now; what bots said by themselves, a day, for their limit.
const NEWS_KEPT: i64 = 10 * 60_000;
const SENT_KEPT: i64 = 24 * 60 * 60_000;
const MOST: usize = 300;

pub use kuvo_store::now_ms as now;

fn is_request(entry: &Told) -> bool {
    matches!(entry.notice.category.as_str(), "question" | "permission")
        && entry.notice.data.get("request").and_then(Value::as_str).is_some_and(|id| !id.is_empty())
        && entry.notice.data.get("requestSession").or_else(|| entry.notice.data.get("session")).and_then(Value::as_str).is_some_and(|id| !id.is_empty())
}

fn sign_in_account(entry: &Told) -> Option<&str> {
    if entry.notice.category != "blocked" { return None; }
    entry.notice.data.get("signInWait")?.as_str()
}

fn kept_still(entry: &Told, now: i64) -> bool {
    if is_request(entry) { return true; }
    let kept = if sign_in_account(entry).is_some() {
        kuvo_protocol::notices::SIGN_IN_WAIT_MS
    } else if entry.by.as_deref() == Some("agent") {
        SENT_KEPT
    } else {
        NEWS_KEPT
    };
    let expires = entry.notice.data.get("expires").and_then(Value::as_str);
    now.saturating_sub(entry.at) < kept
        && (entry.notice.category != "usage"
            || expires.is_none_or(|at| at.is_empty() || at.parse::<i64>().is_ok_and(|at| at > now)))
}

fn new_id() -> String {
    let mut bytes = [0u8; 12];
    let _ = getrandom::fill(&mut bytes);
    format!("ntc_{}", kuvo_wire::keys::encode(&bytes))
}

/// Where notices are kept, and who's told as one is.
#[derive(Clone)]
pub struct Notices {
    folder: PathBuf,
    told: Arc<OnceLock<Arc<dyn Fn() + Send + Sync>>>,
}

impl Notices {
    pub fn new(home: &Path) -> Self {
        Self {
            folder: home.join("run/notices"),
            told: Arc::default(),
        }
    }

    /// Told each time one's kept (the history clients follow).
    pub fn attach_told(&self, told: Arc<dyn Fn() + Send + Sync>) {
        let _ = self.told.set(told);
    }

    /// What's kept, oldest first.
    pub fn read(&self) -> Vec<Told> {
        let kept = kuvo_store::files::text_of(&self.folder.join("told.json"));
        let kept: Vec<Value> = kept
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
        kept.into_iter()
            .filter_map(|entry| {
                let mut entry: Told = serde_json::from_value(entry).ok()?;
                // Older histories didn't distinguish the destinations. Keep system delivery
                // and the agent's rate limits; mark these entries on the next atomic save.
                entry.notice.mark_destination();
                Some(entry)
            })
            .collect()
    }

    /// One change to what's kept at a time. The system lets go of it with its holder: one kept by
    /// a box that was killed held up the next one's notices for ten seconds, and they were lost.
    fn changing(&self) -> io::Result<FileLock> {
        file_lock_within(&self.folder.join(".told.lock"), Duration::from_secs(3))
    }

    /// `act` on these off the async threads, as another may be changing them; none where it
    /// couldn't run.
    pub async fn apart<T: Send + 'static>(&self, act: impl FnOnce(&Self) -> T + Send + 'static) -> Option<T> {
        let notices = self.clone();
        tokio::task::spawn_blocking(move || act(&notices)).await.ok()
    }

    /// `tell`, off the async threads, for one that doesn't wait to hear whether it was kept.
    pub fn tell_apart(&self, notice: Notice) {
        let notices = self.clone();
        tokio::task::spawn_blocking(move || notices.tell(notice));
    }

    /// `notice` kept as told now (short and in plain words), with what's past its time let go;
    /// refused with why where `unless`, given what's kept, says so; none where it couldn't be kept.
    pub fn keep(
        &self,
        notice: Notice,
        by_agent: bool,
        unless: impl FnOnce(&[Told]) -> Option<String>,
    ) -> Option<Result<Told, String>> {
        let now = now();
        self.keep_at(notice, by_agent, now, unless)
    }

    /// Usage catch-up carries the maker's original time, not the time a
    /// resident received the notice. Never extend its visibility on replay.
    pub fn keep_at(
        &self,
        notice: Notice,
        by_agent: bool,
        at: i64,
        unless: impl FnOnce(&[Told]) -> Option<String>,
    ) -> Option<Result<Told, String>> {
        self.keep_as(new_id(), notice, by_agent, at, unless)
    }

    /// The same notice ID across a crash between saving the notice and
    /// marking the queue. A second conversation can join the same account wait.
    pub(crate) fn sign_in_wait(&self, notice: Notice, session: &str, since: u64) -> bool {
        use sha2::{Digest, Sha256};
        let key = Sha256::digest(format!("sign-in/{session}/{since}"));
        let id = format!("ntc_{}", kuvo_wire::keys::encode(&key[..12]));
        let provider = notice.data.get("signInWait").and_then(Value::as_str).map(str::to_owned);
        self.keep_as(id.clone(), notice, false, now(), |rows| {
            rows.iter().any(|row| row.id == id || provider.is_some() && sign_in_account(row) == provider.as_deref()).then(String::new)
        }).is_some()
    }

    fn keep_as(
        &self,
        id: String,
        mut notice: Notice,
        by_agent: bool,
        at: i64,
        unless: impl FnOnce(&[Told]) -> Option<String>,
    ) -> Option<Result<Told, String>> {
        let now = now();
        notice.mark_destination();
        notice.mark_analytics_kind();
        let entry = Told {
            id,
            at: at.min(now),
            notice: words::short_notice(notice),
            by: by_agent.then(|| "agent".to_owned()),
        };
        if !kept_still(&entry, now) {
            return None;
        }
        kuvo_store::files::create_private_dirs(&self.folder).ok()?;
        let _lock = self.changing().ok()?;
        let mut kept: Vec<Told> = self
            .read()
            .into_iter()
            .filter(|each| kept_still(each, now))
            .collect();
        if is_request(&entry)
            && let Some(before) = kept.iter().find(|before| {
                is_request(before)
                    && before.notice.data.get("request") == entry.notice.data.get("request")
                    && before.notice.data.get("requestSession").or_else(|| before.notice.data.get("session"))
                       == entry.notice.data.get("requestSession").or_else(|| entry.notice.data.get("session"))
            })
        {
            return Some(Ok(before.clone()));
        }
        if let Some(why) = unless(&kept) {
            return Some(Err(why));
        }
        kept.push(entry.clone());
        let mut transient = kept.iter().filter(|entry| !is_request(entry)).count().saturating_sub(MOST);
        kept.retain(|entry| {
            if !is_request(entry) && transient > 0 {
                transient -= 1;
                false
            } else { true }
        });
        let bytes = serde_json::to_vec(&kept).ok()?;
        let written = kuvo_store::files::write_secret(&self.folder.join("told.json"), &bytes);
        if let Err(error) = &written {
            kuvo_telemetry::classify::failed(kuvo_telemetry::catalog::Operation::Notification, kuvo_telemetry::classify::code(error));
        }
        written.ok()?;
        if let Some(told) = self.told.get() {
            told();
        }
        Some(Ok(entry))
    }

    /// The holder has confirmed that one request is no longer outstanding.
    /// Keep other requests, including ones whose notices arrived much earlier.
    pub(crate) fn retire_request(&self, session: &str, request: &str) {
        self.retain(|entry| !is_request(entry)
            || entry.notice.data.get("request").and_then(Value::as_str) != Some(request)
            || entry.notice.data.get("requestSession").or_else(|| entry.notice.data.get("session")).and_then(Value::as_str) != Some(session));
    }

    pub(crate) fn retire_sign_in_waits(&self, waiting: &std::collections::BTreeSet<String>) -> bool {
        if !self.folder.join("told.json").exists() { return true; }
        self.retain(|entry| sign_in_account(entry).is_none_or(|id| waiting.contains(id)))
    }

    fn retain(&self, keep: impl Fn(&Told) -> bool) -> bool {
        let Ok(_lock) = self.changing() else { return false; };
        let mut kept = self.read();
        let before = kept.len();
        kept.retain(keep);
        if kept.len() == before { return true; }
        let Ok(bytes) = serde_json::to_vec(&kept) else { return false; };
        if kuvo_store::files::write_secret(&self.folder.join("told.json"), &bytes).is_err() {
            return false;
        }
        if let Some(told) = self.told.get() { told(); }
        true
    }

    /// News of an event kept, unless a bot says it of its own accord past its limits
    /// (`notify::past_limit`); whether it was.
    pub fn hear(&self, heard: news::Heard) -> bool {
        let news::Heard { notice, unasked } = heard;
        let session = notice.thread.clone().unwrap_or_default();
        let past = |kept: &[Told]| {
            (unasked && notify::past_limit(kept, &session, now())).then(|| "It said enough by itself for now.".to_owned())
        };
        matches!(self.keep(notice, unasked, past), Some(Ok(_)))
    }

    /// `notice` kept as news; whether it was.
    pub fn tell(&self, notice: Notice) -> bool {
        matches!(self.keep(notice, false, |_| None), Some(Ok(_)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A box killed as it kept a notice leaves its lock: the next one's first notices are kept.
    #[test]
    fn a_lock_a_killed_box_left_loses_no_notice() {
        let home = tempfile::tempdir().unwrap();
        let folder = home.path().join("run/notices");
        std::fs::create_dir_all(folder.join("told.lock")).unwrap();
        std::fs::write(folder.join(".told.lock"), "").unwrap();
        assert!(Notices::new(home.path()).tell(Notice { category: "question".into(), ..Notice::default() }));
        assert_eq!(Notices::new(home.path()).read().len(), 1);
    }

    #[test]
    fn an_old_request_is_kept_until_its_holder_retires_it() {
        let home = tempfile::tempdir().unwrap();
        let notices = Notices::new(home.path());
        let notice = |id: &str| Notice { category: "question".into(), data: Map::from_iter([
            ("session".into(), json!("ses_scout")), ("request".into(), json!(id))
        ]), ..Notice::default() };
        let first = notices.keep_at(notice("one"), false, 1, |_| None).unwrap().unwrap();
        let again = notices.keep(notice("one"), false, |_| None).unwrap().unwrap();
        assert_eq!(first.id, again.id);
        let second = notices.keep_at(notice("two"), false, 1, |_| None).unwrap().unwrap();
        notices.retire_request("ses_scout", "one");
        assert_eq!(notices.read().iter().map(|entry| entry.id.as_str()).collect::<Vec<_>>(), vec![second.id.as_str()]);
    }
}
