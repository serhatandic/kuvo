//! A conversation's subagents, at work and done (PROTOCOL.md, "Work › Background work",
//! `work.subagents`), as the side panel's Subagents tab lists them: the box says which run and
//! which finished, newest first, and the names of their models.

use serde::Deserialize;

use crate::display_words::{self, CountPiece};
use crate::section_lines::{self, SectionLine};
use crate::error::Result;
use crate::follow::{Followed, follow_lines_saying_unready};
use crate::paths;
use crate::background::{Before, before};
use crate::{BoxClient, Follow};

pub const SUBAGENTS: &str = "work.subagents";

/// How many subagents done a box lists at once; one without [`crate::background::PAGES`] says of no
/// others.
pub const DONE_FIRST: usize = 100;

/// More of a conversation's subagents that are done, the latest first.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct DonePage {
    pub done: Vec<Done>,
    /// There are others after these.
    pub more: bool,
}

/// A subagent at work.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Active {
    pub session: String,
    #[serde(default)]
    pub title: String,
    /// Since when (ms).
    pub since: f64,
    /// It waits on you.
    #[serde(default)]
    pub asking: bool,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub provider: Option<String>,
}

/// How a subagent ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Ended {
    Finished,
    Failed,
    Stopped,
    #[serde(other)]
    Unknown,
}

/// A subagent that's done.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Done {
    pub session: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub started: f64,
    pub ended: f64,
    /// When it ended, as the box words it for a row: "3h".
    #[serde(default, rename = "endedShort")]
    pub ended_short: Option<String>,
    pub state: Ended,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub provider: Option<String>,
}

/// A conversation's subagents, each list newest first.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
pub struct Subagents {
    #[serde(default)]
    pub active: Vec<Active>,
    #[serde(default)]
    pub done: Vec<Done>,
    /// The heading over them, as its box words it (none from an older box:
    /// [`Subagents::heading`]).
    #[serde(default)]
    pub words: Option<Vec<CountPiece>>,
    /// The one row that stands for them all, worded the same way ([`Subagents::row`]).
    #[serde(default, rename = "rowWords")]
    pub row_words: Option<Vec<CountPiece>>,
    /// All of them on one line ([`Subagents::line`]).
    #[serde(default)]
    line: Option<SectionLine>,
}

impl Subagents {
    /// All of them on one line, as its box says it.
    pub fn line(&self) -> SectionLine {
        // COMPAT(2027-03-11): an older box says no line: worded here by the box's own rule. Goes with the app's other old-box fallbacks.
        self.line.clone().unwrap_or_else(|| {
            let (working, asking) = self.at_work();
            section_lines::subagents(working, asking, self.done.len())
        })
    }

    /// How many are done, those `done` leaves out too.
    pub fn all_done(&self) -> usize {
        self.line().count.saturating_sub(self.active.len()).max(self.done.len())
    }

    /// The words of the heading over them: its box's, as sent.
    pub fn heading(&self) -> Vec<CountPiece> {
        // COMPAT(2027-03-11): an older box's path; its removal is filed with the app's other old-box fallbacks.
        self.words.clone().unwrap_or_else(|| {
            let (working, asking) = self.at_work();
            display_words::at_work(working, asking)
        })
    }

    /// The words of the one row that stands for them all: its box's, as sent.
    pub fn row(&self) -> Vec<CountPiece> {
        // COMPAT(2027-03-11): an older box's path; its removal is filed with the app's other old-box fallbacks.
        self.row_words.clone().unwrap_or_else(|| {
            let (working, asking) = self.at_work();
            display_words::subagents_row(working, asking, self.done.len())
        })
    }

    /// How many work and how many wait on you, for an older box's words.
    fn at_work(&self) -> (usize, usize) {
        let asking = self.active.iter().filter(|row| row.asking).count();
        (self.active.len() - asking, asking)
    }

    /// The one with `session`'s id, at work or done: its title and model.
    pub fn find(&self, session: &str) -> Option<(&str, Option<&str>)> {
        self.active
            .iter()
            .find(|active| active.session == session)
            .map(|active| (active.title.as_str(), active.model.as_deref()))
            .or_else(|| self.done.iter().find(|done| done.session == session).map(|done| (done.title.as_str(), done.model.as_deref())))
    }
}

fn route(session: &str) -> String {
    format!("kuvo/work/subagents/{}", paths::segment(session))
}

impl BoxClient {
    /// `session`'s subagents now.
    pub fn subagents(&self, session: &str) -> Result<Subagents> {
        self.get(&route(session))
    }

    /// The next of `session`'s subagents done, after `last` ([`crate::background::PAGES`]).
    pub fn subagents_done(&self, session: &str, last: Option<&Before>) -> Result<DonePage> {
        self.get(&format!("{}/done?{}", route(session), before(last)))
    }

    /// `session`'s subagents, now and as they change.
    pub fn follow_subagents(&self, session: &str) -> Follow<Followed<Subagents>> {
        let once = route(session);
        follow_lines_saying_unready(self, format!("{once}/events?changes=fields"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_conversations_subagents_read_at_work_and_done() {
        let read: Subagents = serde_json::from_str(r#"{"active":[{"session":"ses_a","title":"Check the retry path","since":5,"asking":true,"model":"Claude Sonnet 4.6"}],"done":[{"session":"ses_b","title":"Read the error codes","started":1,"ended":3,"state":"finished","model":"Claude Sonnet 4.6"},{"session":"ses_c","title":"Gone","ended":4,"state":"crashed"}]}"#).unwrap();
        assert!(read.active[0].asking);
        assert_eq!(read.done[1].state, Ended::Unknown, "a word a newer box says");
        assert_eq!(read.find("ses_b"), Some(("Read the error codes", Some("Claude Sonnet 4.6"))));
    }

    /// Its heading and its row are its box's words as sent; only a box that sends none has them
    /// made here, of its lists.
    #[test]
    fn its_words_are_the_boxs_or_an_older_boxs_counts() {
        let read = |words: &str, active: &[bool], done: usize| -> (String, String) {
            let active: Vec<_> = active.iter().map(|asking| format!(r#"{{"session":"ses_a","since":1,"asking":{asking}}}"#)).collect();
            let done = vec![r#"{"session":"ses_b","ended":2,"state":"finished"}"#; done];
            let list: Subagents = serde_json::from_str(&format!(r#"{{"active":[{}],"done":[{}]{words}}}"#, active.join(","), done.join(","))).unwrap();
            let line = |pieces: Vec<CountPiece>| pieces.iter().map(|piece| piece.fitting(true)).collect();
            (line(list.heading()), line(list.row()))
        };
        let said = |heading: &str, row: &str| (heading.to_owned(), row.to_owned());
        let sent = r#","words":[{"text":"Two busy"}],"rowWords":[{"text":"Nine over"}]"#;
        assert_eq!(read(sent, &[true], 1), said("Two busy", "Nine over"), "as sent");
        assert_eq!(read(r#","words":[],"rowWords":[]"#, &[true], 1), said("", ""), "a box that says nothing is drawn saying nothing");

        assert_eq!(read("", &[false, true, false], 6), said("1 waiting on you · 2 at work", "6 done"), "an older box");
        assert_eq!(read("", &[false, true], 0), said("1 waiting on you · 1 at work", "1 waiting on you · 1 at work"), "an older box, none done");
        assert_eq!(read("", &[], 6), said("", "6 done"), "an older box, none at work");
        assert_eq!(read("", &[], 0), said("", ""), "an older box, none");
    }
}
