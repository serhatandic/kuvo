//! What changes a conversation's or a bot's wake-ups and watches: each in its turn between those
//! being sent, and in one transaction.

use std::time::Duration;

use http::StatusCode;
use jiff::tz::TimeZone;
use kuvo_store::{sqlite, wakes::{self as kept, from_files, Canceled, Contents, Done, Place, Reading, Tables, Undo, WAKE_LIMIT, WATCH_LIMIT, Waits, Wake, Watch}};
use serde_json::Value;

use super::{Places, Taken, Wakes, clock, fire, folder, listing::{self, Detail, Listing}, watch_policy::{UNSURE, By, weigh}};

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

    /// The conversation `session` as it's kept. (Without the coding agents, nothing's known of it.)
    async fn session_kept(&self, session: &str) -> Result<Value, Not> {
        match self.inner.engine.agents_wake_engine() {
            Some(engine) => engine.session(session).await.ok().flatten().ok_or_else(Not::here),
            None => Ok(Value::Null),
        }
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

    /// Its letters. `by`: who sets it.
    pub(crate) async fn add_watch(&self, session: &str, every: &str, check: &str, summary: Option<String>, note: &str, by: By<'_>) -> Result<String, Not> {
        if fire::period(every).is_none() {
            return Err(Not::said(format!("Couldn't read how often, \"{every}\". Use 5m or more, 2h or 1d.")));
        }
        let places = self.places();
        let place = match places.place_of(session)? {
            Some(place) => place,
            None => self.own_place(session).await.ok_or_else(Not::here)?,
        };
        // (Nobody is asked about one that's being deleted.)
        if !places.stays(&place, session) {
            return Err(Not::here());
        }
        let data = self.session_kept(session).await?;
        let weighed = self.approved(session, &data, places.watch_directory(&place), check, by).await?;
        let letters = self.change(session, true, || Ok(()), |tables, place| {
            if places.watch_directory(place) != weighed.directory { return Err(Not::moving()); }
            if tables.count(&place.id)?.1 >= WATCH_LIMIT {
                return Err(Not::said(format!("You already have {WATCH_LIMIT} watches. Cancel some first.")));
            }
            let letters = unused(tables, &place.id)?;
            tables.put_watch(&place.id, &Watch {
                letters: letters.clone(), every: every.to_owned(), check: check.to_owned(), note: note.to_owned(), summary,
                next: fire::now(), reading: Reading { consent: weighed.consent.clone(), ..Default::default() },
            })?;
            Ok(letters)
        }).await?;
        kuvo_telemetry::record(kuvo_telemetry::catalog::FeatureUsed { feature: Some(kuvo_telemetry::catalog::Feature::WatchScheduled) });
        Ok(letters)
    }

    /// The person lets the watch `wanted` run its check, `check` as they were shown it, where its
    /// conversation asks before commands: it goes on at the next round.
    pub(crate) async fn allow_watch(&self, session: &str, wanted: &str, check: &str, allowed: impl Fn() -> Result<(), Not>) -> Result<(), Not> {
        let places = self.places();
        let place = places.place_of(session)?.ok_or_else(Not::here)?;
        let data = self.session_kept(session).await?;
        let weighed = weigh(&places.home, &data, places.watch_directory(&place), check).await.map_err(|_| Not::now(UNSURE))?;
        self.change(session, false, allowed, |tables, place| {
            let Some(mut watch) = tables.watch(&place.id, wanted)? else { return Err(Not::here()) };
            if watch.check != check || places.watch_directory(place) != weighed.directory {
                return Err(Not::now("This check isn’t the one you were shown. Look at it again."));
            }
            // (Their yes stands for its rules as they are now, also before it's looked at again.)
            watch.reading.consent.clone_from(&weighed.consent);
            if weighed.waits(&watch.reading) == Some(Waits::Refused) {
                return Err(Not::now("Settings › Permissions don’t let this check run."));
            }
            if watch.reading.waits.take().is_some() {
                // (Nor is its conversation told any more that it waits.)
                watch.reading.alert = None;
                watch.next = fire::now();
            }
            tables.put_watch(&place.id, &watch)?;
            Ok(())
        }).await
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Allowing one goes for the command the person was shown, and only where their rules allow it.
    #[tokio::test]
    async fn the_person_allows_the_check_they_were_shown() {
        let home = tempfile::tempdir().unwrap();
        let bot = home.path().join("bots/bot_a");
        std::fs::create_dir_all(&bot).unwrap();
        std::fs::write(bot.join("session"), "ses_a").unwrap();
        let (engine, agents) = super::super::stand_in::engine(home.path());
        let wakes = Wakes::new(home.path(), engine, Taken::No.go_on(home.path()).unwrap());
        let check = format!("make {}", "x".repeat(400));
        let letters = wakes.add_watch("ses_a", "1h", &check, None, "Say so.", By::Tool("ses_a", &Default::default())).await.unwrap();
        assert_eq!(*agents.asked.lock().unwrap(), [check.as_str()], "they're asked about the check itself");
        let kept = || wakes.places().database.read(|tables| tables.watch("bot_a", &letters)).unwrap().unwrap();
        let waits = |why: Waits| {
            let mut watch = kept();
            (watch.reading.waits, watch.reading.consent) = (Some(why), None);
            watch.reading.alert = Some(kept::Alert { id: "a".into(), sum: String::new(), message: "It's paused".into(), observation: None, sending: None });
            watch.next = fire::now() + 300;
            wakes.places().database.write(|tables| tables.put_watch("bot_a", &watch)).unwrap();
        };
        let shown = || wakes.listing("bot_a", Detail::Line).unwrap().watches.remove(0);
        let allow = |check: String| { let (wakes, letters) = (wakes.clone(), letters.clone()); async move { wakes.allow_watch("ses_a", &letters, &check, || Ok(())).await } };
        assert_eq!((shown().waits, shown().next.is_some()), (None, true));

        // A rule against it stays, whatever they press.
        let rules = |rules: serde_json::Value| kuvo_store::settings::save(home.path(), serde_json::json!({"permissions": rules}).as_object().unwrap()).unwrap();
        rules(serde_json::json!([{"action": "shell", "resource": "make *", "effect": "deny"}]));
        waits(Waits::Refused);
        assert_eq!((shown().waits.unwrap().allow, allow(check.clone()).await.unwrap_err().status), (None, StatusCode::CONFLICT));
        rules(serde_json::json!([]));

        waits(Waits::Asks);
        // (The whole of it, where the list has the start alone, and no time it would run.)
        let listed = shown();
        assert_eq!((listed.waits.unwrap().allow.unwrap().check, listed.check.len(), listed.next), (check.clone(), 300, None));
        assert_eq!(allow("make".into()).await.unwrap_err().status, StatusCode::CONFLICT);
        assert_eq!(kept().reading.consent, None);
        assert!(wakes.allow_watch("ses_a", &letters, &check, || Err(Not::moving())).await.is_err());
        assert_eq!(kept().reading.consent, None);
        allow(check.clone()).await.unwrap();
        let now = kept();
        assert_eq!((now.reading.consent.is_some(), now.reading.waits, now.reading.alert, now.next <= fire::now()), (true, None, None, true));
        assert_eq!(shown().waits, None);
        allow(check).await.unwrap();
        assert_eq!(wakes.allow_watch("ses_a", "Nope", "make", || Ok(())).await.unwrap_err().status, StatusCode::NOT_FOUND);
    }

    /// A conversation that's being deleted has no watch to ask about: it's gone, not one that asks
    /// first, also while its agent still has it.
    #[tokio::test]
    async fn one_being_deleted_is_not_found_before_its_rules_are_looked_at() {
        let home = tempfile::tempdir().unwrap();
        let bot = home.path().join("bots/bot_a");
        std::fs::create_dir_all(&bot).unwrap();
        std::fs::write(bot.join("session"), "ses_a").unwrap();
        let (engine, _) = super::super::stand_in::engine(home.path());
        let wakes = Wakes::new(home.path(), engine, Taken::No.go_on(home.path()).unwrap());
        let rules = serde_json::json!({"permissions": [{"action": "shell", "resource": "make *", "effect": "ask"}]});
        kuvo_store::settings::save(home.path(), rules.as_object().unwrap()).unwrap();
        let set = async || wakes.add_watch("ses_a", "1h", "make all", None, "Say so.", By::Other).await.unwrap_err().status;
        assert_eq!(set().await, StatusCode::CONFLICT);
        let deleting = home.path().join("run/bots-deleting");
        std::fs::create_dir_all(&deleting).unwrap();
        std::fs::write(deleting.join("bot_a.json"), r#"{"id": "bot_a", "session": "ses_a", "trash": "bot-a", "retired": false, "groups": false, "conversation": false}"#).unwrap();
        assert_eq!(set().await, StatusCode::NOT_FOUND);
    }
}
