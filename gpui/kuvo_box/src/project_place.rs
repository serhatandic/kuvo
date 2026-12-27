//! A session's project being put on another of your computers, as its message page carries it
//! (`project`, `projects.place`): what to say over its composer, in its box's words, and the one
//! call for each of its actions, all made to this computer's own box, which forwards them.

use serde::Deserialize;

use crate::BoxClient;
use crate::error::Result;
use crate::models::{Placed, StartIn};
use crate::paths::{query_value, segment};
use crate::transport::Request;

/// The feature of the list of projects a session can start in on another computer.
pub const STARTABLE: &str = "projects.startable";

/// How the session's project is getting onto the computer it runs on, and what came back from it.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Project {
    /// The placement, by its id on that computer (none: only `home` is said of it).
    #[serde(default)]
    pub placement: String,
    /// The computer it's put on, by its key.
    #[serde(default)]
    pub computer: String,
    /// Its folder there (none until known).
    #[serde(default)]
    pub directory: Option<String>,
    /// `waking`, `checking`, `cloning`, `copying`, `updating`, `waiting`, `ready`, `failed` or
    /// `cancelled`.
    #[serde(default)]
    pub state: String,
    /// Where the session's project belongs, while the session is away from it (`moves.projects`).
    #[serde(default)]
    pub home: Option<Home>,
    /// What's said of it now: none once there's nothing to say.
    #[serde(default)]
    pub shown: Option<Shown>,
    /// Its files Git doesn't keep (`.env`), and whether to copy them.
    #[serde(default)]
    pub env: Option<Env>,
    /// Its changes brought to this computer, as last asked.
    #[serde(default, rename = "bringBack")]
    pub bring_back: Option<BringBack>,
}

/// A session away from its project's computer, and what bringing it home would bring.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Home {
    /// The home computer, by its key.
    pub computer: String,
    pub name: String,
    pub trip: String,
    /// `working`, `changed`, `same`, or `unknown` while it hasn't been read.
    pub state: String,
    /// What changed since it left, in the box's words.
    #[serde(default)]
    pub words: Option<String>,
    /// Whether home answers now; `why` where it doesn't.
    #[serde(default)]
    pub can: bool,
    #[serde(default)]
    pub why: Option<String>,
}

/// A trip's files put into the home folder (`landing` of the opened session): how that stands, and
/// what can be done about it.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Landing {
    pub id: String,
    /// `landing`, `combining`, `landed`, `undone`, or `waits` (it needs the person: `why`).
    pub state: String,
    #[serde(default)]
    pub title: Option<String>,
    pub words: String,
    #[serde(default)]
    pub why: Option<String>,
    /// How many files it changed at home.
    #[serde(default)]
    pub files: usize,
    #[serde(default)]
    pub actions: Vec<Action>,
    /// Written on since: a quiet line from then on, no card.
    #[serde(default)]
    pub quiet: bool,
}

/// What's said, in the box's words: a line over the composer, or a card over it where the person
/// has something to decide or fix.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Shown {
    /// `quiet`, `working` (under way), `attention` (needs the person) or `done`.
    pub tone: String,
    /// One sentence: what, then why after its first ": ".
    pub words: String,
    #[serde(default)]
    pub card: bool,
    #[serde(default)]
    pub action: Option<Action>,
}

/// One action, by its id (`retry`, `copy_env`, `cancel`, `bring_back`, `add_key`), and its label.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Action {
    pub id: String,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Env {
    /// Whether they were copied.
    #[serde(default)]
    pub copied: bool,
    /// The choice to copy them, while it's still to be made.
    #[serde(default)]
    pub shown: Option<Shown>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct BringBack {
    pub id: String,
    /// `fetching`, `applying`, `done` or `failed`.
    pub state: String,
    /// The new branch on this computer, once there is one.
    #[serde(default)]
    pub branch: Option<String>,
    #[serde(default)]
    pub shown: Option<Shown>,
}

/// A project a new session can start in on another computer, as this computer's box lists them
/// (`projects.startable`): that computer's own, then this one's it has none of yet.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Startable {
    pub name: String,
    /// The computer it's on, by its key.
    pub computer: String,
    /// Its folder there.
    pub directory: String,
    /// What a start sends as its project.
    pub start: Start,
    /// It was put there from another computer.
    #[serde(default)]
    pub placed: bool,
}

/// A startable project as a start sends it: a folder of the computer it runs on, or one of
/// another's, put there as it starts.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(untagged)]
pub enum Start {
    Folder(String),
    Placed(Placed),
}

#[derive(Deserialize)]
struct Landed {
    landing: Landing,
}

#[derive(Deserialize)]
struct StartableList {
    projects: Vec<Startable>,
}

impl Startable {
    /// Where a session started in it on `on` starts: a folder there by its key in the lists
    /// (`<key>:<folder>`), or the project put there.
    pub fn start_in(&self, on: &str) -> StartIn {
        match &self.start {
            Start::Folder(folder) => StartIn::Project(format!("{on}:{folder}")),
            Start::Placed(placed) => StartIn::Placed(placed.clone()),
        }
    }
}

impl Project {
    /// What's said of it, in order: its state, then the choice of its `.env` files, then its
    /// changes brought back.
    pub fn said(&self) -> impl Iterator<Item = (&'static str, &Shown)> {
        [("project-place", self.shown.as_ref()), ("project-env", self.env.as_ref().and_then(|env| env.shown.as_ref())), ("project-bring-back", self.bring_back.as_ref().and_then(|bring| bring.shown.as_ref()))]
            .into_iter()
            .filter_map(|(id, shown)| shown.map(|shown| (id, shown)))
    }
}

impl BoxClient {
    /// Asks the placement on `project.computer` to try again, stop, or copy its `.env` files (or
    /// not: remembered for the project either way).
    pub fn placement_action(&self, project: &Project, action: &str, copy: Option<bool>) -> Result<()> {
        let mut body = serde_json::json!({ "computer": project.computer, "action": action });
        if let Some(copy) = copy {
            body["copy"] = serde_json::json!(copy);
        }
        self.done(&Request::post(format!("kuvo/projects/placements/{}/action", segment(&project.placement)), body))
    }

    /// The projects a new session on `computer` can start in, where this box can say them (none
    /// where it can't, or the computer is away: nothing's known of its projects then).
    pub fn startable(&self, computer: &str) -> Result<Option<Vec<Startable>>> {
        if !self.has_feature(STARTABLE)? {
            return Ok(None);
        }
        let list: StartableList = self.get(&format!("kuvo/projects/startable?computer={}", query_value(computer)))?;
        Ok(Some(list.projects))
    }

    /// Undoes a landing, puts it back or tries it again: how it stands then.
    pub fn landing_action(&self, landing: &str, action: &str) -> Result<Landing> {
        let said: Landed = self.value(&Request::post(format!("kuvo/landings/{}/action", segment(landing)), serde_json::json!({ "action": action })))?;
        Ok(said.landing)
    }

    /// Brings the changes made to `project` on its computer to this one, on a new branch.
    pub fn bring_back(&self, project: &Project) -> Result<()> {
        let Some(directory) = project.directory.as_deref() else { return Ok(()) };
        self.done(&Request::post("kuvo/projects/bring-back", serde_json::json!({ "from": project.computer, "directory": directory })))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_project_as_its_page_carries_it() {
        let project: Project = serde_json::from_value(serde_json::json!({
            "placement": "plc_1", "computer": "key_sb", "directory": "/home/kuvo/website", "state": "copying",
            "progress": { "doneBytes": 45, "totalBytes": 100 }, "waiting": null, "error": null,
            "shown": { "tone": "info", "words": "Getting website ready on Studio… 45%", "short": "45%", "card": false },
            "env": { "found": [".env"], "asked": false, "copied": false, "shown": { "tone": "info", "words": "website has files Git doesn’t keep: …", "card": true, "action": { "id": "copy_env", "label": "Also copy .env files" } } },
            "changes": null, "bringBack": null,
        }))
        .unwrap();
        let said: Vec<&str> = project.said().map(|(id, _)| id).collect();
        assert_eq!(said, ["project-place", "project-env"]);
        assert_eq!(project.env.unwrap().shown.unwrap().action.unwrap().id, "copy_env");
    }

    /// Its box tells a change to it as `project.updated`: the page, which carries it, is read again.
    #[test]
    fn a_project_told_changed_reads_its_page_again() {
        use crate::messages::{Applied, Conversation, Where};
        let mut conversation = Conversation::new("ses_1", Where::Engine);
        assert_eq!(conversation.apply(&serde_json::json!({ "type": "project.updated", "data": { "sessionID": "ses_1" } })), Applied::ReadAgain);
        assert_eq!(conversation.apply(&serde_json::json!({ "type": "project.updated", "data": { "sessionID": "ses_2" } })), Applied::Nothing, "another session's");
    }
}
