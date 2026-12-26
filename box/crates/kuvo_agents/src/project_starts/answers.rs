//! The person's yes or no to what a project would start (`project-starts` in `box/settings.db`):
//! one row for each thing exactly as it was, by the project's folder. What changes since has no
//! row, so it's asked about again. Only their click writes it. What a conversation in Full Access
//! started unasked has a row without an answer, for the person to find it in Permissions.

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
    /// None: nobody was asked. It counts as undecided everywhere.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    answer: Option<Answer>,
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
    /// Whether it's for a conversation in Full Access (`view_for`): what the person was never asked
    /// about starts there, and only their no holds the project.
    pub full_access: bool,
    /// Whether the last thing they said to this project, or to something of a name that's here, was
    /// no. In Full Access that holds what came or changed since too.
    pub kept_off: bool,
    /// Each entry with a row here, answered or not.
    noted: Vec<bool>,
}

impl View {
    pub fn entries(&self) -> impl Iterator<Item = (&Entry, State)> {
        self.found.entries.iter().zip(self.states.iter().copied())
    }

    /// Whether what's in this state starts. (While the answers can't be read there may be a no.)
    pub fn counts(&self, state: State) -> bool {
        state == State::Yes || state == State::Undecided && self.full_access && !self.kept_off && self.unread.is_none()
    }

    /// Whether agents start without the project's own things: until all of it has a yes, or in Full
    /// Access once there's a no.
    pub fn held(&self) -> bool {
        self.entries().any(|(entry, state)| entry.asks && !self.counts(state))
    }

    /// Whether there's something the person is to say yes or no to. In Full Access they aren't asked.
    pub fn asks(&self) -> bool {
        !self.full_access && self.entries().any(|(entry, state)| entry.asks && state == State::Undecided)
    }

    /// Whether something starts here that nobody was asked about, and that isn't noted yet.
    pub(super) fn starts_unasked(&self) -> bool {
        self.full_access && !self.held() && self.entries().zip(&self.noted).any(|((entry, state), noted)| entry.asks && state == State::Undecided && !noted)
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
        self.entries().any(|(entry, state)| !entry.asks && !self.counts(state))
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
            return View { found, states, unread: Some(error.to_string()), ..View::default() };
        }
    };
    let here: HashMap<String, Row> = rows.into_iter().filter_map(|(_, row)| serde_json::from_value::<Row>(row).ok())
        .filter(|row| row.folder == project).map(|row| (row.digest.clone(), row)).collect();
    let states: Vec<State> = found.entries.iter().map(|entry| match here.get(&entry.digest).and_then(|row| row.answer) {
        Some(Answer::Yes) => State::Yes,
        Some(Answer::No) => State::No,
        None => State::Undecided,
    }).collect();
    let noted = found.entries.iter().map(|entry| here.contains_key(&entry.digest)).collect();
    let before = here.values().any(|row| row.answer == Some(Answer::Yes));
    let last_was_no = |rows: &mut dyn Iterator<Item = &Row>| {
        rows.filter_map(|row| Some((row.at, row.answer? == Answer::No))).max().is_some_and(|(_, no)| no)
    };
    let kept_off = last_was_no(&mut here.values())
        || found.entries.iter().any(|entry| last_was_no(&mut here.values().filter(|row| row.kind == entry.kind.name() && row.name == entry.name)));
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
    View { found, states, before, unread: None, full_access: false, kept_off, noted }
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
        rows.push(Row::of(entry, &project, folder, Some(*answer), now));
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

/// Keeps what starts in `folder` unasked, for Permissions to list. No answer is kept with it.
pub(super) fn note(home: &Path, folder: &Path, view: &View, now: i64) -> io::Result<()> {
    let project = view.found.project.to_string_lossy().into_owned();
    let unasked: Vec<Row> = view.entries().filter(|(entry, state)| entry.asks && *state == State::Undecided)
        .map(|(entry, _)| Row::of(entry, &project, folder, None, now)).collect();
    let source = unasked.first().and_then(|row| row.source.clone());
    settings_store::change(home, PROJECT_STARTS, |kept| {
        // (What was noted here before and isn't there any more goes, so a file that keeps changing leaves one.)
        kept.retain(|_, row| !(row["answer"].is_null() && row["folder"] == *project && row["source"].as_str() == source.as_deref()));
        for row in &unasked {
            let name = name(&project, &row.digest);
            // (Answered in the meantime: that stands.)
            if kept.get(&name).is_none_or(|row| row["answer"].is_null()) {
                kept.insert(name, serde_json::to_value(row)?);
            }
        }
        prune(kept, now);
        Ok(())
    })
}

impl Row {
    fn of(entry: &Entry, project: &str, folder: &Path, answer: Option<Answer>, now: i64) -> Self {
        Self {
            folder: project.to_owned(),
            source: (folder != Path::new(project)).then(|| folder.to_string_lossy().into_owned()),
            digest: entry.digest.clone(),
            agents: entry.agents.clone(),
            kind: entry.kind.name().to_owned(),
            name: entry.name.clone(),
            answer,
            at: now,
            met: now,
        }
    }
}

fn name(project: &str, digest: &str) -> String {
    hex::encode(Sha256::digest(format!("{project}\0{digest}")))
}

fn prune(rows: &mut Map<String, Value>, now: i64) {
    let met = |row: &Value| row["met"].as_i64().unwrap_or_default();
    rows.retain(|_, row| now - met(row) < FORGOTTEN);
    // (An answer outlasts a note.)
    let mut all: Vec<_> = rows.iter().map(|(name, row)| (!row["answer"].is_null(), met(row), name.clone())).collect();
    all.sort();
    for (.., name) in all.iter().take(rows.len().saturating_sub(MOST)) {
        rows.remove(name);
    }
}
