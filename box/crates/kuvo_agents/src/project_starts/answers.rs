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
/// A yes that hasn't counted for this long is forgotten, and asked for again. A no stays for as long as
/// its folder is there.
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

/// A kept row as it counts, whatever else is in it. Rows are read one field at a time: one that's
/// damaged, or that a newer Kuvo wrote with more in it, can be a no.
struct Kept {
    /// None: which project it's for can't be told.
    folder: Option<String>,
    answer: Said,
    kind: Option<String>,
    name: Option<String>,
    at: i64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Said {
    Answer(Answer),
    /// Only noted (`note`).
    Nothing,
    Unreadable,
}

impl Said {
    fn of(row: &Value) -> Self {
        match row.get("answer") {
            None | Some(Value::Null) if row["folder"].is_string() => Self::Nothing,
            Some(answer) => serde_json::from_value(answer.clone()).map_or(Self::Unreadable, Self::Answer),
            None => Self::Unreadable,
        }
    }

    /// Whether it keeps things off: what can't be read may be a no.
    fn is_no(self) -> bool {
        matches!(self, Self::Answer(Answer::No) | Self::Unreadable)
    }
}

impl Kept {
    fn of(row: &Value) -> Self {
        let text = |key: &str| row[key].as_str().map(str::to_owned);
        let answer = Said::of(row);
        // (One that doesn't say when it was is the last word.)
        Self { folder: text("folder"), answer, kind: text("kind"), name: text("name"), at: row["at"].as_i64().unwrap_or(i64::MAX) }
    }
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
    /// Whether the person may have said no here without it being known any more: their answers are
    /// gone, or it can't be told whose they are. Until they answer, Full Access counts for nothing.
    pub doubt: bool,
    /// Each entry with a row here, answered or not.
    noted: Vec<bool>,
}

impl View {
    pub fn entries(&self) -> impl Iterator<Item = (&Entry, State)> {
        self.found.entries.iter().zip(self.states.iter().copied())
    }

    /// Whether what's in this state starts. (While the answers can't be read there may be a no.)
    pub fn counts(&self, state: State) -> bool {
        state == State::Yes || state == State::Undecided && self.unasked() && !self.kept_off && self.unread.is_none()
    }

    /// Whether what nobody was asked about may start.
    fn unasked(&self) -> bool {
        self.full_access && !self.doubt
    }

    /// Whether agents start without the project's own things: until all of it has a yes, or in Full
    /// Access once there's a no.
    pub fn held(&self) -> bool {
        self.entries().any(|(entry, state)| entry.asks && !self.counts(state))
    }

    /// Whether there's something the person is to say yes or no to. In Full Access they aren't asked,
    /// unless a no of theirs could be lost.
    pub fn asks(&self) -> bool {
        !self.unasked() && self.entries().any(|(entry, state)| entry.asks && state == State::Undecided)
    }

    /// Whether something starts here that nobody was asked about, and that isn't noted yet.
    pub(super) fn starts_unasked(&self) -> bool {
        self.unasked() && !self.held() && self.entries().zip(&self.noted).any(|((entry, state), noted)| entry.asks && state == State::Undecided && !noted)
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
    view_of(home, read(home, folder, person), now)
}

pub(super) fn view_of(home: &Path, found: Found, now: i64) -> View {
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
    let mut here: HashMap<&str, Kept> = HashMap::new();
    let mut elsewhere = Vec::new();
    let mut of_nobody_knows = false;
    let names: HashMap<String, &str> = found.entries.iter().map(|entry| (name(&project, &entry.digest), entry.digest.as_str())).collect();
    for (row_name, row) in rows.iter().filter(|(name, _)| *name != MARK) {
        let kept = Kept::of(row);
        // (By its name too: that has the project and the digest in it.)
        if names.contains_key(row_name) || kept.folder.as_ref() == Some(&project) {
            here.insert(row_name, kept);
        } else if kept.folder.is_none() {
            of_nobody_knows = true;
        } else if kept.answer.is_no() {
            elsewhere.push((kept, row["digest"].as_str().unwrap_or_default()));
        }
    }
    let row_of = |entry: &Entry| here.get(name(&project, &entry.digest).as_str());
    let states: Vec<State> = found.entries.iter().map(|entry| match row_of(entry).map(|row| row.answer) {
        Some(Said::Answer(Answer::Yes)) if !entry.untold => State::Yes,
        Some(Said::Answer(Answer::No) | Said::Unreadable) => State::No,
        Some(Said::Answer(Answer::Yes) | Said::Nothing) | None => State::Undecided,
    }).collect();
    let noted = found.entries.iter().map(|entry| row_of(entry).is_some()).collect();
    let before = here.values().any(|row| row.answer == Said::Answer(Answer::Yes));
    let last_was_no = |rows: &mut dyn Iterator<Item = &Kept>| {
        rows.filter(|row| row.answer != Said::Nothing).map(|row| (row.at, row.answer.is_no())).max().is_some_and(|(_, no)| no)
    };
    let of = |row: &Kept, entry: &Entry| row.kind.as_deref().is_none_or(|kind| kind == entry.kind.name()) && row.name.as_ref().is_none_or(|name| *name == entry.name);
    let kept_off = of_nobody_knows || last_was_no(&mut here.values())
        || found.entries.iter().any(|entry| last_was_no(&mut here.values().filter(|row| of(row, entry))));
    let answered = here.values().any(|row| row.answer != Said::Nothing);
    let doubt = !answered && (found.doubt || lost(home, &rows) || elsewhere.iter().any(|(row, digest)| may_be_here(&found, row, digest)));
    let met = |name: &str| rows.get(name).and_then(|row| row["met"].as_i64());
    let stale: Vec<_> = names.keys().filter(|name| met(name).is_some_and(|met| now - met > 30 * DAY)).cloned().collect();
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
    View { found, states, before, unread: None, full_access: false, kept_off, doubt, noted }
}

/// Whether a no to another folder's project could be meant for this one: it says so of exactly what's
/// here, it's of the checkout this is a worktree of, or its folder is gone and this has its name or
/// something of the same name, as one that was moved or renamed does.
fn may_be_here(found: &Found, no: &Kept, digest: &str) -> bool {
    let folder = no.folder.as_deref().map(Path::new).unwrap_or(Path::new(""));
    if found.entries.iter().any(|entry| entry.digest == digest) || found.checkout.as_deref() == Some(folder) {
        return true;
    }
    let named = || no.name.is_none() || no.kind.is_none()
        || found.entries.iter().any(|entry| no.kind.as_deref() == Some(entry.kind.name()) && no.name.as_ref() == Some(&entry.name));
    (folder.file_name() == found.project.file_name() || named()) && !folder.exists()
}

/// The row that says which answers these are, and the file beside the settings that says so too: it's
/// how a computer whose settings are gone knows that there were answers.
const MARK: &str = "answers";
const MARK_FILE: &str = "box/project-starts.json";

/// Whether answers were kept here that aren't there any more: the settings are gone, or were started over.
fn lost(home: &Path, rows: &Map<String, Value>) -> bool {
    let said = match std::fs::read(home.join(MARK_FILE)) {
        Ok(said) => serde_json::from_slice::<Value>(&said).ok().and_then(|said| said[MARK].as_str().map(str::to_owned)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return false,
        Err(_) => None,
    };
    match rows.get(MARK) {
        Some(mark) => said.is_some_and(|said| *mark != said),
        None => true,
    }
}

/// Writes the file for the answers `mark` says these are, where it doesn't say so already.
fn say_kept(home: &Path, mark: &str) {
    let file = home.join(MARK_FILE);
    let said = json!({"kuvo": 1, MARK: mark}).to_string().into_bytes();
    if std::fs::read(&file).is_ok_and(|there| there == said) {
        return;
    }
    if let Err(error) = kuvo_store::files::write_atomic(&file, &said) {
        eprintln!("Kuvo could not note that there are answers to what projects start: {error}");
    }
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
    let mark = settings_store::change(home, PROJECT_STARTS, |kept| {
        // (Where answers are lost already they stay so, for the other projects.)
        let mark = (!lost(home, kept)).then(|| kept.get(MARK).and_then(Value::as_str).map_or_else(|| uuid::Uuid::new_v4().to_string(), str::to_owned));
        if let Some(mark) = &mark {
            kept.insert(MARK.into(), mark.clone().into());
        }
        // (They've just seen all that's here: what of this project can't be read is answered with it.)
        kept.retain(|_, row| !(row["folder"] == *project && Said::of(row) == Said::Unreadable));
        for row in &rows {
            kept.insert(name(&project, &row.digest), serde_json::to_value(row)?);
        }
        prune(kept, now);
        Ok(mark)
    }).map_err(Refused::Unsaved)?;
    if let Some(mark) = mark {
        say_kept(home, &mark);
    }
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
        kept.retain(|_, row| !(Said::of(row) == Said::Nothing && row["folder"] == *project && row["source"].as_str() == source.as_deref()));
        for row in &unasked {
            let name = name(&project, &row.digest);
            // (Answered in the meantime: that stands.)
            if kept.get(&name).is_none_or(|row| Said::of(row) == Said::Nothing) {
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

pub(super) fn prune(rows: &mut Map<String, Value>, now: i64) {
    let met = |row: &Value| row["met"].as_i64().unwrap_or_default();
    let mut there: HashMap<String, bool> = HashMap::new();
    let mark = rows.remove(MARK);
    rows.retain(|_, row| {
        // (Forgotten, a no would become a start: what changed since asks nobody in Full Access.)
        let folder = row["folder"].as_str().filter(|_| Said::of(row).is_no());
        now - met(row) < FORGOTTEN || Said::of(row).is_no() && folder.is_none_or(|folder| *there.entry(folder.to_owned()).or_insert_with(|| Path::new(folder).exists()))
    });
    // (A no outlasts a yes, which outlasts a note.)
    let lasts = |row: &Value| match Said::of(row) {
        Said::Nothing => 0,
        Said::Answer(Answer::Yes) => 1,
        Said::Answer(Answer::No) | Said::Unreadable => 2,
    };
    let mut all: Vec<_> = rows.iter().map(|(name, row)| (lasts(row), met(row), name.clone())).collect();
    all.sort();
    for (.., name) in all.iter().take(rows.len().saturating_sub(MOST)) {
        rows.remove(name);
    }
    if let Some(mark) = mark {
        rows.insert(MARK.into(), mark);
    }
}
