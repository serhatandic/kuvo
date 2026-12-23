//! Wake-ups that wait for the person instead of a time: kept among the others under a due time
//! that never comes, so they're listed, held, moved and cancelled as those are. Once the person is
//! back from a real absence each is given its time, one after another.

use std::{
    io,
    path::Path,
    time::{Duration, SystemTime},
};

use kuvo_os::timer_fires::{self, Timer};
use kuvo_protocol::display_words::WHEN_BACK;
use kuvo_store::{at_computer::{BACK, Presence, waited_for_return}, files};

use super::{
    Wakes,
    fire::{lock, now},
    folder::{WAKE_LIMIT, WakeName, letters, names, text},
    routes::{Said, random_letters},
};

/// Away for less than this was a pause, not an absence.
const ABSENCE: i64 = 15 * 60_000;
/// Back from a pause for this long, they're here to stay.
const SETTLED: i64 = 10 * 60_000;
/// One agent is woken this long after the other (s), so that they don't all ask at once.
const APART: i64 = 15;

/// Whether a wake-up still waits for the person.
pub(super) fn waits(name: &str) -> bool {
    waited_for_return(name) && WakeName::parse(name).is_some_and(|wake| wake.due == WHEN_BACK as f64)
}

/// Keeps one in `folder`: its name, and whether its note was added to the one there already.
/// (Never while those that wait are given their time: the note would go twice, or be lost.)
pub(super) async fn add(folder: &Path, summary: Option<&str>, note: &str) -> Result<(String, bool), Said> {
    let kept_in = |_: io::Error| Said(format!("Couldn't keep it in {}.", folder.display()));
    let _firing = lock(folder, ".firing", Duration::from_secs(5)).await
        .map_err(|_| Said("A wake-up is being sent. Try again in a moment.".into()))?;
    let wakes = folder.join("wakes");
    let waiting = names(&wakes);
    if let Some(name) = waiting.iter().find(|name| waits(name)) {
        let kept = text(&wakes.join(name));
        if !kept.contains(note) {
            files::write_atomic_through(&wakes.join(name), format!("{}\n{note}", kept.trim_end()).as_bytes(), folder).map_err(kept_in)?;
        }
        return Ok((name.clone(), true));
    }
    if waiting.len() + names(&folder.join("inbox/wakes")).len() >= WAKE_LIMIT {
        return Err(Said("You already have 50 wake-ups waiting. Cancel some first.".into()));
    }
    let letters = random_letters(folder).map_err(kept_in)?;
    let name = format!("{WHEN_BACK}-{letters}-{BACK}");
    if let Some(summary) = summary {
        files::write_atomic_through(&folder.join("summaries").join(&letters), summary.as_bytes(), folder).map_err(kept_in)?;
    }
    files::write_new(&wakes.join(&name), note.as_bytes()).map_err(kept_in)?;
    files::sync_folder_through(&wakes, folder).map_err(kept_in)?;
    Ok((name, false))
}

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
                        Ok(true) => self.changed(),
                        Ok(false) => {}
                        Err(error) => {
                            eprintln!("Kuvo could not wake those that wait for you: {error}");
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
    async fn send_waiting(&self) -> io::Result<bool> {
        self.rename(
            |_, name| waits(name),
            |index, wake, now| {
                let first = wake.letters.bytes().map(i64::from).sum::<i64>() % 10;
                now + 1 + if index == 0 { first } else { 0 } + index as i64 * APART
            },
        )
        .await
    }

    async fn hold_again(&self) -> io::Result<bool> {
        self.rename(
            // (One already being handed over keeps its name: it's what makes it go once.)
            |folder, name| waited_for_return(name) && !waits(name) && !folder.join(".delivering").join(name).exists(),
            |_, _, _| WHEN_BACK,
        )
        .await
    }

    /// Renames every wake-up `of` says to the time `due` gives it. Whether there were any.
    async fn rename(&self, of: impl Fn(&Path, &str) -> bool, due: impl Fn(usize, &WakeName, i64) -> i64) -> io::Result<bool> {
        let roots = self.roots();
        let mut locks = Vec::new();
        for root in [&roots.bots, &roots.sessions] {
            if root.is_dir() {
                locks.push(lock(&root.join("any"), ".firing", Duration::from_secs(2)).await?);
            }
        }
        let mut found = Vec::new();
        for (_, folder) in roots.folders() {
            if folder.join("paused").exists() {
                continue;
            }
            for name in names(&folder.join("wakes")) {
                if of(&folder, &name)
                    && let Some(wake) = WakeName::parse(&name).filter(|wake| letters(&wake.letters))
                {
                    let made = folder.join("wakes").join(&name).metadata().and_then(|file| file.modified()).unwrap_or(SystemTime::UNIX_EPOCH);
                    found.push((made, folder.clone(), wake));
                }
            }
        }
        found.sort_by(|(a, _, one), (b, _, other)| a.cmp(b).then_with(|| one.name.cmp(&other.name)));
        // (From the first one's time on, each after the one before it.)
        let mut last = i64::MIN;
        for (index, (_, folder, wake)) in found.iter().enumerate() {
            let at = due(index, wake, now()).max(last.saturating_add(1)).min(WHEN_BACK);
            last = at;
            let wakes = folder.join("wakes");
            files::replace_synced(&wakes.join(&wake.name), &wakes.join(format!("{at}-{}-{BACK}", wake.letters)))?;
        }
        Ok(!found.is_empty())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kuvo_engine::Engine;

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

    struct Home {
        dir: tempfile::TempDir,
        wakes: Wakes,
    }

    impl Home {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            for root in ["bots", "wakes"] {
                std::fs::create_dir_all(dir.path().join(root)).unwrap();
            }
            let wakes = Wakes::new(dir.path(), Engine::new(dir.path().to_owned(), Default::default()).unwrap());
            Self { dir, wakes }
        }
        fn folder(&self, session: &str) -> std::path::PathBuf {
            let folder = self.dir.path().join("wakes").join(session);
            std::fs::create_dir_all(folder.join("wakes")).unwrap();
            std::fs::write(folder.join("session"), session).unwrap();
            folder
        }
        fn due(&self, session: &str) -> i64 {
            let names = names(&self.dir.path().join("wakes").join(session).join("wakes"));
            assert_eq!(names.len(), 1, "{names:?}");
            WakeName::parse(&names[0]).unwrap().due as i64
        }
    }

    #[tokio::test]
    async fn several_waiting_agents_go_one_after_another_and_wait_again_if_you_leave() {
        let home = Home::new();
        let sessions = ["ses_a", "ses_b", "ses_c", "ses_held"];
        for session in sessions {
            add(&home.folder(session), Some("Which database?"), "Ask which database").await.unwrap();
        }
        std::fs::write(home.folder("ses_held").join("paused"), "archived").unwrap();
        assert!(home.wakes.send_waiting().await.unwrap());
        let mut due: Vec<i64> = sessions[..3].iter().map(|session| home.due(session)).collect();
        due.sort();
        assert!(due[0] > now() - 2 && due[0] <= now() + 12, "{due:?}");
        assert!(due.windows(2).all(|pair| (5..=APART + 1).contains(&(pair[1] - pair[0]))), "{due:?}");
        assert_eq!(home.due("ses_held"), WHEN_BACK, "an archived one waits on");
        assert!(!home.wakes.send_waiting().await.unwrap(), "each goes once");

        // Gone again before the last two went; the first is being handed over.
        let first = sessions[..3].iter().find(|session| home.due(session) == due[0]).unwrap();
        let folder = home.folder(first);
        let name = names(&folder.join("wakes")).remove(0);
        std::fs::create_dir_all(folder.join(".delivering")).unwrap();
        std::fs::write(folder.join(".delivering").join(&name), first).unwrap();
        assert!(home.wakes.hold_again().await.unwrap());
        for session in &sessions[..3] {
            assert_eq!(home.due(session), if session == first { due[0] } else { WHEN_BACK });
        }
    }

    #[tokio::test]
    async fn a_note_added_as_you_come_back_waits_for_the_next_time() {
        let home = Home::new();
        let folder = home.folder("ses_a");
        let (name, _) = add(&folder, None, "Ask which database").await.unwrap();
        // The return holds the lock while it gives each its time.
        let returning = lock(&folder, ".firing", Duration::ZERO).await.unwrap();
        let adding = tokio::spawn({
            let folder = folder.clone();
            async move { add(&folder, None, "Ask about the logo").await }
        });
        tokio::time::sleep(Duration::from_millis(100)).await;
        let wakes = folder.join("wakes");
        let went = wakes.join(name.replace(&WHEN_BACK.to_string(), "1800000000"));
        std::fs::rename(wakes.join(&name), &went).unwrap();
        drop(returning);
        let (next, again) = adding.await.unwrap().unwrap();
        assert!(!again && next != name);
        assert_eq!((text(&went), text(&wakes.join(&next))), ("Ask which database".into(), "Ask about the logo".into()));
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
        let home = Home::new();
        let folder = home.folder("ses_a");
        let (name, again) = add(&folder, None, "Ask which database").await.unwrap();
        assert!(!again && waits(&name));
        assert_eq!(add(&folder, None, "Ask about the logo").await.unwrap(), (name.clone(), true));
        assert_eq!(add(&folder, None, "Ask about the logo").await.unwrap(), (name.clone(), true));
        assert_eq!(text(&folder.join("wakes").join(&name)), "Ask which database\nAsk about the logo");
        assert_eq!(super::super::next_wake(home.wakes.roots()), None, "nothing is due for it");
        assert!(!super::super::fire::wanted_by(home.wakes.roots(), now()));
    }
}
