//! The app as it's installed on Windows and Linux: its computer's own Kuvo makes its new versions ready
//! and switches to them (`kuvo/box/app`, `update`), so there's nothing to choose here, and Check Now is
//! that Kuvo's own check. This says what it says, tells it that the app is open, and hears when a newer
//! version waits for the app to restart ([`crate::reopen`]).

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
/// How soon a Kuvo that didn't take that the app is open is told again: it starts, or it's an older one.
/// Often while a new version proves itself, which it has two minutes for.
fn told_again(times: u32) -> Duration {
    Duration::from_secs(match times {
        0 => 1,
        1..=2 => 5,
        3..=20 => 10,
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
}

impl Installed {
    pub fn new(tell: async_channel::Sender<()>) -> Self {
        Self { said: Arc::default(), tell }
    }

    fn with<T>(&self, act: impl FnOnce(&mut Said) -> T) -> T {
        act(&mut self.said.lock().unwrap_or_else(|poisoned| poisoned.into_inner()))
    }

    /// Takes what Kuvo answered. Whether it's busy.
    fn heard(&self, answer: Result<Option<AppUpdate>, Error>) -> bool {
        let busy = self.with(|said| {
            match answer {
                Ok(update) => {
                    said.update = update;
                    said.trouble = None;
                }
                Err(Error::Refused(refusal)) if refusal.status == 426 => {
                    said.trouble = Some(format!("Kuvo on {} is newer than this app works with. Get the newest from kuvo.run/download and install it: your sessions and settings stay.", HERE));
                }
                // (It doesn't answer now: what it said last stays.)
                Err(_) => {}
            }
            said.update.as_ref().is_some_and(|update| update.busy)
        });
        let _ = self.tell.try_send(());
        busy
    }

    /// Asks in the background, and again while it's busy.
    fn ask(&self, first: impl FnOnce(&BoxClient) + Send + 'static, follow: bool) {
        let Some(kuvo) = self.with(|said| said.kuvo.clone().filter(|_| !std::mem::replace(&mut said.asking, true))) else { return };
        let this = self.clone();
        std::thread::spawn(move || {
            first(&kuvo);
            let began = Instant::now();
            while this.heard(kuvo.app_update()) && follow && began.elapsed() < FOLLOWED {
                std::thread::sleep(ASKED_EVERY);
            }
            this.with(|said| said.asking = false);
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

    /// Tells this computer's Kuvo that the app is open, until it takes it.
    fn opened(&self, kuvo: BoxClient) {
        self.with(|said| said.kuvo = Some(kuvo.clone()));
        let this = self.clone();
        std::thread::spawn(move || {
            for times in 0.. {
                let told = kuvo.app_opened(super::version(), std::process::id());
                let taken = told.is_ok();
                this.heard(told);
                if taken {
                    // (It stays: what it came back with isn't needed by another one any more.)
                    return crate::reopen::came_back();
                }
                std::thread::sleep(told_again(times));
            }
        });
    }
}
