//! What an open app can use, independently of the other computers' switches.
use crate::{display_words::age, release_version::order};
use serde::Deserialize;
use std::{
    sync::Arc,
    time::{Duration, SystemTime},
};

mod progress;
pub use progress::{ConversationCopy, ListedStep, Progress, SWITCH_GRACE, Switch};

#[derive(Deserialize, Debug, Clone, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Receipt {
    pub running_release: Option<String>,
    pub starting_release: Option<String>,
    pub server_generation: Option<String>,
    pub features: Vec<String>,
    pub release_target: Option<String>,
    pub release_step: Option<String>,
    pub release_fill: Option<f32>,
    pub release_problem: Option<String>,
    pub rolled_back_to: Option<String>,
    /// How its last look for a newer release went (`Looked`); none from an older computer.
    pub release_check: Option<String>,
    /// When it last looked (Unix milliseconds).
    pub release_checked: Option<f64>,
    /// Why it can't take the release it found.
    pub release_check_problem: Option<String>,
}

/// How a computer's last look for a newer release went, as it says it (`releaseCheck`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Looked {
    /// It's looking now.
    Checking,
    Never,
    NothingNewer,
    /// It found a newer release and isn't downloading it now.
    Found,
    Failed,
    /// It can't take the release it found.
    Blocked,
}

impl Looked {
    const ALL: [Self; 6] = [Self::Checking, Self::Never, Self::NothingNewer, Self::Found, Self::Failed, Self::Blocked];

    pub fn word(self) -> &'static str {
        match self {
            Self::Checking => "checking",
            Self::Never => "never",
            Self::NothingNewer => "nothing-newer",
            Self::Found => "found",
            Self::Failed => "failed",
            Self::Blocked => "blocked",
        }
    }

    /// (One a newer computer names that this app doesn't know reads as none.)
    pub fn read(word: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|looked| looked.word() == word)
    }
}

impl Receipt {
    fn looked(&self) -> Option<Looked> {
        Looked::read(self.release_check.as_deref()?)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Read {
    Checking,
    Offline,
    /// On standby: it wakes when it's used.
    Asleep,
    Timeout,
    Answer(Receipt),
}

impl Read {
    /// It's looking for a release right now, so its answer changes in a moment.
    pub fn looking(&self) -> bool {
        matches!(self, Self::Answer(answer) if answer.looked() == Some(Looked::Checking))
    }
}

/// Each selection, connection or wake starts a new read. Even if the
/// clock has not moved, an earlier request cannot answer for this one.
#[derive(Clone)]
pub struct Request(Arc<SystemTime>);

impl Request {
    pub const TIMEOUT: Duration = Duration::from_secs(10);

    pub fn at(now: SystemTime) -> Self {
        Self(Arc::new(now))
    }

    pub fn age(&self, now: SystemTime) -> Duration {
        now.duration_since(*self.0).unwrap_or(Duration::MAX)
    }

    pub fn accept(&self, sent: &Self, answer: Read, now: SystemTime) -> Option<Read> {
        Arc::ptr_eq(&self.0, &sent.0).then(|| {
            if self.age(now) >= Self::TIMEOUT {
                Read::Timeout
            } else {
                answer
            }
        })
    }
}

/// Only `Preparing` and `Switching` are work under way, drawn with a spinner.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Mark {
    /// The app is asking the computer what it runs.
    Checking,
    /// On an older version, with nothing under way.
    Behind,
    /// It says it's downloading a release or making it ready.
    Preparing,
    Current,
    Prepared,
    Switching,
    Away,
    Failed,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Status {
    pub mark: Mark,
    pub label: String,
    pub detail: Option<String>,
    /// The version it runs, where that's confirmed and older.
    pub runs: Option<String>,
    /// The release it's getting or has prepared.
    pub release: Option<String>,
    /// Its last look found nothing newer.
    pub nothing_newer: bool,
}

/// The computer's own pack and the pack for its platform in the listed release.
/// A missing digest isn't evidence of a different build.
pub struct ListedBuild<'a> {
    pub current: Option<&'a str>,
    pub current_sha256: Option<&'a str>,
    pub target_sha256: Option<&'a str>,
}

impl<'a> ListedBuild<'a> {
    pub fn mismatch(&self, target: &str) -> Option<&'a str> {
        let expected = self.target_sha256?;
        (self.current? == target && self.current_sha256? != expected).then_some(expected)
    }
}

pub const DIFFERENT_BUILD: &str = "This computer runs a different build of the same Kuvo version.";

/// A version as it's said in few words: "beta.101".
pub fn short(version: &str) -> &str {
    version.split_once('-').map_or(version, |(_, beta)| beta)
}

/// Whether `version` is `target` or newer.
pub fn covers(version: &str, target: &str) -> bool {
    matches!((order(version),order(target)),(Some(a), Some(b)) if a >= b)
}

impl Status {
    fn offline(name: &str) -> Self {
        Self::new(Mark::Away, "Offline", Some(format!("Kuvo will check {name} when it reconnects.")))
    }

    /// It runs a build of the release that isn't the one signed for it.
    pub fn different_build(version: &str) -> Self {
        Self::new(Mark::Failed, format!("{} · Different build", short(version)), Some(DIFFERENT_BUILD.into()))
    }

    /// It hasn't said which version it runs.
    pub fn unconfirmed(name: &str) -> Self {
        Self::new(Mark::Away, "Version unknown", Some(format!("{name} hasn’t confirmed its running version.")))
    }

    /// It names a new enough version, but not that it can do what's new in it.
    pub fn features_unconfirmed(name: &str, version: &str) -> Self {
        Self::new(
            Mark::Away,
            format!("{} · Unconfirmed", short(version)),
            Some(format!("Kuvo couldn’t confirm the new features on {name}.")),
        )
    }

    /// `label` where there's room for only part of it, beside a name in a sidebar: its step, or the
    /// version it's still on where nothing is under way and there's nothing for it to get.
    pub fn brief(&self) -> &str {
        match self.label.split_once(" · ") {
            Some((version, _)) if self.nothing_newer => version,
            Some((_, step)) => step,
            None => &self.label,
        }
    }

    /// An update is under way: the only two marks drawn with a spinner.
    pub fn under_way(&self) -> bool {
        matches!(self.mark, Mark::Preparing | Mark::Switching)
    }

    fn new(mark: Mark, label: impl Into<String>, detail: impl Into<Option<String>>) -> Self {
        Self {
            mark,
            label: label.into(),
            detail: detail.into(),
            runs: None,
            release: None,
            nothing_newer: false,
        }
    }
}

/// What's under way with the open app's own update.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum AppStep {
    /// What updates it hasn't said how it stands.
    #[default]
    Unheard,
    Nothing,
    /// It looks for a newer version.
    Looking,
    /// It makes one ready.
    Preparing,
}

/// The open app, as what updates it says it stands.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AppFacts<'a> {
    pub version: &'a str,
    /// The newest version of the computers it works with, where that's known.
    pub target: Option<&'a str>,
    /// The one that opens once it restarts.
    pub ready: Option<&'a str>,
    /// Why that one isn't in place though the app restarted for it, or couldn't.
    pub held: Option<&'a str>,
    /// The version that didn't open, and a sentence of it.
    pub back: Option<(&'a str, &'a str)>,
    /// Why it isn't as new as it could be.
    pub said: Option<&'a str>,
    /// Why it can't update itself, and what helps.
    pub cannot: Option<&'a str>,
    pub step: AppStep,
    /// Its computer's own Kuvo updates it; otherwise it does that itself, in windows of its own.
    pub by_computer: bool,
    pub can_check: bool,
}

/// How the open app stands, and the same words for it wherever that's said: the update card and Settings.
#[derive(Debug, Clone, PartialEq)]
pub struct OpenApp {
    /// Its row: its mark, few words, and what's said under `title`.
    pub status: Status,
    pub title: String,
    /// It's said before anything about the computers: only a person gets it further.
    leads: bool,
    /// A look for its update can be asked for now.
    pub can_check: bool,
}

impl OpenApp {
    pub const NAME: &str = "This app";

    pub fn new(app: &AppFacts) -> Self {
        let on = short(app.version);
        let older = app.target.is_none_or(|target| !covers(app.version, target));
        let to = app.target.filter(|_| older).map(|target| format!(" to {}", short(target))).unwrap_or_default();
        let newer = app.target.filter(|_| older).map_or("a newer version", short);
        let still = format!("This app still runs {on}");
        let row = |step: &str| format!("{on} · {step}");
        let of = |mark, label: String, title: String, detail: String| Self {
            status: Status { runs: older.then(|| app.version.into()), ..Status::new(mark, label, detail) },
            title,
            leads: false,
            can_check: false,
        };
        let gone_back = app.back.filter(|(failed, _)| app.target.is_none_or(|target| covers(failed, target)) && !covers(app.version, failed));
        if let Some((_, why)) = gone_back {
            let detail = format!("{why} The next version comes by itself.");
            return Self { leads: true, ..of(Mark::Failed, format!("Back on {on}"), "Kuvo went back to an earlier version".into(), detail) };
        }
        if let Some(ready) = app.ready {
            return match app.held {
                Some(held) => Self { leads: true, ..of(Mark::Failed, row("Restart needed"), format!("Kuvo {ready} isn’t in place yet"), held.into()) },
                None => of(
                    Mark::Prepared,
                    row("Restart needed"),
                    format!("Kuvo {ready} is ready"),
                    "Restart to finish the update. Or leave it, and it finishes the next time you open Kuvo.".into(),
                ),
            };
        }
        if app.target.is_some() && !older {
            let mut current = of(Mark::Current, on.into(), format!("This app is on Kuvo {}", app.version), String::new());
            current.status.detail = None;
            return current;
        }
        if let Some(why) = app.cannot {
            return of(Mark::Failed, row("Can’t update"), "This app can’t update itself".into(), why.into());
        }
        // (What went back is said by the version that did, not as if another one had failed.)
        let said = app.said.filter(|said| app.back.is_none_or(|(_, back)| back != *said));
        let can_check = app.can_check && matches!(app.step, AppStep::Nothing);
        let by_computer = app.by_computer;
        let mut this = match app.step {
            AppStep::Preparing if by_computer => of(
                Mark::Preparing,
                row("Preparing…"),
                format!("Getting {newer} ready for this app"),
                "You don’t need to do anything now. Once it’s ready, a restart finishes it.".into(),
            ),
            AppStep::Preparing => of(
                Mark::Preparing,
                row("Updating…"),
                format!("Getting {newer} for this app"),
                "You don’t need to do anything unless a window asks you to.".into(),
            ),
            _ if let Some(said) = said => of(Mark::Failed, row("Can’t update"), format!("This app couldn’t update{to}"), said.into()),
            AppStep::Looking => of(Mark::Behind, row("Checking…"), still, "Kuvo is checking for updates. You don’t need to do anything.".into()),
            AppStep::Unheard => of(Mark::Checking, row("Checking…"), "Checking this app’s update…".into(), "Kuvo on this computer hasn’t said yet how it stands.".into()),
            AppStep::Nothing => {
                let detail = match (by_computer, can_check) {
                    (true, true) => format!("Kuvo gets {newer} ready by itself. Check Now starts it sooner."),
                    (true, false) => format!("Kuvo gets {newer} ready by itself. You don’t need to do anything."),
                    (false, _) => format!("Check Now gets {newer} for it."),
                };
                of(Mark::Behind, row("Not started"), still, detail)
            }
        };
        this.can_check = can_check;
        this
    }
}

pub fn target<'a>(
    fleet: &'a str,
    app: &'a str,
    ready: Option<&'a str>,
    failed: Option<&'a str>,
) -> &'a str {
    [Some(fleet), Some(app), ready, failed]
        .into_iter()
        .flatten()
        .max_by_key(|v| order(v))
        .unwrap_or(fleet)
}

impl Read {
    /// Only use the listing's build evidence for the release the resident
    /// just confirmed. An old listing can't confirm startup or override a
    /// newer version, a timeout or an offline result.
    pub fn status_with_build(&self, name: &str, target: &str, app: &str, build: Option<ListedBuild<'_>>, now: f64) -> Status {
        let status = self.status(name, target, app, now);
        if status.mark == Mark::Current
            && let Self::Answer(reply) = self
            && reply.running_release.as_deref() == Some(target)
            && build.is_some_and(|b| b.mismatch(target).is_some())
        {
            return Status::different_build(target);
        }
        status
    }

    /// A computer can have learned about a new switch before the one
    /// listing the setup. Only the work computer can advance this target.
    pub fn target<'a>(&'a self, listed: &'a str) -> &'a str {
        match self {
            Self::Answer(reply) => target(
                listed,
                listed,
                reply.release_target.as_deref(),
                reply.starting_release.as_deref(),
            ),
            _ => listed,
        }
    }

    /// Only the answering resident can confirm a release. The list may be
    /// several announcements behind, including after a rollback. `app` is the
    /// version that asks: the features it knows to look for are its own.
    pub fn status(&self, name: &str, target: &str, app: &str, now: f64) -> Status {
        use Mark::*;
        let answer = match self {
            Self::Checking => {
                return Status::new(Checking, "Checking…", Some(format!("Checking {name}…")));
            }
            Self::Timeout => {
                return Status::new(
                    Away,
                    "Version unknown",
                    Some(format!("{name} didn’t answer. Its version is unknown.")),
                );
            }
            Self::Offline => return Status::offline(name),
            Self::Asleep => {
                return Status::new(
                    Away,
                    "Asleep",
                    Some(format!("{name} is asleep. It checks for updates when it wakes.")),
                );
            }
            Self::Answer(answer) => answer,
        };
        if let Some(v) = &answer.starting_release {
            return Status::new(
                Switching,
                format!("{} · Checking startup", short(v)),
                Some(format!("{name} is starting {}.", short(v))),
            );
        }
        let Some(version) = &answer.running_release else {
            return Status::unconfirmed(name);
        };
        if !covers(version, target) {
            return Updater::from(answer).status(name, version, now);
        }
        let features = answer
            .features
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>();
        // The gate is the shared baseline. This release also lets people
        // change permissions directly from the model picker. (A computer newer
        // than the app may have retired a name the app still looks for.)
        let permissions = ["approval", "approval.fullAccess", "approval.default"];
        let names_all = || features.contains(&"update.fleet")
            && (!covers(target, "0.8.0-beta.65")
                || permissions.iter().all(|name| features.contains(name)));
        if answer
            .server_generation
            .as_ref()
            .is_none_or(String::is_empty)
            || crate::gate::compatibility_of(&features, Some(version), app) != crate::gate::Compatibility::Open
            || !crate::gate::newer(version, app) && !names_all()
        {
            return Status::features_unconfirmed(name, version);
        }
        Status::new(Current, short(version), None)
    }
}

pub struct Heading {
    pub title: String,
    pub detail: Option<String>,
    pub mark: Mark,
    /// It's about the open app, not a computer.
    pub of_app: bool,
}

pub fn heading(target: &str, app: &OpenApp, work: Option<(&str, &Status)>) -> Heading {
    use Mark::*;
    let Some((name, computer)) = work else {
        return Heading {
            title: "Checking updates…".into(),
            detail: Some("Waiting for the computer list.".into()),
            mark: Checking,
            of_app: false,
        };
    };
    // Where the computer is up to date only the app is left; and a computer that works on its own update
    // doesn't hide that the app waits for a person.
    let of_app = app.leads
        || app.status.mark == Prepared && computer.mark != Failed
        || computer.mark == Current && app.status.mark != Current;
    if of_app {
        return Heading { title: app.title.clone(), detail: app.status.detail.clone(), mark: app.status.mark, of_app };
    }
    let (title, detail, mark) = match computer.mark {
        Failed => (format!("{name} couldn’t update"), None, Failed),
        Current => (
            format!("Kuvo is up to date on {name}"),
            Some("You can use the new features here.".into()),
            Current,
        ),
        Away => (format!("Waiting for {name}"), computer.detail.clone(), Away),
        Switching => (
            format!("{name} is switching versions"),
            computer.detail.clone(),
            Switching,
        ),
        Preparing => (
            format!("Preparing Kuvo {}", computer.release.as_deref().unwrap_or(target)),
            computer.detail.clone(),
            Preparing,
        ),
        Prepared => (
            format!("Kuvo {} is ready on {name}", computer.release.as_deref().unwrap_or(target)),
            Some(format!(
                "{name} has prepared the update and is waiting to switch."
            )),
            Behind,
        ),
        Checking => ("Checking updates…".into(), computer.detail.clone(), Checking),
        Behind => (
            match &computer.runs {
                Some(version) => format!("{name} still runs {}", short(version)),
                None => format!("{name} still runs an older version"),
            },
            computer.detail.clone(),
            Behind,
        ),
    };
    Heading {
        title,
        detail,
        mark,
        of_app,
    }
}

/// What a computer on an older version says of its own updater: to the app that asks it
/// (`Receipt`), and to the computers that list it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Updater<'a> {
    /// The newer release it's getting, has prepared or found.
    pub release: Option<&'a str>,
    /// How far it is with it: `getting-ready`, `ready` or `switching`; anything else is nothing
    /// under way.
    pub step: Option<&'a str>,
    pub fill: Option<f32>,
    /// Why it couldn't update to it.
    pub problem: Option<&'a str>,
    /// It tried that release and went back to the version it runs.
    pub went_back: bool,
    /// How its last look for a release went, and when (Unix milliseconds).
    pub looked: Option<Looked>,
    pub looked_at: Option<f64>,
    /// Why it can't take the release it found.
    pub look_problem: Option<&'a str>,
}

impl<'a> From<&'a Receipt> for Updater<'a> {
    fn from(answer: &'a Receipt) -> Self {
        Self {
            release: answer.release_target.as_deref(),
            step: answer.release_step.as_deref(),
            fill: answer.release_fill,
            problem: answer.release_problem.as_deref(),
            went_back: answer.rolled_back_to.is_some() && answer.rolled_back_to == answer.running_release,
            looked: answer.looked(),
            looked_at: answer.release_checked,
            look_problem: answer.release_check_problem.as_deref(),
        }
    }
}

impl Updater<'_> {
    /// How a computer that runs an older `version` stands. That alone never means it's updating:
    /// only a step it reports itself does. Otherwise its own last look says why it's still there.
    pub fn status(&self, name: &str, version: &str, now: f64) -> Status {
        let still = || {
            let mut status = Status::new(Mark::Behind, short(version), Some(format!("{name} still runs {}.", short(version))));
            status.runs = Some(version.into());
            status
        };
        // (Its own feed may be on another release than the app's.)
        let release = self.release.filter(|release| !covers(version, release));
        if let Some(release) = release {
            let mut status = still().progress(self.step, self.fill, self.problem, self.went_back);
            if status.mark != Mark::Behind {
                status.release = Some(release.into());
                return status;
            }
        }
        let when = self.looked_at.and_then(|at| age(at, now)).map(|age| age.words);
        let (step, detail) = match self.looked {
            Some(Looked::Checking) => (Some("Checking…".into()), format!("{name} is checking for updates.")),
            Some(Looked::Never) => (Some("Not checked yet".into()), format!("{name} hasn’t checked for updates yet.")),
            Some(Looked::NothingNewer) => match when {
                Some(when) => (Some(format!("Checked {when}")), format!("{name} checked for updates {when} and found nothing newer.")),
                None => (Some("Nothing newer".into()), format!("{name} checked for updates and found nothing newer.")),
            },
            Some(Looked::Failed) => (
                Some("Check failed".into()),
                match when {
                    Some(when) => format!("{name} couldn’t check for updates {when}. It tries again by itself."),
                    None => format!("{name} couldn’t check for updates. It tries again by itself."),
                },
            ),
            Some(Looked::Found) => (
                Some("Not started".into()),
                format!("{name} found {} and isn’t downloading it yet.", release.map_or("a newer version", short)),
            ),
            Some(Looked::Blocked) => (
                Some("Can’t update yet".into()),
                self.look_problem.map_or_else(|| format!("{name} can’t take the newer version it found yet."), str::to_owned),
            ),
            // An older computer reports its steps but not its checks.
            None => (None, format!("{name} doesn’t say when it last checked for updates.")),
        };
        let mut status = still();
        status.nothing_newer = self.looked == Some(Looked::NothingNewer);
        if let Some(step) = step {
            status.label = format!("{} · {step}", status.label);
        }
        status.detail = Some(detail);
        status
    }
}

/// An announcement is useful for progress, never for proof of a running
/// release. Keep a confirmed version beside any outstanding step.
impl Status {
    fn progress(
        mut self,
        phase: Option<&str>,
        fill: Option<f32>,
        reason: Option<&str>,
        went_back: bool,
    ) -> Self {
        use Mark::*;
        let (mark, step) = match phase {
            Some("ready") => (Prepared, "Prepared".into()),
            Some("switching") => (Switching, "Switching…".into()),
            Some("getting-ready") => (
                Preparing,
                match fill {
                    Some(n) if n >= 1. => "Downloaded".into(),
                    Some(n) => format!("Downloading {:.0}%", (n * 100.).floor()),
                    None => "Preparing…".into(),
                },
            ),
            _ if reason.is_some() => {
                self.detail = reason.map(str::to_owned);
                self.mark = Failed;
                if went_back {
                    self.label = format!("Back on {}", self.label);
                } else {
                    self.label.push_str(" · Can’t update");
                }
                return self;
            }
            _ => return self,
        };
        self.mark = mark;
        self.label = format!("{} · {step}", self.label);
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const NEXT: &str = "0.8.0-beta.65";
    const OLD: &str = "0.8.0-beta.64";
    const NOW: f64 = 1_797_882_855_000.;

    fn answer(version: &str) -> Receipt {
        let mut features = crate::gate::REQUIRED.to_vec();
        features.extend([
            "update.fleet",
            "approval",
            "approval.fullAccess",
            "approval.default",
        ]);
        serde_json::from_value(json!({
            "runningRelease":version,"serverGeneration":"start-1","features":features,
            "releaseTarget":NEXT
        }))
        .unwrap()
    }

    fn facts<'a>(version: &'a str, target: &'a str) -> AppFacts<'a> {
        AppFacts { version, target: Some(target), step: AppStep::Nothing, by_computer: true, can_check: true, ..Default::default() }
    }

    fn this_app(version: &str, target: &str, ready: Option<&str>) -> OpenApp {
        OpenApp::new(&AppFacts { ready, ..facts(version, target) })
    }

    /// Each way the open app can stand while its computer is up to date: the title, what's under it, its
    /// row, and whether a look can be asked for.
    #[test]
    fn the_open_app_always_says_whats_happening_and_what_to_do() {
        let still = "This app still runs beta.64";
        let current = Read::Answer(answer(NEXT)).status("Studio", NEXT, NEXT, NOW);
        let older = || facts(OLD, NEXT);
        let back = "Kuvo 0.8.0-beta.65 didn’t open, so you’re back on beta.64.";
        for (app, mark, title, detail, row, check) in [
            (AppFacts { step: AppStep::Unheard, ..older() }, Mark::Checking, "Checking this app’s update…",
                "Kuvo on this computer hasn’t said yet how it stands.", "beta.64 · Checking…", false),
            (older(), Mark::Behind, still, "Kuvo gets beta.65 ready by itself. Check Now starts it sooner.", "beta.64 · Not started", true),
            (AppFacts { can_check: false, ..older() }, Mark::Behind, still, "Kuvo gets beta.65 ready by itself. You don’t need to do anything.", "beta.64 · Not started", false),
            (AppFacts { step: AppStep::Looking, ..older() }, Mark::Behind, still, "Kuvo is checking for updates. You don’t need to do anything.", "beta.64 · Checking…", false),
            // (What failed before says nothing of the try that's under way.)
            (AppFacts { step: AppStep::Preparing, said: Some("There isn’t room."), ..older() }, Mark::Preparing, "Getting beta.65 ready for this app",
                "You don’t need to do anything now. Once it’s ready, a restart finishes it.", "beta.64 · Preparing…", false),
            (AppFacts { ready: Some(NEXT), ..older() }, Mark::Prepared, "Kuvo 0.8.0-beta.65 is ready",
                "Restart to finish the update. Or leave it, and it finishes the next time you open Kuvo.", "beta.64 · Restart needed", false),
            (AppFacts { ready: Some(NEXT), held: Some("Another copy of Kuvo was still open."), ..older() }, Mark::Failed, "Kuvo 0.8.0-beta.65 isn’t in place yet",
                "Another copy of Kuvo was still open.", "beta.64 · Restart needed", false),
            (AppFacts { said: Some("There isn’t room."), ..older() }, Mark::Failed, "This app couldn’t update to beta.65", "There isn’t room.", "beta.64 · Can’t update", true),
            (AppFacts { back: Some((NEXT, back)), said: Some(back), ..older() }, Mark::Failed, "Kuvo went back to an earlier version",
                "Kuvo 0.8.0-beta.65 didn’t open, so you’re back on beta.64. The next version comes by itself.", "Back on beta.64", false),
            (AppFacts { cannot: Some("Get the newest Kuvo from kuvo.run/download."), ..older() }, Mark::Failed, "This app can’t update itself",
                "Get the newest Kuvo from kuvo.run/download.", "beta.64 · Can’t update", false),
            // One that updates itself, in windows of its own.
            (AppFacts { by_computer: false, ..older() }, Mark::Behind, still, "Check Now gets beta.65 for it.", "beta.64 · Not started", true),
            (AppFacts { by_computer: false, step: AppStep::Preparing, ..older() }, Mark::Preparing, "Getting beta.65 for this app",
                "You don’t need to do anything unless a window asks you to.", "beta.64 · Updating…", false),
        ] {
            let this = OpenApp::new(&app);
            let menu = heading(NEXT, &this, Some(("Studio", &current)));
            assert_eq!((menu.of_app, menu.mark, menu.title.as_str(), menu.detail.as_deref()), (true, mark, title, Some(detail)), "{app:?}");
            assert_eq!((this.status.label.as_str(), this.can_check), (row, check), "{app:?}");
        }
        let app = OpenApp::new(&facts(NEXT, NEXT));
        assert_eq!((app.status.mark, app.status.label.as_str(), &app.status.detail), (Mark::Current, "beta.65", &None));
        // A newer one than the version it went back from is on its way: that's what's said.
        let next = AppFacts { back: Some((NEXT, back)), said: Some(back), step: AppStep::Nothing, ..facts(OLD, "0.8.0-beta.66") };
        assert_eq!(OpenApp::new(&next).title, still);
        assert_eq!(OpenApp::new(&AppFacts { target: None, step: AppStep::Preparing, ..older() }).title, "Getting a newer version ready for this app");
    }

    /// A computer that isn't up to date comes first, unless the app waits for a person.
    #[test]
    fn what_a_person_has_to_do_for_the_app_isnt_hidden_by_a_computers_own_update() {
        let mut getting = answer(OLD);
        getting.release_step = Some("getting-ready".into());
        let mut failed = answer(OLD);
        failed.release_problem = Some("There isn’t room.".into());
        let [getting, failed] = [getting, failed].map(|said| Read::Answer(said).status("Studio", NEXT, NEXT, NOW));
        let of_app = |app: AppFacts, computer: &Status| heading(NEXT, &OpenApp::new(&app), Some(("Studio", computer))).of_app;
        let held = || AppFacts { ready: Some(NEXT), held: Some("It’s open twice."), ..facts(OLD, NEXT) };
        assert!(of_app(AppFacts { ready: Some(NEXT), ..facts(OLD, NEXT) }, &getting) && of_app(held(), &getting) && of_app(held(), &failed));
        assert!(!of_app(AppFacts { ready: Some(NEXT), ..facts(OLD, NEXT) }, &failed));
        assert!(!of_app(AppFacts { said: Some("There isn’t room."), ..facts(OLD, NEXT) }, &getting));
        assert!(!of_app(facts(OLD, NEXT), &getting));
    }

    #[test]
    fn a_recheck_keeps_progress_but_the_reply_can_end_the_switch() {
        let mut progress = Progress::default();
        let mut observe = |read: Read, now: f64| {
            let status = read.status("Studio", NEXT, OLD, now);
            let listed = ListedStep { name: "Studio", target: NEXT, ..Default::default() };
            progress.observe(Some((&read, status.clone())), listed, ConversationCopy::None, false, now);
            progress.showing("Studio", now).unwrap_or(status)
        };
        let mut reply = answer(OLD);
        reply.release_step = Some("getting-ready".into());
        reply.release_fill = Some(0.75);
        let download = observe(Read::Answer(reply.clone()), NOW);
        reply.release_fill = Some(0.25);
        assert_eq!(observe(Read::Answer(reply.clone()), NOW + 1.), download);
        reply.release_step = Some("ready".into());
        let ready = observe(Read::Answer(reply.clone()), NOW + 2.);
        assert_eq!(ready.mark, Mark::Prepared);
        assert_eq!(observe(Read::Checking, NOW + 3.), ready);
        let mut checking = answer(OLD);
        checking.release_check = Some("checking".into());
        checking.release_step = None;
        assert_eq!(observe(Read::Answer(checking.clone()), NOW + 3.), ready);
        let switching = observe(Read::Offline, NOW + 4.);
        assert_eq!(switching.mark, Mark::Switching);
        assert_eq!(observe(Read::Checking, NOW + 5.), switching);
        let mut starting = answer(OLD);
        starting.running_release = None;
        assert_eq!(observe(Read::Answer(starting.clone()), NOW + 5.), switching);
        starting.starting_release = Some(NEXT.into());
        let startup = observe(Read::Answer(starting), NOW + 6.);
        assert_eq!(startup.mark, Mark::Switching);
        assert_eq!(startup.runs.as_deref(), Some(OLD));
        assert_eq!(observe(Read::Answer(checking), NOW + 6.).mark, Mark::Switching);
        assert_eq!(observe(Read::Answer(reply.clone()), NOW + 6.).mark, Mark::Switching);
        assert_eq!(observe(Read::Timeout, NOW + 4. + SWITCH_GRACE as f64).mark, Mark::Away);
        reply.release_step = None;
        reply.release_problem = Some("Startup failed".into());
        reply.rolled_back_to = Some(OLD.into());
        let rollback = observe(Read::Answer(reply), NOW + 7. + SWITCH_GRACE as f64);
        assert_eq!(rollback.mark, Mark::Failed);
        assert_eq!(rollback.detail.as_deref(), Some("Startup failed"));
        assert_eq!(observe(Read::Answer(answer(NEXT)), NOW + 8. + SWITCH_GRACE as f64).mark, Mark::Current);
    }

    #[test]
    fn a_completed_row_survives_the_next_connection_while_its_page_is_still_a_copy() {
        let mut progress = Progress::default();
        let listing = || ListedStep {
            name: "Studio", target: NEXT, active: true, current: Some(OLD), phase: Some("switching"), ..Default::default()
        };
        progress.observe(None, listing(), ConversationCopy::Updating, true, NOW);
        let until = progress.interruption().unwrap().until();
        let read = Read::Answer(answer(NEXT));
        let current = read.status("Studio", NEXT, OLD, NOW);
        progress.observe(Some((&read, current.clone())), listing(), ConversationCopy::Waiting, false, NOW + 1.);
        for read in [Read::Checking, Read::Timeout] {
            let at = NOW + 2.;
            progress.observe(Some((&read, read.status("Studio", NEXT, OLD, at))), listing(), ConversationCopy::Waiting, false, at);
            assert_eq!(progress.showing("Studio", at), Some(current.clone()));
            assert_eq!(progress.interruption().unwrap().until(), until);
        }
        let different = ListedStep { current: Some(NEXT), phase: None, failure: Some(DIFFERENT_BUILD), ..listing() };
        progress.observe(None, different, ConversationCopy::Waiting, false, NOW + 3.);
        assert_eq!(progress.showing("Studio", NOW + 3.), Some(Status::different_build(NEXT)));
        assert!(progress.interruption().is_none());
    }

    #[test]
    fn only_an_answer_can_confirm_success_and_a_new_failure_ends_a_gap() {
        let mut progress = Progress::default();
        let mut step = ListedStep {
            name: "Studio", target: NEXT, current: Some(OLD), phase: Some("switching"), ..Default::default()
        };
        progress.observe(None, step, ConversationCopy::None, true, NOW);
        let status = progress.showing("Studio", NOW).unwrap();
        assert_eq!(status.runs.as_deref(), Some(OLD));
        assert_eq!(status.mark, Mark::Switching);
        step = ListedStep {
            name: "Studio", target: NEXT, current: Some(OLD), failure: Some("No space"), ..Default::default()
        };
        progress.observe(None, step, ConversationCopy::None, true, NOW + 1.);
        assert!(progress.interruption().is_none());
        assert_eq!(progress.showing("Studio", NOW + 1.).unwrap().mark, Mark::Failed);
        let done = ListedStep { name: "Studio", target: NEXT, current: Some(NEXT), phase: Some("done"), ..Default::default() };
        progress.observe(None, done, ConversationCopy::None, false, NOW + 2.);
        assert_eq!(progress.showing("Studio", NOW + 2.), None);
    }

    #[test]
    fn release_activation_needs_startup_and_features() {
        let app = this_app(NEXT, NEXT, None);
        let mark = |r: Receipt| {
            heading(
                NEXT,
                &app,
                Some(("Studio", &Read::Answer(r).status("Studio", NEXT, NEXT, NOW))),
            )
            .mark
        };
        let mut r = answer(OLD);
        r.release_step = Some("getting-ready".into());
        r.release_fill = Some(1.);
        assert_eq!(
            Read::Answer(r.clone()).status("Studio", NEXT, NEXT, NOW).label,
            "beta.64 · Downloaded"
        );
        r.release_step = Some("ready".into());
        assert_eq!(
            Read::Answer(r.clone()).status("Studio", NEXT, NEXT, NOW).mark,
            Mark::Prepared
        );
        r.starting_release = Some(NEXT.into());
        assert_eq!(mark(r), Mark::Switching);
        assert_eq!(mark(answer(NEXT)), Mark::Current);
        let mut missing = answer(NEXT);
        missing.features.retain(|name| name != "approval");
        assert_ne!(mark(missing), Mark::Current);
        let mut newer = answer(NEXT);
        newer.release_target = Some("0.8.0-beta.66".into());
        newer.release_problem = Some("The new release did not start.".into());
        let selected = Read::Answer(newer);
        assert_eq!(
            selected.status("Studio", selected.target(NEXT), NEXT, NOW).mark,
            Mark::Failed
        );
        let mut later = answer("0.8.0");
        assert_eq!(mark(later.clone()), Mark::Current);
        later.running_release = Some(NEXT.into());
        later.features.retain(|name| name != "models.offered");
        assert_ne!(mark(later), Mark::Current);
        let mut unknown = answer(NEXT);
        unknown.server_generation = None;
        assert_ne!(mark(unknown), Mark::Current);
        let mut back = answer(OLD);
        back.release_problem = Some("Kuvo couldn’t start.".into());
        back.rolled_back_to = Some(OLD.into());
        assert_eq!(mark(back.clone()), Mark::Failed);
        assert_eq!(
            Read::Answer(back).status("Studio", NEXT, NEXT, NOW).label,
            "Back on beta.64"
        );
    }

    #[test]
    fn late_reply_after_reselection_or_timeout_cannot_confirm_the_new_start() {
        let at = SystemTime::UNIX_EPOCH;
        let before_wake = Request::at(at);
        let current = Request::at(at);
        let success = Read::Answer(answer(NEXT));
        assert_eq!(current.accept(&before_wake, success.clone(), at), None);
        let late = current
            .accept(&current, success, at + Request::TIMEOUT)
            .unwrap();
        let app = this_app(NEXT, NEXT, None);
        let status = late.status("Studio", NEXT, NEXT, NOW);
        let menu = heading(NEXT, &app, Some(("Studio", &status)));
        assert_eq!(menu.mark, Mark::Away);
        assert_eq!(late, Read::Timeout);
        assert_eq!(menu.detail, status.detail);
    }

    #[test]
    fn release_restart_is_independent_of_the_work_computer() {
        let app = this_app(OLD, NEXT, Some(NEXT));
        for state in [Read::Checking, Read::Offline, Read::Timeout] {
            let work = state.status("Studio", NEXT, NEXT, NOW);
            assert_eq!(
                heading(NEXT, &app, Some(("Studio", &work))).mark,
                Mark::Prepared
            );
        }
    }

    #[test]
    fn update_menu_words() {
        for (read, detail) in [
            (Read::Checking, "Checking Studio…"),
            (Read::Timeout, "Studio didn’t answer. Its version is unknown."),
        ] {
            assert_eq!(read.status("Studio", NEXT, NEXT, NOW).detail.as_deref(), Some(detail));
        }
        let app = this_app(OLD, NEXT, Some(NEXT));
        let work = Read::Checking.status("Studio", NEXT, NEXT, NOW);
        let menu = heading(NEXT, &app, Some(("Studio", &work)));
        assert_eq!(app.status.label, "beta.64 · Restart needed");
        assert_eq!(menu.title, format!("Kuvo {NEXT} is ready"));
        assert_eq!(menu.detail, app.status.detail);
        assert_eq!(menu.detail.as_deref(), Some("Restart to finish the update. Or leave it, and it finishes the next time you open Kuvo."));
    }

    /// The app is on NEXT and Studio on OLD, saying `said` of itself: its row and the title.
    fn older(said: serde_json::Value) -> (Status, Heading) {
        let mut answer = json!({"runningRelease":OLD,"serverGeneration":"start-1","features":[]});
        answer.as_object_mut().unwrap().extend(said.as_object().unwrap().clone());
        let status = Read::Answer(serde_json::from_value(answer).unwrap()).status("Studio", NEXT, NEXT, NOW);
        let title = heading(NEXT, &this_app(NEXT, NEXT, None), Some(("Studio", &status)));
        (status, title)
    }

    #[test]
    fn a_computer_behind_the_app_is_preparing_only_while_it_says_so() {
        let checked = NOW - 5. * 60_000.;
        // (What it says, then its mark, its row's words, the title and the line under it.)
        let still = "Studio still runs beta.64";
        for (said, mark, label, title, detail) in [
            // A day on a feed with nothing newer than it runs.
            (json!({"releaseCheck":"nothing-newer","releaseChecked":checked}), Mark::Behind, "beta.64 · Checked 5m ago", still,
                "Studio checked for updates 5m ago and found nothing newer."),
            (json!({"releaseCheck":"never"}), Mark::Behind, "beta.64 · Not checked yet", still, "Studio hasn’t checked for updates yet."),
            (json!({"releaseCheck":"checking","releaseChecked":checked}), Mark::Behind, "beta.64 · Checking…", still, "Studio is checking for updates."),
            (json!({"releaseCheck":"failed","releaseChecked":checked}), Mark::Behind, "beta.64 · Check failed", still,
                "Studio couldn’t check for updates 5m ago. It tries again by itself."),
            (json!({"releaseCheck":"found","releaseChecked":checked,"releaseTarget":NEXT,"releaseStep":"found"}), Mark::Behind,
                "beta.64 · Not started", still, "Studio found beta.65 and isn’t downloading it yet."),
            (json!({"releaseCheck":"blocked","releaseChecked":checked,"releaseCheckProblem":"It takes 0.8.0 first."}), Mark::Behind,
                "beta.64 · Can’t update yet", still, "It takes 0.8.0 first."),
            // An older computer, one naming a check this app doesn't know, and one up to date on its own feed.
            (json!({}), Mark::Behind, "beta.64", still, "Studio doesn’t say when it last checked for updates."),
            (json!({"releaseCheck":"dreaming"}), Mark::Behind, "beta.64", still, "Studio doesn’t say when it last checked for updates."),
            (json!({"releaseTarget":OLD,"releaseStep":"off"}), Mark::Behind, "beta.64", still, "Studio doesn’t say when it last checked for updates."),
            // Really at it, whatever its last look says.
            (json!({"releaseCheck":"found","releaseChecked":checked,"releaseTarget":NEXT,"releaseStep":"getting-ready"}), Mark::Preparing,
                "beta.64 · Preparing…", "Preparing Kuvo 0.8.0-beta.65", "Studio still runs beta.64."),
            (json!({"releaseTarget":NEXT,"releaseStep":"switching"}), Mark::Switching, "beta.64 · Switching…", "Studio is switching versions",
                "Studio still runs beta.64."),
            (json!({"releaseTarget":NEXT,"releaseStep":"ready"}), Mark::Prepared, "beta.64 · Prepared", "Kuvo 0.8.0-beta.65 is ready on Studio",
                "Studio has prepared the update and is waiting to switch."),
        ] {
            let (status, heading) = older(said.clone());
            assert_eq!((status.mark, status.label.as_str()), (mark, label), "{said}");
            assert_eq!((heading.title.as_str(), heading.detail.as_deref()), (title, Some(detail)), "{said}");
            assert_eq!(heading.title.starts_with("Preparing"), mark == Mark::Preparing, "{said}");
            // (A prepared one waits: its title is still, like one that's behind.)
            assert_eq!(heading.mark, if mark == Mark::Prepared { Mark::Behind } else { mark }, "{said}");
        }
    }

    #[test]
    fn a_failed_update_says_why_whatever_the_last_look_found() {
        for target in [NEXT, "0.8.0-beta.66"] {
            let (status, heading) = older(json!({"releaseCheck":"nothing-newer","releaseChecked":NOW,"releaseTarget":target,"releaseProblem":"There isn’t room."}));
            assert_eq!((status.mark, status.detail.as_deref()), (Mark::Failed, Some("There isn’t room.")), "{target}");
            assert_eq!(heading.mark, Mark::Failed);
        }
    }

    #[test]
    fn a_computer_on_another_feed_prepares_the_release_it_names() {
        let app = "0.8.0-beta.100";
        let mut answer = answer(OLD);
        answer.release_step = Some("getting-ready".into());
        let status = Read::Answer(answer).status("Studio", app, app, NOW);
        assert_eq!(status.mark, Mark::Preparing);
        let title = heading(app, &this_app(app, app, None), Some(("Studio", &status))).title;
        assert_eq!(title, format!("Preparing Kuvo {NEXT}"));
    }

    #[test]
    fn a_computer_that_isnt_answering_is_never_preparing() {
        let app = this_app(NEXT, NEXT, None);
        for (read, label, title) in [
            (Read::Asleep, "Asleep", "Waiting for Studio"),
            (Read::Offline, "Offline", "Waiting for Studio"),
            (Read::Timeout, "Version unknown", "Waiting for Studio"),
            (Read::Checking, "Checking…", "Checking updates…"),
        ] {
            let status = read.status("Studio", NEXT, NEXT, NOW);
            let heading = heading(NEXT, &app, Some(("Studio", &status)));
            assert_eq!((status.label.as_str(), heading.title.as_str()), (label, title));
            assert!(!matches!(status.mark, Mark::Preparing | Mark::Switching));
            assert!(!matches!(heading.mark, Mark::Preparing | Mark::Switching));
        }
        // Only the open app is left on the older version.
        let app = this_app(OLD, NEXT, None);
        let heading = heading(NEXT, &app, Some(("Studio", &Read::Answer(answer(NEXT)).status("Studio", NEXT, NEXT, NOW))));
        assert_eq!((heading.title.as_str(), heading.mark), ("This app still runs beta.64", Mark::Behind));
    }

    /// A release may retire a name an older app still looks for. The computer that did is up to date, and only
    /// the app is left; one on the app's own version that doesn't name it stays unconfirmed.
    #[test]
    fn a_computer_newer_than_the_app_is_up_to_date_without_what_it_retired() {
        for retired in ["models.offered", "approval", "update.fleet"] {
            let without = |version| {
                let mut answer = answer(version);
                answer.features.retain(|name| name != retired);
                Read::Answer(answer)
            };
            let status = without(NEXT).status("Studio", NEXT, OLD, NOW);
            assert_eq!((status.mark, status.label.as_str(), &status.detail), (Mark::Current, "beta.65", &None), "{retired}");
            let left = heading(NEXT, &this_app(OLD, NEXT, None), Some(("Studio", &status)));
            assert_eq!(left.title, "This app still runs beta.64");
            assert_eq!(left.detail.as_deref(), Some("Kuvo gets beta.65 ready by itself. Check Now starts it sooner."));
            let ready = heading(NEXT, &this_app(OLD, NEXT, Some(NEXT)), Some(("Studio", &status)));
            assert_eq!(ready.title, format!("Kuvo {NEXT} is ready"));
            assert_eq!(without(NEXT).status("Studio", NEXT, NEXT, NOW).label, "beta.65 · Unconfirmed", "{retired}");
        }
        // Nothing works without the first ones, whatever its version.
        for needed in crate::BASELINE {
            let mut lacks = answer(NEXT);
            lacks.features.retain(|name| name != needed);
            assert_eq!(Read::Answer(lacks).status("Studio", NEXT, OLD, NOW).label, "beta.65 · Unconfirmed", "{needed}");
        }
        let mut unanswered = answer(NEXT);
        unanswered.server_generation = None;
        assert_eq!(Read::Answer(unanswered).status("Studio", NEXT, OLD, NOW).mark, Mark::Away);
    }

    /// Computers and apps of different versions read each other: one from before `releaseCheck` says
    /// nothing of its checks, and what a newer one adds doesn't stop the rest from being read.
    #[test]
    fn an_answer_from_an_older_or_a_newer_computer_is_read() {
        let mut said = json!({"runningRelease":OLD,"serverGeneration":"start-1","features":[],"releaseTarget":NEXT,"releaseStep":"getting-ready"});
        let older: Receipt = serde_json::from_value(said.clone()).unwrap();
        assert_eq!((&older.release_check, older.release_checked, &older.release_check_problem), (&None, None, &None));
        said["releaseCheck"] = json!("found");
        said["releaseChecked"] = json!(1_797_882_855_000_i64);
        said["releaseStep"] = json!("found");
        said["addedLater"] = json!({"any":"thing"});
        let newer: Receipt = serde_json::from_value(said).unwrap();
        assert_eq!((newer.release_check.as_deref(), newer.release_checked), (Some(Looked::Found.word()), Some(1_797_882_855_000.)));
        let label = |answer: Receipt| Read::Answer(answer).status("Studio", NEXT, NEXT, NOW).label;
        assert_eq!(label(older), "beta.64 · Preparing…");
        assert_eq!(label(newer), "beta.64 · Not started", "a release it only found isn't one it's preparing");
    }
}
