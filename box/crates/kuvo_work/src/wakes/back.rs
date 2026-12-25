//! Wake-ups that wait for the person instead of a time: kept among the others without a due time.
//! Once the person is back from a real absence each is given its time, one after another.

use std::time::Duration;

use kuvo_os::timer_fires::{self, Timer};
use kuvo_store::{at_computer::{BACK, Presence, waited_for_return}, wakes::{self as kept, Wake}};

use super::{Wakes, changes::Not, fire::now};

/// Away for less than this was a pause, not an absence.
const ABSENCE: i64 = 15 * 60_000;
/// Back from a pause for this long, they're here to stay.
const SETTLED: i64 = 10 * 60_000;
/// One agent is woken this long after the other (s), so that they don't all ask at once.
const APART: i64 = 15;

/// When those that wait go, from what's known of the person as it changes.
#[derive(Debug, Default)]
pub(super) struct Return {
    /// Since when they weren't seen.
    gone: Option<i64>,
    /// When they've been back long enough.
    due: Option<i64>,
    /// They're here, and those that waited went.
    went: bool,
}

#[derive(Debug, Eq, PartialEq)]
pub(super) enum Step {
    /// Nothing until something changes.
    Wait,
    At(i64),
    Send,
    /// Gone again: those whose turn hasn't come wait once more.
    Hold,
}

impl Return {
    /// Those that went couldn't be held: it's tried again.
    fn not_held(&mut self) {
        self.went = true;
    }

    pub(super) fn see(&mut self, presence: Presence, now: i64) -> Step {
        match presence {
            Presence::Away { since, .. } => {
                let was_back = std::mem::take(&mut self.went);
                (self.gone, self.due) = (Some(since), None);
                if was_back { Step::Hold } else { Step::Wait }
            }
            Presence::Unknown => {
                self.gone.get_or_insert(now);
                self.due = None;
                Step::Wait
            }
            Presence::Here => {
                if self.went && self.gone.is_none() {
                    return Step::Send;
                }
                if let Some(gone) = self.gone.take() {
                    // (Not known for a moment, and still here.)
                    if self.went && now - gone < ABSENCE {
                        return Step::Send;
                    }
                    self.went = false;
                    self.due = Some(now + if now - gone >= ABSENCE { 0 } else { SETTLED });
                }
                // (Nothing is known from before: as after a pause.)
                let due = *self.due.get_or_insert(now + SETTLED);
                if due > now {
                    return Step::At(due);
                }
                self.went = true;
                Step::Send
            }
        }
    }
}

impl Wakes {
    /// Wakes those that wait for the person as they come back, for as long as it's polled.
    pub(super) async fn follow_return(&self) {
        let Some(mut person) = self.person() else { return std::future::pending().await };
        let mut added = self.inner.waiting.subscribe();
        let mut back = Return::default();
        loop {
            let presence = *person.borrow_and_update();
            added.borrow_and_update();
            let now_ms = kuvo_store::now_ms();
            let mut again = None;
            match back.see(presence, now_ms) {
                Step::Wait => {}
                Step::At(at) => again = Some(at - now_ms),
                step => {
                    let holds = step == Step::Hold;
                    let moved = if step == Step::Send { self.send_waiting().await } else { self.hold_again().await };
                    match moved {
                        Ok(_) => {}
                        Err(why) => {
                            eprintln!("Kuvo could not wake those that wait for you: {why:?}");
                            if holds { back.not_held(); }
                            again = Some(5_000);
                        }
                    }
                }
            }
            tokio::select! {
                changed = person.changed() => if changed.is_err() { return std::future::pending().await },
                _ = added.changed() => {},
                () = async { match again { Some(wait) => timer_fires::sleep(Timer::WakesBack, Duration::from_millis(wait.max(1) as u64)).await, None => std::future::pending().await } } => {},
            }
        }
    }

    /// Gives each that waits its time, those kept first ahead.
    async fn send_waiting(&self) -> Result<bool, Not> {
        self.retime(
            |wake| wake.due.is_none(),
            |index, wake| {
                let first = wake.letters.bytes().map(i64::from).sum::<i64>() % 10;
                Some(now() + 1 + if index == 0 { first } else { 0 } + index as i64 * APART)
            },
        )
        .await
    }

    async fn hold_again(&self) -> Result<bool, Not> {
        // (One already being handed over keeps its name: it's what makes it go once.)
        self.retime(|wake| wake.due.is_some() && waited_for_return(&wake.name) && wake.sending.is_none(), |_, _| None).await
    }

    /// Gives every wake-up `of` says the time `due` does. Whether there were any.
    async fn retime(&self, of: impl Fn(&Wake) -> bool, due: impl Fn(usize, &Wake) -> Option<i64>) -> Result<bool, Not> {
        let _turn = self.turn().await?;
        let places = self.places();
        let active = places.active()?;
        places.database.write(|tables| {
            let mut found = Vec::new();
            for (place, _) in &active {
                found.extend(tables.wakes(&place.id)?.into_iter().filter(&of).map(|wake| (&place.id, wake)));
            }
            found.sort_by(|(_, a), (_, b)| (a.made, &a.name).cmp(&(b.made, &b.name)));
            for (index, (place, wake)) in found.iter().enumerate() {
                let due = due(index, wake);
                let name = kept::name(due, &wake.letters, Some(BACK));
                tables.put_wake(place, &Wake { name, due, repeat: due.map(|_| BACK.into()), ..wake.clone() })?;
            }
            Ok(!found.is_empty())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{super::{Taken, changes::Noted}, *};
    use kuvo_engine::Engine;
    use kuvo_store::wakes::Place;

    const MINUTE: i64 = 60_000;
    const NOW: i64 = 1_800_000_000_000;

    fn away(since: i64) -> Presence {
        Presence::Away { since, offset: 0 }
    }

    #[test]
    fn only_a_real_absence_wakes_at_once() {
        let mut back = Return::default();
        assert_eq!(back.see(away(NOW), NOW + 5 * MINUTE), Step::Wait);
        assert_eq!(back.see(Presence::Here, NOW + 40 * MINUTE), Step::Send);
        // Reading for six minutes: away for a moment, then here again.
        assert_eq!(back.see(away(NOW + 50 * MINUTE), NOW + 55 * MINUTE), Step::Hold);
        let at = NOW + 56 * MINUTE;
        assert_eq!(back.see(Presence::Here, at), Step::At(at + SETTLED));
        assert_eq!(back.see(Presence::Here, at + MINUTE), Step::At(at + SETTLED));
        // Gone for good before that: the absence that follows is what counts.
        assert_eq!(back.see(away(at + MINUTE), at + 6 * MINUTE), Step::Wait);
        assert_eq!(back.see(Presence::Here, at + 60 * MINUTE), Step::Send);
    }

    #[test]
    fn after_a_pause_it_goes_once_theyve_stayed() {
        let mut back = Return::default();
        back.see(away(NOW), NOW + 5 * MINUTE);
        let at = NOW + 6 * MINUTE;
        assert_eq!(back.see(Presence::Here, at), Step::At(at + SETTLED));
        assert_eq!(back.see(Presence::Here, at + SETTLED), Step::Send);
    }

    #[test]
    fn not_known_for_a_moment_isnt_an_absence() {
        let mut back = Return::default();
        back.see(away(NOW), NOW + 5 * MINUTE);
        assert_eq!(back.see(Presence::Here, NOW + 60 * MINUTE), Step::Send);
        assert_eq!(back.see(Presence::Unknown, NOW + 61 * MINUTE), Step::Wait);
        assert_eq!(back.see(Presence::Here, NOW + 62 * MINUTE), Step::Send, "one kept meanwhile goes too");
        // Away overnight, then not known while the computer starts.
        assert_eq!(back.see(away(NOW + 70 * MINUTE), NOW + 75 * MINUTE), Step::Hold);
        assert_eq!(back.see(Presence::Unknown, NOW + 600 * MINUTE), Step::Wait);
        assert_eq!(back.see(Presence::Here, NOW + 601 * MINUTE), Step::Send);
    }

    /// A home where each of `sessions` is kept, the last of them archived.
    fn home(sessions: &[&str]) -> (tempfile::TempDir, Wakes) {
        let dir = tempfile::tempdir().unwrap();
        let wakes = Wakes::new(dir.path(), Engine::new(dir.path().to_owned(), Default::default()).unwrap(), Taken::No.go_on(dir.path()).unwrap());
        wakes.places().database.write(|tables| sessions.iter().try_for_each(|session| tables.put_place(&Place {
            id: (*session).into(), session: Some((*session).into()), ..Place::default()
        }))).unwrap();
        (dir, wakes)
    }

    fn only(wakes: &Wakes, session: &str) -> Wake {
        let mut all = wakes.places().database.read(|tables| tables.wakes(session)).unwrap();
        assert_eq!(all.len(), 1, "{all:?}");
        all.remove(0)
    }

    #[tokio::test]
    async fn several_waiting_agents_go_one_after_another_and_wait_again_if_you_leave() {
        let sessions = ["ses_a", "ses_b", "ses_c", "ses_held"];
        let (_dir, wakes) = home(&sessions);
        for session in sessions {
            wakes.add_for_return(session, Some("Which database?".into()), "Ask which database").await.unwrap();
        }
        wakes.hold_archived("ses_held", true).unwrap();
        assert!(wakes.send_waiting().await.unwrap());
        let mut due: Vec<i64> = sessions[..3].iter().map(|session| only(&wakes, session).due.unwrap()).collect();
        due.sort();
        assert!(due[0] > now() - 2 && due[0] <= now() + 12, "{due:?}");
        assert!(due.windows(2).all(|pair| (5..=APART + 1).contains(&(pair[1] - pair[0]))), "{due:?}");
        assert_eq!(only(&wakes, "ses_held").due, None, "an archived one waits on");
        assert!(!wakes.send_waiting().await.unwrap(), "each goes once");

        // Gone again before the last two went; the first is being handed over.
        let first = sessions[..3].iter().find(|session| only(&wakes, session).due == Some(due[0])).unwrap();
        crate::wakes::fire::mark_sending(&wakes.places().database, first, &only(&wakes, first), first).unwrap();
        assert!(wakes.hold_again().await.unwrap());
        for session in &sessions[..3] {
            let wake = only(&wakes, session);
            assert_eq!(wake.due, (session == first).then_some(due[0]));
            assert!(waited_for_return(&wake.name));
        }
    }

    #[tokio::test]
    async fn a_note_added_as_you_come_back_waits_for_the_next_time() {
        let (_dir, wakes) = home(&["ses_a"]);
        wakes.add_for_return("ses_a", None, "Ask which database").await.unwrap();
        let turn = wakes.turn().await.unwrap();
        let (returning, adding) = (wakes.clone(), wakes.clone());
        let returning = tokio::spawn(async move { returning.send_waiting().await });
        tokio::task::yield_now().await;
        let adding = tokio::spawn(async move { adding.add_for_return("ses_a", None, "Ask about the logo").await });
        tokio::task::yield_now().await;
        drop(turn);
        assert!(returning.await.unwrap().unwrap());
        assert_eq!(adding.await.unwrap().unwrap().1, Noted::New);
        let notes: Vec<_> = wakes.places().database.read(|tables| tables.wakes("ses_a")).unwrap()
            .into_iter().map(|wake| (wake.due.is_some(), wake.note)).collect();
        assert_eq!(notes, [(true, "Ask which database".to_owned()), (false, "Ask about the logo".to_owned())]);
    }

    #[test]
    fn one_that_couldnt_be_held_is_tried_again() {
        let mut back = Return::default();
        back.see(away(NOW), NOW + 5 * MINUTE);
        assert_eq!(back.see(Presence::Here, NOW + 60 * MINUTE), Step::Send);
        assert_eq!(back.see(away(NOW + 61 * MINUTE), NOW + 61 * MINUTE), Step::Hold);
        back.not_held();
        assert_eq!(back.see(away(NOW + 61 * MINUTE), NOW + 62 * MINUTE), Step::Hold);
        assert_eq!(back.see(away(NOW + 61 * MINUTE), NOW + 63 * MINUTE), Step::Wait);
    }

    #[tokio::test]
    async fn a_conversation_keeps_one_with_every_note() {
        let (_dir, wakes) = home(&["ses_a"]);
        let (name, noted) = wakes.add_for_return("ses_a", None, "Ask which database").await.unwrap();
        assert_eq!(noted, Noted::New);
        let add = async || wakes.add_for_return("ses_a", None, "Ask about the logo").await.unwrap();
        assert!(matches!(add().await, (same, Noted::Added(_)) if same == name));
        assert_eq!(add().await, (name.clone(), Noted::Had));
        assert_eq!(only(&wakes, "ses_a").note, "Ask which database\nAsk about the logo");
        assert_eq!(wakes.places().next_due().unwrap(), None, "nothing is due for it");
    }
}
