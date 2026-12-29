//! A round of wake-ups and watches: each due wake-up to its conversation (a repeating one comes back
//! at its next time, on your clock), what changed in a watch's check, and the places of
//! conversations that ended, were archived or are a subagent's settled.
//!
//! One is marked as being sent, sent, and then settled with its next time in one transaction, all in
//! its turn: a change that must not cross it (a cancel, a bot's delete) waits for that turn.

use std::{collections::{BTreeMap, BTreeSet}, fs, path::Path, time::SystemTime};

use kuvo_engine::{Unreachable, WakeDelivered, WakeEngine};
use kuvo_store::wakes::{self as kept, Alert, Database, Observation, Place, Sent, Waits, Wake, Watch, from_files};
use serde_json::Value;

use super::{
    check::{self, Reading},
    clock,
    folder::{self, names, text},
    listing,
    places::{Kept, Places},
    watch_policy::weigh,
};

/// What a round needs of the engine; `WakeEngine` in the resident, a stand-in in tests.
pub(crate) trait Reach: Sync {
    async fn session(&self, id: &str) -> Result<Option<Value>, Unreachable>;
    async fn stopped(&self, session: &str) -> bool;
    async fn repeat_waiting(&self, _session: &str, _occurrence: &str, _note: &str, _summary: Option<&str>) -> Result<(), Unreachable> { Ok(()) }
    async fn takes_next_round(&self, session: &str, occurrence: &str) -> Result<Option<bool>, Unreachable>;
    async fn deliver_watch(&self, session: &str, occurrence: &str, note: &str, summary: Option<&str>, observation: Option<&Observation>) -> Result<WakeDelivered, Unreachable> {
        let _ = observation;
        self.deliver(session, occurrence, note, summary).await
    }
    async fn deliver(
        &self,
        session: &str,
        occurrence: &str,
        note: &str,
        summary: Option<&str>,
    ) -> Result<WakeDelivered, Unreachable>;
}

impl Reach for WakeEngine {
    async fn repeat_waiting(&self, session: &str, occurrence: &str, note: &str, summary: Option<&str>) -> Result<(), Unreachable> {
        WakeEngine::repeat_waiting(self, session, occurrence, note, summary).await
    }
    async fn deliver_watch(&self, session: &str, occurrence: &str, note: &str, summary: Option<&str>, observation: Option<&Observation>) -> Result<WakeDelivered, Unreachable> {
        if let Some(result) = observation {
            self.deliver_watch_result(session, occurrence, note, summary, &result.check, &result.output, result.after).await
        } else {
            Reach::deliver(self, session, occurrence, note, summary).await
        }
    }
    async fn session(&self, id: &str) -> Result<Option<Value>, Unreachable> {
        WakeEngine::session(self, id).await
    }
    async fn stopped(&self, session: &str) -> bool {
        WakeEngine::stopped(self, session).await
    }
    async fn takes_next_round(&self, session: &str, occurrence: &str) -> Result<Option<bool>, Unreachable> {
        WakeEngine::takes_next_round(self, session, occurrence).await
    }
    async fn deliver(
        &self,
        session: &str,
        occurrence: &str,
        note: &str,
        summary: Option<&str>,
    ) -> Result<WakeDelivered, Unreachable> {
        // (Those that waited for the person gather for nothing: they're here now.)
        if note.starts_with("Your watch (") && note.contains(" is paused:") || kuvo_store::at_computer::waited_for_return(occurrence) {
            WakeEngine::deliver(self, session, occurrence, note, summary).await
        } else {
            WakeEngine::deliver_routine(self, session, occurrence, note, summary).await
        }
    }
}

pub use kuvo_store::now_secs as now;

fn archived(session: &Value) -> bool {
    session["metadata"]["kuvo.archived"] == Value::Bool(true)
        || session["time"]["archived"].is_number()
}

/// `wake`'s next one, on its place's clock; none for one that comes once.
pub(super) fn next_of(folder: &Path, wake: &Wake, now: i64) -> Option<Wake> {
    let (due, repeat) = (wake.due?, wake.repeat.as_deref()?);
    if !clock::repeats(repeat.split('@').next().unwrap_or_default()) {
        return None;
    }
    let zone = clock::zone_of(folder);
    let repeat = clock::kept(&zone, due, repeat);
    let due = Some(clock::next(&zone, due, &repeat, now));
    Some(Wake { name: kept::name(due, &wake.letters, Some(&repeat)), due, repeat: Some(repeat), sending: None, ..wake.clone() })
}

/// Pins the conversation `wake` goes to before it's sent. Should its place be handed to another
/// meanwhile, one cut off is sent there again, where its name lets it in once. None: it's gone, as its
/// conversation was stopped.
pub(super) fn mark_sending(database: &Database, place: &str, wake: &Wake, session: &str) -> Kept<Option<String>> {
    database.write(|tables| {
        let Some(kept) = tables.wake(place, &wake.letters)?.filter(|kept| kept.name == wake.name) else { return Ok(None) };
        if kept.sending.is_none() {
            tables.put_wake(place, &Wake { sending: Some(session.to_owned()), ..kept.clone() })?;
        }
        Ok(kept.sending.or_else(|| Some(session.to_owned())))
    })
}

/// `wake` went to `session`: it's gone, or at its next time.
pub(super) fn complete(database: &Database, place: &str, wake: &Wake, delivery: String, session: String, next: Option<Wake>) -> Kept<()> {
    let at = kuvo_store::now_ms();
    let sent = Sent { letters: wake.letters.clone(), name: wake.name.clone(), delivery, session, made: wake.made, at };
    database.write(|tables| {
        tables.put_sent(place, &sent)?;
        tables.forget_sent(at - from_files::TRASH.as_millis() as i64)?;
        // (Its conversation may have ended meanwhile, and its place with it.)
        if tables.wake(place, &wake.letters)?.is_some_and(|now| now.name == wake.name) {
            match &next {
                Some(next) => tables.put_wake(place, next)?,
                None => drop(tables.remove_wake(place, &wake.letters)?),
            }
        }
        Ok(())
    })
}

/// Said: it's to be tried again.
fn undelivered(place: &Place, error: &Unreachable) -> Went {
    eprintln!("A wake-up of {} couldn't be sent, and is tried again: {error}", place.id);
    Went::Failed
}

/// How a place stands once its conversation is looked at.
enum Settled {
    GoesOn,
    /// Gone to the trash, or held.
    Stops,
    /// It's its bot's or its parent's now.
    HandedOver,
}

/// What became of one that was due.
enum Went {
    Settled,
    Failed,
    /// Its last one is still being asked about.
    Waits,
}

#[derive(Clone, Copy)]
pub(super) enum Jobs {
    Conversations,
    Bots,
    #[cfg(test)]
    All,
}

pub(crate) struct Round<'a, R: Reach> {
    pub places: &'a Places,
    pub turn: &'a tokio::sync::Mutex<()>,
    pub reach: &'a R,
    pub now: i64,
    pub(super) jobs: Jobs,
    /// Bot and conversation IDs held for this round only.
    pub held: BTreeSet<String>,
}

impl<R: Reach> Round<'_, R> {
    /// Whether `place` is looked at in this round. A delete cannot commit while its bot is
    /// unreadable: that bot's work waits too, with any its conversation has of its own.
    fn looks_at(&self, place: &Place, session: &str, bots: &BTreeMap<String, String>, unreadable: &BTreeSet<String>) -> bool {
        let owner = bots.get(session);
        let is_bot = place.session.is_none() || owner.is_some();
        let included = match self.jobs {
            Jobs::Conversations => !is_bot,
            Jobs::Bots => is_bot,
            #[cfg(test)]
            Jobs::All => true,
        };
        included && ![place.id.as_str(), session].into_iter().chain(owner.map(String::as_str))
            .any(|id| self.held.contains(id) || unreadable.contains(id))
    }

    fn unreadable(&self, bots: &BTreeMap<String, String>) -> BTreeSet<String> {
        bots.values().filter(|id| crate::bots::here::BotHere::read(&self.places.bots, id).is_none())
            .cloned().collect()
    }

    /// Each due wake-up sent, place by place. False where one's couldn't be read or saved: what's
    /// due there didn't go, and is soon to be tried again.
    pub async fn wakes(&self) -> bool {
        let _step = kuvo_telemetry::steps::step("kuvo_work::wakes::fire::wakes");
        // An interrupted restore must finish before its records can fire.
        if self.places.home.join("backup/restoring").exists() {
            return true;
        }
        expire_trash(&self.places.home.join("trash"));
        let bots = self.places.bot_sessions();
        let unreadable = self.unreadable(&bots);
        let places = match self.places.all() {
            Ok(places) => places,
            Err(error) => {
                eprintln!("Kuvo could not read the wake-ups: {error}");
                return false;
            }
        };
        let mut whole = true;
        for (place, session) in places {
            if !self.looks_at(&place, &session, &bots, &unreadable) {
                continue;
            }
            match self.place(&place, &session).await {
                Ok(done) => whole &= done,
                Err(error) => {
                    eprintln!("Kuvo could not send the wake-ups of {}: {error}", place.id);
                    whole = false;
                }
            }
        }
        whole
    }

    /// False where what it had is another's now, which this round may have passed already, or one that
    /// has just come due waits for an answer that comes at any moment.
    async fn place(&self, place: &Place, session: &str) -> Kept<bool> {
        if place.hold.is_some() && (place.moving() || !matches!(self.settle(place, true).await?, Settled::GoesOn)) {
            return Ok(true);
        }
        if place.retry.is_some_and(|(at, _)| at > self.now) {
            return Ok(true);
        }
        let database = &self.places.database;
        let wakes = database.read(|tables| tables.wakes(&place.id))?;
        if wakes.is_empty() && database.read(|tables| tables.count(&place.id))?.1 == 0 {
            return Ok(true);
        }
        match self.settle(place, false).await? {
            Settled::GoesOn => {}
            Settled::Stops => return Ok(true),
            Settled::HandedOver => return Ok(false),
        }
        let (mut failed, mut soon) = (false, false);
        for wake in wakes.iter().filter(|wake| wake.due.is_some_and(|due| due <= self.now)) {
            match self.send(place, session, wake).await? {
                Went::Settled => {}
                Went::Failed => failed = true,
                // (An agent that doesn't answer is waited for at the usual pace.)
                Went::Waits => soon |= wake.due.is_some_and(|due| self.now - due < super::ROUND.as_secs() as i64),
            }
        }
        let retry = failed.then(|| {
            let wait = place.retry.map_or(5, |(_, wait)| (wait * 2).min(1_800));
            (self.now + wait, wait)
        });
        if retry != place.retry {
            self.change(place, |place| place.retry = retry)?;
        }
        Ok(!soon)
    }

    /// Changes `place` as it's kept now, where that changes anything. One held or let go since it was
    /// read stays as it is.
    fn change(&self, place: &Place, change: impl Fn(&mut Place)) -> Kept<()> {
        let mut wanted = place.clone();
        change(&mut wanted);
        if wanted == *place {
            return Ok(());
        }
        self.places.database.write(|tables| match tables.place(&place.id)? {
            Some(mut kept) if kept.hold == place.hold => {
                change(&mut kept);
                tables.put_place(&kept)
            }
            _ => Ok(()),
        })
    }

    /// Sends `wake`, in its turn, as it's kept by then.
    async fn send(&self, place: &Place, session: &str, wake: &Wake) -> Kept<Went> {
        let _turn = self.turn.lock().await;
        let database = &self.places.database;
        let now = database.read(|tables| {
            let held = tables.place(&place.id)?.is_none_or(|place| place.hold.is_some());
            Ok::<_, kuvo_store::sqlite::Error>(tables.wake(&place.id, &wake.letters)?.filter(|now| !held && now.name == wake.name).zip(Some(tables.last_sent(&place.id, &wake.letters)?)))
        })?;
        let Some((wake, last)) = now.filter(|_| self.places.stays(place, session)) else { return Ok(Went::Settled) };
        // (A repeating one whose last still waits there goes with that one.)
        let mut waits = None;
        if wake.repeat.is_some() && let Some(last) = last {
            match self.reach.takes_next_round(&last.session, &last.delivery).await {
                Ok(Some(true)) => waits = Some(last),
                Ok(Some(false)) => {}
                // (Its last was cut off, and its agent is being asked whether it had it: it stays
                // due, and holds up none of the others.)
                Ok(None) => return Ok(Went::Waits),
                Err(error) => return Ok(undelivered(place, &error)),
            }
        }
        let (delivery, recipient) = match waits {
            Some(last) => {
                if let Err(error) = self.reach.repeat_waiting(&last.session, &last.delivery, &wake.note, wake.summary.as_deref()).await {
                    return Ok(undelivered(place, &error));
                }
                (last.delivery, last.session)
            }
            None => {
                kuvo_telemetry::origins::mark(session, kuvo_telemetry::catalog::StartedBy::WakeUp);
                let Some(recipient) = mark_sending(database, &place.id, &wake, session)? else { return Ok(Went::Settled) };
                let kind = if wake.repeat.as_deref().and_then(listing::every).is_some() {
                    kuvo_telemetry::catalog::RoutineKind::Repeating
                } else {
                    kuvo_telemetry::catalog::RoutineKind::OneOff
                };
                if let Err(error) = self.reach.deliver(&recipient, &wake.name, &wake.note, wake.summary.as_deref()).await {
                    kuvo_telemetry::routines::undelivered(kind);
                    return Ok(undelivered(place, &error));
                }
                let late = wake.due.map(|due| u64::try_from(kuvo_store::now_ms() - due * 1000).unwrap_or(0));
                kuvo_telemetry::routines::started(session, kind, late);
                (wake.name.clone(), recipient)
            }
        };
        let next = next_of(&self.places.folder(place), &wake, self.now);
        complete(database, &place.id, &wake, delivery, recipient, next)?;
        Ok(Went::Settled)
    }

    /// A conversation's own place as its engine has the conversation now: one that's gone goes to
    /// the trash rather than being tried for ever; one archived is held as archiving holds it; a
    /// subagent's goes to the conversation that started it; and it works where its conversation
    /// does. A bot's always goes on. `held`: only looked at, as a held one is let go once its
    /// conversation is gone or (held as archived) back.
    async fn settle(&self, place: &Place, held: bool) -> Kept<Settled> {
        let on = |on| if on { Settled::GoesOn } else { Settled::Stops };
        let Some(session) = &place.session else { return Ok(on(!held)) };
        let Ok(found) = self.reach.session(session).await else { return Ok(on(!held)) };
        let Some(found) = found else {
            self.places.retire(&place.id, &self.places.home.join("trash").join(format!("wakes-{session}-{}", self.now)))?;
            return Ok(Settled::Stops);
        };
        let gone = archived(&found);
        if held {
            let back = place.hold.as_deref() == Some("archived") && !gone;
            self.change(place, |place| if back { place.hold = None })?;
            return Ok(on(back));
        }
        let directory = found["location"]["directory"].as_str().filter(|directory| !directory.is_empty());
        self.change(place, |place| {
            if gone {
                place.hold = Some("archived".into());
            } else if let Some(directory) = directory {
                place.directory = directory.to_owned();
            }
        })?;
        if gone {
            return Ok(Settled::Stops);
        }
        let Some(parent) = found["parentID"].as_str().filter(|id| folder::session_id(id)) else { return Ok(Settled::GoesOn) };
        // (While what that one has can't be read, these stay where they are, and wait.)
        let unread = |id: &str| self.places.read_of(id, |_| Ok(())).is_err();
        // To its bot's place, if it's a bot's.
        let bot = names(&self.places.bots).into_iter().find(|id| text(&self.places.bots.join(id).join("session")).trim() == parent);
        let to = match bot {
            Some(id) => {
                if let Err(error) = from_files::take_brought(&self.places.home, &id) {
                    return if unread(&id) { Ok(Settled::Stops) } else { Err(error) };
                }
                Place { id, ..Place::default() }
            }
            None => Place { id: parent.to_owned(), session: Some(parent.to_owned()), directory: place.directory.clone(), ..Place::default() },
        };
        self.places.database.write(|tables| {
            if from_files::known_of(tables, &to.id).is_err() {
                return Ok(Settled::Stops);
            }
            let there = tables.place(&to.id)?;
            // (What moves away is packed already: they go to it once it's there or stays.)
            if there.as_ref().is_some_and(Place::moving) || tables.place(&place.id)?.is_none_or(|kept| kept.hold != place.hold) {
                return Ok(Settled::Stops);
            }
            if there.is_none() {
                tables.put_place(&to)?;
            }
            tables.hand_over(&place.id, &to.id)?;
            Ok(Settled::HandedOver)
        })
    }

    /// Each place's watches that are due: what changed wakes its conversation with what its check
    /// prints now; one that can't go is told at the next round.
    pub async fn watches(&self, env: &kuvo_os::platform::Environment) {
        let bots = self.places.bot_sessions();
        let unreadable = self.unreadable(&bots);
        for (place, session) in self.places.active().unwrap_or_default() {
            if !self.looks_at(&place, &session, &bots, &unreadable) {
                continue;
            }
            let watches = match self.places.database.read(|tables| tables.watches(&place.id)) {
                Ok(watches) => watches,
                Err(error) => {
                    eprintln!("Kuvo could not read the watches of {}: {error}", place.id);
                    continue;
                }
            };
            if watches.is_empty()
                || place.session.is_some() && matches!(self.reach.session(&session).await, Ok(Some(found)) if archived(&found))
                || self.reach.stopped(&session).await
            {
                continue;
            }
            for Watch { letters, .. } in watches {
                if let Err(error) = self.watch(&place, &session, &letters, env).await {
                    eprintln!("Kuvo could not settle watch {letters}: {error}");
                }
            }
        }
    }

    /// What this round made of `was`: when it's next looked at and what was read, saved over the watch as
    /// it's kept by now. What the person allowed is theirs. False where nothing is saved: it was
    /// cancelled meanwhile, or allowed while it was found to wait, and the next round looks again.
    fn keep(&self, place: &Place, was: &Watch, made: &Watch) -> Kept<bool> {
        self.places.database.write(|tables| {
            let Some(now) = tables.watch(&place.id, &was.letters)? else { return Ok(false) };
            let changed = (&now.reading.consent, now.reading.waits) != (&was.reading.consent, was.reading.waits);
            if changed && made.reading.waits.is_some() {
                return Ok(false);
            }
            let reading = kept::Reading { consent: now.reading.consent.clone(), ..made.reading.clone() };
            tables.put_watch(&place.id, &Watch { next: made.next, reading, ..now })?;
            Ok(true)
        })
    }

    /// The watch `letters`, as it's kept by its turn: those before it may have taken minutes.
    async fn watch(&self, place: &Place, session: &str, letters: &str, env: &kuvo_os::platform::Environment) -> Kept<()> {
        let Some(was) = self.places.database.read(|tables| tables.watch(&place.id, letters))? else { return Ok(()) };
        let mut watch = was.clone();
        if watch.reading.alert.is_none() {
            let Some(period) = period(&watch.every).filter(|_| watch.reading.paused.is_none() && watch.next <= self.now) else { return Ok(()) };
            let mut token = [0u8; 16];
            getrandom::fill(&mut token).map_err(std::io::Error::other)?;
            let token = hex::encode(token);
            // Each time by the mode and rules its conversation goes by here now, as its agent's own
            // commands. (One that can't be read, or checked, waits for the next round.)
            let Ok(Some(found)) = self.reach.session(session).await else { return Ok(()) };
            let directory = self.places.watch_directory(place);
            let weighed = weigh(&self.places.home, &found, directory.clone(), &watch.check).await?;
            if let Some(why) = weighed.waits(&watch.reading) {
                let told = watch.reading.waits == Some(why);
                watch = waiting(watch, why, (!told).then_some(token), self.now);
                if !self.keep(place, &was, &watch)? || told {
                    return Ok(());
                }
                return self.tell(place, session, &watch.letters).await;
            }
            watch.reading.waits = None;
            kuvo_os::process::wait_for_background_memory().await;
            let (check, run, env) = (watch.check.clone(), self.places.run.clone(), env.clone());
            let printed = tokio::task::spawn_blocking(move || check::run(&check, &directory, &run, &env)).await;
            let output = printed.ok().and_then(|reading| if let Reading::Printed(output) = reading { Some(output) } else { None });
            watch = looked(watch, period, output, &token, self.now);
            if !self.keep(place, &was, &watch)? || watch.reading.alert.is_none() {
                return Ok(());
            }
        }
        self.tell(place, session, &watch.letters).await
    }

    /// Tells a watch's change, in its turn, as it's kept by then.
    async fn tell(&self, place: &Place, session: &str, letters: &str) -> Kept<()> {
        let _turn = self.turn.lock().await;
        let database = &self.places.database;
        let now = database.read(|tables| {
            let held = tables.place(&place.id)?.is_none_or(|place| place.hold.is_some());
            Ok::<_, kuvo_store::sqlite::Error>(tables.watch(&place.id, letters)?.filter(|_| !held))
        })?;
        let Some(mut watch) = now.filter(|_| self.places.stays(place, session)) else { return Ok(()) };
        let Some(mut alert) = watch.reading.alert.clone() else { return Ok(()) };
        let recipient = alert.sending.get_or_insert_with(|| session.to_owned()).clone();
        if watch.reading.alert.as_ref() != Some(&alert) {
            watch.reading.alert = Some(alert.clone());
            database.write(|tables| tables.put_watch(&place.id, &watch))?;
        }
        kuvo_telemetry::origins::mark(session, kuvo_telemetry::catalog::StartedBy::WakeUp);
        let kind = kuvo_telemetry::catalog::RoutineKind::Watch;
        let name = format!("watch:{letters}:{}", alert.id);
        if let Err(error) = self.reach.deliver_watch(&recipient, &name, alert.message.trim_end_matches('\n'), watch.summary.as_deref(), alert.observation.as_ref()).await {
            undelivered(place, &error);
            kuvo_telemetry::routines::undelivered(kind);
            return Ok(());
        }
        (watch.reading.last, watch.reading.seen, watch.reading.alert) = (Some(alert.sum), None, None);
        database.write(|tables| match tables.watch(&place.id, letters)? {
            Some(_) => tables.put_watch(&place.id, &watch),
            None => Ok(()),
        })?;
        kuvo_telemetry::routines::started(session, kind, None);
        Ok(())
    }
}

/// How often a watch's check runs (s): 5m or more, 2h, 1d.
pub(crate) fn period(every: &str) -> Option<i64> {
    let (count, unit) = every.split_at_checked(every.len().checked_sub(1)?)?;
    if count.is_empty()
        || count.len() > 6
        || count.starts_with('0')
        || !count.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let count: i64 = count.parse().ok()?;
    match unit {
        "m" if count >= 5 => Some(count * 60),
        "h" => Some(count * 3_600),
        "d" => Some(count * 86_400),
        _ => None,
    }
}

/// How many runs in a row may each print something new before a watch is paused: its check
/// prints what changes every time (a clock, an ad), so a real change can't be told apart.
const UNSTEADY_RUNS: i64 = 3;

/// How long until a watch whose check may not run is looked at again (s).
const WAITS_FOR: i64 = 300;

/// `watch`, whose check may not run now: it waits, and its conversation is told (`id`) once why.
fn waiting(mut watch: Watch, why: Waits, id: Option<String>, now: i64) -> Watch {
    let (letters, every, note) = (&watch.letters, &watch.every, &watch.note);
    let check_line = watch.check.split('\n').next().unwrap_or_default();
    let why_and_until = match why {
        Waits::Asks | Waits::Ruled => format!("its check, {check_line}, needs the user's OK on this computer. It goes on by itself once they allow it, under Wake-ups in this conversation. Tell them if it matters now"),
        Waits::Refused => format!("Settings › Permissions on this computer don't let its check run, {check_line}. It goes on by itself once they do"),
    };
    let message = format!("Your watch ({letters}, every {every}) is paused: {why_and_until}. It was for: {note}\n");
    watch.next = now + WAITS_FOR;
    watch.reading.waits = Some(why);
    // (What it last heard stays, for when it goes on.)
    let sum = watch.reading.last.clone().unwrap_or_default();
    watch.reading.alert = id.map(|id| Alert { id, sum, message, observation: None, sending: None });
    watch
}

/// `watch` after its check ran at `now` and printed `output`, compared with what its conversation
/// last heard (`last`). A run that's no reading (none) is never a change. A change counts when two
/// readings in a row agree and differ from `last`: the one that saw it (`seen`) and a second look
/// two minutes later. One whose runs each print something new (`streak`, against the run before:
/// `previous`) is paused instead, and its conversation told why.
fn looked(mut watch: Watch, period: i64, output: Option<String>, id: &str, now: i64) -> Watch {
    let reading = &mut watch.reading;
    let seen = reading.seen;
    watch.next = Some(seen.unwrap_or(now) + period).filter(|next| *next > now).unwrap_or(now + period);
    let Some(output) = output else { return watch };
    let sum = check::sum(&output);
    reading.streak = if reading.previous.as_ref().is_some_and(|previous| *previous != sum) { reading.streak + 1 } else { 0 };
    reading.previous = Some(sum.clone());
    let unsteady = reading.streak >= UNSTEADY_RUNS;
    let last = reading.last.as_deref().unwrap_or_default();
    if !last.starts_with("2/") || last == sum && !unsteady {
        reading.last = Some(sum);
        reading.seen = None;
        return watch;
    }
    // A first look at a change, or a second that doesn't agree with it: look again.
    if !unsteady && (reading.streak > 0 || seen.is_none()) {
        reading.seen = Some(now);
        watch.next = now + 120;
        return watch;
    }
    let prints = if output.is_empty() { "now prints nothing.".to_owned() } else { format!("now prints:\n{output}") };
    let (letters, every, note) = (&watch.letters, &watch.every, &watch.note);
    let check_line = watch.check.split('\n').next().unwrap_or_default();
    let message = if unsteady {
        let why = format!("its check, {check_line}, printed something different on each of its last {UNSTEADY_RUNS} runs");
        let message = format!(
            "Your watch ({letters}, every {every}) is paused: {why}, so a real change can't be told apart. Make the check print only what you watch, then cancel {letters} and set it again. It was for: {note}\nIt {prints}\n"
        );
        reading.paused = Some(why);
        message
    } else {
        format!("{note}\n\nYour watch ({letters}, every {every}) saw a change. Its check, {check_line}, {prints}\n")
    };
    let after = u64::try_from(seen.unwrap_or(now).saturating_sub(period)).unwrap_or(0).saturating_mul(1000);
    let observation = (!unsteady).then(|| Observation { check: watch.check.clone(), output, after });
    reading.alert = Some(Alert { id: id.to_owned(), sum, message, observation, sending: None });
    watch
}

/// Wake-ups of conversations that ended are kept in the trash a month, then go for good.
fn expire_trash(trash: &Path) {
    for name in names(trash) {
        if !name.starts_with("wakes-") {
            continue;
        }
        let path = trash.join(&name);
        let old = fs::metadata(&path)
            .and_then(|meta| meta.modified())
            .ok()
            // Compare the file modification time as SystemTime.
            .and_then(|at| SystemTime::now().duration_since(at).ok())
            .is_some_and(|age| age > from_files::TRASH);
        if old {
            let _ = fs::remove_dir_all(&path);
        }
    }
}

#[cfg(test)]
mod tests;
