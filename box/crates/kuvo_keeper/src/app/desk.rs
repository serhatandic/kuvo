//! What's done next, one look at a time: which version is to be made ready, when the app is switched to
//! it, whether it proved itself, and going back where it didn't. Every step is small, under the app's
//! lock where it changes which version opens, and the same again after a power cut.

use std::{
    cmp::Ordering,
    collections::HashMap,
    fs, io,
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};

use kuvo_installed_app::{
    App,
    openings::Note,
    version::order,
    versions::CARRIED_LAUNCHER,
};
use kuvo_os::process::{AdoptedProcess, ProcessIdentity, ProcessState};
use kuvo_store::now_ms;

use super::{
    Back, Timing, View, Waiting, process_of,
    journal::{Attempt, Journal, Open, Refused, Trial},
    prepare::{NEXT, Place, Problem, Target},
};
use crate::{
    fleet::{self, Candidate},
    update_status, updater,
};

/// How soon something that's held now (the app's lock) is asked for again.
const SOON: Duration = Duration::from_secs(2);
/// How soon a version that's still open, or held, is tried to be taken away again.
const HELD: Duration = Duration::from_secs(60);
/// How often a version that's proving itself is looked at.
const LOOKS: Duration = Duration::from_secs(1);
/// The longest wait between two tries at making a version ready.
const LONGEST: Duration = Duration::from_secs(3600);
/// A newer release that switches within this is waited for, where the app is behind already: one
/// download then, not two.
const SOON_NEWER: i64 = 3_600_000;
/// How long a Mac's app that restarts has to put its new version in place itself: one from before 0.8.0 waits
/// for as long as another account has Kuvo open.
#[cfg(target_os = "macos")]
const BRINGS_BACK: Duration = Duration::from_secs(12);

pub struct Desk {
    pub place: Arc<Place>,
    pub timing: Timing,
    journal: Journal,
    /// When this updater began (ms): what opened before it and is gone isn't judged. The power may have gone.
    began: i64,
    /// Which updater this is ([`super::this_updater`]).
    with: String,
    watched: HashMap<(u32, u64), Watched>,
    looked: Instant,
    /// Versions that are to go are still there.
    untidy: bool,
    /// What the one before may have left undone was looked at.
    caught_up: bool,
    /// Why nothing could be done just now, for a person.
    trouble: Option<String>,
    /// A Mac's: the version that couldn't be put where the app is (macOS didn't let this), which the app's
    /// own program puts there at Restart instead.
    blocked: Option<String>,
    /// A Mac's: since when the app's own program brings it back.
    brings_back: Option<Instant>,
}

/// One opening of the version that's proving itself.
struct Watched {
    process: Option<ProcessIdentity>,
    /// How long it has been open, the time the computer slept aside.
    waited: Duration,
}

/// What a look came to.
pub struct Round {
    /// When to look again, where nothing that's watched says so.
    pub next: Option<Duration>,
    /// A version to make ready now.
    pub prepare: Option<Arc<Target>>,
    pub view: View,
}

enum Verdict {
    Waits(Option<Duration>),
    Broken,
}

impl Desk {
    pub fn new(place: Arc<Place>, timing: Timing) -> Self {
        let journal = Journal::read(&Journal::path(&place.app));
        Self { place, timing, journal, began: now_ms(), with: super::this_updater(), watched: HashMap::new(), looked: Instant::now(), untidy: true, caught_up: false, trouble: None, blocked: None, brings_back: None }
    }

    fn app(&self) -> &App {
        &self.place.app
    }

    fn keep(&self) -> io::Result<()> {
        self.journal.write(&Journal::path(self.app()))
    }

    /// Hears the app that's open, as it says. Said by a version that's proving itself, it has.
    fn hear(&mut self) {
        let Some((version, id)) = self.app().open() else { return };
        let proves = self.journal.trial.as_ref().is_some_and(|trial| trial.version == version && !trial.proved && !trial.back);
        if !proves && self.journal.open.as_ref().is_some_and(|open| open.version == version && open.process.pid == id) {
            return;
        }
        let Ok(Some(process)) = process_of(self.app(), id, &version) else { return };
        if let Some(trial) = self.journal.trial.as_mut().filter(|_| proves) {
            trial.proved = true;
        }
        self.journal.open = Some(Open { version, process });
        if let Err(error) = self.keep() {
            eprintln!("Noting that Kuvo’s app is open: {error}");
        }
    }

    /// How making `target` ready came out.
    pub fn prepared(&mut self, target: &Target, done: Result<(), Problem>) {
        match done {
            // (It's still counted until it's switched to: where something takes it away again, it isn't
            // downloaded over and over.)
            Ok(()) => {
                self.untidy = true;
                if let Some(attempt) = &mut self.journal.attempt {
                    attempt.said = None;
                }
            }
            Err(problem) => {
                if let Some(attempt) = self.journal.attempt.as_mut().filter(|attempt| attempt.version == target.version) {
                    match problem {
                        // (Nothing was wrong with it: it isn't counted.)
                        Problem::GivesWay => attempt.tries = attempt.tries.saturating_sub(1).max(1),
                        Problem::Said(said) => {
                            eprintln!("Making Kuvo’s app {} ready: {said}", target.version);
                            attempt.said = Some(said);
                        }
                    }
                }
            }
        }
        let _ = self.keep();
    }

    /// Looks at where things stand and does what's due. `now`: a person asked, so a wait between two
    /// tries is over.
    pub fn round(&mut self, now: bool, preparing: bool) -> Round {
        // (A clock that was put right since: what opens now is later all the same.)
        self.began = self.began.min(now_ms());
        #[cfg(target_os = "macos")]
        if self.app().is_mac()
            && let Some(round) = self.mac_first()
        {
            return round;
        }
        let Some(current) = self.app().current().filter(|_| self.app().installed()) else {
            // (Gone with the app, and what was downloaded for it. Where it's there and can't be read just
            // now, nothing is forgotten.)
            if fs::symlink_metadata(self.app().folder()).is_err_and(|error| error.kind() == io::ErrorKind::NotFound) {
                self.journal = Journal::default();
                self.watched.clear();
                if !preparing {
                    let _ = fs::remove_dir_all(self.place.downloads());
                }
            }
            return Round { next: None, prepare: None, view: View::default() };
        };
        // (A setup was cut short as it repaired this very version.)
        if self.app().program(&current).is_none()
            && let Ok(Some(_lock)) = self.place.app.lock(Duration::ZERO)
        {
            let _ = self.app().put_back();
        }
        self.hear();
        let settled = self.settle(&current);
        let decides = matches!(settled, Ok(Some(_)));
        let done = settled.and_then(|waits| match waits {
            Some(waits) => Ok((waits, None)),
            None => self.go_on(&current, now, preparing),
        });
        let (next, prepare) = match done {
            Ok(done) => {
                self.trouble = None;
                done
            }
            Err(error) => {
                eprintln!("Updating Kuvo’s app: {error}");
                self.trouble = match Problem::from(error) {
                    Problem::Said(said) => Some(said),
                    Problem::GivesWay => None,
                };
                (Some(self.timing.retries), None)
            }
        };
        if !self.caught_up {
            self.caught_up = true;
            say_version(self.app());
        }
        let next = if self.untidy && !decides { self.tidy(&current, preparing).map_or(next, |held| Some(next.map_or(held, |next| next.min(held)))) } else { next };
        #[cfg(target_os = "macos")]
        let next = if self.app().is_mac() { self.mac_last(next) } else { next };
        self.looked = Instant::now();
        let view = self.view(preparing || prepare.is_some());
        Round { next, prepare, view }
    }

    /// A Mac's, first: the version where the app is, as what opens where another put it there; and whether
    /// this updates the app where it is. Some: that's all for now.
    #[cfg(target_os = "macos")]
    fn mac_first(&mut self) -> Option<Round> {
        // COMPAT(0.7 sparkle): [review 2027-06-26] an app that carries Sparkle updates with it where this doesn't update it, and
        // is left to it until it opens with this updater. Goes on the user's word, once no 0.7 Mac is
        // expected to update.
        use kuvo_installed_app::mac::{Says, Spot};
        let alone = |view: View| Some(Round { next: None, prepare: None, view });
        match self.app().adopt() {
            Ok(true) => {}
            Ok(false) => {
                let past = crate::stone::past(&self.place.home, &self.place.keys);
                let _ = self.app().say(&Says { updates: false, administrator: false, past, process: std::process::id() });
                return alone(View::default());
            }
            Err(error) => {
                eprintln!("Kuvo’s app on this Mac: {error}");
                return Some(Round { next: Some(SOON), prepare: None, view: self.view(false) });
            }
        }
        let spot = self.app().spot();
        // (Whether its Sparkle, where it still has one, reads the live feed: kuvo_installed_app::mac::live_feed.)
        let past = crate::stone::past(&self.place.home, &self.place.keys);
        let says = Says { updates: !matches!(spot, Spot::Not(_)), administrator: spot == Spot::Administrator, past, process: std::process::id() };
        if let Err(error) = self.app().say(&says) {
            eprintln!("Saying to Kuvo’s app how it’s updated: {error}");
        }
        let installed = self.app().bundle_info().map(|info| info.version);
        match spot {
            Spot::Not(why) => alone(View { installed, said: Some(why), ..View::default() }),
            // (The app that opened last updates with Sparkle: nothing is put where it is, so the two never
            // meet. It's this updater's again once the app opens with it.)
            _ if self.app().sparkle() => alone(View { installed, ..View::default() }),
            _ => None,
        }
    }

    /// A Mac's, last: the version that's chosen put where the app is, as soon as the app isn't open. When
    /// to look again.
    #[cfg(target_os = "macos")]
    fn mac_last(&mut self, next: Option<Duration>) -> Option<Duration> {
        let (Some(want), Some(at)) = (self.app().current(), self.app().bundle_info().map(|info| info.version)) else { return next };
        self.brings_back = self.app().restarting().then(|| self.brings_back.unwrap_or_else(Instant::now));
        if want == at || self.app().spot() != kuvo_installed_app::mac::Spot::Writable || self.blocked.as_ref() == Some(&want) {
            return next;
        }
        // (The app's own program is bringing it back, and puts it in place itself.)
        if self.brings_back.is_some_and(|since| since.elapsed() < BRINGS_BACK) {
            return Some(next.map_or(SOON, |next| next.min(SOON)));
        }
        if !self.app().running().is_empty() {
            // (Its notes say when it closes; this looks again where it went without a word.)
            return Some(next.map_or(HELD / 2, |next| next.min(HELD / 2)));
        }
        self.place.cut("before it's put in place");
        match self.app().put_in_place() {
            Ok(true) => {
                self.place.cut("after it's put in place");
                eprintln!("Kuvo’s app {want} is where the app is now ({at} before).");
                self.untidy = true;
                next
            }
            Ok(false) => Some(next.map_or(SOON, |next| next.min(SOON))),
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied || error.raw_os_error() == Some(1) => {
                eprintln!("macOS didn’t let Kuvo’s updater put {want} where the app is ({error}): it’s put there at Restart.");
                self.blocked = Some(want);
                next
            }
            Err(error) => {
                eprintln!("Putting Kuvo’s app {want} in place: {error}");
                Some(next.map_or(self.timing.retries, |next| next.min(self.timing.retries)))
            }
        }
    }

    /// Takes away the versions nobody needs; one that's open or held still is asked for again later. Some:
    /// when.
    fn tidy(&mut self, opened: &str, preparing: bool) -> Option<Duration> {
        let current = self.app().current().unwrap_or_else(|| opened.to_owned());
        let Ok(Some(lock)) = self.place.app.lock(Duration::ZERO) else { return Some(SOON) };
        // (The newest that's ready for the next switch stays, what's being made ready now, and what
        // may be gone back to.)
        let made = fs::read_dir(self.app().versions()).into_iter().flatten().flatten().filter_map(|other| Some(other.file_name().to_str()?.strip_prefix("v_")?.to_owned()));
        let next = made
            .filter(|version| order(version, &current) == Some(Ordering::Greater) && self.place.is_made(version) && !self.is_refused(version))
            .max_by(|one, other| order(one, other).unwrap_or(Ordering::Equal));
        let back = self.journal.trial.as_ref().map(|trial| trial.from.clone());
        let (aside, mut tidy) = self.app().set_versions_aside(|name| preparing && name.ends_with(NEXT) || name.strip_prefix("v_").is_some_and(|version| Some(version) == next.as_deref() || Some(version) == back.as_deref()));
        drop(lock);
        // (Nobody waits for this: the lock isn't held, and what's held is asked for again later.)
        for gone in aside {
            tidy &= fs::remove_dir_all(gone).is_ok();
        }
        self.untidy = !tidy;
        (!tidy).then_some(HELD)
    }

    /// Whether `version` isn't taken any more.
    fn is_refused(&self, version: &str) -> bool {
        self.journal.refused.as_ref().is_some_and(|refused| order(version, &refused.version) != Some(Ordering::Greater))
    }

    // MARK: A version that's proving itself

    /// Finishes or undoes what was begun. Some: that's all for now, and when to look again.
    fn settle(&mut self, current: &str) -> io::Result<Option<Option<Duration>>> {
        if let Some(trial) = self.journal.trial.clone() {
            if trial.version == current {
                if trial.back {
                    return self.go_back(&trial);
                }
                // (With nothing to go back to it isn't on trial: proved, or a setup put it there since.)
                if trial.proved || self.app().previous().is_none() {
                    return self.confirm(&trial);
                }
                if !self.app().is_mac() {
                    self.journal.seen = Some(current.to_owned());
                }
                return match self.judge(&trial) {
                    Verdict::Broken => self.go_back(&trial),
                    // (A newer release may come meanwhile: it's made ready, and may take its place.)
                    Verdict::Waits(Some(next)) => Ok(Some(Some(next))),
                    Verdict::Waits(None) => Ok(None),
                };
            }
            // It was cut short before the switch, or after going back; or a setup put another version
            // there. Either way it's over, and what opens now is what's true.
            if trial.back {
                self.journal.seen = Some(trial.from);
            }
            self.journal.trial = None;
            self.watched.clear();
            self.app().forget_openings()?;
            self.keep()?;
        }
        if let Some(from) = self.app().previous().filter(|from| self.app().program(from).is_some()) {
            // What opens has one to go back to, so it hasn't proved itself: the switch away from it was cut
            // short, or what was noted of it is lost.
            self.journal.trial = Some(Trial { version: current.to_owned(), from, at: now_ms(), proved: false, back: false });
            self.keep()?;
            return Ok(Some(Some(Duration::ZERO)));
        }
        // (Left by one that was cut short as it went back.)
        if self.app().names_previous() && self.app().program(current).is_some() {
            let Some(_lock) = self.place.app.lock(Duration::ZERO)? else { return Ok(Some(Some(SOON))) };
            if self.app().current().as_deref() == Some(current) {
                self.app().select(current, None)?;
            }
        }
        if let Some(seen) = &self.journal.seen
            && order(current, seen) == Some(Ordering::Less)
        {
            // A person put an older one there. It stays until there's one newer than what they left.
            self.journal.refused = Some(Refused { version: seen.clone(), from: current.to_owned(), by_hand: true });
        }
        if self.journal.refused.as_ref().is_some_and(|refused| order(current, &refused.version) != Some(Ordering::Less)) {
            self.journal.refused = None;
        }
        if self.journal.seen.as_deref() != Some(current) {
            self.journal.seen = Some(current.to_owned());
            self.keep()?;
        }
        // (Its launcher is this version's, where the one before was cut short, or couldn't replace it.)
        if !self.caught_up && self.app().lock(Duration::ZERO)?.is_some() {
            self.put_launcher(current);
        }
        Ok(None)
    }

    /// Whether the version that's proving itself opens: what its openings noted, and how long each has
    /// been open without saying so.
    fn judge(&mut self, trial: &Trial) -> Verdict {
        let passed = self.looked.elapsed().min(5 * LOOKS);
        let notes = self.app().openings();
        let ended = |id: u32| notes.iter().any(|note| *note == Note::Ended { id });
        let began = u64::try_from(self.began).unwrap_or_default();
        let (mut failed, mut waits) = (0, false);
        for (ix, note) in notes.iter().enumerate() {
            let (key, version) = match note {
                Note::Began { version, id, at } if *at >= began && !ended(*id) => ((*id, *at), Some(version)),
                // (The app went to come back: its next opening stands for it, once there is one.)
                Note::Restarts { at } if *at >= began && !notes[ix + 1..].iter().any(|later| matches!(later, Note::Began { .. })) => ((0, *at), None),
                _ => continue,
            };
            // (The one before opened: the launcher couldn't start this one. A Mac has no launcher: there the one
            // before opens only where this one wasn't put in place yet.)
            if version.is_some_and(|version| *version == trial.from) {
                failed += u32::from(!self.app().is_mac());
                continue;
            }
            if version.is_some_and(|version| *version != trial.version) {
                continue;
            }
            let passed = if self.watched.contains_key(&key) { passed } else { Duration::ZERO };
            if !self.watched.contains_key(&key) {
                let process = match version.map(|version| process_of(self.app(), key.0, version)) {
                    Some(Ok(process)) => process,
                    None => None,
                    // (It can't be told now: that's no reason to go back.)
                    Some(Err(_)) => {
                        waits = true;
                        continue;
                    }
                };
                self.watched.insert(key, Watched { process, waited: Duration::ZERO });
            }
            let Some(watched) = self.watched.get_mut(&key) else { continue };
            if version.is_some() && watched.process.as_ref().is_none_or(|process| process.state() == ProcessState::Stale) {
                failed += 1;
                continue;
            }
            watched.waited += passed;
            if watched.waited >= self.timing.proves {
                return Verdict::Broken;
            }
            waits = true;
        }
        if failed >= 2 { Verdict::Broken } else { Verdict::Waits(waits.then_some(LOOKS)) }
    }

    /// It proved itself: there's nothing to go back to from here, and the one before it goes.
    fn confirm(&mut self, trial: &Trial) -> io::Result<Option<Option<Duration>>> {
        let Some(_lock) = self.place.app.lock(Duration::ZERO)? else { return Ok(Some(Some(SOON))) };
        if self.app().current().as_deref() != Some(trial.version.as_str()) {
            return Ok(Some(Some(SOON)));
        }
        self.place.cut("before it stays");
        self.app().select(&trial.version, None)?;
        self.place.cut("after it stays");
        self.put_launcher(&trial.version);
        self.app().forget_openings()?;
        self.watched.clear();
        self.journal.trial = None;
        self.journal.refused = None;
        self.journal.seen = Some(trial.version.clone());
        self.keep()?;
        self.untidy = true;
        eprintln!("Kuvo’s app {} opened and stays.", trial.version);
        Ok(None)
    }

    /// The version before it opens again, and this one isn't taken any more.
    fn go_back(&mut self, trial: &Trial) -> io::Result<Option<Option<Duration>>> {
        if self.app().program(&trial.from).is_none() {
            if self.app().is_mac() {
                // Never turn a failed opening into proof because the backup went missing.
                // Persist the decision so an updater restart still retries the rollback.
                if !trial.back {
                    self.journal.trial = Some(Trial { back: true, ..trial.clone() });
                    self.keep()?;
                }
                return Err(io::Error::other(format!("Kuvo {} didn’t open and couldn’t restore {}. Install Kuvo again from kuvo.run/download", trial.version, trial.from)));
            }
            // (There's nothing to go back to: this one stays, as it's all there is.)
            return self.confirm(trial);
        }
        // (Decided before anything changes: cut short, it's gone on with.)
        self.journal.trial = Some(Trial { back: true, ..trial.clone() });
        self.journal.refused = Some(Refused { version: trial.version.clone(), from: trial.from.clone(), by_hand: false });
        self.keep()?;
        let Some(_lock) = self.place.app.lock(Duration::ZERO)? else { return Ok(Some(Some(SOON))) };
        if self.app().current().as_deref() != Some(trial.version.as_str()) {
            return Ok(Some(Some(SOON)));
        }
        // (It ends first: while it's there, opening Kuvo would only be handed to it.)
        self.end_openings(trial);
        self.place.cut("before going back");
        self.app().select(&trial.from, None)?;
        self.place.cut("after going back");
        say_version(self.app());
        self.app().forget_openings()?;
        self.watched.clear();
        self.journal.trial = None;
        self.journal.seen = Some(trial.from.clone());
        self.keep()?;
        self.untidy = true;
        eprintln!("Kuvo’s app {} didn’t open here: it’s {} again.", trial.version, trial.from);
        Ok(Some(Some(Duration::ZERO)))
    }

    /// Ends what its notes say still runs of it: that very program, and nothing else.
    fn end_openings(&self, trial: &Trial) {
        let Some(own) = self.app().program(&trial.version).and_then(|program| program.canonicalize().ok()) else { return };
        for note in self.app().openings() {
            let Note::Began { version, id, .. } = note else { continue };
            if version == trial.version
                && let Ok(Some(mut process)) = AdoptedProcess::open(id, None, |program| same(program, &own), None)
                && let Err(error) = process.stop(Duration::from_secs(5))
            {
                eprintln!("Ending Kuvo’s app {version}, which didn’t open: {error}");
            }
        }
    }

    fn put_launcher(&self, version: &str) {
        let carried = self.app().version_folder(version).join(CARRIED_LAUNCHER);
        if carried.is_file()
            && let Err(error) = self.app().put_launcher(&carried)
        {
            eprintln!("Replacing Kuvo’s launcher: {error}");
        }
    }

    // MARK: The next version

    /// The box that runs here, where its release is confirmed and signed, and a newer one it was offered.
    fn releases(&self) -> io::Result<Option<(Candidate, Option<Candidate>)>> {
        let (home, keys) = (&self.place.home, &self.place.keys);
        // (The box itself is proving a release: nothing of the app's changes until that's decided.)
        if home.run().join("previous").try_exists()? || fleet::stopped(home) {
            return Ok(None);
        }
        let Some(selected) = fleet::selected(home)? else { return Ok(None) };
        let running = fleet::installed_envelope(home, &selected).and_then(|envelope| Candidate::verify(envelope, keys).ok());
        let Some(running) = running.filter(|running| running.local().and_then(|local| local.target()).is_ok_and(|target| target == selected)) else { return Ok(None) };
        let newer = updater::feed_candidate(home, keys).filter(|offered| {
            offered.newer_than(Some(running.version())) && offered.local().is_ok_and(|local| update_status::trial_failure(home, &local.version, &local.sha256).is_none())
        });
        Ok(Some((running, newer)))
    }

    /// `release`'s app, where it's newer than what opens and wasn't refused.
    fn wanted(&self, release: &Candidate, current: &str) -> Option<Target> {
        let version = release.version();
        let newer = |than: &str| order(version, than) == Some(Ordering::Greater);
        (newer(current) && !self.is_refused(version)).then_some(())?;
        Some(Target { version: version.to_owned(), pack: release.app()?, release: release.clone() })
    }

    fn go_on(&mut self, current: &str, now: bool, preparing: bool) -> io::Result<(Option<Duration>, Option<Arc<Target>>)> {
        // Setup may have selected an older version since this round began. Let settle record
        // that choice before considering the release the person just left.
        if self.app().current().as_deref() != Some(current) {
            return Ok((Some(Duration::ZERO), None));
        }
        let Some((running, newer)) = self.releases()? else { return Ok((None, None)) };
        let behind = self.wanted(&running, current);
        if let Some(target) = &behind
            && self.place.is_ready(&target.version, &target.pack)
        {
            return self.switch(target, current).map(|next| (next, None));
        }
        let comes_soon = newer.as_ref().is_some_and(|newer| (newer.switch_at() - now_ms()).abs() < SOON_NEWER);
        let ahead = newer.and_then(|newer| self.wanted(&newer, current)).filter(|ahead| ahead.release.is_prepared(&self.place.home).unwrap_or(false));
        let target = match (behind, ahead) {
            (_, Some(ahead)) if comes_soon => ahead,
            (Some(_), None) if comes_soon => return Ok((Some(Duration::from_secs(300)), None)),
            (Some(behind), _) => behind,
            (None, Some(ahead)) => ahead,
            (None, None) => {
                if self.journal.attempt.take().is_some() {
                    self.keep()?;
                }
                return Ok((None, None));
            }
        };
        if preparing || self.place.is_ready(&target.version, &target.pack) {
            return Ok((None, None));
        }
        let by = running.version().to_owned();
        let last = self.journal.attempt.take().filter(|last| last.version == target.version && last.sha256 == target.pack.sha256 && last.by == by && last.with == self.with);
        let tries = last.as_ref().map_or(0, |last| last.tries);
        if let Some(last) = &last
            && !now
        {
            let waits = (self.timing.retries * 2u32.saturating_pow(tries.saturating_sub(1).min(16))).min(LONGEST);
            let passed = now_ms() - last.at;
            // (A clock that was put back never makes it wait longer.)
            if let Ok(passed) = u64::try_from(passed).map(Duration::from_millis)
                && passed < waits
            {
                let left = waits - passed;
                self.journal.attempt = Some(last.clone());
                return Ok((Some(left), None));
            }
        }
        self.journal.attempt = Some(Attempt { version: target.version.clone(), sha256: target.pack.sha256.clone(), by, with: self.with.clone(), tries: tries + 1, at: now_ms(), said: last.and_then(|last| last.said) });
        self.keep()?;
        Ok((None, Some(Arc::new(target))))
    }

    /// The app opens as `target` from now on, on trial. The one that's open goes on until it restarts.
    fn switch(&mut self, target: &Target, current: &str) -> io::Result<Option<Duration>> {
        let Some(_lock) = self.place.app.lock(Duration::ZERO)? else { return Ok(Some(SOON)) };
        if self.app().current().as_deref() != Some(current) {
            return Ok(Some(SOON));
        }
        // (One that hasn't proved itself is never what's gone back to.)
        let from = self.journal.trial.as_ref().filter(|trial| trial.version == current && self.app().program(&trial.from).is_some()).map_or(current, |trial| &trial.from).to_owned();
        self.app().forget_openings()?;
        self.watched.clear();
        self.journal.attempt = None;
        self.journal.trial = Some(Trial { version: target.version.clone(), from: from.clone(), at: now_ms(), proved: false, back: false });
        self.keep()?;
        self.place.cut("before the switch");
        self.app().select(&target.version, Some(&from))?;
        self.place.cut("after the switch");
        if self.app().is_mac() {
            eprintln!("Kuvo’s app {} is ready to try ({from} before).", target.version);
        } else {
            self.journal.seen = Some(target.version.clone());
            self.keep()?;
            say_version(self.app());
            eprintln!("Kuvo’s app opens as {} from now on ({from} before).", target.version);
        }
        self.untidy = true;
        Ok(None)
    }

    // MARK: What's said of it

    fn view(&self, preparing: bool) -> View {
        let selected = self.app().current();
        let installed = selected.as_deref().and_then(|version| super::installed_version(self.app(), version));
        let open = self.journal.open.as_ref().filter(|open| open.process.state() == ProcessState::Live);
        let waiting = selected.zip(open).filter(|(selected, open)| order(&open.version, selected) == Some(Ordering::Less)).map(|(version, _)| Waiting {
            version,
            since: self.journal.trial.as_ref().map_or(self.began, |trial| trial.at),
        });
        let held = self.journal.refused.as_ref().filter(|refused| !refused.by_hand && installed.as_ref() == Some(&refused.from));
        let back = held.map(|refused| Back { from: refused.version.clone(), to: refused.from.clone() });
        let said = back.as_ref().map(Back::words);
        View { installed, waiting, said: self.trouble.clone().or_else(|| self.journal.attempt.as_ref()?.said.clone()).or(said), held: None, back, preparing }
    }
}

/// Whether `program`, as the system says it, is `own`.
pub fn same(program: &Path, own: &Path) -> bool {
    program.canonicalize().is_ok_and(|program| program == own)
}

/// The system's list of apps says the version that opens now.
fn say_version(app: &App) {
    #[cfg(windows)]
    if let Err(error) = kuvo_installed_app::entry::say_version(app) {
        eprintln!("Kuvo’s version in Installed apps: {error}");
    }
    #[cfg(not(windows))]
    let _ = app;
}
