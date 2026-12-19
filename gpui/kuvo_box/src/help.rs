//! `kuvo/help`: what the Help menu and What's New show, as this computer's release has it: its
//! version, where Changelog, Documentation and Report an Issue open, and the release's highlights,
//! with whether What's New is due (once after an update; never on a first run).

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

/// The release's highlights, in the words it gave them.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct News {
    pub version: String,
    #[serde(default)]
    pub highlights: Vec<Highlight>,
    /// Due by itself now: once after an update, until it's said shown.
    #[serde(default)]
    pub show: bool,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Highlight {
    #[serde(default)]
    pub title: Option<String>,
    pub body: String,
    /// One of the app's icons, by name, where the release gave one.
    #[serde(default)]
    pub icon: Option<String>,
    /// The heading where the release groups its entries.
    #[serde(default)]
    pub group: Option<String>,
}

impl BoxClient {
    pub fn help(&self) -> Result<Help> {
        self.get("kuvo/help")
    }

    /// What's New was shown for `version`: it isn't due by itself again.
    pub fn help_seen(&self, version: &str) -> Result<Help> {
        self.value(&Request::post("kuvo/help/seen", json!({ "version": version })))
    }
}

pub use kuvo_protocol::feedback::{Draft, Environment, Outcome, State, mailbox};

#[derive(Deserialize)]
pub struct Form {
    #[serde(flatten)]
    pub environment: Environment,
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
