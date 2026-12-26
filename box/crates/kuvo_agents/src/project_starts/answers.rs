//! The person's yes or no to what a project would start (`project-starts` in `box/settings.db`):
//! one row for each thing exactly as it was, by the project's folder. What changes since has no
//! row, so it's asked about again. Only their click writes it.

use std::{
    collections::HashMap,
    io,
    path::Path,
};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use kuvo_store::settings_store::{self, PROJECT_STARTS};

use super::{Entry, Found, read};
use crate::accounts::AgentKind;

const DAY: i64 = 86_400_000;
/// A project not worked in for this long is forgotten.
const FORGOTTEN: i64 = 365 * DAY;
const MOST: usize = 2_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Answer {
    Yes,
    No,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Undecided,
    Yes,
    No,
}

impl State {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Undecided => "undecided",
            Self::Yes => "yes",
            Self::No => "no",
        }
    }
}

#[derive(Serialize, Deserialize)]
struct Row {
    folder: String,
    /// Where this was shown, for reopening a worktree or subfolder from Permissions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    source: Option<String>,
    digest: String,
    agents: Vec<AgentKind>,
    kind: String,
    name: String,
    answer: Answer,
    at: i64,
    /// When it last counted, to within a month.
    met: i64,
}

/// What a project would start, with what the person said to it.
#[derive(Clone, Debug, Default)]
pub struct View {
    pub found: Found,
    /// Each entry's, in their order.
    pub states: Vec<State>,
    /// Whether the person said yes to something here before.
    pub before: bool,
    /// Why the answers couldn't be read: nothing counts as answered then.
    pub unread: Option<String>,
}

impl View {
    pub fn entries(&self) -> impl Iterator<Item = (&Entry, State)> {
        self.found.entries.iter().zip(self.states.iter().copied())
    }

    /// Whether agents start without the project's own things: until all of it has a yes.
    pub fn held(&self) -> bool {
        self.entries().any(|(entry, state)| entry.asks && state != State::Yes)
    }

    /// Whether there's something the person hasn't said yes or no to.
    pub fn asks(&self) -> bool {
        self.entries().any(|(entry, state)| entry.asks && state == State::Undecided)
    }

    /// Whether `agent` starts without them. One the project has nothing for starts as always.
    pub fn holds(&self, agent: AgentKind) -> bool {
        self.held() && self.concerns(agent)
    }

    /// Whether the project has something `agent` would start.
    pub fn concerns(&self, agent: AgentKind) -> bool {
        self.found.entries.iter().any(|entry| entry.asks && entry.agents.contains(&agent))
    }

    /// Whether rules there that nobody is asked about don't count.
    pub fn leaves_rules_out(&self) -> bool {
        self.entries().any(|(entry, state)| !entry.asks && state != State::Yes)
    }

    /// Whether something came or changed since the person's yes.
    pub fn is_new(&self, state: State) -> bool {
        self.before && state == State::Undecided
    }
}

/// What the project that `folder` is in would start, and what the person said to it.
pub fn view(home: &Path, folder: &Path, person: Option<&Path>, now: i64) -> View {
    let found = read(home, folder, person);
    if found.entries.is_empty() {
        return View { found, ..View::default() };
    }
    let project = found.project.to_string_lossy().into_owned();
    let rows = match settings_store::read(home, PROJECT_STARTS) {
        Ok(rows) => rows,
        Err(error) => {
            let states = vec![State::Undecided; found.entries.len()];
            return View { found, states, before: false, unread: Some(error.to_string()) };
        }
    };
    let here: HashMap<String, Row> = rows.into_iter().filter_map(|(_, row)| serde_json::from_value::<Row>(row).ok())
        .filter(|row| row.folder == project).map(|row| (row.digest.clone(), row)).collect();
    let states: Vec<State> = found.entries.iter().map(|entry| match here.get(&entry.digest).map(|row| row.answer) {
        Some(Answer::Yes) => State::Yes,
        Some(Answer::No) => State::No,
        None => State::Undecided,
    }).collect();
    let before = here.values().any(|row| row.answer == Answer::Yes);
    let stale: Vec<_> = found.entries.iter().filter(|entry| here.get(&entry.digest).is_some_and(|row| now - row.met > 30 * DAY)).map(|entry| name(&project, &entry.digest)).collect();
    if !stale.is_empty() {
        let met = settings_store::change(home, PROJECT_STARTS, |rows| {
            for name in &stale {
                if let Some(row) = rows.get_mut(name) {
                    row["met"] = json!(now);
                }
            }
            Ok(())
        });
        if let Err(error) = met {
            eprintln!("Kuvo could not note that a project's setup was used: {error}");
        }
    }
    View { found, states, before, unread: None }
}

/// Why an answer isn't kept.
#[derive(Debug)]
pub enum Refused {
    /// It's to something that isn't there (any more) as it was shown.
    Changed,
    Unsaved(io::Error),
}

/// Keeps the person's answers, all or none, each to a digest as it was shown.
pub fn answer(home: &Path, folder: &Path, person: Option<&Path>, answers: &[(String, Answer)], now: i64) -> Result<View, Refused> {
    let found = read(home, folder, person);
    let project = found.project.to_string_lossy().into_owned();
    let mut rows = Vec::new();
    for (digest, answer) in answers {
        let entry = found.entries.iter().find(|entry| entry.digest == *digest).ok_or(Refused::Changed)?;
        rows.push(Row {
            folder: project.clone(),
            source: (folder != Path::new(&project)).then(|| folder.to_string_lossy().into_owned()),
            digest: digest.clone(),
            agents: entry.agents.clone(),
            kind: entry.kind.name().to_owned(),
            name: entry.name.clone(),
            answer: *answer,
            at: now,
            met: now,
        });
    }
    settings_store::change(home, PROJECT_STARTS, |kept| {
        for row in &rows {
            kept.insert(name(&project, &row.digest), serde_json::to_value(row)?);
        }
        prune(kept, now);
        Ok(())
    }).map_err(Refused::Unsaved)?;
    Ok(view(home, folder, person, now))
}

fn name(project: &str, digest: &str) -> String {
    hex::encode(Sha256::digest(format!("{project}\0{digest}")))
}

fn prune(rows: &mut Map<String, Value>, now: i64) {
    let met = |row: &Value| row["met"].as_i64().unwrap_or_default();
    rows.retain(|_, row| now - met(row) < FORGOTTEN);
    let mut all: Vec<_> = rows.iter().map(|(name, row)| (met(row), name.clone())).collect();
    all.sort();
    for (_, name) in all.iter().take(rows.len().saturating_sub(MOST)) {
        rows.remove(name);
    }
}
