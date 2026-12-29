//! The app as it's installed on Windows and Linux: its computer's own Kuvo makes its new versions ready
//! and switches to them (`kuvo/box/app`, `update`), so there's nothing to choose here, and Check Now is
//! that Kuvo's own check. This follows what it says as it changes, and hears when a newer version waits for the app to restart
//! ([`crate::reopen`]). That the app is open, its updater reads in the app's own folder ([`crate::reopen::is_open`]).

use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use kuvo_box::{BoxClient, Error, areas::AppUpdate, at_computer::Following, update_menu::AppStep};

use super::{Can, Facts, Updater};

/// How often a Kuvo that doesn't say it by itself is asked while it looks for an update.
const ASKED_EVERY: Duration = Duration::from_secs(1);
/// How long that's followed at most: a slow download goes on without the page saying so.
const FOLLOWED: Duration = Duration::from_secs(15 * 60);
/// How soon a Kuvo that doesn't answer as the app opens is asked again.
fn asked_again(times: u32) -> Duration {
    Duration::from_secs(match times {
        0 => 1,
        1..=20 => 10,
        _ => 300,
    })
}

#[derive(Clone)]
pub struct Installed {
    said: Arc<Mutex<Said>>,
    tell: async_channel::Sender<()>,
}

#[derive(Default)]
struct Said {
    kuvo: Option<BoxClient>,
    update: Option<AppUpdate>,
    /// `update` is what it says now: not from before a sleep or an answer that didn't come.
    current: bool,
    /// Every change comes by itself since it said the first, so it isn't asked as well.
    followed: bool,
    follows: Option<Following>,
    /// It can't be asked: why, where that's for a person to know.
    trouble: Option<String>,
    asking: bool,
    /// Check Now was pressed, and it hasn't said yet what came of it.
    checking: bool,
    generation: u64,
}

impl Said {
    fn take(&mut self, update: Option<AppUpdate>) {
        self.update = update;
        self.current = true;
        self.trouble = None;
    }

    /// What it said isn't known to hold any more: a waiting version may have been withdrawn.
    fn doubt(&mut self) {
        self.current = false;
        if let Some(update) = &mut self.update {
            update.waiting = None;
            update.busy = false;
            update.preparing = None;
        }
    }

    fn step(&self) -> AppStep {
        match &self.update {
            _ if self.trouble.is_some() => AppStep::Nothing,
            Some(update) if self.current => {
                if update.preparing.unwrap_or(update.busy) {
                    AppStep::Preparing
                } else if update.busy || self.checking {
                    AppStep::Looking
                } else {
                    AppStep::Nothing
                }
            }
            _ => AppStep::Unheard,
        }
    }
}

impl Installed {
    pub fn new(tell: async_channel::Sender<()>) -> Self {
        Self { said: Arc::default(), tell }
    }

    fn with<T>(&self, act: impl FnOnce(&mut Said) -> T) -> T {
        act(&mut self.said.lock().unwrap_or_else(|poisoned| poisoned.into_inner()))
    }

    /// Takes what Kuvo answered. Whether it's to be asked again soon: it's busy, and doesn't say by itself
    /// how that goes on.
    fn heard(&self, generation: u64, answer: Result<Option<AppUpdate>, Error>) -> bool {
        let again = self.with(|said| {
            // (What it says by itself is never older than an answer.)
            if generation != said.generation || said.followed {
                return false;
            }
            match answer {
                Ok(update) => said.take(update),
                Err(Error::Refused(refusal)) if refusal.status == 426 => {
                    said.doubt();
                    said.trouble = Some(format!("Kuvo on {} is newer than this app works with. Get the newest from kuvo.run/download and install it: your sessions and settings stay.", HERE));
                }
                Err(_) => said.doubt(),
            }
            said.update.as_ref().is_some_and(|update| update.busy)
        });
        let _ = self.tell.try_send(());
        again
    }

    /// Takes what Kuvo said by itself; none: it's from before it did, so it's asked.
    fn told(&self, generation: u64, said_now: Option<Option<AppUpdate>>) {
        self.with(|said| {
            if generation != said.generation {
                return;
            }
            said.followed = said_now.is_some();
            if let Some(update) = said_now {
                said.take(update);
            }
        });
        let _ = self.tell.try_send(());
    }

    /// Asks in the background; for a `check`, again while it's busy.
    fn ask(&self, check: bool) {
        let Some((kuvo, generation)) = self.with(|said| {
            let kuvo = said.kuvo.clone().filter(|_| !said.asking && (check || !said.followed))?;
            said.asking = true;
            said.checking = check;
            Some((kuvo, said.generation))
        }) else {
            return;
        };
        let this = self.clone();
        std::thread::spawn(move || {
            if check {
                drop(kuvo.update_here());
            }
            if this.with(|said| said.followed) {
                // (Long enough for the look to have begun, which it says itself.)
                std::thread::sleep(ASKED_EVERY);
            } else {
                let began = Instant::now();
                while this.heard(generation, kuvo.app_update()) && check && began.elapsed() < FOLLOWED {
                    std::thread::sleep(ASKED_EVERY);
                }
            }
            this.with(|said| if generation == said.generation { (said.asking, said.checking) = (false, false) });
            let _ = this.tell.try_send(());
        });
    }
}

const HERE: &str = if cfg!(windows) { "this PC" } else if cfg!(target_os = "macos") { "this Mac" } else { "this computer" };

impl Updater for Installed {
    fn facts(&self) -> Facts {
        self.with(|said| {
            let update = said.update.as_ref();
            let busy = update.is_some_and(|update| update.busy) || said.asking && update.is_some();
            Facts {
                version: super::version().into(),
                can: Can::Update,
                can_check: said.kuvo.is_some() && said.trouble.is_none() && !busy,
                busy,
                step: said.step(),
                checked: update.and_then(|update| update.checked),
                automatic: true,
                ready: update.and_then(|update| Some(update.waiting.as_ref()?.version.clone())),
                notice: said.trouble.clone().or_else(|| update?.said.clone()),
                held: update.and_then(|update| update.held.clone()),
                back: update.and_then(|update| update.back.clone()).map(|back| (back.version, back.words)),
            }
        })
    }

    fn check(&self) {
        self.ask(true);
        let _ = self.tell.try_send(());
    }

    fn check_quietly(&self) {
        self.ask(false);
    }

    fn woke(&self) {
        let client = self.with(|said| {
            said.generation += 1;
            (said.asking, said.checking, said.followed) = (false, false, false);
            said.doubt();
            said.kuvo.clone()
        });
        if let Some(client) = client {
            self.opened(client);
        }
    }

    /// Follows how this computer's Kuvo says the app stands, and asks it until it has said so once.
    fn opened(&self, kuvo: BoxClient) {
        let generation = self.with(|said| { said.kuvo = Some(kuvo.clone()); said.generation });
        let this = self.clone();
        let follows = kuvo.follow_app_update(move |update| this.told(generation, update));
        // (The one before goes outside the lock: what it hears takes it too.)
        drop(self.with(|said| said.follows.replace(follows)));
        let this = self.clone();
        std::thread::spawn(move || {
            for times in 0.. {
                if this.with(|said| said.generation != generation || said.followed) { return; }
                let said = kuvo.app_update();
                let answered = said.is_ok();
                this.heard(generation, said);
                if answered {
                    return;
                }
                std::thread::sleep(asked_again(times));
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wake_and_refusal_retire_an_old_restart_offer() {
        let app = Installed::new(async_channel::unbounded().0);
        let ready = AppUpdate {
            waiting: Some(kuvo_box::areas::AppWaiting {version:"0.8.0-beta.65".into(),since:0.}),
            ..Default::default()
        };
        app.heard(0, Ok(Some(ready.clone())));
        assert!(app.facts().ready.is_some());
        app.woke();
        app.heard(0, Ok(Some(ready.clone())));
        assert!(app.facts().ready.is_none());
        app.heard(1, Ok(Some(ready)));
        assert!(app.facts().ready.is_some());
        app.heard(1, Err(Error::Refused(kuvo_box::Refusal::from_answer(426, b"{}"))));
        assert!(app.facts().ready.is_none());
    }

    /// Its Kuvo says by itself that a version is being made ready, and that it stopped: nothing has to be
    /// asked, and an answer from before never takes that back.
    #[test]
    fn a_step_is_heard_as_it_begins_and_ends() {
        let app = Installed::new(async_channel::unbounded().0);
        let at = |busy, preparing| Some(Some(AppUpdate { installed: "0.8.0-beta.64".into(), busy, preparing: Some(preparing), ..Default::default() }));
        assert_eq!(app.facts().step, AppStep::Unheard);
        app.told(0, at(true, false));
        assert_eq!(app.facts().step, AppStep::Looking);
        app.told(0, at(true, true));
        assert_eq!(app.facts().step, AppStep::Preparing);
        app.heard(0, Ok(at(false, false).unwrap()));
        assert_eq!(app.facts().step, AppStep::Preparing);
        app.told(0, at(false, false));
        assert_eq!((app.facts().step, app.facts().busy), (AppStep::Nothing, false));
        // After a sleep nothing is known until it says so again; what was sent before isn't it.
        app.told(0, at(true, true));
        app.woke();
        app.told(0, at(true, true));
        assert_eq!(app.facts().step, AppStep::Unheard);
        app.told(1, at(true, true));
        assert_eq!(app.facts().step, AppStep::Preparing);
        // One from before it said so by itself is asked, and tells only that it's busy.
        app.told(1, None);
        app.heard(1, Ok(Some(AppUpdate { busy: true, ..Default::default() })));
        assert_eq!(app.facts().step, AppStep::Preparing);
        app.heard(1, Err(Error::NotRunning("stopped".into())));
        assert_eq!(app.facts().step, AppStep::Unheard);
    }
}
