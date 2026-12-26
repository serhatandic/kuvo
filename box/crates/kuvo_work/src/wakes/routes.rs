//! `kuvo/wakes` and `kuvo/wakes/<session>/…`: a conversation's wake-ups and watches, listed,
//! followed, added, held, cancelled and sent now, as the bar over a client's composer does.

use std::time::Duration;

use http::StatusCode;
use kuvo_protocol::routes::{
    get_kuvo_wakes as list, get_kuvo_wakes_events as list_events, get_kuvo_wakes_session as one,
    get_kuvo_wakes_session_events as one_events, post_kuvo_wakes_session as add, post_kuvo_wakes_session_allow as allow,
    post_kuvo_wakes_session_cancel as cancel, post_kuvo_wakes_session_now as now_route,
    post_kuvo_wakes_session_pause as pause, post_kuvo_wakes_session_watch as watch_route,
};
use kuvo_server::{Access, JsonLine, Refusal, Registry, RouteCall, RouteReply};
use serde::{Serialize, de::DeserializeOwned};
use kuvo_store::sqlite;
use serde_json::{Map, Value, json};

use super::{
    By, Wakes,
    changes::{Not, RESTORED},
    fire,
    listing::{Detail, Listing, every},
    places::Kept,
};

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

fn refusal(not: Not) -> Refusal {
    match not.words {
        None => empty(not.status),
        Some(words) if words == RESTORED => Refusal::json(
            StatusCode::CONFLICT,
            json!({
                "message": "Check whether this restored work already ran before retrying.",
                "confirmRestoreRetry": true,
            }),
        ),
        Some(words) => refused(not.status, words),
    }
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

impl Wakes {
    /// Every conversation here with wake-ups, watches or a pause: its own with either (bots' come
    /// with `kuvo/bots`), as `kuvo/wakes` lists them; or a bot's too and whole (`Detail::Whole`), what
    /// a client keeps of them, followed.
    fn sessions(&self, detail: Detail) -> Kept<Vec<Row>> {
        let (places, whole) = (self.places(), detail == Detail::Whole);
        let away = places.away();
        let mut rows = Vec::new();
        for (place, session) in places.all()? {
            if away.contains(&session) || !whole && place.session.is_none() {
                continue;
            }
            let listing = places.listing(&place.id, detail)?;
            if !listing.is_empty() || whole && listing.paused {
                rows.push(Row { session, next: listing.wakes.first().map(|wake| wake.due), watching: !listing.watches.is_empty(), listing });
            }
        }
        Ok(rows)
    }

    /// What `session` has, as a route answers with it.
    fn answer<R>(&self, session: &str) -> Result<RouteReply<R>, Refusal>
    where
        R: kuvo_protocol::JsonStatus<200>,
        <R as kuvo_protocol::JsonStatus<200>>::Body: DeserializeOwned,
    {
        let listing = self.listed(session).map_err(|error| refusal(error.into()))?;
        Ok(RouteReply::json::<200>(typed(worded(listing).0)?))
    }

    fn listed(&self, session: &str) -> Kept<Listing> {
        let places = self.places();
        places.place_of(session)?.map_or_else(|| Ok(Listing::default()), |place| places.listing(&place.id, Detail::Line))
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

impl Wakes {
    async fn post_add(
        &self,
        session: &str,
        given: Map<String, Value>,
        caller: &kuvo_server::Caller,
    ) -> Result<(), Refusal> {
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
        self.add_wake(session, due.floor() as i64, every.as_deref(), None, &note, || current(caller)).await.map(drop).map_err(refusal)
    }

    async fn post_watch(
        &self,
        session: &str,
        given: Map<String, Value>,
    ) -> Result<(), Refusal> {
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
        self.add_watch(session, &every, &check, None, &note, By::Other).await.map(drop).map_err(refusal)
    }

    async fn post_allow(&self, session: &str, given: Map<String, Value>, caller: &kuvo_server::Caller) -> Result<(), Refusal> {
        let (Some(watch), Some(check)) = (given.get("watch").and_then(Value::as_str), given.get("check").and_then(Value::as_str)) else {
            return Err(refused(StatusCode::BAD_REQUEST, "Send which watch (`watch`) and its check as it was shown (`check`)."));
        };
        self.allow_watch(session, watch, check, || current(caller)).await.map_err(refusal)
    }

    /// A conversation's wake-ups held, or let go, as its page does it.
    pub(crate) async fn pause(&self, session: &str, paused: bool) -> Result<(), (u16, String)> {
        let given = Map::from_iter([("paused".to_owned(), json!(paused))]);
        self.post_pause(session, given).await.map(drop).map_err(|refusal| {
            (refusal.status().as_u16(), "Its schedule can’t be changed right now. Try again, or change it on its page.".to_owned())
        })
    }

    async fn post_pause(&self, session: &str, given: Map<String, Value>) -> Result<(), Refusal> {
        // Held while it's archived and let go when it's back, as its archiving says: a hold of
        // your own stays through both.
        if let Some(archived) = given.get("archived").and_then(Value::as_bool) {
            let place = self.places().place_of(session).map_err(|error| refusal(error.into()))?;
            if place.is_some_and(|place| place.moving()) {
                return Err(refusal(Not::moving()));
            }
            self.hold_archived(session, archived).map_err(refusal)?;
            if archived
                && given.get("stop") != Some(&Value::Bool(false))
                && let Some(engine) = self.inner.engine.agents_wake_engine()
                && let Ok(Some(found)) = engine.session(session).await
                && found["metadata"]["kuvo.archived"] == Value::Bool(true)
            {
                engine.stop_if_waiting(session).await;
            }
            return Ok(());
        }
        let Some(paused) = given.get("paused").and_then(Value::as_bool) else {
            return Err(refused(
                StatusCode::BAD_REQUEST,
                "Send {\"paused\": true} or false.",
            ));
        };
        match self.hold(session, paused, given.get("confirmRestoreRetry") == Some(&Value::Bool(true))).await {
            // (It has none.)
            Err(Not { words: None, .. }) => Ok(()),
            done => done.map_err(refusal),
        }
    }

    async fn post_cancel(
        &self,
        session: &str,
        given: Map<String, Value>,
        caller: &kuvo_server::Caller,
    ) -> Result<(), Refusal> {
        for (field, watch) in [("wake", false), ("watch", true)] {
            if let Some(wanted) = given.get(field).and_then(Value::as_str)
                && self.cancel(session, wanted, !watch, watch, || current(caller)).await.map_err(refusal)?.is_some()
            {
                return Ok(());
            }
        }
        Err(empty(StatusCode::NOT_FOUND))
    }

    async fn post_now(&self, session: &str, given: Map<String, Value>, operation: Option<&str>) -> Result<(), Refusal> {
        let places = self.places();
        let unread = |error: sqlite::Error| refusal(error.into());
        let _turn = self.turn().await.map_err(refusal)?;
        let place = places.place_of(session).map_err(unread)?.ok_or_else(|| empty(StatusCode::NOT_FOUND))?;
        if place.moving() {
            return Err(refusal(Not::moving()));
        }
        if place.hold.as_deref() == Some(RESTORED) && given.get("confirmRestoreRetry") != Some(&Value::Bool(true)) {
            return Err(refusal(Not::now(RESTORED)));
        }
        let wanted = given.get("wake").and_then(Value::as_str).ok_or_else(|| empty(StatusCode::NOT_FOUND))?;
        let letters = wanted.split('-').nth(1).unwrap_or(wanted);
        let (wake, last) = places.database
            .read(|tables| Ok::<_, sqlite::Error>((tables.wake(&place.id, letters)?, tables.last_sent(&place.id, letters)?)))
            .map_err(unread)?;
        let Some(wake) = wake.filter(|wake| wanted == wake.name || wanted == letters) else {
            // (One sent already is asked for again where its answer was lost.)
            return if last.is_some_and(|last| last.name == wanted) { Ok(()) } else { Err(empty(StatusCode::NOT_FOUND)) };
        };
        let engine = self.inner.engine.agents_wake_engine().ok_or_else(|| {
            refused(
                StatusCode::SERVICE_UNAVAILABLE,
                "The coding agents are starting again. Try again in a moment.",
            )
        })?;
        let repeats = wake.repeat.as_deref().and_then(every).is_some();
        let one = |sending: Option<String>| sending.ok_or_else(|| empty(StatusCode::NOT_FOUND));
        let (key, recipient) = if repeats {
            let operation = match operation {
                Some(operation) => operation.to_owned(),
                None => engine.message_id().map_err(|error| refused(StatusCode::SERVICE_UNAVAILABLE, error.to_string()))?,
            };
            (format!("now:{}:{operation}", wake.name), session.to_owned())
        } else {
            (wake.name.clone(), one(fire::mark_sending(&places.database, &place.id, &wake, session).map_err(unread)?)?)
        };
        engine.deliver(&recipient, &key, &wake.note, wake.summary.as_deref()).await
            .map_err(|_| refused(StatusCode::SERVICE_UNAVAILABLE, "The wake-up couldn’t be sent."))?;
        if !repeats {
            fire::complete(&places.database, &place.id, &wake, key, recipient, None).map_err(|error| refused(StatusCode::CONFLICT,
                format!("The wake-up was sent, but its schedule couldn't be cleared: {error}")))?;
        }
        Ok(())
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

/// Whether whoever asked still may: a computer that was removed meanwhile may not.
fn current(caller: &kuvo_server::Caller) -> Result<(), Not> {
    match caller.pairing() {
        Some(pairing) if !pairing.is_current() => Err(Not { status: StatusCode::FORBIDDEN, words: Some(kuvo_peers::forward_ledger::REVOKED.into()) }),
        _ => Ok(()),
    }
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
    let waiting = rows("watches").filter(|watch| watch["waits"]["allow"].is_object()).count();
    kuvo_protocol::section_lines::wakes(
        &wakes.iter().map(|(due, summary)| (*due, summary.as_str())).collect::<Vec<_>>(),
        &watches.iter().map(String::as_str).collect::<Vec<_>>(),
        waiting,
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
            let sessions = tokio::task::spawn_blocking(move || wakes.sessions(Detail::Line)).await
                .map_err(|error| refused(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?
                .map_err(|error| refusal(error.into()))?;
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
                move |wakes| Ok(json!({ "sessions": wakes.sessions(Detail::Whole)? })),
            )))
        }
    });
    let here = wakes.clone();
    routes.register::<one::Spec, _, _>(Access::Any, move |call| {
        let wakes = here.clone();
        async move {
            let session = session_of(&call)?;
            wakes.answer(&session)
        }
    });
    let here = wakes.clone();
    routes.register::<one_events::Spec, _, _>(Access::Any, move |call| {
        let wakes = here.clone();
        async move {
            let session = session_of(&call)?;
            // (Where they can't be read, that's what's said, and it's asked again.)
            let (looked, of) = (wakes.clone(), session.clone());
            tokio::task::spawn_blocking(move || looked.listed(&of)).await
                .map_err(|error| refused(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?
                .map_err(|error| refusal(error.into()))?;
            Ok(RouteReply::ndjson::<200>(followed(
                wakes.clone(),
                call,
                move |wakes| Ok(json!(wakes.listed(&session)?)),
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
            wakes
                .post_add(&session, given(&call), &call.request.caller)
                .await?;
            wakes.answer(&session)
        }
    });
    let here = wakes.clone();
    routes.register::<watch_route::Spec, _, _>(Access::Any, move |call| {
        let wakes = here.clone();
        async move {
            let session = posted(&wakes, &call)?;
            wakes.post_watch(&session, given(&call)).await?;
            wakes.answer(&session)
        }
    });
    let here = wakes.clone();
    // (Only the person, in their app: an agent can't allow its own.)
    routes.register::<allow::Spec, _, _>(Access::DesktopOrPaired, move |call| {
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
            wakes.post_allow(&session, given(&call), &call.request.caller).await?;
            wakes.answer(&session)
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
            wakes.post_pause(&session, given(&call)).await?;
            wakes.answer(&session)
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
                .post_cancel(&session, given(&call), &call.request.caller)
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
    if wakes.places().away().contains(&session) {
        return Err(refusal(Not::moving()));
    }
    Ok(session)
}

/// A line now and whenever they change; none while they can't be read.
fn followed<R, T>(
    wakes: Wakes,
    call: RouteCall<T>,
    said: impl Fn(&Wakes) -> Kept<Value> + Send + Sync + 'static,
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
        let mut moves = kuvo_os::watch::FileSet::new(hub);
        bots.set_child_files(wakes.places().bots.clone(), ["session"]);
        moves.set_targets(Vec::new(), vec![(wakes.places().run.join("moves"), false)]);
        let mut previous: Option<Value> = None;
        loop {
            changes.borrow_and_update();
            let (looked, said) = (wakes.clone(), said.clone());
            let value = tokio::task::spawn_blocking(move || said(&looked).ok().map(worded)).await.map_err(std::io::Error::other)?;
            let deadline = match value {
                Some((value, deadline)) => {
                    if previous.as_ref() != Some(&value) {
                        let line = JsonLine::new(serde_json::from_value(value.clone())?)?;
                        previous = Some(value);
                        yield line;
                    }
                    deadline
                }
                None => Some(kuvo_store::now_ms() + 5_000),
            };
            tokio::select! {
                () = call.cancel.cancelled() => break,
                changed = changes.changed() => if changed.is_err() { break; },
                _ = bots.changed() => {},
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
