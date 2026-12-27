//! A bot conversation's schedule, served and followed on the computer it lives on.

use serde::{Deserialize, Serialize};

use crate::{
    BoxClient, Follow,
    error::Result,
    follow::{Followed, follow_lines_saying_unready},
    paths,
    section_lines::{self, SectionLine},
    transport::Request,
};

#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
pub struct Schedule {
    pub wakes: Vec<Wake>,
    pub watches: Vec<Watch>,
    pub paused: bool,
    /// All of them on one line ([`Schedule::line`]).
    #[serde(default)]
    line: Option<SectionLine>,
}

impl Schedule {
    /// All of them on one line, as its box says it.
    pub fn line(&self, now: f64) -> SectionLine {
        // COMPAT(2027-03-11): an older box says no line: worded here by the box's own rule. Goes with the app's other old-box fallbacks.
        self.line.clone().unwrap_or_else(|| {
            let wakes: Vec<(f64, &str)> = self.wakes.iter().map(|wake| (wake.due * 1000., wake.summary.as_str())).collect();
            let watches: Vec<&str> = self.watches.iter().map(|watch| watch.summary.as_str()).collect();
            let waiting = self.watches.iter().filter(|watch| watch.allow().is_some()).count();
            section_lines::wakes(&wakes, &watches, waiting, self.paused, now).0
        })
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Wake {
    pub id: String,
    /// Unix seconds.
    pub due: f64,
    /// When, as the box words it: "in 3h", "due now".
    #[serde(default)]
    pub due_words: Option<String>,
    pub every: Option<String>,
    pub summary: String,
    pub cancel_key: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Watch {
    pub letters: String,
    pub next: Option<f64>,
    /// When it next looks, as the box words it: "in 3h".
    #[serde(default, rename = "nextWords")]
    pub next_words: Option<String>,
    pub every: String,
    pub summary: String,
    /// Why its check doesn't run now.
    #[serde(default)]
    pub waits: Option<Waiting>,
}

impl Watch {
    /// What the person is asked, where it waits for them.
    pub fn allow(&self) -> Option<&Allow> {
        self.waits.as_ref()?.allow.as_ref()
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Waiting {
    pub words: String,
    /// The person can let it run.
    #[serde(default)]
    pub allow: Option<Allow>,
}

/// What the person is asked before they let a check run, as its box words it.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Allow {
    pub question: String,
    /// What it's for, and why they're asked.
    pub about: String,
    /// The whole command.
    pub check: String,
}

/// Stable keys from the schedule, including when a repeating wake moves to its next time.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Cancel {
    Wake(String),
    Watch(String),
}

fn route(session: &str) -> String {
    format!("kuvo/wakes/{}", paths::segment(session))
}

impl BoxClient {
    pub fn wake_schedule(&self, session: &str) -> Result<Schedule> {
        self.get(&route(session))
    }

    pub fn follow_wake_schedule(
        &self,
        session: &str,
    ) -> Follow<Followed<Schedule>> {
        let path = route(session);
        // (Also where its box can't read them yet: they aren't none.)
        follow_lines_saying_unready(self, format!("{path}/events?changes=fields"))
    }

    /// Lets the watch `letters` run `check`, as the person was shown it.
    pub fn allow_watch(&self, session: &str, letters: &str, check: &str) -> Result<()> {
        self.done(&Request::post(
            format!("{}/allow", route(session)),
            serde_json::json!({ "watch": letters, "check": check }),
        ))
    }

    pub fn cancel_wake(&self, session: &str, cancel: &Cancel) -> Result<()> {
        self.done(&Request::post(
            format!("{}/cancel", route(session)),
            serde_json::json!(cancel),
        ))
    }
}
