//! The app as it's installed on Windows and Linux: its computer's own Kuvo makes its new versions ready
//! and switches to them (`kuvo/box/app`, `update`), so there's nothing to choose here, and Check Now is
//! that Kuvo's own check. This says what it says, and hears when a newer version waits for the app to restart
//! ([`crate::reopen`]). That the app is open, its updater reads in the app's own folder ([`crate::reopen::is_open`]).

use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use kuvo_box::{BoxClient, Error, areas::AppUpdate};

use super::{Can, Facts, Updater};

/// How often this computer's Kuvo is asked while it looks for an update.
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
    /// It can't be asked: why, where that's for a person to know.
    trouble: Option<String>,
    asking: bool,
    generation: u64,
}

impl Installed {
    pub fn new(tell: async_channel::Sender<()>) -> Self {
        Self { said: Arc::default(), tell }
    }

    fn with<T>(&self, act: impl FnOnce(&mut Said) -> T) -> T {
        act(&mut self.said.lock().unwrap_or_else(|poisoned| poisoned.into_inner()))
    }

    /// Takes what Kuvo answered. Whether it's busy.
    fn heard(&self, generation: u64, answer: Result<Option<AppUpdate>, Error>) -> bool {
        let busy = self.with(|said| {
            if generation != said.generation {
                return false;
            }
            // A waiting release may have been withdrawn while asleep.
            if answer.is_err() && let Some(update) = &mut said.update {
                update.waiting = None;
                update.busy = false;
            }
            match answer {
                Ok(update) => {
                    said.update = update;
                    said.trouble = None;
                }
                Err(Error::Refused(refusal)) if refusal.status == 426 => {
                    said.trouble = Some(format!("Kuvo on {} is newer than this app works with. Get the newest from kuvo.run/download and install it: your sessions and settings stay.", HERE));
                }
                Err(_) => {}
            }
            said.update.as_ref().is_some_and(|update| update.busy)
        });
        let _ = self.tell.try_send(());
        busy
    }

    /// Asks in the background, and again while it's busy.
    fn ask(&self, first: impl FnOnce(&BoxClient) + Send + 'static, follow: bool) {
        let Some((kuvo, generation)) = self.with(|said| said.kuvo.clone().filter(|_| !std::mem::replace(&mut said.asking, true)).map(|kuvo| (kuvo, said.generation))) else { return };
        let this = self.clone();
        std::thread::spawn(move || {
            first(&kuvo);
            let began = Instant::now();
            while this.heard(generation, kuvo.app_update()) && follow && began.elapsed() < FOLLOWED {
                std::thread::sleep(ASKED_EVERY);
            }
            this.with(|said| if generation == said.generation { said.asking = false });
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
                checks: true,
                downloads: None,
                betas: super::is_beta(super::version()),
                checked: update.and_then(|update| update.checked),
                automatic: true,
                ready: update.and_then(|update| Some(update.waiting.as_ref()?.version.clone())),
                notice: said.trouble.clone().or_else(|| update?.said.clone()),
                back: update.and_then(|update| update.back.clone()).map(|back| (back.version, back.words)),
            }
        })
    }

    fn check(&self) {
        self.ask(|kuvo| drop(kuvo.update_here()), true);
        let _ = self.tell.try_send(());
    }

    fn check_quietly(&self) {
        self.ask(|_| (), false);
    }

    fn set_checks(&self, _: bool) {}
    fn set_downloads(&self, _: bool) {}
    fn set_betas(&self, _: bool) {}

    fn woke(&self) {
        let client = self.with(|said| {
            said.generation += 1;
            said.asking = false;
            if let Some(update) = &mut said.update {
                update.waiting = None;
                update.busy = false;
            }
            said.kuvo.clone()
        });
        if let Some(client) = client {
            self.opened(client);
        }
    }

    /// Asks this computer's Kuvo how the app stands, until it answers.
    fn opened(&self, kuvo: BoxClient) {
        let generation = self.with(|said| { said.kuvo = Some(kuvo.clone()); said.generation });
        let this = self.clone();
        std::thread::spawn(move || {
            for times in 0.. {
                if this.with(|said| said.generation != generation) { return; }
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
}
