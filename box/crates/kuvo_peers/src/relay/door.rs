//! The relay can't read or make mail but could deliver it again, days later. Each ordinary
//! envelope carries a number inside the seal. Only a number higher than the last remembered
//! from that computer reaches the reader.
//! That order holds from seal to door: one task seals all ordinary mail and writes it to one
//! connection, and the relay takes nothing more from a connection that was replaced.
//!
//! A number is the time it was sent at, in microseconds, or one more than the last. The sender
//! keeps its own **ahead** of what it used, so after a crash, or with its clock set back, it still
//! goes on above it. The receiver schedules a save within ten seconds of the first number,
//! a switch into or out of numbering, or mail that changes something. A clean stop saves the rest.
//! A crash can lose recent numbers and older status. With a full disk both go on in memory.
//! After a rollback to a version without numbers, undated mail can count again.
use super::Envelope;
use kuvo_store::messages::{Messages, numbers::{self, Heard}};
use kuvo_wire::keys::{decode_exact, encode};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};
use tokio::{sync::{Notify, watch}, time::{self, Instant}};

type Key = [u8; 32];

const NUMBER: &str = "n";
/// Said to a computer whose mail was refused: the number to go on from.
const HEARD: &str = "heardUpTo";
const DAY: u64 = 24 * 60 * 60 * 1_000_000;
/// The highest a number gets (what JSON holds exactly: the year 2255).
const MOST: u64 = (1 << 53) - 1;
/// How soon what mail changed is kept. Until then a crash forgets that it came.
const SOON: Duration = Duration::from_secs(10);
const TELL_AGAIN: Duration = Duration::from_secs(30);
const READ_WITHIN: Duration = Duration::from_secs(10);
/// How soon a read or a write that failed is tried again.
const AGAIN: Duration = Duration::from_secs(60);
/// Whether it only says how things are now, and is said again or asked for again, like the minute's
/// mail and the main computer's sign of life. Once numbering is established these reports
/// don't schedule writes of their own.
fn is_status(envelope: &Envelope) -> bool {
    let only = |value: &Value, field: &str| value.as_object().is_some_and(|value| value.keys().all(|each| each == field));
    envelope.0.iter().all(|(field, value)| match field.as_str() {
        "at" | "activity" | "agentsAt" | "agents" | "agentsDelta" | "models" | "modelsAre" | "limits" | "usageAt"
        | "atComputer" | "sessionFollows" | "sessionFollow" | "setupListsAt" | "setupListsCheck" | "setupListsHas"
        | "archiveAt" | "planHint" | "noticeAt" | "noticeMarksAt" | "still" => true,
        "docs" => only(value, "same"),
        // The minute's check (copyAt on older computers) can also travel
        // with a change or its receipt. Only the check on its own is idle.
        "workQueue" => only(value, "check") || only(value, "copyAt"),
        "setupAuthority" => value["kind"] == "lease-changed",
        _ => false,
    })
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Entry {
    Open,
    /// It was here, or an answer meant for this door. It goes no further.
    Shut,
    /// Not higher than what was heard. Its sender is told this, to go on above it.
    Tell(Envelope),
}

#[derive(Default)]
struct State {
    /// The last number used here, and how far they're kept.
    last: u64,
    ahead: u64,
    heard: HashMap<Key, Heard>,
    saved: HashMap<Key, Heard>,
    told: HashMap<Key, Instant>,
    due: Option<Instant>,
    /// After a write that failed: not before this, whatever comes.
    waits: Option<Instant>,
    /// Kuvo stops: what comes now isn't acted on, as it couldn't be kept.
    closed: bool,
}

#[derive(Clone)]
pub(super) struct Door {
    kept: Option<Arc<Messages>>,
    state: Arc<Mutex<State>>,
    /// Something is to be kept earlier than before.
    sooner: Arc<Notify>,
    /// Whether what was kept has been read. Nothing is written before.
    read: Arc<watch::Sender<bool>>,
    /// One write at a time.
    writing: Arc<tokio::sync::Mutex<()>>,
}

fn now() -> u64 {
    kuvo_store::now_ms_u64().saturating_mul(1000)
}

/// Leave a day for the reservation on disk and room to send at one number per microsecond
/// until the clock reaches the proposed time. Measure from the clock, never from a previous
/// correction, so successive corrections can't spend that room.
fn correction(value: &Value, last: u64, now: u64) -> Option<u64> {
    let heard = value.as_u64()?;
    let room = (MOST - DAY).saturating_sub(heard);
    (heard > last && room >= heard.saturating_sub(now).max(1)).then_some(heard)
}

pub(super) fn is_numbered(envelope: &Envelope) -> bool {
    envelope.0.get(NUMBER).is_some_and(Value::is_u64)
}

/// A piece of an update: signed by itself, and beta 103 takes it only with exactly these fields, so
/// it has no number.
pub(super) fn is_release_part(envelope: &Envelope) -> bool {
    envelope.0.keys().all(|field| matches!(field.as_str(), "at" | "release"))
        && envelope.0.get("release").is_some_and(|release| {
            release.get("part").and_then(Value::as_u64).is_some()
                || release.get("i").and_then(Value::as_u64).is_some()
                    && release.get("d").and_then(Value::as_str).is_some()
        })
}

impl Door {
    pub fn new(kept: Option<Arc<Messages>>) -> Self {
        Self { kept, state: Arc::default(), sooner: Arc::default(), read: Arc::new(watch::Sender::new(false)), writing: Arc::default() }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Reads what was kept, and from then on keeps what's new when it's due. For as long as it's
    /// polled.
    pub async fn tend(self) {
        while let Err(error) = self.load().await {
            eprintln!("Which mail already came can't be read: {error}");
            time::sleep(AGAIN).await;
        }
        loop {
            let due = self.state().due;
            tokio::select! {
                () = async { time::sleep_until(due.expect("due")).await }, if due.is_some() => self.keep().await,
                () = self.sooner.notified() => {}
            }
        }
    }

    /// Until what was kept is read, before the first connection. A disk that takes long isn't waited
    /// for, as mail goes without it: what it says counts once it's there.
    pub async fn ready(&self) {
        if self.kept.is_none() { return; }
        let _ = time::timeout(READ_WITHIN, self.read.subscribe().wait_for(|read| *read)).await;
    }

    async fn load(&self) -> std::io::Result<()> {
        let Some(kept) = &self.kept else { return Ok(()) };
        let (said, heard) = kept.change(numbers::all).await?;
        let mut state = self.state();
        state.last = state.last.max(said);
        for (key, heard) in heard.into_iter().filter_map(|(key, heard)| Some((decode_exact::<32>(&key)?, heard))) {
            state.saved.insert(key, heard);
            let known = state.heard.entry(key).or_insert(heard);
            if known.n < heard.n { *known = heard; }
        }
        drop(state);
        self.read.send_replace(true);
        Ok(())
    }

    /// `envelope` with its number, as it's sealed.
    pub fn numbered(&self, envelope: &Envelope) -> Envelope {
        let mut mail = envelope.clone();
        if !is_release_part(envelope) {
            mail.0.insert(NUMBER.into(), self.next(now()).into());
        }
        mail
    }

    fn next(&self, now: u64) -> u64 {
        let mut state = self.state();
        state.last = now.max(state.last + 1).min(MOST);
        if state.last + DAY / 2 > state.ahead { self.keep_within(&mut state, Duration::ZERO); }
        state.last
    }

    fn keep_within(&self, state: &mut State, wait: Duration) {
        let at = (Instant::now() + wait).max(state.waits.unwrap_or_else(Instant::now));
        if self.kept.is_some() && state.due.is_none_or(|due| at < due) {
            state.due = Some(at);
            self.sooner.notify_one();
        }
    }

    /// Whether mail that `key` sealed comes in, its number taken out.
    pub fn enter(&self, key: Key, envelope: &mut Envelope) -> Entry {
        self.enter_at(key, envelope, now())
    }

    fn enter_at(&self, key: Key, envelope: &mut Envelope, now: u64) -> Entry {
        let number = envelope.0.shift_remove(NUMBER).and_then(|n| n.as_u64());
        // (Whatever its number: with both computers' own lost, each would refuse the other's. It
        // only ever raises a number, and said again it changes nothing.)
        if let Some(heard) = envelope.0.get(HEARD) {
            let mut state = self.state();
            if let Some(heard) = correction(heard, state.last, now) {
                state.last = heard;
                self.keep_within(&mut state, Duration::ZERO);
            }
            return Entry::Shut;
        }
        let at = envelope.0.get("at").and_then(Value::as_i64);
        let mut state = self.state();
        if state.closed { return Entry::Shut; }
        let known = state.heard.get(&key).copied();
        let Some(n) = number else {
            // COMPAT(2027-06-26): beta 104 and earlier number nothing. Goes when no supported release does.
            let Some(known) = known else { return Entry::Open };
            if is_release_part(envelope) { return Entry::Open; }
            // Even after a rollback, keep the date of the last numbered mail as a floor.
            // Earlier versions send some mail (including vaultCopies) without a date.
            if known.unnumbered && !envelope.0.contains_key("at") { return Entry::Open; }
            if at.is_none_or(|at| at <= known.at) { return Entry::Shut; }
            if known.unnumbered { return Entry::Open; }
            if !["agents", "activity"].iter().any(|field| envelope.0.contains_key(*field)) {
                return Entry::Shut;
            }
            state.heard.insert(key, Heard { unnumbered: true, ..known });
            self.keep_within(&mut state, SOON);
            return Entry::Open;
        };
        // (Never heard of: nothing from more than a day ago. A clock that wrong reaches no website.)
        if n <= known.map_or(now.saturating_sub(DAY), |known| known.n) {
            let floor = known.map_or(now, |known| known.n);
            if state.told.get(&key).is_some_and(|told| told.elapsed() < TELL_AGAIN) {
                return Entry::Shut;
            }
            state.told.retain(|_, told| told.elapsed() < TELL_AGAIN);
            state.told.insert(key, Instant::now());
            return Entry::Tell(Envelope(json!({"at": kuvo_store::now_ms(), HEARD: floor}).as_object().expect("an object").clone()));
        }
        // (Dated by a clock far ahead, it counts as at most a day from now, or the computer couldn't go
        // back a version until then. Undated, it's from when its number says, or from now if that's
        // earlier.)
        let here = i64::try_from(now / 1000).unwrap_or(i64::MAX);
        let at = at.unwrap_or_else(|| here.min((n / 1000) as i64)).min(here + (DAY / 1000) as i64);
        state.heard.insert(key, Heard { n, at: known.map_or(at, |known| known.at.max(at)), unnumbered: false });
        if known.is_none_or(|known| known.unnumbered) || !is_status(envelope) { self.keep_within(&mut state, SOON); }
        Entry::Open
    }

    /// Keeps what's new since it last was.
    async fn keep(&self) {
        let _one = self.writing.lock().await;
        let ahead = {
            let mut state = self.state();
            state.due = None;
            (state.last > 0 && state.last + DAY / 2 > state.ahead).then_some(state.last + DAY)
        };
        self.write(ahead, false).await;
    }

    /// Keeps all of it exactly, as Kuvo stops, and lets no more in.
    pub async fn close(&self) {
        self.state().closed = true;
        let _one = self.writing.lock().await;
        // (What was kept wasn't read yet: it stays as it is.)
        if !*self.read.borrow() { return; }
        // (Mail that still goes after this is kept ahead again, as far as there's time.)
        let last = { let mut state = self.state(); state.ahead = 0; state.last };
        self.write((last > 0).then_some(last), true).await;
    }

    async fn write(&self, said: Option<u64>, exactly: bool) {
        let Some(kept) = &self.kept else { return };
        let rows: Vec<_> = {
            let state = self.state();
            state.heard.iter().filter(|(key, heard)| state.saved.get(*key) != Some(heard)).map(|(key, heard)| (*key, *heard)).collect()
        };
        if rows.is_empty() && said.is_none() { return; }
        #[cfg(debug_assertions)]
        if std::env::var_os("KUVO_TEST_RELAY_TRAFFIC").is_some() { eprintln!("mail-numbers kept"); }
        let write = rows.clone();
        let done = kept.change(move |db| {
            for (key, heard) in write { numbers::keep_heard(db, &encode(&key), heard)?; }
            match said {
                Some(last) if exactly => numbers::keep_said(db, last),
                Some(ahead) => numbers::keep_ahead(db, ahead),
                None => Ok(()),
            }
        }).await;
        let mut state = self.state();
        match done {
            Ok(()) => {
                state.saved.extend(rows);
                state.waits = None;
                if let Some(said) = said { state.ahead = said; }
            }
            Err(error) => {
                eprintln!("Which mail already came can't be kept: {error}");
                state.waits = Some(Instant::now() + AGAIN);
                state.due = state.waits;
                self.sooner.notify_one();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HER: Key = [1; 32];
    const NOW: u64 = 1_800_000_000_000_000;

    fn mail(value: Value) -> Envelope {
        Envelope(value.as_object().expect("an object").clone())
    }

    fn numbered(n: u64) -> Envelope {
        mail(json!({"at": n / 1000, "vaultCopies": {}, "n": n}))
    }

    fn told(entry: Entry) -> Envelope {
        match entry { Entry::Tell(answer) => answer, other => panic!("{other:?}") }
    }

    #[tokio::test(start_paused = true)]
    async fn mail_comes_in_once_and_never_after_later_mail() {
        let door = Door::new(None);
        let mut first = numbered(NOW + 1);
        assert_eq!(door.enter_at(HER, &mut first, NOW), Entry::Open);
        assert_eq!(first, mail(json!({"at": NOW / 1000, "vaultCopies": {}})), "its number stays at the door");
        assert_eq!(door.enter_at(HER, &mut numbered(NOW + 5), NOW), Entry::Open);
        assert_eq!(told(door.enter_at(HER, &mut numbered(NOW + 1), NOW)).0[HEARD], NOW + 5);
        assert_eq!(door.enter_at(HER, &mut numbered(NOW + 5), NOW), Entry::Shut, "its sender is told once in a while");
        tokio::time::advance(TELL_AGAIN).await;
        told(door.enter_at(HER, &mut numbered(NOW + 5), NOW));
        assert_eq!(door.enter_at([2; 32], &mut numbered(NOW + 1), NOW), Entry::Open, "each computer has numbers of its own");
    }

    #[tokio::test]
    async fn the_first_mail_ever_isnt_an_old_one() {
        let door = Door::new(None);
        told(door.enter_at(HER, &mut numbered(NOW - DAY), NOW));
        assert_eq!(door.enter_at(HER, &mut numbered(NOW - DAY + 1), NOW), Entry::Open);
    }

    #[tokio::test]
    async fn numbers_only_rise_also_with_the_clock_set_back() {
        let door = Door::new(None);
        assert_eq!([door.next(NOW), door.next(NOW), door.next(NOW - DAY), door.next(NOW + 9)], [NOW, NOW + 1, NOW + 2, NOW + 9]);
    }

    #[tokio::test]
    async fn a_correction_leaves_room_to_send_and_restart() {
        let home = tempfile::tempdir().unwrap();
        let kept = Messages::of(home.path());
        let door = Door::new(Some(kept.clone()));
        door.load().await.unwrap();
        let correct = |n| {
            assert_eq!(door.enter_at(HER, &mut mail(json!({"heardUpTo": n})), NOW), Entry::Shut);
        };
        let limit = NOW + (MOST - NOW - DAY) / 2;
        for n in [limit + 1, MOST - DAY, MOST - 1, MOST, u64::MAX] {
            correct(n);
            assert!(door.state().due.is_none(), "nothing to save for {n}");
        }
        assert_eq!(door.next(NOW), NOW);
        correct(limit);
        correct(limit + 1);
        assert_eq!(door.next(NOW), limit + 1);
        door.keep().await;
        let restarted = Door::new(Some(kept));
        restarted.load().await.unwrap();
        assert_eq!(restarted.next(NOW), limit + 2 + DAY);
        assert_eq!(restarted.next(NOW), limit + 3 + DAY);
    }

    #[tokio::test]
    async fn both_with_their_own_number_lost_find_back_to_each_other() {
        let (one, other) = (Door::new(None), Door::new(None));
        let (one_key, other_key) = ([1; 32], [2; 32]);
        // Each heard from the other at a time its clock was far ahead.
        assert_eq!(one.enter_at(other_key, &mut numbered(NOW + 90 * DAY), NOW), Entry::Open);
        assert_eq!(other.enter_at(one_key, &mut numbered(NOW + 80 * DAY), NOW), Entry::Open);
        let send = |from: &Door| { let mut mail = mail(json!({"at": 1, "docs": {}})); mail.0.insert(NUMBER.into(), from.next(NOW).into()); mail };
        let mut answer = told(other.enter_at(one_key, &mut send(&one), NOW));
        answer.0.insert(NUMBER.into(), other.next(NOW).into());
        assert_eq!(one.enter_at(other_key, &mut answer, NOW), Entry::Shut);
        assert_eq!(other.enter_at(one_key, &mut send(&one), NOW), Entry::Open);
        assert!(one.next(NOW) > NOW + 80 * DAY);
        one.enter_at(other_key, &mut mail(json!({"at": 1, "heardUpTo": u64::MAX})), NOW);
        assert!(one.next(NOW) < NOW + 81 * DAY, "no number that can't be");
    }

    #[tokio::test]
    async fn mail_of_an_earlier_version_comes_in_until_its_computer_numbers_its_mail() {
        let door = Door::new(None);
        let dated = |at: u64| mail(json!({"at": at, "docs": {}}));
        assert_eq!(door.enter_at(HER, &mut dated(5), NOW), Entry::Open);
        assert_eq!(door.enter_at(HER, &mut mail(json!({"vaultCopies": {}})), NOW), Entry::Open);
        assert_eq!(door.enter_at(HER, &mut numbered(NOW + 1000), NOW), Entry::Open);
        assert_eq!(door.enter_at(HER, &mut dated(5), NOW), Entry::Shut);
        assert_eq!(door.enter_at(HER, &mut mail(json!({"vaultCopies": {}})), NOW), Entry::Shut);
        assert_eq!(door.enter_at(HER, &mut dated(NOW / 1000 + 5), NOW), Entry::Shut, "nor one only dated later");
        // It went back to that version. Without a date its mail can't be told apart.
        let how = |at: u64| mail(json!({"at": at, "agents": {}}));
        assert_eq!(door.enter_at(HER, &mut how(5), NOW), Entry::Shut);
        assert_eq!(door.enter_at(HER, &mut how(NOW / 1000 + 5), NOW), Entry::Open);
        assert_eq!(door.enter_at(HER, &mut mail(json!({"vaultCopies": {}})), NOW), Entry::Open);
        told(door.enter_at(HER, &mut numbered(NOW + 1000), NOW));
        // And forward once more.
        assert_eq!(door.enter_at(HER, &mut numbered(NOW + 9_000_000), NOW), Entry::Open);
        assert_eq!(door.enter_at(HER, &mut mail(json!({"vaultCopies": {}})), NOW), Entry::Shut);
        let piece = mail(json!({"at": 5, "release": {"i": 0, "d": "AA"}}));
        assert_eq!(door.numbered(&piece), piece, "beta 103 takes a piece of an update only as it is");
        assert_eq!(door.enter_at(HER, &mut piece.clone(), NOW), Entry::Open);
    }

    #[tokio::test]
    async fn going_back_a_version_doesnt_let_earlier_dated_mail_in() {
        let door = Door::new(None);
        let at = NOW / 1000;
        assert_eq!(door.enter_at(HER, &mut numbered(NOW), NOW), Entry::Open);
        assert_eq!(door.enter_at(HER, &mut mail(json!({"activity": {}, "at": at + 5})), NOW), Entry::Open);
        let dated = |at| mail(json!({"at": at, "docs": {}}));
        assert_eq!(door.enter_at(HER, &mut dated(at - 1), NOW), Entry::Shut);
        assert_eq!(door.enter_at(HER, &mut dated(at), NOW), Entry::Shut);
        assert_eq!(door.enter_at(HER, &mut dated(at + 1), NOW), Entry::Open);
        assert_eq!(door.enter_at(HER, &mut mail(json!({"vaultCopies": {}})), NOW), Entry::Open);
        assert_eq!(door.enter_at(HER, &mut mail(json!({"at": at, "release": {"part": 0}})), NOW), Entry::Open);
    }

    #[tokio::test]
    async fn a_clock_far_ahead_or_mail_without_a_date_doesnt_decide_who_went_back_a_version() {
        let how = |at: u64| mail(json!({"at": at, "agents": {}}));
        let door = Door::new(None);
        // A year ahead, then set right.
        assert_eq!(door.enter_at(HER, &mut numbered(NOW + 365 * DAY), NOW), Entry::Open);
        assert_eq!(door.enter_at(HER, &mut how(NOW / 1000 + 5), NOW), Entry::Shut);
        assert_eq!(door.enter_at(HER, &mut how((NOW + DAY) / 1000 + 5), NOW + DAY), Entry::Open);
        // Only undated mail so far: an old one that says how it was opens nothing.
        let door = Door::new(None);
        assert_eq!(door.enter_at(HER, &mut mail(json!({"vaultCopies": {}, "n": NOW})), NOW), Entry::Open);
        assert_eq!(door.enter_at(HER, &mut how(NOW / 1000 - 5), NOW), Entry::Shut);
        assert_eq!(door.enter_at(HER, &mut how(NOW / 1000 + 5), NOW), Entry::Open);
    }

    #[tokio::test]
    async fn the_first_number_survives_a_crash_even_if_only_status_arrived() {
        let home = tempfile::tempdir().unwrap();
        let kept = Messages::of(home.path());
        let door = Door::new(Some(kept.clone()));
        door.load().await.unwrap();
        let minute = |n| mail(json!({"at": NOW / 1000, "activity": {"same": 1}, "n": n}));
        assert_eq!(door.enter_at(HER, &mut minute(NOW), NOW), Entry::Open);
        assert!(door.state().due.is_some());
        door.keep().await;
        drop(door);

        let door = Door::new(Some(kept));
        door.load().await.unwrap();
        assert_eq!(door.enter_at(HER, &mut mail(json!({"vaultCopies": {}})), NOW), Entry::Shut);
        assert_eq!(door.enter_at(HER, &mut minute(NOW + 1), NOW), Entry::Open);
        assert!(door.state().due.is_none(), "no recurring writes at rest");
        assert_eq!(door.enter_at(HER, &mut mail(json!({"agents": {}, "at": NOW / 1000 + 1})), NOW), Entry::Open);
        door.keep().await;
        assert_eq!(door.enter_at(HER, &mut minute(NOW + 2), NOW), Entry::Open);
        assert!(door.state().due.is_some(), "numbering resumed");
    }

    #[tokio::test]
    async fn what_was_heard_and_said_outlives_a_restart_and_a_crash() {
        let home = tempfile::tempdir().unwrap();
        let start = || async { let door = Door::new(Some(Messages::of(home.path()))); door.load().await.unwrap(); door };
        let door = start().await;
        let minute = |queue, n| mail(json!({"at": 1, "activity": {"same": 1}, "archiveAt": 1, "docs": {"same": "x"}, "workQueue": queue, "n": n}));
        assert_eq!(door.enter_at(HER, &mut minute(json!({"copyAt": {}}), NOW), NOW), Entry::Open);
        assert!(door.state().due.is_some(), "the first number is kept");
        door.keep().await;
        assert_eq!(door.enter_at(HER, &mut minute(json!({"check": "x"}), NOW + 1), NOW), Entry::Open);
        assert!(!is_status(&minute(json!({"check": "x", "hold": true}), NOW + 2)));
        assert!(!is_status(&minute(json!({"check": "x", "acted": {}}), NOW + 2)));
        assert_eq!(door.enter_at(HER, &mut mail(json!({"at": 1, "setupAuthority": {"kind": "lease-changed"}, "n": NOW + 2})), NOW), Entry::Open);
        assert!(door.state().due.is_none(), "what's said at rest writes nothing");
        assert_eq!(door.enter_at(HER, &mut mail(json!({"at": 1, "setupAuthority": {"kind": "relay-leadership"}, "n": NOW + 3})), NOW), Entry::Open);
        assert!(door.state().due.is_some());
        door.next(NOW + 7);
        door.keep().await;
        assert!(door.state().due.is_none());

        // Crashed, and the clock is set back a day.
        let door = start().await;
        told(door.enter_at(HER, &mut numbered(NOW + 3), NOW));
        assert!(door.next(NOW - DAY) > NOW + 7);
        assert_eq!(door.enter_at(HER, &mut numbered(NOW + 4), NOW), Entry::Open);
        let last = door.next(NOW);
        door.close().await;
        assert_eq!(door.enter_at(HER, &mut numbered(NOW + 5), NOW), Entry::Shut, "it couldn't be kept any more");
        let door = start().await;
        told(door.enter_at(HER, &mut numbered(NOW + 4), NOW));
        assert_eq!(door.next(NOW), last + 1, "stopped cleanly, it goes on where it was");
    }

    #[tokio::test]
    async fn what_was_kept_counts_however_late_its_read() {
        let home = tempfile::tempdir().unwrap();
        let kept = Messages::of(home.path());
        kept.change(|db| numbers::keep_heard(db, &encode(&HER), Heard { n: NOW + 5, at: 0, unnumbered: false })).await.unwrap();
        let door = Door::new(Some(kept));
        assert_eq!(door.enter_at(HER, &mut numbered(NOW + 1), NOW), Entry::Open);
        door.close().await;
        door.load().await.unwrap();
        assert_eq!(door.state().heard[&HER].n, NOW + 5, "nothing was written over it");
    }

    #[tokio::test(start_paused = true)]
    async fn without_a_place_to_keep_it_mail_still_comes_in_once_and_its_kept_later() {
        let home = tempfile::tempdir().unwrap();
        let door = Door::new(Some(Messages::of(home.path())));
        door.load().await.unwrap();
        assert_eq!(door.enter_at(HER, &mut numbered(NOW + 1), NOW), Entry::Open);
        // The disk takes nothing.
        let folder = home.path().join("run/messages");
        let away = home.path().join("away");
        let door = { drop(door); std::fs::rename(&folder, &away).unwrap(); std::fs::write(&folder, "no folder").unwrap(); Door::new(Some(Messages::of(home.path()))) };
        door.read.send_replace(true);
        assert_eq!(door.enter_at(HER, &mut numbered(NOW + 1), NOW), Entry::Open);
        door.keep().await;
        told(door.enter_at(HER, &mut numbered(NOW + 1), NOW));
        assert!(door.state().saved.is_empty());
        let again = door.state().due.expect("tried again");
        for n in 2..50 {
            door.next(NOW);
            door.enter_at(HER, &mut numbered(NOW + n), NOW);
        }
        assert_eq!(door.state().due, Some(again), "and no sooner, however much mail goes and comes");
        assert_eq!(again - Instant::now(), AGAIN);
        std::fs::remove_file(&folder).unwrap();
        std::fs::rename(&away, &folder).unwrap();
        door.keep().await;
        assert_eq!(door.state().saved[&HER].n, NOW + 49);
        assert!(door.state().waits.is_none());
    }
}
