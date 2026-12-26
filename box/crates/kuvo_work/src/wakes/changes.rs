//! What changes a conversation's or a bot's wake-ups and watches: each in its turn between those
//! being sent, and in one transaction.

use std::time::Duration;

use http::StatusCode;
use jiff::tz::TimeZone;
use kuvo_store::{sqlite, wakes::{self as kept, from_files, Canceled, Contents, Done, Place, Reading, Tables, Undo, WAKE_LIMIT, WATCH_LIMIT, Wake, Watch}};
use serde_json::Value;

use super::{Places, Taken, Wakes, clock, fire, folder, listing::{self, Detail, Listing}};

/// How long a change waits for a version on trial to stay, and for one being sent.
const TRIAL_WAIT: Duration = Duration::from_secs(40);
const SENDING_WAIT: Duration = Duration::from_secs(5);

/// Why nothing was changed.
#[derive(Debug)]
pub(crate) struct Not {
    pub status: StatusCode,
    /// None: there's nothing of that here.
    pub words: Option<String>,
}

impl Not {
    pub fn said(words: impl Into<String>) -> Self {
        Self { status: StatusCode::BAD_REQUEST, words: Some(words.into()) }
    }

    pub fn now(words: impl Into<String>) -> Self {
        Self { status: StatusCode::CONFLICT, words: Some(words.into()) }
    }

    pub fn here() -> Self {
        Self { status: StatusCode::NOT_FOUND, words: None }
    }

    pub fn moving() -> Self {
        Self::now("It’s moving to another computer. Try again once it’s there.")
    }
}

impl From<sqlite::Error> for Not {
    fn from(error: sqlite::Error) -> Self {
        Self { status: StatusCode::SERVICE_UNAVAILABLE, words: Some(format!("Kuvo couldn't read or save its wake-ups: {error}")) }
    }
}

impl From<Not> for std::io::Error {
    fn from(not: Not) -> Self {
        Self::other(not.words.unwrap_or_default())
    }
}

/// How a note got to the wake-up that waits for the person.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum Noted {
    /// With a new one.
    New,
    /// To the one there already, kept for an Undo by this ID.
    Added(String),
    /// It had it.
    Had,
}

pub(super) fn with_note(notes: &str, note: &str) -> String {
    format!("{}\n{note}", notes.trim_end())
}

/// Letters that name a new one for good.
pub(crate) fn letters() -> std::io::Result<String> {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
    let mut bytes = [0; 6];
    getrandom::fill(&mut bytes).map_err(std::io::Error::other)?;
    Ok(bytes.into_iter().map(|byte| char::from(ALPHABET[usize::from(byte) % ALPHABET.len()])).collect())
}

fn unused(tables: &Tables<'_>, place: &str) -> Result<String, sqlite::Error> {
    loop {
        let letters = letters()?;
        if !tables.named(place, &letters)? {
            return Ok(letters);
        }
    }
}

/// A new wake-up due at `due` on `zone`'s clock, a weekday one moved to the next weekday at the same
/// time. Not kept yet.
pub(crate) fn new_wake(zone: &TimeZone, letters: String, due: i64, every: Option<&str>, summary: Option<String>, note: &str) -> Result<Wake, Not> {
    if let Some(every) = every && !clock::repeats(every) {
        return Err(Not::said(format!("Couldn't read the repeat \"{every}\". Use 30m, 2h, 1d, 1w (at least 5m), or weekdays.")));
    }
    let every = every.map(|every| every.split('@').next().unwrap_or_default());
    let due = if every == Some("weekdays") { clock::next_weekday(zone, due) } else { due };
    if due <= fire::now() + 30 {
        return Err(Not::said("That's not in the future. Wake-ups are for later; do it now instead."));
    }
    let repeat = every.map(|every| clock::kept(zone, due, every));
    Ok(Wake {
        name: kept::name(Some(due), &letters, repeat.as_deref()), letters, due: Some(due), repeat,
        note: note.to_owned(), summary, made: kuvo_store::now_ms(), sending: None,
    })
}

impl Wakes {
    /// Its turn to change what's kept, for as long as what's returned is held: none is being sent.
    pub(crate) async fn turn(&self) -> Result<tokio::sync::MutexGuard<'_, ()>, Not> {
        let mut taken = self.inner.taken.subscribe();
        // (What's changed on trial would be lost where the version before comes back.)
        if tokio::time::timeout(TRIAL_WAIT, taken.wait_for(|taken| matches!(taken, Taken::Yes))).await.is_err() {
            return Err(match *self.inner.taken.borrow() {
                Taken::No => Not::now("Nothing was changed: Kuvo couldn't read the wake-ups of the version before yet. It tries again by itself."),
                _ => Not::now("Nothing was changed: Kuvo was just updated, and keeps wake-ups as they are until it's sure that the new version works. Try again in two minutes."),
            });
        }
        self.sent().await
    }

    /// As `turn`, for what may as well be done while a version is on trial.
    pub(crate) async fn sent(&self) -> Result<tokio::sync::MutexGuard<'_, ()>, Not> {
        tokio::time::timeout(SENDING_WAIT, self.inner.turn.lock()).await
            .map_err(|_| Not::now("Nothing was changed: a wake-up is being sent. Try again in a moment."))
    }

    /// What a bot or a conversation has by its ID; none while that can't be read.
    pub(crate) fn listing(&self, id: &str, detail: Detail) -> Option<Listing> {
        self.places().listing(id, detail).ok()
    }

    /// Where `session` keeps its first: its own place, held while it's archived. None when it isn't a
    /// conversation here.
    async fn own_place(&self, session: &str) -> Option<Place> {
        if !folder::session_id(session) {
            return None;
        }
        let found = self.inner.engine.agents_wake_engine()?.session(session).await.ok().flatten()?;
        let directory = found["location"]["directory"].as_str().or(found["directory"].as_str()).unwrap_or_default();
        Some(Place {
            id: session.to_owned(),
            session: Some(session.to_owned()),
            directory: directory.to_owned(),
            hold: (found["metadata"]["kuvo.archived"] == Value::Bool(true)).then(|| "archived".into()),
            retry: None,
        })
    }

    /// `change` to what `session` has, in its turn: a bot's if it's a bot's, else its own, made with
    /// its first where `new`. `allowed`: whether whoever asked still may, once it's their turn.
    pub(super) async fn change<T>(&self, session: &str, new: bool, allowed: impl Fn() -> Result<(), Not>, change: impl FnOnce(&Tables<'_>, &Place) -> Result<T, Not>) -> Result<T, Not> {
        let places = self.places();
        let place = match places.place_of(session)? {
            Some(place) => place,
            None if places.away().contains(session) => return Err(Not::moving()),
            None if new => self.own_place(session).await.ok_or_else(Not::here)?,
            None => return Err(Not::here()),
        };
        let _turn = self.turn().await?;
        allowed()?;
        if !places.stays(&place, session) {
            return Err(Not::here());
        }
        if places.away().contains(session) {
            return Err(Not::moving());
        }
        if place.session.is_none() {
            from_files::take_brought(&places.home, &place.id)?;
        }
        places.database.write(|tables| {
            let kept = tables.place(&place.id)?;
            if kept.as_ref().is_some_and(Place::moving) {
                return Err(Not::moving());
            }
            if kept.is_none() && new {
                tables.put_place(&place)?;
            }
            change(tables, &kept.unwrap_or(place))
        })
    }

    pub(crate) async fn add_wake(&self, session: &str, due: i64, every: Option<&str>, summary: Option<String>, note: &str, allowed: impl Fn() -> Result<(), Not>) -> Result<Wake, Not> {
        let wake = self.change(session, true, allowed, |tables, place| {
            room(tables, place)?;
            let zone = clock::zone_of(&self.places().folder(place));
            let wake = new_wake(&zone, unused(tables, &place.id)?, due, every, summary, note)?;
            tables.put_wake(&place.id, &wake)?;
            Ok(wake)
        }).await?;
        kuvo_telemetry::record(kuvo_telemetry::catalog::FeatureUsed { feature: Some(kuvo_telemetry::catalog::Feature::WakeUpScheduled) });
        Ok(wake)
    }

    /// Its letters.
    pub(crate) async fn add_watch(&self, session: &str, every: &str, check: &str, summary: Option<String>, note: &str) -> Result<String, Not> {
        self.add_watch_for(session, every, check, summary, note, None).await
    }

    pub(super) async fn add_watch_for(&self, session: &str, every: &str, check: &str, summary: Option<String>, note: &str,
        tool: Option<(&str, &tokio_util::sync::CancellationToken)>) -> Result<String, Not> {
        if fire::period(every).is_none() {
            return Err(Not::said(format!("Couldn't read how often, \"{every}\". Use 5m or more, 2h or 1d.")));
        }
        let places = self.places();
        let place = match places.place_of(session)? {
            Some(place) => place,
            None => self.own_place(session).await.ok_or_else(Not::here)?,
        };
        let data = match self.inner.engine.agents_wake_engine() {
            Some(engine) => engine.session(session).await.ok().flatten().ok_or_else(Not::here)?,
            None => Value::Null,
        };
        let weighed = super::watch_policy::weigh(&places.home, &data, places.watch_directory(&place), check)
            .await.map_err(Not::said)?;
        // The shell and the desktop already asked about setting a watch.
        // An explicit Ask about the check itself always needs its own answer.
        let mut ask = weighed.consent.is_some();
        if let Some((caller, _)) = tool {
            use kuvo_agents::permissions::{ConfigLocation, Standing, command_standing, folder_standing};
            let location = match kuvo_os::mac_box::mac_home_checked(&places.home) {
                Ok(true) => ConfigLocation::Desktop,
                Ok(false) => ConfigLocation::Machine,
                Err(_) => return Err(Not::now("Kuvo couldn’t check Settings › Permissions.")),
            };
            let folder = data["location"]["directory"].as_str().or(data["directory"].as_str())
                .map(std::path::Path::new).unwrap_or(&weighed.directory);
            let command = command_standing(&places.home, location, folder, &data, check).await;
            let place = folder_standing(&places.home, location, folder, &data, &weighed.directory).await;
            for result in [command, place] {
                match result {
                    Ok(Standing::Refused) => return Err(Not::said(kuvo_agents::permissions::NOT_ALLOWED)),
                    Ok(Standing::Asks) => ask = true,
                    Ok(_) => {}
                    Err(_) => return Err(Not::now("Kuvo couldn’t check Settings › Permissions.")),
                }
            }
            ask |= caller != session;
        }
        if ask {
            let source = self.inner.engine.agent_source().ok_or_else(Not::here)?;
            let (caller, cancel) = tool.map_or_else(|| (session, Default::default()), |(id, token)| (id, token.clone()));
            let shown = weighed.directory.to_string_lossy();
            if !source.approve_command(session, caller, check, Some(&shown), weighed.outside.as_deref(), None, None, cancel)
                .await.map_err(|_| Not::now("Kuvo couldn’t ask about this watch."))? {
                return Err(Not::said(kuvo_agents::permissions::NOT_ALLOWED));
            }
        }
        let letters = self.change(session, true, || Ok(()), |tables, place| {
            if places.watch_directory(place) != weighed.directory { return Err(Not::moving()); }
            if tables.count(&place.id)?.1 >= WATCH_LIMIT {
                return Err(Not::said(format!("You already have {WATCH_LIMIT} watches. Cancel some first.")));
            }
            let letters = unused(tables, &place.id)?;
            tables.put_watch(&place.id, &Watch {
                letters: letters.clone(), every: every.to_owned(), check: check.to_owned(), note: note.to_owned(), summary,
                next: fire::now(), reading: Reading { consent: weighed.consent, ..Default::default() },
            })?;
            Ok(letters)
        }).await?;
        kuvo_telemetry::record(kuvo_telemetry::catalog::FeatureUsed { feature: Some(kuvo_telemetry::catalog::Feature::WatchScheduled) });
        Ok(letters)
    }

    /// One that waits for the person to be back: its name, and how its note got there.
    pub(crate) async fn add_for_return(&self, session: &str, summary: Option<String>, note: &str) -> Result<(String, Noted), Not> {
        let kept = self.change(session, true, || Ok(()), |tables, place| {
            if let Some(mut wake) = tables.wakes(&place.id)?.into_iter().find(|wake| wake.due.is_none()) {
                if wake.note.contains(note) {
                    return Ok((wake.name, Noted::Had));
                }
                wake.note = with_note(&wake.note, note);
                tables.put_wake(&place.id, &wake)?;
                let id = letters().map_err(sqlite::Error::from)?;
                let what = Done::Noted { on: wake.letters, note: note.to_owned() };
                tables.put_undo(&place.id, &Undo { id: id.clone(), at: kuvo_store::now_ms(), what })?;
                return Ok((wake.name, Noted::Added(id)));
            }
            room(tables, place)?;
            let letters = unused(tables, &place.id)?;
            let name = kept::name(None, &letters, None);
            tables.put_wake(&place.id, &Wake {
                name: name.clone(), letters, due: None, repeat: None, note: note.to_owned(), summary, made: kuvo_store::now_ms(), sending: None,
            })?;
            Ok((name, Noted::New))
        }).await?;
        self.inner.waiting.send_modify(|count| *count = count.wrapping_add(1));
        Ok(kept)
    }

    /// The wake-up (`wake`: by its name, or the letters it keeps as it comes back) or watch `wanted`
    /// taken away by the person: what it was for. None: there's no such one.
    pub(crate) async fn cancel(&self, session: &str, wanted: &str, wake: bool, watch: bool, allowed: impl Fn() -> Result<(), Not>) -> Result<Option<String>, Not> {
        self.change(session, false, allowed, |tables, place| {
            let Some(gone) = take_away(tables, &place.id, wanted, wake, watch)? else { return Ok(None) };
            tables.forget_undo(&place.id, gone.letters())?;
            Ok(Some(summary_of(&gone)))
        }).await
    }

    /// The same by its agent, which an Undo of the messages it did so in brings back: with its letters.
    pub(super) async fn cancel_own(&self, session: &str, wanted: &str) -> Result<Option<(String, String)>, Not> {
        self.change(session, false, || Ok(()), |tables, place| {
            let Some(gone) = take_away(tables, &place.id, wanted, true, true)? else { return Ok(None) };
            let (id, summary) = (gone.letters().to_owned(), summary_of(&gone));
            tables.put_undo(&place.id, &Undo { id: id.clone(), at: kuvo_store::now_ms(), what: Done::Canceled(gone) })?;
            Ok(Some((id, summary)))
        }).await
    }

    /// Held by the person, or let go. `sure`: work that came from a backup may run again. What's
    /// archived stays held.
    pub(crate) async fn hold(&self, session: &str, held: bool, sure: bool) -> Result<(), Not> {
        self.change(session, false, || Ok(()), |tables, place| {
            let hold = place.hold.as_deref();
            let next = match held {
                true => Some("paused".to_owned()),
                false if hold == Some(RESTORED) && !sure => return Err(Not::now(RESTORED)),
                false => place.hold.clone().filter(|hold| hold == "archived"),
            };
            if next != place.hold {
                tables.put_place(&Place { hold: next, ..place.clone() })?;
            }
            Ok(())
        }).await
    }

    /// The conversation archived or brought back: its own wait while it's archived.
    pub(crate) fn hold_archived(&self, session: &str, archived: bool) -> Result<(), Not> {
        Ok(kept::hold_archived(&self.places().home, session, archived)?)
    }
}

/// What holds work that came from a backup, until the person says it may run again.
pub(super) const RESTORED: &str = "restore-review";

fn take_away(tables: &Tables<'_>, place: &str, wanted: &str, wake: bool, watch: bool) -> Result<Option<Canceled>, sqlite::Error> {
    let letters = if wake { wanted.split('-').nth(1).unwrap_or(wanted) } else { wanted };
    if wake && let Some(wake) = tables.wake(place, letters)? {
        tables.remove_wake(place, letters)?;
        return Ok(Some(Canceled::Wake(wake)));
    }
    if watch && let Some(watch) = tables.watch(place, wanted)? {
        tables.remove_watch(place, wanted)?;
        return Ok(Some(Canceled::Watch(watch)));
    }
    Ok(None)
}

pub(crate) fn summary_of(canceled: &Canceled) -> String {
    let (note, summary) = match canceled {
        Canceled::Wake(wake) => (&wake.note, &wake.summary),
        Canceled::Watch(watch) => (&watch.note, &watch.summary),
    };
    listing::wake_summary(note, summary.as_deref())
}

fn room(tables: &Tables<'_>, place: &Place) -> Result<(), Not> {
    match tables.count(&place.id)?.0 {
        WAKE_LIMIT.. => Err(Not::now(format!("You already have {WAKE_LIMIT} wake-ups waiting. Cancel some first."))),
        _ => Ok(()),
    }
}

/// Those a bot is made with go in its folder, and are taken in once it's whole.
pub(crate) fn keep_with(folder: &std::path::Path, wakes: Vec<Wake>) -> std::io::Result<()> {
    match wakes.len() {
        0 => Ok(()),
        1..=WAKE_LIMIT => Contents { wakes, ..Contents::default() }.save_as_files(folder),
        _ => Err(std::io::Error::other(format!("It would have more than {WAKE_LIMIT} wake-ups."))),
    }
}

/// Plans one for a bot under letters that are always the same for what it's for: once, also where it
/// went already. One whose time has passed goes in a minute, and comes back at the times it had.
pub(crate) fn plan_for(places: &Places, bot: &str, letters: &str, due: i64, every: Option<&str>, summary: String, note: &str) -> Result<(), Not> {
    from_files::take_brought(&places.home, bot)?;
    places.database.write(|tables| {
        from_files::known_of(tables, bot)?;
        if tables.named(bot, letters)? {
            return Ok(());
        }
        let there = tables.place(bot)?;
        let place = there.clone().unwrap_or_else(|| Place { id: bot.to_owned(), ..Place::default() });
        if place.moving() {
            return Err(Not::moving());
        }
        room(tables, &place)?;
        let zone = clock::zone_of(&places.folder(&place));
        let mut wake = new_wake(&zone, letters.to_owned(), due.max(fire::now() + 60), every, Some(summary), note)?;
        wake.repeat = every.map(|every| clock::kept(&zone, due, every));
        wake.name = kept::name(wake.due, letters, wake.repeat.as_deref());
        if there.is_none() {
            tables.put_place(&place)?;
        }
        Ok(tables.put_wake(bot, &wake)?)
    })
}

/// Takes a bot's planned one away, if it still has it.
pub(crate) fn call_off(places: &Places, bot: &str, letters: &str) -> Result<(), Not> {
    from_files::take_brought(&places.home, bot)?;
    if places.read_of(bot, |tables| tables.wake(bot, letters))?.is_some() {
        places.database.write(|tables| tables.remove_wake(bot, letters))?;
    }
    Ok(())
}

/// Those of a bot's named by `old`, replaced by `new`: what they were.
pub(crate) fn swap(tables: &Tables<'_>, place: &Place, old: &[String], new: &[Wake]) -> Result<Vec<Wake>, sqlite::Error> {
    let was: Vec<_> = tables.wakes(&place.id)?.into_iter().filter(|wake| old.contains(&wake.letters)).collect();
    for wake in &was {
        tables.remove_wake(&place.id, &wake.letters)?;
    }
    if tables.place(&place.id)?.is_none() {
        tables.put_place(place)?;
    }
    for wake in new {
        tables.put_wake(&place.id, wake)?;
    }
    Ok(was)
}
