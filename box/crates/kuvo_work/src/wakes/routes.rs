//! `kuvo/wakes` and `kuvo/wakes/<session>/…`: a conversation's wake-ups and watches, listed,
//! followed, added, held, cancelled and sent now, as the bar over a client's composer does.

use std::{
    fs,
    path::{Path, PathBuf},
    time::Duration,
};

use http::StatusCode;
use kuvo_protocol::routes::{
    get_kuvo_wakes as list, get_kuvo_wakes_events as list_events, get_kuvo_wakes_session as one,
    get_kuvo_wakes_session_events as one_events, post_kuvo_wakes_session as add,
    post_kuvo_wakes_session_cancel as cancel, post_kuvo_wakes_session_now as now_route,
    post_kuvo_wakes_session_pause as pause, post_kuvo_wakes_session_watch as watch_route,
};
use kuvo_server::{Access, JsonLine, Refusal, Registry, RouteCall, RouteReply};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Map, Value, json};

use super::{
    Wakes, clock,
    fire, inbox,
    folder::{self, Detail, Listing, WAKE_LIMIT, WATCH_LIMIT, letters, names, text},
};

const MOVING: &str = "It’s moving to another computer. Try again once it’s there.";

fn typed<T: DeserializeOwned>(value: impl Serialize) -> Result<T, Refusal> {
    serde_json::to_value(value)
        .and_then(serde_json::from_value)
        .map_err(|error| Refusal::new(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))
}

fn empty(status: StatusCode) -> Refusal {
    Refusal::json(status, json!({}))
}

fn refused(status: StatusCode, message: impl Into<String>) -> Refusal {
    Refusal::new(status, message)
}

/// A session's line in `kuvo/wakes`: its soonest wake-up, whether it watches, and the rest whole.
#[derive(Serialize)]
struct Row {
    session: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    next: Option<f64>,
    watching: bool,
    #[serde(flatten)]
    listing: Listing,
}

impl Row {
    fn of(session: String, listing: Listing) -> Self {
        Self {
            session,
            next: listing.wakes.first().map(|wake| wake.due),
            watching: !listing.watches.is_empty(),
            listing,
        }
    }
}

impl Wakes {
    /// Every conversation here with wake-ups or watches of its own (bots' come with
    /// `kuvo/bots`), as `kuvo/wakes` lists them.
    fn sessions(&self) -> Vec<Row> {
        let roots = self.roots();
        let away = roots.away();
        let deleting = crate::bots::deleting_sessions(&roots.run);
        names(&roots.sessions)
            .into_iter()
            .filter(|name| !deleting.contains(name))
            .filter_map(|name| {
                let folder = roots.sessions.join(name);
                let session = text(&folder.join("session")).trim().to_owned();
                if session.is_empty() || away.contains(&session) {
                    return None;
                }
                let listing = folder::read(&folder, Detail::Line);
                (!listing.wakes.is_empty() || !listing.watches.is_empty())
                    .then(|| Row::of(session, listing))
            })
            .collect()
    }

    /// Every conversation here with wake-ups, watches or a pause, a bot's or its own, whole: what
    /// a client keeps of them, followed.
    fn everything(&self) -> Vec<Row> {
        let roots = self.roots();
        let away = roots.away();
        roots
            .folders()
            .filter_map(|(_, folder)| {
                let session = text(&folder.join("session")).trim().to_owned();
                if session.is_empty() || away.contains(&session) {
                    return None;
                }
                let listing = folder::read(&folder, Detail::Whole);
                (!listing.wakes.is_empty() || !listing.watches.is_empty() || listing.paused)
                    .then(|| Row::of(session, listing))
            })
            .collect()
    }

    fn listed(&self, session: &str) -> Listing {
        self.roots()
            .folder_of(session)
            .map(|folder| folder::read(&folder, Detail::Line))
            .unwrap_or_default()
    }
}

fn session_of<T>(call: &RouteCall<T>) -> Result<String, Refusal> {
    let raw = call.param("session").unwrap_or_default();
    percent_encoding::percent_decode_str(raw)
        .decode_utf8()
        .map(|session| session.into_owned())
        .map_err(|_| refused(StatusCode::NOT_FOUND, "No such session."))
}

/// What a client sent, each field checked as it's read; nothing for what isn't JSON.
fn given<T>(call: &RouteCall<T>) -> Map<String, Value> {
    serde_json::from_slice::<Value>(&call.request.body)
        .ok()
        .and_then(|value| match value {
            Value::Object(map) => Some(map),
            _ => None,
        })
        .unwrap_or_default()
}

fn trimmed(given: &Map<String, Value>, field: &str) -> String {
    given
        .get(field)
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default()
        .to_owned()
}

/// A value as JavaScript's `Number` reads it, for `due`.
fn number(value: Option<&Value>) -> f64 {
    match value {
        None => f64::NAN,
        Some(Value::Null) => 0.0,
        Some(Value::Bool(flag)) => f64::from(u8::from(*flag)),
        Some(Value::Number(number)) => number.as_f64().unwrap_or(f64::NAN),
        Some(Value::String(text)) if text.trim().is_empty() => 0.0,
        Some(Value::String(text)) => text.trim().parse().unwrap_or(f64::NAN),
        Some(_) => f64::NAN,
    }
}

/// A value as JavaScript's `String` writes it, for `every`.
fn string(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Number(number) => number.to_string(),
        Value::Bool(flag) => flag.to_string(),
        _ => "[object Object]".into(),
    }
}

pub(super) fn random_letters(folder: &Path) -> std::io::Result<String> {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
    for _ in 0..32 {
        let mut bytes = [0; 6];
        getrandom::fill(&mut bytes).map_err(std::io::Error::other)?;
        let key: String = bytes.into_iter().map(|byte| char::from(ALPHABET[usize::from(byte) % ALPHABET.len()])).collect();
        if inbox::find_key(folder, &key, false)?.is_none()
            && inbox::find_key(folder, &key, true)?.is_none()
            && !folder.join(".occurrences").join(&key).try_exists()?
        {
            return Ok(key);
        }
    }
    Err(std::io::Error::other("Couldn't allocate a wake-up ID"))
}

/// Something `kuvo-wake` would refuse, in its words (a client shows them).
#[derive(Debug)]
pub(crate) struct Said(pub(crate) String);

impl Wakes {
    /// A conversation's folder for its first wake-up or watch, made as `kuvo-wake` makes one:
    /// its session, its folder, whether the coding agents run it, and held while it's archived.
    /// None when it isn't a conversation here.
    pub(crate) async fn folder_for(&self, session: &str) -> Option<PathBuf> {
        if !folder::session_id(session) {
            return None;
        }
        let agents = self.inner.engine.agents_wake_engine()?;
        let found = agents.session(session).await.ok().flatten()?;
        let folder = self.roots().sessions.join(session);
        let home = self.roots().sessions.parent()?;
        let directory = found["location"]["directory"]
            .as_str()
            .or(found["directory"].as_str())
            .unwrap_or_default();
        kuvo_store::files::write_atomic_through(&folder.join("directory"), directory.as_bytes(), home).ok()?;
        // (Every conversation's is the coding agents': said so for a box rolled back to one that
        // reads it.)
        kuvo_store::files::write_atomic_through(&folder.join("via"), b"bridge", home).ok()?;
        if found["metadata"]["kuvo.archived"] == Value::Bool(true) {
            kuvo_store::files::write_atomic_through(&folder.join("paused"), b"archived", home).ok()?;
        }
        // A session file is how readers discover this folder. Publish it last.
        kuvo_store::files::write_atomic_through(&folder.join("session"), session.as_bytes(), home).ok()?;
        Some(folder)
    }

    /// A wake-up added as `kuvo-wake add` adds one: on the folder's clock, a weekday one moved to
    /// the next weekday at the same time.
    /// Its name (`<due>-<letters>[-<repeat>]`); `summary`, what its card shows.
    pub(crate) fn add_wake(
        folder: &Path,
        due: i64,
        every: Option<&str>,
        summary: Option<&str>,
        note: &str,
    ) -> Result<String, Said> {
        let letters = random_letters(folder).map_err(|_| Said(format!("Couldn't keep it in {}.", folder.display())))?;
        Self::add_wake_as(folder, due, every, summary, note, &letters)
    }

    /// The same, under the letters given.
    pub(crate) fn add_wake_as(
        folder: &Path,
        due: i64,
        every: Option<&str>,
        summary: Option<&str>,
        note: &str,
        letters: &str,
    ) -> Result<String, Said> {
        let kept_in = || Said(format!("Couldn't keep it in {}.", folder.display()));
        if let Some(every) = every
            && !clock::repeats(every)
        {
            return Err(Said(format!(
                "Couldn't read the repeat \"{every}\". Use 30m, 2h, 1d, 1w (at least 5m), or weekdays."
            )));
        }
        let every = every.map(|every| every.split('@').next().unwrap_or_default());
        let zone = clock::zone_of(folder);
        let due = if every == Some("weekdays") {
            clock::next_weekday(&zone, due)
        } else {
            due
        };
        if due <= fire::now() + 30 {
            return Err(Said(
                "That's not in the future. Wake-ups are for later; do it now instead.".into(),
            ));
        }
        let waiting = names(&folder.join("wakes")).len() + names(&folder.join("inbox/wakes")).len();
        if waiting >= WAKE_LIMIT {
            return Err(Said(
                "You already have 50 wake-ups waiting. Cancel some first.".into(),
            ));
        }
        let repeat = every.map(|every| clock::kept(&zone, due, every));
        let name = match &repeat {
            Some(repeat) => format!("{due}-{letters}-{repeat}"),
            None => format!("{due}-{letters}"),
        };
        let wakes = folder.join("wakes");
        if let Some(summary) = summary {
            let summaries = folder.join("summaries");
            kuvo_store::files::write_atomic_through(&summaries.join(letters), summary.as_bytes(), folder)
                .map_err(|_| kept_in())?;
        }
        // An error after publication may still leave a visible occurrence;
        // retain its summary rather than erasing a possibly referenced file.
        kuvo_store::files::write_new(&wakes.join(&name), note.as_bytes()).map_err(|_| kept_in())?;
        kuvo_store::files::sync_folder_through(&wakes, folder).map_err(|_| kept_in())?;
        kuvo_telemetry::record(kuvo_telemetry::catalog::FeatureUsed { feature: Some(kuvo_telemetry::catalog::Feature::WakeUpScheduled) });
        Ok(name)
    }

    /// A watch made as `kuvo-wake watch` makes one.
    /// Its letters.
    pub(crate) fn add_watch(
        folder: &Path,
        every: &str,
        check: &str,
        summary: Option<&str>,
        note: &str,
    ) -> Result<String, Said> {
        if !period(every) {
            return Err(Said(format!(
                "Couldn't read how often, \"{every}\". Use 5m or more, 2h or 1d."
            )));
        }
        let count =
            names(&folder.join("watches")).len() + names(&folder.join("inbox/watches")).len();
        if count >= WATCH_LIMIT {
            return Err(Said(
                "You already have 20 watches. Cancel some first.".into(),
            ));
        }
        let letters = random_letters(folder).map_err(|error| Said(error.to_string()))?;
        let fresh = folder.join(format!(".new-{letters}"));
        let made = (|| {
            fs::create_dir_all(&fresh)?;
            kuvo_store::files::write_atomic(&fresh.join("every"), every.as_bytes())?;
            kuvo_store::files::write_atomic(&fresh.join("check"), check.as_bytes())?;
            kuvo_store::files::write_atomic(&fresh.join("note"), note.as_bytes())?;
            kuvo_store::files::write_atomic(&fresh.join("next"), fire::now().to_string().as_bytes())?;
            if let Some(summary) = summary {
                kuvo_store::files::write_atomic(&fresh.join("summary"), summary.as_bytes())?;
            }
            fs::create_dir_all(folder.join("watches"))?;
            kuvo_store::files::sync_tree(&fresh, folder)?;
            kuvo_store::files::replace_synced(&fresh, &folder.join("watches").join(&letters))?;
            kuvo_store::files::sync_folder_through(&folder.join("watches"), folder)
        })();
        made.map_err(|_| {
            let _ = fs::remove_dir_all(&fresh);
            Said(format!("Couldn't keep it in {}.", folder.display()))
        })?;
        kuvo_telemetry::record(kuvo_telemetry::catalog::FeatureUsed { feature: Some(kuvo_telemetry::catalog::Feature::WatchScheduled) });
        Ok(letters)
    }

    async fn existing_or_new(&self, session: &str) -> Result<PathBuf, Refusal> {
        match self.roots().folder_of(session) {
            Some(folder) => Ok(folder),
            None => self
                .folder_for(session)
                .await
                .ok_or_else(|| empty(StatusCode::NOT_FOUND)),
        }
    }

    async fn post_add(
        &self,
        session: &str,
        given: Map<String, Value>,
        caller: &kuvo_server::Caller,
    ) -> Result<Listing, Refusal> {
        let due = number(given.get("due"));
        let note = trimmed(&given, "note");
        let every = given
            .get("every")
            .filter(|every| !every.is_null())
            .map(string);
        if !due.is_finite() || note.is_empty() {
            return Err(refused(
                StatusCode::BAD_REQUEST,
                "Send when it comes (`due`, seconds since 1970) and what it says (`note`).",
            ));
        }
        if every.as_deref().is_some_and(|every| !repeat_word(every)) {
            return Err(refused(
                StatusCode::BAD_REQUEST,
                "That isn’t a repeat: 30m, 2h, 1d, 1w or weekdays.",
            ));
        }
        if due < fire::now() as f64 + 60.0 {
            return Err(refused(
                StatusCode::BAD_REQUEST,
                "Pick a time at least a minute from now.",
            ));
        }
        let _guard = self.roots().scheduling(session).await.map_err(schedule_refusal)?;
        let folder = self.existing_or_new(session).await?;
        if caller
            .pairing()
            .is_some_and(|pairing| !pairing.is_current())
        {
            return Err(refused(
                StatusCode::FORBIDDEN,
                kuvo_peers::forward_ledger::REVOKED,
            ));
        }
        if folder::moving(&folder) || self.roots().away().contains(session) {
            return Err(refused(StatusCode::CONFLICT, MOVING));
        }
        if folder::read(&folder, Detail::Line).wakes.len() >= WAKE_LIMIT {
            return Err(refused(
                StatusCode::CONFLICT,
                format!("There are {WAKE_LIMIT} wake-ups waiting already. Cancel some first."),
            ));
        }
        Self::add_wake(&folder, due.floor() as i64, every.as_deref(), None, &note)
            .map(drop)
            .map_err(|Said(words)| refused(StatusCode::BAD_REQUEST, words))?;
        self.changed();
        Ok(folder::read(&folder, Detail::Line))
    }

    async fn post_watch(
        &self,
        session: &str,
        given: Map<String, Value>,
    ) -> Result<Listing, Refusal> {
        let (every, check, note) = (
            trimmed(&given, "every"),
            trimmed(&given, "check"),
            trimmed(&given, "note"),
        );
        if every.is_empty() || check.is_empty() || note.is_empty() {
            return Err(refused(
                StatusCode::BAD_REQUEST,
                "Send how often (`every`, like 5m, 2h or 1d), the check to run (`check`) and what to do when it changes (`note`).",
            ));
        }
        let _guard = self.roots().scheduling(session).await.map_err(schedule_refusal)?;
        let folder = self.existing_or_new(session).await?;
        if folder::moving(&folder) {
            return Err(refused(StatusCode::CONFLICT, MOVING));
        }
        Self::add_watch(&folder, &every, &check, None, &note)
            .map_err(|Said(words)| refused(StatusCode::BAD_REQUEST, words))?;
        self.changed();
        Ok(folder::read(&folder, Detail::Line))
    }

    /// A conversation's wake-ups held, or let go, as its page does it.
    pub(crate) async fn pause(&self, session: &str, paused: bool) -> Result<(), (u16, String)> {
        let given = Map::from_iter([("paused".to_owned(), json!(paused))]);
        self.post_pause(session, given).await.map(drop).map_err(|refusal| {
            (refusal.status().as_u16(), "Its schedule can’t be changed right now. Try again, or change it on its page.".to_owned())
        })
    }

    async fn post_pause(&self, session: &str, given: Map<String, Value>) -> Result<Value, Refusal> {
        let folder = self.roots().folder_of(session);
        // Held while it's archived and let go when it's back, as its archiving says: a hold of
        // your own stays through both.
        if let Some(archived) = given.get("archived").and_then(Value::as_bool) {
            if folder.as_deref().is_some_and(folder::moving) {
                return Err(refused(StatusCode::CONFLICT, MOVING));
            }
            self.hold_archived(session, archived).map_err(save_refusal)?;
            if archived
                && given.get("stop") != Some(&Value::Bool(false))
                && let Some(engine) = self.inner.engine.agents_wake_engine()
                && let Ok(Some(found)) = engine.session(session).await
                && found["metadata"]["kuvo.archived"] == Value::Bool(true)
            {
                engine.stop_if_waiting(session).await;
            }
            self.changed();
            return Ok(json!(self.listed(session)));
        }
        let Some(paused) = given.get("paused").and_then(Value::as_bool) else {
            return Err(refused(
                StatusCode::BAD_REQUEST,
                "Send {\"paused\": true} or false.",
            ));
        };
        let Some(folder) = folder else {
            return Ok(json!(Listing::default()));
        };
        if folder::moving(&folder) {
            return Err(refused(StatusCode::CONFLICT, MOVING));
        }
        if !paused && restore_review(&folder, &given) {
            return Err(restore_refusal());
        }
        let hold = folder.join("paused");
        if paused {
            kuvo_store::files::write_atomic(&hold, b"paused").map_err(save_refusal)?;
        } else if folder::hold_for_change(&folder).map_err(save_refusal)?.as_deref() != Some("archived") {
            kuvo_store::files::remove_file_synced(&hold).map_err(save_refusal)?;
        }
        self.changed();
        Ok(json!(folder::read(&folder, Detail::Line)))
    }

    /// A conversation archived (or brought back) elsewhere: its wake-ups wait while it's archived
    /// and come back with it. A hold of your own stays; a move's becomes archiving's.
    fn hold_archived(&self, session: &str, archived: bool) -> std::io::Result<()> {
        folder::hold_archived(&self.roots().sessions, session, archived)
    }

    async fn post_cancel(
        &self,
        session: &str,
        given: Map<String, Value>,
        deadline: Duration,
        caller: &kuvo_server::Caller,
    ) -> Result<(), Refusal> {
        let folder = self
            .roots()
            .folder_of(session)
            .ok_or_else(|| empty(StatusCode::NOT_FOUND))?;
        if folder::moving(&folder) {
            return Err(refused(StatusCode::CONFLICT, MOVING));
        }
        let _firing = fire::lock(&folder, ".firing", deadline).await.map_err(|_| {
            refused(StatusCode::CONFLICT, "A wake-up is being sent. Try canceling again in a moment.")
        })?;
        let _watching = fire::lock(&folder, ".watching", deadline).await.map_err(|_| {
            refused(StatusCode::CONFLICT, "A watch is being checked. Try canceling again in a moment.")
        })?;
        if caller.pairing().is_some_and(|pairing| !pairing.is_current()) {
            return Err(refused(StatusCode::FORBIDDEN, kuvo_peers::forward_ledger::REVOKED));
        }
        if folder::moving(&folder) || self.roots().away().contains(session) {
            return Err(refused(StatusCode::CONFLICT, MOVING));
        }
        for (field, watches) in [("wake", false), ("watch", true)] {
            if let Some(wanted) = given.get(field).and_then(Value::as_str)
                && let Some(key) = inbox::find_key(&folder, wanted, watches).map_err(save_refusal)?
            {
                inbox::cancel(&folder, &key).map_err(save_refusal)?;
                self.changed();
                return Ok(());
            }
        }
        Err(empty(StatusCode::NOT_FOUND))
    }

    async fn post_now(&self, session: &str, given: Map<String, Value>, operation: Option<&str>) -> Result<(), Refusal> {
        let folder = self
            .roots()
            .folder_of(session)
            .ok_or_else(|| empty(StatusCode::NOT_FOUND))?;
        if folder::moving(&folder) {
            return Err(refused(StatusCode::CONFLICT, MOVING));
        }
        if restore_review(&folder, &given) {
            return Err(restore_refusal());
        }
        let _firing = fire::lock(&folder, ".firing", Duration::from_secs(2)).await.map_err(|_| {
            refused(StatusCode::CONFLICT, "A wake-up is being sent. Try again in a moment.")
        })?;
        if folder::moving(&folder) || self.roots().away().contains(session) {
            return Err(refused(StatusCode::CONFLICT, MOVING));
        }
        if self.roots().folder_of(session).as_ref() != Some(&folder) {
            return Err(empty(StatusCode::NOT_FOUND));
        }
        let wanted = given.get("wake").and_then(Value::as_str);
        let listing = folder::read(&folder, Detail::Line);
        let wake = wanted.and_then(|wanted| listing.wakes.into_iter()
            .find(|wake| wake.id == wanted || wake.letters == wanted));
        let Some(wake) = wake else {
            if let Some(wanted) = wanted.and_then(folder::WakeName::parse)
                && fire::completed(&folder, &wanted).map_err(save_refusal)?
            {
                return Ok(());
            }
            return Err(empty(StatusCode::NOT_FOUND));
        };
        let occurrence = folder::WakeName::parse(&wake.id).ok_or_else(|| empty(StatusCode::NOT_FOUND))?;
        if letters(&wake.letters) && inbox::cancel_requested(&folder, &wake.letters).map_err(save_refusal)? {
            return Err(empty(StatusCode::NOT_FOUND));
        }
        // The whole note, as its time would send it, not the line it's listed by.
        let Some(note) = kuvo_store::files::text_of(&folder.join("wakes").join(&wake.id)) else {
            return Err(empty(StatusCode::NOT_FOUND));
        };
        let engine = self.inner.engine.agents_wake_engine().ok_or_else(|| {
            refused(
                StatusCode::SERVICE_UNAVAILABLE,
                "The coding agents are starting again. Try again in a moment.",
            )
        })?;
        let key = if wake.every.is_some() {
            let operation = match operation {
                Some(operation) => operation.to_owned(),
                None => engine.message_id().map_err(|error| refused(StatusCode::SERVICE_UNAVAILABLE, error.to_string()))?,
            };
            format!("now:{}:{operation}", wake.id)
        } else { wake.id.clone() };
        let recipient = if wake.every.is_none() {
            fire::delivery_session(&folder, &occurrence, session).map_err(save_refusal)?
        } else { session.to_owned() };
        let summary = if letters(&wake.letters) {
            text(&folder.join("summaries").join(&wake.letters))
                .trim()
                .to_owned()
        } else {
            String::new()
        };
        engine
            .deliver(
                &recipient,
                &key,
                &note,
                Some(summary.as_str()).filter(|summary| !summary.is_empty()),
            )
            .await
            .map_err(|_| {
                refused(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "The wake-up couldn’t be sent.",
                )
            })?;
        if wake.every.is_none() {
            fire::complete(&folder, &occurrence, None, None, Some(recipient)).map_err(|error| refused(StatusCode::CONFLICT,
                format!("The wake-up was sent, but its schedule couldn't be cleared: {error}")))?;
        }
        self.changed();
        Ok(())
    }
}

fn restore_review(folder: &Path, given: &Map<String, Value>) -> bool {
    folder::hold(folder).as_deref() == Some("restore-review")
        && given.get("confirmRestoreRetry") != Some(&Value::Bool(true))
}

fn restore_refusal() -> Refusal {
    Refusal::json(
        StatusCode::CONFLICT,
        json!({
            "message": "Check whether this restored work already ran before retrying.",
            "confirmRestoreRetry": true,
        }),
    )
}

/// Whether a watch's interval reads: 5m or more, 2h, 1d.
pub(crate) fn period(every: &str) -> bool {
    every.is_ascii() && every.len() > 1 && {
        let (count, unit) = every.split_at(every.len() - 1);
        !count.starts_with('0')
            && count.len() <= 6
            && count.bytes().all(|b| b.is_ascii_digit())
            && match (unit, count.parse::<u32>()) {
                ("m", Ok(count)) => count >= 5,
                ("h" | "d", Ok(count)) => count >= 1,
                _ => false,
            }
    }
}

/// Whether a client's repeat reads as one (`kuvo-wake` checks it further).
fn repeat_word(every: &str) -> bool {
    every == "weekdays"
        || every.len() >= 2
            && every.len() <= 7
            && every.as_bytes()[0] != b'0'
            && every[..every.len() - 1].bytes().all(|b| b.is_ascii_digit())
            && matches!(every.as_bytes()[every.len() - 1], b'm' | b'h' | b'd' | b'w')
}

fn schedule_refusal(error: std::io::Error) -> Refusal {
    match error.kind() {
        std::io::ErrorKind::NotFound | std::io::ErrorKind::InvalidInput => empty(StatusCode::NOT_FOUND),
        _ => save_refusal(error),
    }
}

fn save_refusal(error: std::io::Error) -> Refusal {
    refused(StatusCode::SERVICE_UNAVAILABLE, format!("Couldn't keep the wake-up change: {error}"))
}

fn word_schedule(value: &mut Value, now: f64) -> Option<i64> {
    use kuvo_protocol::display_words::{Direction, TimestampUnit, time_fields};
    let mut next = time_fields(value, "next", TimestampUnit::Seconds, now, Direction::Future);
    for (key, raw) in [("wakes", "due"), ("watches", "next")] {
        for row in value.get_mut(key).and_then(Value::as_array_mut).into_iter().flatten() {
            next = next.into_iter().chain(time_fields(row, raw, TimestampUnit::Seconds, now, Direction::Future)).min();
        }
    }
    if value.get("wakes").is_some() {
        let (line, changes_at) = line(value, now);
        value["line"] = json!(line);
        next = next.into_iter().chain(changes_at).min();
    }
    next
}

/// Its Wake-ups on one line, what comes next first.
fn line(listing: &Value, now: f64) -> kuvo_protocol::section_lines::Said {
    let rows = |key: &str| listing[key].as_array().into_iter().flatten();
    let summary = |row: &'_ Value| row["summary"].as_str().unwrap_or("Wake-up").to_owned();
    let wakes: Vec<(f64, String)> = rows("wakes")
        .filter_map(|wake| Some((wake["due"].as_f64()? * 1000., summary(wake))))
        .collect();
    let watches: Vec<String> = rows("watches").map(summary).collect();
    kuvo_protocol::section_lines::wakes(
        &wakes.iter().map(|(due, summary)| (*due, summary.as_str())).collect::<Vec<_>>(),
        &watches.iter().map(String::as_str).collect::<Vec<_>>(),
        listing["paused"] == json!(true),
        now,
    )
}

fn worded(value: impl Serialize) -> (Value, Option<i64>) {
    let mut value = json!(value);
    let now = kuvo_store::now_ms() as f64;
    let next = if let Some(rows) = value.get_mut("sessions").and_then(Value::as_array_mut) {
        rows.iter_mut().filter_map(|row| word_schedule(row, now)).min()
    } else {
        word_schedule(&mut value, now)
    };
    (value, next)
}

pub(super) fn register(wakes: Wakes, routes: &mut Registry) {
    let here = wakes.clone();
    routes.register::<list::Spec, _, _>(Access::Any, move |_| {
        let wakes = here.clone();
        async move {
            let sessions = tokio::task::spawn_blocking(move || wakes.sessions())
                .await
                .unwrap_or_default();
            Ok(RouteReply::json::<200>(typed(
                worded(json!({ "sessions": sessions })).0,
            )?))
        }
    });
    let here = wakes.clone();
    routes.register::<list_events::Spec, _, _>(Access::Any, move |call| {
        let wakes = here.clone();
        async move {
            Ok(RouteReply::ndjson::<200>(followed(
                wakes.clone(),
                call,
                move |wakes| json!({ "sessions": wakes.everything() }),
            )))
        }
    });
    let here = wakes.clone();
    routes.register::<one::Spec, _, _>(Access::Any, move |call| {
        let wakes = here.clone();
        async move {
            let session = session_of(&call)?;
            Ok(RouteReply::json::<200>(typed(worded(wakes.listed(&session)).0)?))
        }
    });
    let here = wakes.clone();
    routes.register::<one_events::Spec, _, _>(Access::Any, move |call| {
        let wakes = here.clone();
        async move {
            let session = session_of(&call)?;
            Ok(RouteReply::ndjson::<200>(followed(
                wakes.clone(),
                call,
                move |wakes| json!(wakes.listed(&session)),
            )))
        }
    });
    let here = wakes.clone();
    routes.register::<add::Spec, _, _>(Access::Any, move |call| {
        let wakes = here.clone();
        async move {
            let session = session_of(&call)?;
            if let Some(reply) = wakes
                .inner
                .engine
                .forward_session_write(&session, &call)
                .await?
            {
                return Ok(reply);
            }
            let session = posted(&wakes, &call)?;
            let listing = wakes
                .post_add(&session, given(&call), &call.request.caller)
                .await?;
            Ok(RouteReply::json::<200>(typed(worded(listing).0)?))
        }
    });
    let here = wakes.clone();
    routes.register::<watch_route::Spec, _, _>(Access::Any, move |call| {
        let wakes = here.clone();
        async move {
            let session = posted(&wakes, &call)?;
            let listing = wakes.post_watch(&session, given(&call)).await?;
            Ok(RouteReply::json::<200>(typed(worded(listing).0)?))
        }
    });
    let here = wakes.clone();
    // (An agent pauses a bot with `bot_change`, which keeps how to undo it.)
    routes.register::<pause::Spec, _, _>(Access::DesktopOrPaired, move |call| {
        let wakes = here.clone();
        async move {
            let session = session_of(&call)?;
            if let Some(reply) = wakes
                .inner
                .engine
                .forward_session_write(&session, &call)
                .await?
            {
                return Ok(reply);
            }
            let session = posted(&wakes, &call)?;
            let listing = wakes.post_pause(&session, given(&call)).await?;
            Ok(RouteReply::json::<200>(typed(worded(listing).0)?))
        }
    });
    let here = wakes.clone();
    routes.register::<cancel::Spec, _, _>(Access::Any, move |call| {
        let wakes = here.clone();
        async move {
            let session = session_of(&call)?;
            if let Some(reply) = wakes
                .inner
                .engine
                .forward_session_write(&session, &call)
                .await?
            {
                return Ok(reply);
            }
            let session = posted(&wakes, &call)?;
            wakes
                .post_cancel(
                    &session,
                    given(&call),
                    Duration::from_secs(2),
                    &call.request.caller,
                )
                .await?;
            Ok(RouteReply::json::<200>(typed(json!({}))?))
        }
    });
    let here = wakes;
    routes.register::<now_route::Spec, _, _>(Access::Any, move |call| {
        let wakes = here.clone();
        async move {
            let session = posted(&wakes, &call)?;
            let operation = call.request.headers.get("x-kuvo-operation").and_then(|value| value.to_str().ok());
            wakes.post_now(&session, given(&call), operation).await?;
            Ok(RouteReply::json::<200>(typed(json!({}))?))
        }
    });
}

/// A session that's posted to: refused while it's on its way to another computer.
fn posted<T>(wakes: &Wakes, call: &RouteCall<T>) -> Result<String, Refusal> {
    let session = session_of(call)?;
    if wakes.roots().away().contains(&session) {
        return Err(refused(StatusCode::CONFLICT, MOVING));
    }
    Ok(session)
}

/// A line now and whenever the files or resident wake-up state change.
fn followed<R, T>(
    wakes: Wakes,
    call: RouteCall<T>,
    said: impl Fn(&Wakes) -> Value + Send + Sync + 'static,
) -> impl futures_core::Stream<Item = std::io::Result<JsonLine<R, 200>>> + Send + 'static
where
    R: kuvo_protocol::JsonStatus<200> + 'static,
    <R as kuvo_protocol::JsonStatus<200>>::Body: DeserializeOwned + Send,
    T: Send + 'static,
{
    let said = std::sync::Arc::new(said);
    async_stream::try_stream! {
        let mut changes = wakes.changes();
        let hub = kuvo_os::watch::WatchHub::default();
        let mut bots = kuvo_os::watch::FileSet::new(hub.clone());
        let mut sessions = kuvo_os::watch::FileSet::new(hub.clone());
        let mut moves = kuvo_os::watch::FileSet::new(hub);
        let names = ["session", "paused", "wakes", "watches", "summaries"];
        bots.set_child_files(wakes.roots().bots.clone(), names);
        sessions.set_child_files(wakes.roots().sessions.clone(), names);
        moves.set_targets(Vec::new(), vec![(wakes.roots().run.join("moves"), false)]);
        let mut previous: Option<Value> = None;
        loop {
            changes.borrow_and_update();
            let (looked, said) = (wakes.clone(), said.clone());
            let (value, deadline) = tokio::task::spawn_blocking(move || worded(said(&looked))).await.map_err(std::io::Error::other)?;
            if previous.as_ref() != Some(&value) {
                let line = JsonLine::new(serde_json::from_value(value.clone())?)?;
                previous = Some(value);
                yield line;
            }
            tokio::select! {
                () = call.cancel.cancelled() => break,
                changed = changes.changed() => if changed.is_err() { break; },
                _ = bots.changed() => {},
                _ = sessions.changed() => {},
                _ = moves.changed() => {},
                () = async {
                    match deadline {
                        Some(at) => kuvo_os::timer_fires::sleep(kuvo_os::timer_fires::Timer::WakesFollow, Duration::from_millis(at.saturating_sub(kuvo_store::now_ms()).max(1) as u64)).await,
                        None => std::future::pending().await,
                    }
                } => {},
            }
        }
    }
}
