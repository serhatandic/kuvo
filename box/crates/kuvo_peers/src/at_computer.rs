//! Whether the person is at one of their computers. Each computer's app says when that changes on
//! it, each box passes it on to the setup's others, and each combines what it has: here, away
//! since, or not known. Only the state and its time go between the person's own computers, only
//! when it changes and once as two of them connect. Never which app is used, what for or where.

use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard},
    time::Duration,
};

use http::StatusCode;
use kuvo_os::timer_fires::{self, Timer};
use kuvo_protocol::routes::{get_kuvo_at_computer_app_events as app_events, post_kuvo_at_computer_app as app_says};
use kuvo_server::{Access, JsonLine, Refusal, Registry, RouteReply};
use kuvo_store::at_computer::Presence;
use kuvo_wire::{keys::encode, mail::Envelope};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use tokio::sync::watch;

use crate::{
    directory::ComputerKey,
    kept,
    reach::Millis,
    relay::{RelayEvent, RelayHandle},
    setup_lists::{Reader, View},
};

/// A computer that says whether the person is at it, and reads what others say.
pub const FEATURE: &str = "person.at-computer";
/// The one peer-mail field.
const FIELD: &str = "atComputer";
const FILE: &str = "at-computer.json";
/// Nobody counts as being at a computer this long after its last input.
pub const IDLE_AFTER: Millis = 5 * 60_000;
/// A connection that drops for less than this changes nothing.
const GRACE: Millis = 60_000;
/// How long the last word from before the box started stands until the app is back.
const APP_BACK: Millis = 2 * 60_000;
/// How long a computer that went quiet while the person was at it keeps the answer unknown.
const LOST_FOR: Millis = 24 * 3_600_000;
/// The most an app going to sleep waits for the others to be sent its word.
const TELL_WITHIN: Duration = Duration::from_millis(1_500);

/// What one computer last said.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "state", rename_all = "camelCase")]
enum Word {
    Here,
    Away {
        since: Millis,
        /// As its session or the computer itself ended: it stands with the app closed too.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        left: bool,
    },
    /// Its app closed then: it can't tell from there on.
    Closed { since: Millis },
    /// Its app is open but doesn't say (an older one, or a system that doesn't tell).
    Unknown,
    /// Kuvo's app never ran there.
    NoApp,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
struct Said {
    #[serde(flatten)]
    word: Word,
    /// Its clock's seconds east of UTC, where it gave them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    offset: Option<i32>,
}

/// The last word of this computer and of each other one, kept across restarts.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
struct Kept {
    #[serde(default)]
    v: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    own: Option<Said>,
    #[serde(default)]
    others: BTreeMap<String, Said>,
}

const FORMAT: u32 = 1;

/// How another computer stands for this rule.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Link {
    /// It answers. `fresh`: what's kept of it was said over this connection.
    Connected { fresh: bool },
    Lost { at: Millis },
}

/// Another computer, as combined.
#[derive(Clone, Copy, Debug)]
struct Other {
    said: Option<Said>,
    link: Link,
}

/// The answer from every computer's last word, and when it can change with nothing said.
///
/// One in use is enough. Otherwise the latest evidence counts: "away" says nobody has been there
/// since; one that was in use as it was lost, or whose app closed, leaves it open from then on, for
/// a day at most. One that's connected and can't say leaves it open now.
fn combine(own: Option<Said>, others: impl IntoIterator<Item = Other>, now: Millis) -> (Presence, Option<Millis>) {
    let mut latest: Option<(Millis, Option<i32>, bool)> = None;
    // The clock of the one last heard of that gave it, for one that didn't.
    let mut clock: Option<(Millis, i32)> = None;
    let mut open_now = false;
    let mut away = false;
    let mut see = |at: Millis, offset: Option<i32>, known: bool| {
        if let Some(offset) = offset.filter(|_| clock.is_none_or(|(before, _)| at > before)) {
            clock = Some((at, offset));
        }
        // (At the same moment, not knowing wins.)
        if latest.is_none_or(|(before, _, was_known)| (at, !known) > (before, !was_known)) {
            latest = Some((at, offset, known));
        }
    };
    let own = own.map(|said| Other { said: Some(said), link: Link::Connected { fresh: true } });
    for other in own.into_iter().chain(others) {
        let offset = other.said.and_then(|said| said.offset);
        match (other.said.map(|said| said.word), other.link) {
            (Some(Word::Here), Link::Connected { fresh: true }) => return (Presence::Here, None),
            (Some(Word::NoApp), _) => {}
            (Some(Word::Away { since, .. }), _) => {
                away = true;
                see(since, offset, true);
            }
            (Some(Word::Closed { since }), _) => see(since, offset, false),
            (Some(Word::Here | Word::Unknown) | None, Link::Lost { at }) => see(at, offset, false),
            (Some(Word::Here | Word::Unknown) | None, Link::Connected { .. }) => open_now = true,
        }
    }
    let Some((since, offset, known)) = latest.filter(|_| away && !open_now) else {
        return (Presence::Unknown, None);
    };
    let settled = since.saturating_add(LOST_FOR);
    if !known && now < settled {
        return (Presence::Unknown, Some(settled));
    }
    let offset = offset.or(clock.map(|(_, offset)| offset)).unwrap_or_default();
    (Presence::Away { since: since.min(now), offset }, None)
}

struct State {
    file: PathBuf,
    kept: Kept,
    /// When what's kept of this computer stops counting unless its app is back.
    settles: Option<Millis>,
    /// The apps following now: the newest one's word counts.
    apps: Vec<(u64, String)>,
    serial: u64,
    /// An app that never followed here is open (an older one).
    silent_app: bool,
    /// Counts this computer's changes.
    revision: u64,
}

impl State {
    /// This computer's word as it counts now.
    fn own(&self) -> Option<Said> {
        if self.silent_app && self.apps.is_empty() {
            return Some(Said { word: Word::Unknown, offset: self.kept.own.and_then(|said| said.offset) });
        }
        match self.kept.own {
            // (From before the box started: nobody has said it's still so.)
            Some(Said { word: Word::Here, offset }) if self.settles.is_some() => Some(Said { word: Word::Unknown, offset }),
            own => own,
        }
    }

    fn set(&mut self, said: Said) {
        self.settles = None;
        if self.kept.own != Some(said) {
            self.kept.own = Some(said);
            self.save();
        }
    }

    /// The app is gone: what it said last stands only where it said it was leaving.
    fn closed(&mut self, now: Millis) {
        self.settles = None;
        match self.kept.own {
            None | Some(Said { word: Word::Away { left: true, .. } | Word::Closed { .. } | Word::NoApp, .. }) => {}
            Some(Said { offset, .. }) => self.set(Said { word: Word::Closed { since: now }, offset }),
        }
    }

    fn save(&mut self) {
        self.kept.v = FORMAT;
        if let Err(error) = kept::write(&self.file, &self.kept) {
            eprintln!("Couldn't keep whether you're at a computer: {error}");
        }
    }
}

/// A computer whose app is open, as far as it's known. `key`: none for this one. `at`: the person
/// is at it now.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Place {
    pub key: Option<ComputerKey>,
    pub at: bool,
}

struct Inner {
    state: Mutex<State>,
    /// Something this computer says changed.
    changed: watch::Sender<u64>,
    /// The last change passed on, and whether every other computer that's there was sent it.
    told: watch::Sender<(u64, bool)>,
    presence: watch::Sender<Presence>,
    places: watch::Sender<Vec<Place>>,
    clock: crate::setup_lists::Clock,
}

#[derive(Clone)]
pub struct AtComputer(Arc<Inner>);

/// Ends an app's say as it stops following.
struct Following(AtComputer, u64);

impl Drop for Following {
    fn drop(&mut self) {
        let at = &self.0;
        let now = (at.0.clock)();
        let mut state = at.state();
        state.apps.retain(|(serial, _)| *serial != self.1);
        if state.apps.is_empty() {
            state.closed(now);
        }
        drop(state);
        at.touch();
    }
}

impl AtComputer {
    pub fn open(run: PathBuf, clock: crate::setup_lists::Clock) -> Self {
        let file = run.join(FILE);
        // (A newer Kuvo's file: only what this one can't read is left out, and said again anyway.)
        let kept: Kept = kept::read(&file).filter(|kept: &Kept| kept.v <= FORMAT).unwrap_or_default();
        let settles = kept.own.is_some().then(|| clock().saturating_add(APP_BACK));
        let state = State { file, kept, settles, apps: Vec::new(), serial: 0, silent_app: false, revision: 0 };
        Self(Arc::new(Inner {
            state: Mutex::new(state),
            changed: watch::channel(0).0,
            told: watch::channel((0, false)).0,
            presence: watch::channel(Presence::Unknown).0,
            places: watch::channel(Vec::new()).0,
            clock,
        }))
    }

    /// The answer now, and each time it changes.
    pub fn presence(&self) -> watch::Receiver<Presence> {
        self.0.presence.subscribe()
    }

    /// The computers whose app is open now.
    pub fn places(&self) -> watch::Receiver<Vec<Place>> {
        self.0.places.subscribe()
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.0.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn touch(&self) -> u64 {
        let mut state = self.state();
        state.revision += 1;
        let revision = state.revision;
        drop(state);
        self.0.changed.send_replace(revision);
        revision
    }

    fn follow_app(&self, app: String) -> Following {
        let mut state = self.state();
        state.serial += 1;
        let serial = state.serial;
        state.apps.push((serial, app));
        drop(state);
        Following(self.clone(), serial)
    }

    /// What this computer's app says. None for one that isn't following.
    fn say(&self, app: &str, said: Said) -> Option<u64> {
        let mut state = self.state();
        if !state.apps.last().is_some_and(|(_, id)| id == app) {
            return None;
        }
        state.set(said);
        drop(state);
        Some(self.touch())
    }

    pub fn register(&self, routes: &mut Registry) {
        let here = self.clone();
        routes.register::<app_events::Spec, _, _>(Access::LocalApp, move |call| {
            let here = here.clone();
            async move {
                let query = call.request.path.split_once('?').map_or("", |(_, query)| query);
                let app = form_urlencoded::parse(query.as_bytes())
                    .find(|(key, _)| key == "app")
                    .map(|(_, value)| value.into_owned())
                    .unwrap_or_default();
                let following = here.follow_app(app);
                Ok(RouteReply::ndjson::<200>(futures_util::stream::unfold(
                    (Some(following), false),
                    move |(following, said)| {
                        let cancel = call.cancel.clone();
                        async move {
                            if said {
                                cancel.cancelled().await;
                                drop(following);
                                return None;
                            }
                            let line = serde_json::from_value(json!({ "idleAfter": IDLE_AFTER }))
                                .map_err(io::Error::other)
                                .and_then(JsonLine::new);
                            Some((line, (following, true)))
                        }
                    },
                )))
            }
        });
        let here = self.clone();
        routes.register::<app_says::Spec, _, _>(Access::LocalApp, move |call| {
            let here = here.clone();
            async move {
                let given = json!(call.body);
                let now = (here.0.clock)();
                let whole = |key: &str| given[key].as_f64().filter(|value| value.is_finite()).map(|value| value as i64);
                let since = whole("since").map_or(now, |since| since.clamp(0, now));
                let word = match given["state"].as_str() {
                    Some("here") => Word::Here,
                    Some("away") => Word::Away { since, left: given["left"] == json!(true) },
                    Some("unknown") => Word::Unknown,
                    _ => return Err(Refusal::new(StatusCode::BAD_REQUEST, "Say here, away or unknown.")),
                };
                let offset = whole("offset").and_then(|offset| i32::try_from(offset).ok()).filter(|offset| offset.abs() < 86_400);
                let app = given["app"].as_str().unwrap_or_default();
                let revision = here
                    .say(app, Said { word, offset })
                    .ok_or_else(|| Refusal::new(StatusCode::NOT_FOUND, "Follow kuvo/at-computer/app/events first."))?;
                // (The computer may be about to sleep: its connection goes with it.)
                let told = match word {
                    Word::Away { .. } => {
                        let mut told = here.0.told.subscribe();
                        tokio::time::timeout(TELL_WITHIN, told.wait_for(|(told, _)| *told >= revision)).await.is_ok_and(|told| told.is_ok_and(|told| told.1))
                    }
                    _ => false,
                };
                Ok(RouteReply::json::<200>(app_says::Status200 { told }))
            }
        });
    }

    /// Passes on what this computer says, takes what the others do, and keeps the answer, for as
    /// long as it's polled. `app_lines`: how many lines this computer's own app holds here.
    pub async fn follow(self, mut directory: Reader, relay: Option<RelayHandle>, mut app_lines: watch::Receiver<usize>) {
        let mut mail = relay.as_ref().and_then(RelayHandle::subscribe);
        let mut changed = self.0.changed.subscribe();
        let mut links = Links::default();
        let mut silent_since: Option<Millis> = None;
        let mut routes_gone = false;
        loop {
            let now = (self.0.clock)();
            let view = directory.view();
            let mut due = Due::default();
            let revision = *changed.borrow_and_update();
            links.look(&view, relay.is_some(), now);
            self.own_app(*app_lines.borrow_and_update() > 0, &mut silent_since, now, &mut due);
            let sent = match &relay {
                Some(relay) => self.tell(relay, &view, &mut links, now, &mut due).await,
                None => view.roster.members.is_empty(),
            };
            self.0.told.send_if_modified(|told| std::mem::replace(told, (revision, sent)) != (revision, sent));
            self.answer(&view, &links, now, &mut due);
            tokio::select! {
                changed = changed.changed() => if changed.is_err() { break },
                changed = directory.changed() => if changed.is_err() { break },
                changed = app_lines.changed(), if !routes_gone => routes_gone = changed.is_err(),
                () = due.wait((self.0.clock)()) => {},
                event = async {
                    let Some(mail) = mail.as_mut() else { return std::future::pending().await };
                    loop {
                        match mail.recv().await {
                            // (Nearly all of it is about something else.)
                            Ok(event) if !matches!(event.as_ref(), RelayEvent::Mail { envelope, .. } if envelope.0.contains_key(FIELD)) => {}
                            said => return said,
                        }
                    }
                } => match event {
                    Ok(event) => if let RelayEvent::Mail { key, envelope, .. } = event.as_ref()
                        && let Some(given) = envelope.0.get(FIELD)
                        && directory.view().roster.member(key).is_some()
                    {
                        self.take(&mut links, encode(key), given, (self.0.clock)());
                    },
                    // (Some mail was missed: each is asked again.)
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => links.again(now),
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => mail = None,
                },
            }
        }
    }

    /// Whether an app that doesn't say is open here, and what's kept from before the box started.
    fn own_app(&self, open: bool, silent_since: &mut Option<Millis>, now: Millis, due: &mut Due) {
        let mut state = self.state();
        if let Some(at) = state.settles.filter(|_| state.apps.is_empty()) {
            if at <= now {
                state.closed(now);
            } else {
                due.at(at);
            }
        }
        let quiet = open && state.apps.is_empty();
        if !quiet {
            *silent_since = None;
            if std::mem::take(&mut state.silent_app) && !open {
                // (An older app closed: from here on it isn't known.)
                let offset = state.kept.own.and_then(|said| said.offset);
                state.set(Said { word: Word::Closed { since: now }, offset });
            }
            return;
        }
        // (A newer app follows a moment after it connects.)
        let said_by = silent_since.get_or_insert(now).saturating_add(GRACE / 6);
        if said_by <= now {
            state.silent_app = true;
        } else {
            due.at(said_by);
        }
    }

    /// Whether each that's there has been sent this computer's word.
    async fn tell(&self, relay: &RelayHandle, view: &View, links: &mut Links, now: Millis, due: &mut Due) -> bool {
        if !view.relay_connected {
            return view.roster.members.is_empty();
        }
        let mut all = true;
        let own = self.state().own();
        for member in &view.roster.members {
            let id = encode(&member.key);
            let Some(host) = member.host().filter(|_| view.advertises(&member.key, FEATURE)) else { continue };
            let Some(link) = links.0.get_mut(&id).filter(|link| link.lost.is_none()) else { continue };
            if link.retry.is_some_and(|at| at > now) {
                due.at(link.retry.unwrap_or_default());
                all = false;
                continue;
            }
            let ask = !link.fresh && !link.asked;
            if link.told == Some(own) && !link.answer && !ask {
                continue;
            }
            let mut words = wire(own, now);
            if ask {
                words["ask"] = json!(true);
            }
            let sent = relay.sender.mail(host, Envelope(Map::from_iter([("at".into(), json!(now)), (FIELD.into(), words)]))).await.is_ok();
            if sent {
                (link.told, link.answer, link.retry) = (Some(own), false, None);
                link.asked |= ask;
            } else {
                link.retry = Some(now.saturating_add(GRACE));
                due.at(now.saturating_add(GRACE));
                all = false;
            }
        }
        all
    }

    fn take(&self, links: &mut Links, id: String, given: &Value, now: Millis) {
        let Some(said) = unwire(given, now) else { return };
        let link = links.0.entry(id.clone()).or_default();
        (link.fresh, link.unheard) = (true, None);
        link.answer |= given["ask"] == json!(true);
        let mut state = self.state();
        // (The same absence measured again a little off is the same one.)
        let same = match (state.kept.others.get(&id).map(|said| said.word), said.word) {
            (Some(Word::Away { since, left }), Word::Away { since: again, left: also }) => left == also && (since - again).abs() < 5_000,
            (Some(Word::Closed { since }), Word::Closed { since: again }) => (since - again).abs() < 5_000,
            (before, word) => before == Some(word),
        };
        if !same || state.kept.others.get(&id).map(|said| said.offset) != Some(said.offset) {
            state.kept.others.insert(id, said);
            state.save();
        }
    }

    fn answer(&self, view: &View, links: &Links, now: Millis, due: &mut Due) {
        let mut state = self.state();
        let here: BTreeSet<String> = view.roster.members.iter().map(|member| encode(&member.key)).collect();
        // (Taken out of the setup: nothing of it is kept.)
        if view.roster.here.is_some() && state.kept.others.keys().any(|id| !here.contains(id)) {
            state.kept.others.retain(|id, _| here.contains(id));
            state.save();
        }
        let others: Vec<Other> = here
            .iter()
            .filter_map(|id| {
                let link = links.0.get(id)?;
                Some(Other { said: state.kept.others.get(id).copied(), link: link.stands(now, due)? })
            })
            .collect();
        let place = |key, said: Option<Said>| match said?.word {
            Word::Here => Some(Place { key, at: true }),
            Word::Away { left: false, .. } | Word::Unknown => Some(Place { key, at: false }),
            Word::Away { left: true, .. } | Word::Closed { .. } | Word::NoApp => None,
        };
        let there = view.roster.members.iter().filter_map(|member| {
            let id = encode(&member.key);
            links.0.get(&id).filter(|link| link.lost.is_none() && link.fresh)?;
            place(Some(member.key), state.kept.others.get(&id).copied())
        });
        let places: Vec<Place> = place(None, state.own()).into_iter().chain(there).collect();
        self.0.places.send_if_modified(|before| (*before != places).then(|| *before = places).is_some());
        let (presence, changes) = combine(state.own(), others, now);
        drop(state);
        if let Some(at) = changes {
            due.at(at);
        }
        self.0.presence.send_if_modified(|before| std::mem::replace(before, presence) != presence);
    }
}

/// The connection to one other computer.
#[derive(Clone, Copy, Debug, Default)]
struct Peer {
    /// Since when it doesn't answer.
    lost: Option<Millis>,
    /// What's kept of it was said over this connection.
    fresh: bool,
    /// Since when it hasn't said, after it had: a moment changes nothing.
    unheard: Option<Millis>,
    asked: bool,
    /// It asked for this computer's word.
    answer: bool,
    told: Option<Option<Said>>,
    retry: Option<Millis>,
}

impl Peer {
    /// None for one never heard from, that isn't there now either.
    fn stands(&self, now: Millis, due: &mut Due) -> Option<Link> {
        let mut held = |since: Millis| {
            let until = since.saturating_add(GRACE);
            let holds = until > now;
            if holds {
                due.at(until);
            }
            holds
        };
        match self.lost {
            Some(0) => None,
            Some(at) if self.fresh && held(at) => Some(Link::Connected { fresh: true }),
            Some(at) => Some(Link::Lost { at }),
            None => Some(Link::Connected { fresh: self.fresh || self.unheard.is_some_and(held) }),
        }
    }

    /// Everything is said again over a new connection.
    fn again(&mut self, now: Millis) {
        let unheard = if self.fresh { Some(now) } else { self.unheard };
        *self = Self { lost: self.lost, unheard, answer: self.answer, ..Self::default() };
    }
}

#[derive(Default)]
struct Links(BTreeMap<String, Peer>);

impl Links {
    fn look(&mut self, view: &View, relay: bool, now: Millis) {
        let connected = relay && view.relay_connected;
        self.0.retain(|id, _| view.roster.members.iter().any(|member| encode(&member.key) == *id));
        for member in &view.roster.members {
            let id = encode(&member.key);
            let heard = view.announced.get(&id).and_then(|said| said.heard);
            let lost = (!connected || heard.is_none() || view.reach.peer_is_away(&id, heard, now)).then(|| {
                heard.unwrap_or_default().max(view.reach.away_since(&id).unwrap_or_default())
            });
            let link = self.0.entry(id).or_default();
            match (link.lost, lost) {
                (None, Some(at)) => link.lost = Some(if link.fresh { now } else { at }),
                (Some(_), None) => {
                    link.again(link.lost.unwrap_or(now));
                    link.lost = None;
                }
                (None, None) | (Some(_), Some(_)) => {}
            }
        }
    }

    fn again(&mut self, now: Millis) {
        self.0.values_mut().for_each(|link| link.again(now));
    }
}

/// The soonest moment something changes with nothing said.
#[derive(Default)]
struct Due(Option<Millis>);

impl Due {
    fn at(&mut self, at: Millis) {
        self.0 = Some(self.0.map_or(at, |before| before.min(at)));
    }

    async fn wait(self, now: Millis) {
        match self.0 {
            Some(at) => timer_fires::sleep(Timer::AtComputerDue, Duration::from_millis(at.saturating_sub(now).max(1) as u64)).await,
            None => std::future::pending().await,
        }
    }
}

/// How it goes between computers: how long ago, never a clock's time, as two clocks can differ.
fn wire(own: Option<Said>, now: Millis) -> Value {
    let word = own.map_or(Word::NoApp, |said| said.word);
    let (state, since) = match word {
        Word::Here => ("here", None),
        Word::Away { since, .. } => ("away", Some(since)),
        Word::Closed { since } => ("closed", Some(since)),
        Word::Unknown => ("unknown", None),
        Word::NoApp => ("none", None),
    };
    let mut words = json!({ "state": state });
    if let Some(since) = since {
        words["for"] = json!(now.saturating_sub(since).max(0));
    }
    if let Some(offset) = own.and_then(|said| said.offset) {
        words["offset"] = json!(offset);
    }
    if matches!(word, Word::Away { left: true, .. }) {
        words["left"] = json!(true);
    }
    words
}

fn unwire(given: &Value, now: Millis) -> Option<Said> {
    let since = now.saturating_sub(given["for"].as_i64().unwrap_or_default().max(0));
    let word = match given["state"].as_str()? {
        "here" => Word::Here,
        "away" => Word::Away { since, left: given["left"] == json!(true) },
        "closed" => Word::Closed { since },
        "none" => Word::NoApp,
        // (Or something a newer Kuvo says.)
        _ => Word::Unknown,
    };
    let offset = given["offset"].as_i64().and_then(|offset| i32::try_from(offset).ok()).filter(|offset| offset.abs() < 86_400);
    Some(Said { word, offset })
}

#[cfg(test)]
mod tests;
