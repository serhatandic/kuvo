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
            section_lines::wakes(&wakes, &watches, self.paused, now).0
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
        follow_lines_saying_unready(self, format!("{path}/events"))
    }

    pub fn cancel_wake(&self, session: &str, cancel: &Cancel) -> Result<()> {
        self.done(&Request::post(
            format!("{}/cancel", route(session)),
            serde_json::json!(cancel),
        ))
    }
}
