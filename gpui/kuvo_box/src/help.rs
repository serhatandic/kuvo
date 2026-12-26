//! `kuvo/help`: what the Help menu and What's New show, as this computer's release has it: its
//! version, where the links open, what's new in each version, and what of it is to be told now.

use serde::Deserialize;
use serde_json::json;

use crate::{BoxClient, Result, transport::Request};

/// The name a box that answers `kuvo/help` says in its features.
pub const FEATURE: &str = "help";

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Help {
    /// This computer's Kuvo version, to show.
    pub version: String,
    #[serde(default, rename = "feedbackForm")]
    pub feedback_form: bool,
    pub links: Links,
    pub news: News,
}

/// Where the menu's items open, in the browser.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Links {
    pub changelog: String,
    pub docs: String,
    /// A new issue, filled with the version and the kinds of computer in the setup.
    pub feedback: String,
}

pub use kuvo_protocol::news::{Also, Due, Moved, New, Release};

/// What's new, in the changelog's words.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct News {
    /// Newest first (none from a box before the What's New page).
    #[serde(default)]
    pub releases: Vec<Release>,
    /// The version this computer had, where more than one came since.
    #[serde(default)]
    pub had: Option<String>,
    /// Which of your computers don't have this version yet, in a sentence.
    #[serde(default)]
    pub behind: Option<String>,
    /// To be told by itself, until an app claims it.
    #[serde(default)]
    pub due: Option<Due>,
}

impl BoxClient {
    /// `app`: the asking app's version. It's told nothing by itself while the box has another.
    pub fn help(&self, app: &str) -> Result<Help> {
        self.get(&format!("kuvo/help?app={app}"))
    }

    /// Takes what's due for `version`: only the first app to ask gets it, and it isn't due again.
    pub fn help_seen(&self, version: &str, app: &str) -> Result<Help> {
        self.value(&Request::post(format!("kuvo/help/seen?app={app}"), json!({ "version": version })))
    }
}

pub use kuvo_protocol::feedback::{Draft, Environment, Outcome, State, mailbox};

#[derive(Deserialize)]
pub struct Form {
    /// None while this computer's version can't be read.
    #[serde(flatten)]
    pub environment: Option<Environment>,
    pub draft: Draft,
}

impl BoxClient {
    pub fn feedback_form(&self) -> Result<Form> {
        self.get("kuvo/feedback")
    }

    pub fn feedback(&self, draft: &Draft, attempt: Option<&str>) -> Result<Outcome> {
        let mut body = json!({ "draft": draft, "send": attempt.is_some() });
        if let Some(attempt) = attempt {
            body["attempt"] = json!(attempt);
        }
        self.value(&Request::post("kuvo/feedback", body))
    }
}
