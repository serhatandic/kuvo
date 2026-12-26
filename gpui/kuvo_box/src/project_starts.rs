//! A project's own programs. Keep the exact folder the conversation runs in separately from
//! the project the box names (several worktrees can have the same project).
use crate::{
    BoxClient, Result,
    follow::{Follow, Followed, follow_changes},
    paths::query_value,
    transport::Request,
};
use serde::Deserialize;
use serde_json::json;

const ROUTE: &str = "kuvo/project-starts";

pub use kuvo_protocol::project_starts::{Entry, Project, title};

#[derive(Deserialize)]
struct Delta {
    folder: String,
    asks: bool,
    held: bool,
    unread: Option<String>,
    agents: Vec<kuvo_protocol::project_starts::Agent>,
    changed: Vec<Entry>,
    gone: Vec<String>,
}

fn merge(project: &mut Project, line: Delta) {
    let mut entries = std::mem::take(&mut project.entries);
    let gone: std::collections::HashSet<_> = line.gone.iter().collect();
    entries.retain(|entry| !gone.contains(&entry.digest));
    let mut positions: std::collections::HashMap<_, _> = entries.iter().enumerate().map(|(at, entry)| (entry.digest.clone(), at)).collect();
    for entry in line.changed {
        if let Some(&at) = positions.get(&entry.digest) {
            entries[at] = entry;
        } else {
            positions.insert(entry.digest.clone(), entries.len());
            entries.push(entry);
        }
    }
    *project = Project { entries, folder: line.folder, asks: line.asks, held: line.held, unread: line.unread, agents: line.agents };
}

impl BoxClient {
    pub fn follow_project_starts(&self, folder: &str, session: &str) -> Follow<Followed<Project>> {
        let events = format!("{ROUTE}/events?folder={}&session={}", query_value(folder), query_value(session));
        follow_changes(self, events, merge)
    }

    /// One click, one snapshot. Never fetch newer digests for a retry of this click.
    pub fn answer_project(&self, folder: &str, project: &Project, allow: bool) -> Result<Project> {
        let answer = if allow { "yes" } else { "no" };
        let answers: Vec<_> = project.entries.iter().map(|e| json!({"digest": e.digest, "answer": answer})).collect();
        self.value(&Request::post(ROUTE, json!({"folder": folder, "answers": answers})))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Saved {
    pub folder: String,
    pub project: String,
    pub name: Option<String>,
    pub allowed: bool,
    /// Nobody was asked: a conversation in Full Access started it.
    #[serde(default)]
    pub unasked: bool,
    pub digests: Vec<String>,
}

impl Saved {
    /// Whether it starts now, somewhere, and can be turned off.
    pub fn starts(&self) -> bool {
        self.allowed || self.unasked
    }
}

#[derive(Default, Clone, Debug, PartialEq, Eq)]
pub struct Choices {
    pub rows: std::collections::BTreeMap<String, Saved>,
    pub unread: Option<String>,
}

#[derive(Deserialize)]
struct SavedChanges {
    changed: Vec<Saved>,
    gone: Vec<String>,
    unread: Option<String>,
}

impl BoxClient {
    pub fn follow_project_choices(&self) -> Follow<Followed<Choices>> {
        follow_changes(self, format!("{ROUTE}/saved/events"), |list: &mut Choices, delta: SavedChanges| {
            list.unread = delta.unread;
            for folder in delta.gone {
                list.rows.remove(&folder);
            }
            for saved in delta.changed {
                list.rows.insert(saved.folder.clone(), saved);
            }
        })
    }

    pub fn turn_off_project(&self, saved: &Saved) -> Result<Project> {
        let answers: Vec<_> = saved.digests.iter().map(|digest| json!({"digest": digest, "answer":"no"})).collect();
        self.value(&Request::post(ROUTE, json!({"folder": saved.folder, "answers": answers})))
    }
}
