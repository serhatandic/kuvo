//! What an agent did to its conversation's wake-ups and watches (set, canceled, added a note to),
//! undone because the messages it did so in were taken back, and done again when those come back.

use std::{io, path::Path};

use kuvo_store::{at_computer::waited_for_return, wakes::{Canceled, Done, Undo, Wake, Watch, name}};

use super::{Taken, Wakes, changes::{Not, with_note}, fire, places::Kept};

/// How a step that set it says so (regular expressions): by Kuvo's mark on it, or in the words of
/// `kuvo-wake` in a shell.
fn set_as(canceled: &Canceled) -> [String; 2] {
    match canceled {
        Canceled::Wake(Wake { letters, name, .. }) => {
            let words = if waited_for_return(name) { "real absence \\(" } else { "Scheduled " };
            [format!("\"set\":\"[0-9.]+-{letters}[-\"]"), format!("{words}[0-9.]+-{letters}[- ]")]
        }
        Canceled::Watch(Watch { letters, .. }) => [format!("\"set\":\"{letters}\""), format!("Watching \\({letters}\\)")],
    }
}

/// How a step that did this says so. (`kuvo-wake` names one it canceled as it was asked: by its letters
/// or its whole name. Of a note it only says which wake-up it's added to.)
fn done_as(undo: &Undo) -> [String; 2] {
    let id = &undo.id;
    match &undo.what {
        Done::Canceled(_) => [format!("\"canceled\":\"{id}\""), format!("Canceled ([0-9.]+-)?{id}(-[A-Za-z0-9@]+)? \\(")],
        Done::Noted { on, .. } => [format!("\"noted\":\"{id}\""), format!("already have for that \\([^()]*-{on}-")],
    }
}

/// (Letters and digits alone: nothing in them is a pattern's.)
fn plain(letters: &str) -> bool {
    !letters.is_empty() && letters.bytes().all(|byte| byte.is_ascii_alphanumeric())
}

/// Something its agent did, with how a step that did it says so, and one that had set what it canceled.
pub(crate) struct Did {
    pub undo: Undo,
    pub done: [String; 2],
    pub set: Option<[String; 2]>,
}

/// Whether its time has passed and it has no other: it would go at once, late.
pub(crate) fn passed(canceled: &Canceled) -> bool {
    matches!(canceled, Canceled::Wake(wake) if !waited_for_return(&wake.name) && wake.repeat.is_none() && wake.due.is_some_and(|due| due <= fire::now()))
}

/// `wake` as one that's set now: at its next time, or when the person is back the next time.
fn from_now(folder: &Path, wake: &Wake) -> Wake {
    if waited_for_return(&wake.name) {
        return Wake { due: None, repeat: None, name: name(None, &wake.letters, None), sending: None, ..wake.clone() };
    }
    let now = fire::now();
    let next = wake.due.filter(|due| *due <= now).and_then(|_| fire::next_of(folder, wake, now));
    next.unwrap_or_else(|| Wake { sending: None, ..wake.clone() })
}

/// `notes` without the last `note` added to them; none where it isn't there.
fn without_note(notes: &str, note: &str) -> Option<String> {
    let line = format!("\n{}", note.trim_end());
    let (at, _) = notes.rmatch_indices(&line).find(|(at, _)| {
        let rest = &notes[at + line.len()..];
        rest.trim().is_empty() || rest.starts_with('\n')
    })?;
    Some(format!("{}{}", &notes[..at], &notes[at + line.len()..]))
}

impl Wakes {
    /// Each that `session` has waiting, with how a step that set it says so.
    pub(crate) fn waiting_in(&self, session: &str) -> Kept<Vec<(Canceled, [String; 2])>> {
        let places = self.places();
        let Some(place) = places.place_of(session)? else { return Ok(Vec::new()) };
        places.read_of(&place.id, |tables| {
            let wakes = tables.wakes(&place.id)?.into_iter().map(Canceled::Wake);
            let watches = tables.watches(&place.id)?.into_iter().map(Canceled::Watch);
            Ok(wakes.chain(watches).filter(|each| plain(each.letters())).map(|each| { let set = set_as(&each); (each, set) }).collect())
        })
    }

    /// What the agent of `session` did lately to others of them.
    pub(crate) fn did_in(&self, session: &str) -> Kept<Vec<Did>> {
        let places = self.places();
        let Some(place) = places.place_of(session)? else { return Ok(Vec::new()) };
        let undos = places.read_of(&place.id, |tables| tables.undos(&place.id))?;
        Ok(undos.into_iter()
            .filter(|undo| plain(&undo.id) && match &undo.what { Done::Canceled(was) => was.letters() == undo.id, Done::Noted { on, .. } => plain(on) })
            .map(|undo| Did { done: done_as(&undo), set: match &undo.what { Done::Canceled(was) => Some(set_as(was)), Done::Noted { .. } => None }, undo })
            .collect())
    }

    /// Whether they can be changed now: not while a version is on trial, as going back to the one
    /// before would lose that.
    pub(crate) fn changeable(&self) -> bool {
        matches!(*self.inner.taken.borrow(), Taken::Yes)
    }

    /// One it set is taken away. False: there's none any more, as someone else canceled it or it went.
    pub(crate) async fn cancel_again(&self, session: &str, canceled: &Canceled) -> io::Result<bool> {
        if !self.changeable() { return Err(io::Error::other("Kuvo is still checking its update.")); }
        let done = self.change(session, false, || Ok(()), |tables, place| Ok(match canceled {
            Canceled::Wake(wake) => tables.remove_wake(&place.id, &wake.letters)?,
            Canceled::Watch(watch) => tables.remove_watch(&place.id, &watch.letters)?,
        })).await;
        match done {
            // (There's nothing of it, so none of that either.)
            Err(Not { words: None, .. }) => Ok(false),
            done => Ok(done?),
        }
    }

    /// It's there again, whole. `at_next`: one whose time came meanwhile goes on at its next, instead
    /// of at once. False: it was there.
    pub(crate) async fn put_back(&self, session: &str, canceled: &Canceled, at_next: bool) -> io::Result<bool> {
        let done = self.change(session, true, || Ok(()), |tables, place| Ok(match canceled {
            Canceled::Wake(wake) if tables.wake(&place.id, &wake.letters)?.is_none() => {
                let wake = if at_next { from_now(&self.places().folder(place), wake) } else { Wake { sending: None, ..wake.clone() } };
                tables.put_wake(&place.id, &wake)?;
                true
            }
            Canceled::Watch(watch) if tables.watch(&place.id, &watch.letters)?.is_none() => {
                tables.put_watch(&place.id, watch)?;
                true
            }
            _ => false,
        })).await?;
        self.inner.waiting.send_modify(|count| *count = count.wrapping_add(1));
        Ok(done)
    }

    /// Undoes what its agent did. False: there's nothing of it to undo any more.
    pub(crate) async fn take_back(&self, session: &str, done: &Done) -> io::Result<bool> {
        if !self.changeable() { return Err(io::Error::other("Kuvo is still checking its update.")); }
        match done {
            Done::Canceled(was) => self.put_back(session, was, true).await,
            Done::Noted { on, note } => self.change_notes(session, on, |notes| without_note(notes, note)).await,
        }
    }

    /// Does it again.
    pub(crate) async fn do_again(&self, session: &str, done: &Done) -> io::Result<bool> {
        match done {
            Done::Canceled(was) => self.cancel_again(session, was).await,
            Done::Noted { on, note } => self.change_notes(session, on, |notes| (!notes.contains(note.as_str())).then(|| with_note(notes, note))).await,
        }
    }

    async fn change_notes(&self, session: &str, on: &str, change: impl Fn(&str) -> Option<String>) -> io::Result<bool> {
        let done = self.change(session, false, || Ok(()), |tables, place| {
            let Some(wake) = tables.wake(&place.id, on)? else { return Ok(false) };
            let Some(note) = change(&wake.note) else { return Ok(false) };
            tables.put_wake(&place.id, &Wake { note, ..wake })?;
            Ok(true)
        }).await;
        match done {
            Err(Not { words: None, .. }) => Ok(false),
            done => Ok(done?),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mira() -> (tempfile::TempDir, Wakes) {
        let home = tempfile::tempdir().unwrap();
        let bot = home.path().join("bots/bot_a");
        std::fs::create_dir_all(&bot).unwrap();
        std::fs::write(bot.join("session"), "ses_a").unwrap();
        let (engine, _) = crate::wakes::stand_in::engine(home.path());
        let wakes = Wakes::new(home.path(), engine, Taken::No.go_on(home.path()).unwrap());
        (home, wakes)
    }

    fn says(said: &str, words: &[String; 2]) -> bool {
        regex::Regex::new(&words[1]).unwrap().is_match(said)
    }

    #[tokio::test]
    async fn one_its_agent_canceled_comes_back_at_its_next_time() {
        let (_home, wakes) = mira();
        let due = fire::now() + 86_400;
        let once = wakes.add_wake("ses_a", due, None, None, "Once.", || Ok(())).await.unwrap();
        let hourly = wakes.add_wake("ses_a", due, Some("1h"), None, "Hourly.", || Ok(())).await.unwrap();
        let theirs = wakes.add_wake("ses_a", due, None, None, "Theirs.", || Ok(())).await.unwrap();
        let watch = wakes.add_watch("ses_a", "5m", "date", None, "Say so.", crate::wakes::By::Tool("ses_a", &Default::default())).await.unwrap();
        for wanted in [&once.letters, &hourly.name, &watch] { wakes.cancel_own("ses_a", wanted).await.unwrap().unwrap(); }
        wakes.cancel("ses_a", &theirs.name, true, false, || Ok(())).await.unwrap().unwrap();
        let did = wakes.did_in("ses_a").unwrap();
        let said = [format!("Canceled {} (Once.).", once.letters), format!("Canceled {} (Hourly.).", hourly.name), format!("Canceled {watch} (Say so.).")];
        assert_eq!(did.len(), 3, "what the person canceled stays so");
        for each in &did {
            assert_eq!(said.iter().filter(|said| says(said, &each.done)).count(), 1, "{}", each.done[1]);
            let Done::Canceled(was) = &each.undo.what else { panic!("{:?}", each.undo) };
            assert!(!passed(was));
        }
        let past = |wake: &Wake| { let due = Some(fire::now() - 60); Wake { due, name: name(due, &wake.letters, wake.repeat.as_deref()), ..wake.clone() } };
        assert!(passed(&Canceled::Wake(past(&once))) && !passed(&Canceled::Wake(past(&hourly))));
        assert!(wakes.take_back("ses_a", &Done::Canceled(Canceled::Wake(past(&hourly)))).await.unwrap());
        let all = wakes.places().read(|tables| tables.wakes("bot_a")).unwrap();
        let next = all[0].due.unwrap();
        assert!(all.len() == 1 && next > fire::now() && next <= fire::now() + 3_600, "not at once: {all:?}");
        assert!(all[0].name.starts_with(&format!("{next}-{}-", hourly.letters)));
        // Canceled by the person after that, it isn't its agent's to bring back again.
        wakes.cancel("ses_a", &hourly.letters, true, false, || Ok(())).await.unwrap().unwrap();
        assert!(wakes.did_in("ses_a").unwrap().iter().all(|each| each.undo.id != hourly.letters));
    }

    #[tokio::test]
    async fn a_note_it_added_goes_from_the_wake_up_it_was_added_to_and_comes_back() {
        let (_home, wakes) = mira();
        let (back, _) = wakes.add_for_return("ses_a", None, "Ask which.").await.unwrap();
        for note in ["Ask about the logo.\nAnd its size.", "Ask about", "Ask when."] { wakes.add_for_return("ses_a", None, note).await.unwrap(); }
        let notes = || wakes.places().read(|tables| tables.wakes("bot_a")).unwrap()[0].note.clone();
        let whole = "Ask which.\nAsk about the logo.\nAnd its size.\nAsk when.";
        assert_eq!(notes(), whole);
        // (What it had already isn't one it added.)
        let did = wakes.did_in("ses_a").unwrap();
        assert_eq!(did.len(), 2);
        assert!(did.iter().all(|each| says(&format!("Your note was added to the wake-up you already have for that ({back})."), &each.done)));
        let logo = did.iter().find(|each| matches!(&each.undo.what, Done::Noted { note, .. } if note.contains("logo"))).unwrap();
        assert!(wakes.take_back("ses_a", &logo.undo.what).await.unwrap());
        assert_eq!(notes(), "Ask which.\nAsk when.");
        assert!(!wakes.take_back("ses_a", &logo.undo.what).await.unwrap());
        assert!(wakes.do_again("ses_a", &logo.undo.what).await.unwrap());
        assert_eq!(notes(), "Ask which.\nAsk when.\nAsk about the logo.\nAnd its size.");
        assert!(!wakes.do_again("ses_a", &logo.undo.what).await.unwrap(), "once");
    }

    #[tokio::test]
    async fn one_that_was_canceled_comes_back_whole_and_once() {
        let (_home, wakes) = mira();
        let due = fire::now() + 86_400;
        let daily = wakes.add_wake("ses_a", due, Some("1d"), Some("CI".into()), "Look at CI.", || Ok(())).await.unwrap();
        wakes.add_watch("ses_a", "5m", "date", None, "Say so.", crate::wakes::By::Tool("ses_a", &Default::default())).await.unwrap();
        wakes.add_for_return("ses_a", None, "Ask which.").await.unwrap();
        let all = || wakes.places().read(|tables| tables.all("bot_a")).unwrap().unwrap();
        let before = all();
        let waiting = wakes.waiting_in("ses_a").unwrap();
        // Each is found in what its step says, and in no other's.
        let said = [format!("Scheduled {} for noon", daily.name), format!("back after a real absence ({}).", before.wakes[1].name), format!("Watching ({}): every", before.watches[0].letters)];
        for (at, (_, words)) in waiting.iter().enumerate() {
            let found: Vec<bool> = said.iter().map(|said| words.iter().any(|words| regex::Regex::new(words).unwrap().is_match(said))).collect();
            assert_eq!(found, [at == 0, at == 1, at == 2]);
        }
        for again in [true, false] {
            for (each, _) in &waiting { assert_eq!(wakes.cancel_again("ses_a", each).await.unwrap(), again); }
        }
        assert_eq!((all().wakes.len(), all().watches.len()), (0, 0));
        // (Kept in between as it's written down, and put back twice where Kuvo was stopped.)
        for (each, _) in waiting.iter().chain(&waiting) {
            let kept: Canceled = serde_json::from_value(serde_json::to_value(each).unwrap()).unwrap();
            wakes.put_back("ses_a", &kept, false).await.unwrap();
        }
        assert_eq!(all(), before);
    }
}
