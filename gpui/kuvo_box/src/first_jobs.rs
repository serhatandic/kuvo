//! What to do first on a box's computer (PROTOCOL.md, `kuvo/first-jobs`): the three cards for
//! Chief's "What should we do first?", found in the person's own projects there. The box finds them,
//! words them and says who each goes to.

use serde::Deserialize;

use crate::client::BoxClient;
use crate::error::Result;

/// A box that looks for them.
pub const FIRST_JOBS: &str = "first.jobs";

/// The cards in the order they're shown, and what's said above them.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct FirstJobs {
    pub line: String,
    /// How many are in projects of the person's own, which come first; the others are ways to begin.
    pub found: usize,
    pub jobs: Vec<FirstJob>,
}

/// One card: a job in a project, or another way to begin (nobody's yet, with no project).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct FirstJob {
    pub id: String,
    pub kind: FirstJobKind,
    pub title: String,
    /// Who's asked and in which project ("Codex in payments-api"), just the project where no agent
    /// can take it yet.
    pub on: String,
    /// The account of the agent it goes to, and the mark that's drawn with.
    #[serde(default)]
    pub agent: Option<String>,
    #[serde(default)]
    pub service: Option<String>,
    /// The project's folder, its full path on the box.
    #[serde(default)]
    pub project: Option<String>,
    /// What's known of it ("9 files changed, not committed").
    pub fact: String,
    /// With `Changes`: up to four of the files.
    #[serde(default)]
    pub files: Vec<ChangedFile>,
    /// With `Merge` and `Left`: up to three of the latest commits, or what was asked of the agents
    /// there in the latest sessions.
    #[serde(default)]
    pub commits: Vec<DoneThere>,
    /// With `New`: what it could be.
    #[serde(default)]
    pub ideas: Vec<String>,
    /// What's sent to Chief for it: with `Folder`, with `{folder}` where the one that's picked goes.
    #[serde(default)]
    pub message: Option<String>,
    /// How a message for it begins, for the person to go on with, where only they can say the rest.
    #[serde(default)]
    pub begins: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FirstJobKind {
    /// Changes that aren't committed.
    Changes,
    /// A branch that may be ready to merge.
    Merge,
    /// Where the person left off.
    Left,
    /// Other ways to begin: a folder to choose, a repository to clone, something new.
    Folder,
    Clone,
    New,
    /// One only a newer box has.
    #[serde(other)]
    Other,
}

/// A changed file by its name, with the lines added to it and taken out of it, where that's known
/// and there are any.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ChangedFile {
    pub name: String,
    #[serde(default)]
    pub added: Option<u64>,
    #[serde(default)]
    pub removed: Option<u64>,
}

/// Something done in a project: what it's called, and when it was (ms).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct DoneThere {
    pub words: String,
    pub at: u64,
}

impl BoxClient {
    /// What to do first, as this box finds it in the projects on its computer (`first.jobs`). It
    /// takes a few seconds at most; asked again within a minute (an agent was signed in to), it
    /// answers at once.
    pub fn first_jobs(&self) -> Result<FirstJobs> {
        self.get("kuvo/first-jobs")
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn the_cards_are_read_whichever_they_are() {
        let read: FirstJobs = serde_json::from_value(json!({
            "line": "From your projects on this Mac. Nothing is changed until you say so.",
            "found": 2,
            "jobs": [
                {
                    "id": "changes:/Users/sam/Projects/payments-api", "kind": "changes", "title": "Check my changes",
                    "on": "Codex in payments-api", "agent": "codex-cli", "service": "codex", "project": "/Users/sam/Projects/payments-api",
                    "fact": "9 files changed, not committed", "files": [{ "name": "refunds.ts", "added": 42, "removed": 8 }, { "name": "logo.png" }],
                    "message": "Go over my uncommitted changes in ~/Projects/payments-api with Codex and tell me what’s missing. Don’t change anything yet.",
                },
                {
                    "id": "left:/Users/sam/Projects/infra", "kind": "left", "title": "Where did I leave off?", "on": "infra",
                    "project": "/Users/sam/Projects/infra", "fact": "Nothing since November 21",
                    "commits": [{ "words": "Backups every night", "at": 1_795_244_400_000_u64 }],
                    "message": "Where did I leave off in ~/Projects/infra? Don’t change anything yet.",
                },
                { "id": "new", "kind": "new", "title": "Start something new", "on": "In an empty folder", "fact": "Tell me what it should do", "ideas": ["A small game for the kids"], "begins": "Start something new in an empty folder: " },
                { "id": "import", "kind": "import", "title": "Something newer", "on": "", "fact": "", "from": "elsewhere" },
            ],
        }))
        .unwrap();
        let [changes, left, new, newer] = &read.jobs[..] else { panic!("{read:?}") };
        assert_eq!((read.found, changes.kind, left.kind, new.kind, newer.kind), (2, FirstJobKind::Changes, FirstJobKind::Left, FirstJobKind::New, FirstJobKind::Other));
        assert_eq!((changes.agent.as_deref(), changes.service.as_deref()), (Some("codex-cli"), Some("codex")));
        assert_eq!(changes.files, [ChangedFile { name: "refunds.ts".into(), added: Some(42), removed: Some(8) }, ChangedFile { name: "logo.png".into(), added: None, removed: None }]);
        assert_eq!((&left.agent, &left.commits[..]), (&None, &[DoneThere { words: "Backups every night".into(), at: 1_795_244_400_000 }][..]));
        assert_eq!((&new.project, &new.message, &new.ideas[..]), (&None, &None, &["A small game for the kids".to_owned()][..]));
        assert_eq!(new.begins.as_deref(), Some("Start something new in an empty folder: "));
    }
}
