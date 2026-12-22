//! How this computer's own Kuvo stands while the window is open: running, gone for a moment (it
//! restarts and updates by itself), or stopped, which is said once and offers Start Kuvo.
//!
//! Whether it runs is asked of this computer (its process). Whether it's down for an update is the
//! box's to say: the installer this app carries answers that (`status`, "switching"). Starting it is
//! the start screen's own way ([`Launch::again`]), with nothing of its own here.

use std::time::{Duration, SystemTime};

use gpui::{AppContext as _, Context, Entity, EventEmitter, SharedString, Subscription, Task, Window};
use kuvo_box::BoxClient;
use kuvo_box::install::{Download, Installer, Ran, Verb};

use crate::launch::{Answers, HERE_IN_WORDS, Launch, Opens, STARTS_WITHIN, Stage};

/// How often it's looked at.
pub const LOOKS_EVERY: Duration = Duration::from_secs(2);
/// How long it's gone before it's said to have stopped: as long as the start screen gives a start
/// before it says it failed. (An ordinary restart or update has it back in well under half that: its
/// keeper starts it again within 15 seconds, and a switch to a new version takes about as long.)
pub const STOPPED_AFTER: Duration = STARTS_WITHIN;

/// How this computer's Kuvo stands.
#[derive(Clone, Debug, PartialEq)]
pub enum Stands {
    Running,
    /// Its process is gone, and may be back in a moment.
    Away,
    Stopped,
    /// Start Kuvo was pressed.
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
        let keep = others.then_some("Your other computers keep working.");
        Some(match self {
            Stands::Running | Stands::Away => return None,
            Stands::Stopped => Words {
                title: format!("Kuvo on {HERE_IN_WORDS} isn’t running"),
                detail: Some([Some(format!("Sessions and bots on {HERE_IN_WORDS} can’t work until it starts.")), keep.map(str::to_owned)].into_iter().flatten().collect::<Vec<_>>().join(" ")),
                row: "Not running",
            },
            Stands::Starting => Words { title: format!("Starting Kuvo on {HERE_IN_WORDS}…"), detail: Some("This can take a minute.".into()), row: "Starting…" },
            Stands::Failed { .. } => Words { title: format!("Kuvo on {HERE_IN_WORDS} couldn’t start"), detail: keep.map(str::to_owned), row: "Couldn’t start" },
        })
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
        let doing = if self.stands.words(false).is_some() { "running" } else { "answering" };
        let checked = self.checked.map(|at| format!(" Last checked {}.", crate::time::when(at, now))).unwrap_or_default();
        format!("Can’t be checked while Kuvo on {HERE_IN_WORDS} isn’t {doing}.{checked}")
    }
}

pub enum ThisKuvoEvent {
    /// It stopped: said once for each stop.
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
    start: Option<(Entity<Launch>, [Subscription; 2])>,
    _looks: Task<()>,
}

impl EventEmitter<ThisKuvoEvent> for ThisKuvo {}

impl ThisKuvo {
    /// Looks after this computer's Kuvo (`nearest`) with the installer the app carries. A build that
    /// carries none can't start it, and has nothing here.
    pub fn watch(opens: Opens, nearest: BoxClient, cx: &mut gpui::App) -> Option<Entity<ThisKuvo>> {
        let installer = opens.installer.clone().ok()?;
        Some(cx.new(|cx| {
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
            ThisKuvo { opens, stands: Stands::Running, gone: Duration::ZERO, looked: SystemTime::now(), start: None, _looks: looks }
        }))
    }

    pub fn stands(&self) -> &Stands {
        &self.stands
    }

    /// Takes in whether its process runs: true where it's been gone long enough to ask why.
    fn looked(&mut self, runs: bool, cx: &mut Context<Self>) -> bool {
        // (This computer slept in between: a process that's gone gets its whole time again.)
        let slept = self.looked.elapsed().map_or(true, |since| since > LOOKS_EVERY * 5);
        self.looked = SystemTime::now();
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
        self.stand(Stands::Running, cx);
        cx.emit(ThisKuvoEvent::Back);
    }

    /// Start Kuvo, and Try Again: as the start screen does it, its reasons with it. (Where the box
    /// offers a download instead, that's opened.)
    pub fn start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match &self.stands {
            Stands::Failed { download: Some(download), .. } => return cx.open_url(&download.url),
            Stands::Stopped | Stands::Failed { .. } => {}
            _ => return,
        }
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
        cx.new(|_| ThisKuvo { opens, stands, gone: Duration::ZERO, looked: SystemTime::now(), start: None, _looks: Task::ready(()) })
    }
}

/// Whether the box's own setup is here and nothing is bringing it back: not while a release is being
/// put in place or tried, nor while it's set up, moved or removed. An installer that can't say
/// doesn't settle it.
fn stays_down(installer: &Installer) -> bool {
    matches!(installer.run(Verb::Status, &mut |_| {}), Ran::Answered { answer, .. } if answer.verdict.as_deref() == Some("ours") && !answer.switching)
}
