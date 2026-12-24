//! How this computer's own Kuvo stands while the window is open: running, gone for a moment (it
//! restarts and updates by itself), stopped, which is said once and offers Start Kuvo, or running
//! without giving any answer, which offers Restart Kuvo.
//!
//! Whether it runs is asked of this computer (its process). Whether it's down for an update is the
//! box's to say: the installer this app carries answers that (`status`, "switching"). Starting it is
//! the start screen's own way ([`Launch::again`]), with nothing of its own here.

use std::time::{Duration, Instant, SystemTime};

use gpui::{AppContext as _, Context, Entity, EventEmitter, SharedString, Subscription, Task, Window};
use kuvo_box::BoxClient;
use kuvo_box::install::{Answer, Download, Installer, Ran, Verb};

use crate::launch::{Answers, HERE_IN_WORDS, Launch, Opens, STARTS_WITHIN, Stage};

/// How often it's looked at.
pub const LOOKS_EVERY: Duration = Duration::from_secs(2);
/// How long it's gone before it's said to have stopped: as long as the start screen gives a start
/// before it says it failed. (An ordinary restart or update has it back in well under half that: its
/// keeper starts it again within 15 seconds, and a switch to a new version takes about as long.)
pub const STOPPED_AFTER: Duration = STARTS_WITHIN;

/// How often it's asked for an answer while it runs.
pub const ASKS_EVERY: Duration = Duration::from_secs(10);
/// How long it gives none before that's said. (What keeps it starts it again after two minutes, so
/// it's back before this unless that didn't help.)
pub const SILENT_AFTER: Duration = Duration::from_secs(200);

/// How this computer's Kuvo stands.
#[derive(Clone, Debug, PartialEq)]
pub enum Stands {
    Running,
    /// Its process is gone, and may be back in a moment.
    Away,
    Stopped,
    /// It runs and gives no answer, and didn't come back by itself.
    Silent,
    /// It runs and gives no answer, as it's bringing data over to its version.
    Moving,
    /// Start Kuvo or Restart Kuvo was pressed.
    Starting,
    /// It didn't start: why, in the box's words where it gave any, and what it offers to download
    /// instead.
    Failed { why: SharedString, download: Option<Download> },
}

/// What's said of it: a title, a line under it, and a few words for its row in a list.
#[derive(Clone, Debug, PartialEq)]
pub struct Words {
    pub title: String,
    pub detail: Option<String>,
    pub row: &'static str,
}

impl Stands {
    /// What's said of it once it stopped (nothing before). `others`: whether you have other computers.
    pub fn words(&self, others: bool) -> Option<Words> {
        let keep = others.then_some("Your other computers go on.");
        Some(match self {
            Stands::Running | Stands::Away => return None,
            Stands::Stopped => Words {
                title: format!("Kuvo on {HERE_IN_WORDS} isn’t running"),
                detail: Some([Some("Its sessions and bots wait until it starts."), keep].into_iter().flatten().collect::<Vec<_>>().join(" ")),
                row: "Not running",
            },
            Stands::Silent => Words {
                title: format!("Kuvo on {HERE_IN_WORDS} isn’t answering"),
                detail: Some("It didn’t come back by itself. What agents were doing goes on where it was.".into()),
                row: "Not answering",
            },
            Stands::Moving => Words {
                title: format!("Kuvo on {HERE_IN_WORDS} is bringing your data over"),
                detail: Some([Some("It’s back by itself once that’s done."), keep].into_iter().flatten().collect::<Vec<_>>().join(" ")),
                row: "Bringing data over…",
            },
            Stands::Starting => Words { title: format!("Starting Kuvo on {HERE_IN_WORDS}…"), detail: Some("This can take a minute.".into()), row: "Starting…" },
            Stands::Failed { .. } => Words { title: format!("Kuvo on {HERE_IN_WORDS} couldn’t start"), detail: keep.map(str::to_owned), row: "Couldn’t start" },
        })
    }

    /// Whether it's at something that ends by itself.
    pub fn at_work(&self) -> bool {
        matches!(self, Stands::Starting | Stands::Moving)
    }

    /// Why it couldn't start, and what to do if it goes on.
    pub fn why(&self) -> Option<String> {
        let Stands::Failed { why, .. } = self else { return None };
        let why = why.trim();
        let end = if why.ends_with(['.', '!', '?', '…']) { "" } else { "." };
        Some(format!("{why}{end} If it keeps happening, restart {HERE_IN_WORDS}."))
    }

    /// The one button's words, where there's something to press.
    pub fn button(&self) -> Option<SharedString> {
        match self {
            Stands::Stopped => Some("Start Kuvo".into()),
            Stands::Silent => Some("Restart Kuvo".into()),
            Stands::Failed { download: Some(download), .. } => Some(download.label.clone().into()),
            Stands::Failed { .. } => Some("Try Again".into()),
            _ => None,
        }
    }
}

/// What it says of your computers is only what it last said: how it stands, and when that was.
#[derive(Clone, Debug, PartialEq)]
pub struct Unchecked {
    pub stands: Stands,
    pub checked: Option<f64>,
}

impl Unchecked {
    /// The one line that says why your computers can't be checked, and since when.
    pub fn line(&self, now: f64) -> String {
        let doing = if !matches!(self.stands, Stands::Silent | Stands::Moving) && self.stands.words(false).is_some() { "running" } else { "answering" };
        let checked = self.checked.map(|at| format!(" Last checked {}.", crate::time::when(at, now))).unwrap_or_default();
        format!("Can’t be checked while Kuvo on {HERE_IN_WORDS} isn’t {doing}.{checked}")
    }
}

pub enum ThisKuvoEvent {
    /// It stopped, or gives no answer: said once each time.
    Stopped,
    /// It's back.
    Back,
    /// Its setup was wiped: the start screen has the way on.
    Wiped,
}

pub struct ThisKuvo {
    opens: Opens,
    stands: Stands,
    /// How long its process has been gone.
    gone: Duration,
    looked: SystemTime,
    /// How long it has given no answer while it ran.
    quiet: Duration,
    asked: SystemTime,
    /// It was found silent and hasn't answered since: that its process runs doesn't make it well.
    silent: bool,
    start: Option<(Entity<Launch>, [Subscription; 2])>,
    _restart: Task<()>,
    _looks: [Task<()>; 2],
}

impl EventEmitter<ThisKuvoEvent> for ThisKuvo {}

impl ThisKuvo {
    /// Looks after this computer's Kuvo (`nearest`) with the installer the app carries. A build that
    /// carries none can't start it, and has nothing here.
    pub fn watch(opens: Opens, nearest: BoxClient, cx: &mut gpui::App) -> Option<Entity<ThisKuvo>> {
        let installer = opens.installer.clone().ok()?;
        Some(cx.new(|cx| {
            let (asked, asked_with) = (nearest.clone(), installer.clone());
            let asks = cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(ASKS_EVERY).await;
                    let nearest = asked.clone();
                    let (answers, took) = cx
                        .background_spawn(async move {
                            let begun = Instant::now();
                            (nearest.transport().answers(), begun.elapsed())
                        })
                        .await;
                    let Ok(judge) = this.update(cx, |this: &mut ThisKuvo, cx| this.heard(answers, took, cx)) else { return };
                    if judge {
                        let (nearest, installer) = (asked.clone(), asked_with.clone());
                        let found = cx.background_spawn(async move { found_silent(&installer).filter(|_| !nearest.transport().answers()) }).await;
                        if this.update(cx, |this, cx| this.judged_silent(found, cx)).is_err() {
                            return;
                        }
                    }
                }
            });
            let looks = cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(LOOKS_EVERY).await;
                    let asked = nearest.clone();
                    let runs = cx.background_spawn(async move { asked.transport().runs() }).await;
                    let Ok(judge) = this.update(cx, |this: &mut ThisKuvo, cx| this.looked(runs, cx)) else { return };
                    if judge {
                        let (asked, installer) = (nearest.clone(), installer.clone());
                        let stopped = cx.background_spawn(async move { stays_down(&installer) && !asked.transport().runs() }).await;
                        if this.update(cx, |this, cx| this.judged(stopped, cx)).is_err() {
                            return;
                        }
                    }
                }
            });
            ThisKuvo { _looks: [looks, asks], ..ThisKuvo::stands_as(opens, Stands::Running) }
        }))
    }

    fn stands_as(opens: Opens, stands: Stands) -> ThisKuvo {
        let now = SystemTime::now();
        ThisKuvo { opens, stands, gone: Duration::ZERO, looked: now, quiet: Duration::ZERO, asked: now, silent: false, start: None, _restart: Task::ready(()), _looks: [Task::ready(()), Task::ready(())] }
    }

    pub fn stands(&self) -> &Stands {
        &self.stands
    }

    /// Takes in whether its process runs: true where it's been gone long enough to ask why.
    fn looked(&mut self, runs: bool, cx: &mut Context<Self>) -> bool {
        // (This computer slept in between: a process that's gone gets its whole time again.)
        let slept = self.looked.elapsed().map_or(true, |since| since > LOOKS_EVERY * 5);
        self.looked = SystemTime::now();
        if self.silent {
            if runs {
                return false;
            }
            // (The one that hung is gone. What keeps it starts another.)
            self.silent = false;
            self.quiet = Duration::ZERO;
            if matches!(self.stands, Stands::Silent | Stands::Moving) {
                self.stands = Stands::Running;
            }
        }
        match self.stands {
            Stands::Running | Stands::Starting if runs => false,
            _ if runs => {
                self.back(cx);
                false
            }
            Stands::Running => {
                self.gone = Duration::ZERO;
                self.stand(Stands::Away, cx);
                false
            }
            Stands::Away => {
                self.gone = if slept { Duration::ZERO } else { self.gone + LOOKS_EVERY };
                self.gone >= STOPPED_AFTER
            }
            _ => false,
        }
    }

    /// Takes in whether it gave an answer, asked for `took`: true where it's given none for long enough
    /// to ask why.
    fn heard(&mut self, answers: bool, took: Duration, cx: &mut Context<Self>) -> bool {
        // (This computer slept in between, or this app stood still: its whole time again.)
        let slept = self.asked.elapsed().map_or(true, |since| since > (ASKS_EVERY + took) * 2);
        self.asked = SystemTime::now();
        if answers {
            self.quiet = Duration::ZERO;
            if std::mem::take(&mut self.silent) {
                self.back(cx);
            }
            return false;
        }
        if !matches!(self.stands, Stands::Running | Stands::Moving) || slept {
            self.quiet = Duration::ZERO;
            return false;
        }
        self.quiet += ASKS_EVERY + took;
        self.quiet >= SILENT_AFTER
    }

    /// `found`: how it stands, where nothing is bringing it back.
    fn judged_silent(&mut self, found: Option<Stands>, cx: &mut Context<Self>) {
        self.quiet = Duration::ZERO;
        let Some(found) = found.filter(|found| *found != self.stands && matches!(self.stands, Stands::Running | Stands::Moving)) else { return };
        self.silent = true;
        self.stand(found, cx);
        cx.emit(ThisKuvoEvent::Stopped);
    }

    fn judged(&mut self, stopped: bool, cx: &mut Context<Self>) {
        if self.stands != Stands::Away {
            return;
        }
        if !stopped {
            // (It's being updated, set up or removed: its whole time again from here.)
            self.gone = Duration::ZERO;
            return;
        }
        self.stand(Stands::Stopped, cx);
        cx.emit(ThisKuvoEvent::Stopped);
    }

    fn stand(&mut self, stands: Stands, cx: &mut Context<Self>) {
        self.stands = stands;
        cx.notify();
    }

    fn back(&mut self, cx: &mut Context<Self>) {
        self.start = None;
        self.silent = false;
        self.quiet = Duration::ZERO;
        self.stand(Stands::Running, cx);
        cx.emit(ThisKuvoEvent::Back);
    }

    /// Start Kuvo, Restart Kuvo and Try Again. One that doesn't answer is ended first, by the
    /// installer the app carries.
    pub fn start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match &self.stands {
            Stands::Failed { download: Some(download), .. } => return cx.open_url(&download.url),
            Stands::Stopped | Stands::Silent | Stands::Failed { .. } => {}
            _ => return,
        }
        let Some(installer) = self.silent.then(|| self.opens.installer.clone().ok()).flatten() else { return self.launch(window, cx) };
        self.stand(Stands::Starting, cx);
        self._restart = cx.spawn_in(window, async move |this, cx| {
            let ran = cx.background_spawn(async move { installer.run(Verb::Restart, &mut |_| {}) }).await;
            let moving = matches!(&ran, Ran::Answered { answer, .. } if answer.moving);
            let why = match ran {
                Ran::Answered { exit: 0, .. } => None,
                Ran::Answered { answer, .. } => Some(answer.message.unwrap_or_else(|| "It couldn’t be restarted.".into())),
                Ran::Broken(why) => Some(why),
            };
            let _ = this.update_in(cx, |this, window, cx| {
                // (It answered, or its process went, in the meantime.)
                if this.stands != Stands::Starting {
                    return;
                }
                match why {
                    None if moving => this.stand(Stands::Moving, cx),
                    None => this.launch(window, cx),
                    Some(why) => this.stand(Stands::Failed { why: why.into(), download: None }, cx),
                }
            });
        });
    }

    /// Starts it as the start screen does it, its reasons with it. (Where the box
    /// offers a download instead, that's opened.)
    fn launch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let launch = cx.new(|cx| Launch::again(self.opens.clone(), window, cx));
        let seen = cx.observe(&launch, |this, launch, cx| match launch.read(cx).stage() {
            Stage::Stopped { message, download, .. } => {
                let failed = Stands::Failed { why: message.clone(), download: download.clone() };
                this.stand(failed, cx);
            }
            Stage::ReinstallOffered => {
                this.start = None;
                cx.emit(ThisKuvoEvent::Wiped);
            }
            _ => {}
        });
        let answers = cx.subscribe(&launch, |this, _, _: &Answers, cx| this.back(cx));
        self.start = Some((launch, [seen, answers]));
        self.stand(Stands::Starting, cx);
    }

    /// Stands as it's told, with nothing looked at or started (shots).
    #[cfg(feature = "stand-in")]
    pub fn standing(stands: Stands, cx: &mut gpui::App) -> Entity<ThisKuvo> {
        let opens = Opens { installer: Err(kuvo_box::install::OnlyAttaches(String::new())), attach: std::sync::Arc::new(|| Err(String::new())), waits_within: STARTS_WITHIN };
        cx.new(|_| ThisKuvo::stands_as(opens, stands))
    }
}

/// What the installer says of the Kuvo that's set up here. None while a release is being put in place
/// or tried, or it's set up, moved or removed. An installer that can't say doesn't settle it.
fn settled(installer: &Installer) -> Option<Answer> {
    match installer.run(Verb::Status, &mut |_| {}) {
        Ran::Answered { answer, .. } if matches!(answer.verdict.as_deref(), Some("ours" | "machine")) && !answer.switching => Some(answer),
        _ => None,
    }
}

/// Whether nothing is bringing it back. (Where Kuvo Helper doesn't keep it, the installer names how
/// it's started once it's down.)
fn stays_down(installer: &Installer) -> bool {
    settled(installer).is_some_and(|answer| answer.verdict.as_deref() == Some("ours") || answer.verb.as_deref() == Some(Verb::New.word()))
}

/// How one that gives no answer stands: silent, or at its data. None where something is bringing it back.
fn found_silent(installer: &Installer) -> Option<Stands> {
    settled(installer).map(|answer| if answer.moving { Stands::Moving } else { Stands::Silent })
}
