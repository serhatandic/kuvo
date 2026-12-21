//! What an open app can use, independently of the other computers' switches.
use crate::release_version::order;
use serde::Deserialize;
use std::{
    sync::Arc,
    time::{Duration, SystemTime},
};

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
}

#[derive(Debug, Clone, PartialEq)]
pub enum Read {
    Checking,
    Offline,
    Timeout,
    Answer(Receipt),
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

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Mark {
    Checking,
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

fn short(version: &str) -> &str {
    version.split_once('-').map_or(version, |(_, beta)| beta)
}

fn covers(version: &str, target: &str) -> bool {
    matches!((order(version),order(target)),(Some(a), Some(b)) if a >= b)
}

impl Status {
    fn new(mark: Mark, label: impl Into<String>, detail: impl Into<Option<String>>) -> Self {
        Self {
            mark,
            label: label.into(),
            detail: detail.into(),
        }
    }
    pub fn app(
        version: &str,
        target: &str,
        ready: Option<&str>,
        back: Option<&(String, String)>,
    ) -> Self {
        if let Some((_, why)) =
            back.filter(|(failed, _)| covers(failed, target) && !covers(version, failed))
        {
            return Self::new(
                Mark::Failed,
                format!("Back on {}", short(version)),
                Some(why.clone()),
            );
        }
        if ready.is_some() {
            return Self::new(
                Mark::Prepared,
                format!("{} · Restart needed", short(version)),
                Some("Restart now or let Kuvo update next time you open it.".into()),
            );
        }
        if covers(version, target) {
            Self::new(Mark::Current, short(version), None)
        } else {
            Self::new(
                Mark::Checking,
                short(version),
                Some(format!("The open app still runs {version}.")),
            )
        }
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
    pub fn status_with_build(&self, name: &str, target: &str, build: Option<ListedBuild<'_>>) -> Status {
        let status = self.status(name, target);
        if status.mark == Mark::Current
            && let Self::Answer(reply) = self
            && reply.running_release.as_deref() == Some(target)
            && build.is_some_and(|b| b.mismatch(target).is_some())
        {
            return Status::new(
                Mark::Failed,
                format!("{} · Different build", short(target)),
                Some(DIFFERENT_BUILD.into()),
            );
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
    /// several announcements behind, including after a rollback.
    pub fn status(&self, name: &str, target: &str) -> Status {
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
            Self::Offline => {
                return Status::new(
                    Away,
                    "Offline",
                    Some(format!("Kuvo will check {name} when it reconnects.")),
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
            return Status::new(
                Away,
                "Version unknown",
                Some(format!("{name} hasn’t confirmed its running version.")),
            );
        };
        if !covers(version, target) {
            let status = Status::new(
                Checking,
                short(version),
                Some(format!("{name} still runs {}.", short(version))),
            );
            return if answer.release_target.as_deref() == Some(target) {
                status.progress(
                    answer.release_step.as_deref(),
                    answer.release_fill,
                    answer.release_problem.as_deref(),
                    answer.rolled_back_to.as_deref().filter(|v| *v == version),
                )
            } else {
                status
            };
        }
        let features = answer
            .features
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>();
        // The gate is the shared baseline. This release also lets people
        // change permissions directly from the model picker.
        let permissions = ["approval", "approval.fullAccess", "approval.default"];
        if answer
            .server_generation
            .as_ref()
            .is_none_or(String::is_empty)
            || !features.contains(&"update.fleet")
            || (covers(target, "0.8.0-beta.65")
                && !permissions.iter().all(|name| features.contains(name)))
            || crate::gate::compatibility(&features) != crate::gate::Compatibility::Open
        {
            return Status::new(
                Away,
                format!("{} · Unconfirmed", short(version)),
                Some(format!("Kuvo couldn’t confirm the new features on {name}.")),
            );
        }
        Status::new(Current, short(version), None)
    }
}

pub struct Heading {
    pub title: String,
    pub detail: Option<String>,
    pub mark: Mark,
}

pub fn heading(target: &str, app: &Status, work: Option<(&str, &Status)>) -> Heading {
    use Mark::*;
    let Some((name, computer)) = work else {
        return Heading {
            title: "Checking updates…".into(),
            detail: Some("Waiting for the computer list.".into()),
            mark: Checking,
        };
    };
    let (title, detail, mark) = match (app.mark, computer.mark) {
        (Failed, _) => (
            "Kuvo went back to an earlier version".into(),
            app.detail.clone(),
            Failed,
        ),
        (_, Failed) => (format!("{name} couldn’t update"), None, Failed),
        (Prepared, _) => (
            format!("Restart Kuvo for {target}"),
            app.detail.clone(),
            Prepared,
        ),
        (Current, Current) => (
            format!("Kuvo is up to date on {name}"),
            Some("You can use the new features here.".into()),
            Current,
        ),
        (_, Away) => (format!("Waiting for {name}"), computer.detail.clone(), Away),
        (_, Switching) => (
            format!("{name} is switching versions"),
            computer.detail.clone(),
            Switching,
        ),
        (_, Prepared) => (
            format!("Preparing Kuvo {target}"),
            Some(format!(
                "{name} has prepared the update and is waiting to switch."
            )),
            Checking,
        ),
        _ => (
            format!("Preparing Kuvo {target}"),
            computer.detail.clone().or_else(|| app.detail.clone()),
            Checking,
        ),
    };
    Heading {
        title,
        detail,
        mark,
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
        restored: Option<&str>,
    ) -> Self {
        use Mark::*;
        let (mark, step) = match phase {
            Some("ready") => (Prepared, "Prepared".into()),
            Some("switching") => (Switching, "Switching…".into()),
            Some("getting-ready") => (
                Checking,
                match fill {
                    Some(n) if n >= 1. => "Downloaded".into(),
                    Some(n) => format!("Downloading {:.0}%", (n * 100.).floor()),
                    None => "Preparing…".into(),
                },
            ),
            _ if reason.is_some() => {
                self.detail = reason.map(str::to_owned);
                self.mark = Failed;
                if restored.is_some() {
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

/// Two editorial picks from the release diff. A missing release never
/// inherits another beta's changes, even when both have the same series notes.
pub fn changes(release: &str) -> &'static [(&'static str, &'static str)] {
    match release {
        "0.8.0-beta.65" => &[
            (
                "Updates by computer",
                "See when your chat can use new features.",
            ),
            (
                "Permissions in the model picker",
                "Choose when your agent needs to ask before it acts.",
            ),
        ],
        "0.8.0-beta.64" => &[
            (
                "A time beside each notification",
                "Clear All keeps questions and ongoing updates.",
            ),
            (
                "Wide tables in chat",
                "Scroll sideways to read every column.",
            ),
        ],
        _ => &[],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const NEXT: &str = "0.8.0-beta.65";
    const OLD: &str = "0.8.0-beta.64";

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

    #[test]
    fn release_activation_needs_startup_and_features() {
        let app = Status::app(NEXT, NEXT, None, None);
        let mark = |r: Receipt| {
            heading(
                NEXT,
                &app,
                Some(("Studio", &Read::Answer(r).status("Studio", NEXT))),
            )
            .mark
        };
        let mut r = answer(OLD);
        r.release_step = Some("getting-ready".into());
        r.release_fill = Some(1.);
        assert_eq!(
            Read::Answer(r.clone()).status("Studio", NEXT).label,
            "beta.64 · Downloaded"
        );
        r.release_step = Some("ready".into());
        assert_eq!(
            Read::Answer(r.clone()).status("Studio", NEXT).mark,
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
            selected.status("Studio", selected.target(NEXT)).mark,
            Mark::Failed
        );
        let mut later = answer("0.8.0");
        assert_eq!(mark(later.clone()), Mark::Current);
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
            Read::Answer(back).status("Studio", NEXT).label,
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
        let app = Status::app(NEXT, NEXT, None, None);
        let status = late.status("Studio", NEXT);
        let menu = heading(NEXT, &app, Some(("Studio", &status)));
        assert_eq!(menu.mark, Mark::Away);
        assert_eq!(late, Read::Timeout);
        assert_eq!(menu.detail, status.detail);
    }

    #[test]
    fn release_restart_is_independent_of_the_work_computer() {
        let app = Status::app(OLD, NEXT, Some(NEXT), None);
        for state in [Read::Checking, Read::Offline, Read::Timeout] {
            let work = state.status("Studio", NEXT);
            assert_eq!(
                heading(NEXT, &app, Some(("Studio", &work))).mark,
                Mark::Prepared
            );
        }
        assert_ne!(changes(NEXT), changes(OLD));
        assert!(changes("0.8.0-beta.650").is_empty());
    }

    #[test]
    fn update_menu_words() {
        for (read, detail) in [
            (Read::Checking, "Checking Studio…"),
            (Read::Timeout, "Studio didn’t answer. Its version is unknown."),
        ] {
            assert_eq!(read.status("Studio", NEXT).detail.as_deref(), Some(detail));
        }
        let app = Status::app(OLD, NEXT, Some(NEXT), None);
        let work = Read::Checking.status("Studio", NEXT);
        let menu = heading(NEXT, &app, Some(("Studio", &work)));
        assert_eq!(app.label, "beta.64 · Restart needed");
        assert_eq!(menu.title, format!("Restart Kuvo for {NEXT}"));
        assert_eq!(menu.detail, app.detail);
        assert_eq!(menu.detail.as_deref(), Some("Restart now or let Kuvo update next time you open it."));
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
        let label = |answer: Receipt| Read::Answer(answer).status("Studio", NEXT).label;
        assert_eq!(label(older), "beta.64 · Preparing…");
        assert_eq!(label(newer), "beta.64", "a release it only found isn't one it's preparing");
    }
}
