//! Looking for new models: a person asks an agent for its models again and whether a newer version
//! of it is out, in one go (`kuvo/models/look`). What came of it is one line, the same for every
//! client. Kuvo never looks by itself: at rest the line says when the list was last read.

use std::{
    collections::{BTreeMap, HashMap},
    io,
    sync::{Arc, Mutex as Plain},
    time::Duration,
};

use futures_util::future::{BoxFuture, join_all};
use kuvo_store::now_ms_u64 as now_ms;
use serde::Serialize;
use serde_json::json;

use super::{AccountRows, lock, tell};
use crate::{
    accounts::{AgentKind, Provider},
    catalog::{Arrival, Arrivals},
    program_updates::{Maintenance, Newest, ProgramUpdate, UpdateResult},
    roster::Entry,
};

/// How long an agent has to list its models. (Codex and Antigravity start a program to.)
pub(crate) const ANSWER: Duration = Duration::from_secs(45);

/// The models an agent lists elsewhere than in its adapter: OpenCode's, which its server gives the
/// engine.
pub trait Elsewhere: Send + Sync {
    /// As last kept, without asking. None: never listed.
    fn kept(&self) -> BoxFuture<'_, Option<Listed>>;
    /// Asked now. An error is no answer.
    fn ask(&self) -> BoxFuture<'_, io::Result<Listed>>;
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Listed {
    /// Each model's provider, ID and name.
    pub models: Vec<(String, String, String)>,
    /// When its agent last said so (ms).
    pub at: Option<u64>,
}

impl Listed {
    pub(crate) fn compared(&self) -> Vec<(String, String)> {
        self.models.iter().map(|(provider, id, name)| (format!("{provider}/{id}"), name.clone())).collect()
    }
}

/// How a look at one account went.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Looked {
    pub started: u64,
    /// When it ended; none while it's under way.
    pub at: Option<u64>,
    /// Whether its agent listed its models.
    pub answered: bool,
    /// It followed an update to this version.
    pub updated_to: Option<String>,
}

/// Whether the newest version of a program is known: only a person's own check says so.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(tag = "state", rename_all = "lowercase")]
pub enum Check {
    Checking { at: u64 },
    Checked { at: u64 },
    /// Its installer or npm couldn't be asked.
    Failed { at: u64 },
}

impl Check {
    pub fn at(self) -> u64 {
        match self {
            Self::Checking { at } | Self::Checked { at } | Self::Failed { at } => at,
        }
    }
}

#[derive(Default)]
pub(crate) struct Looks {
    /// By provider.
    pub looked: Plain<HashMap<String, Looked>>,
    /// By program.
    pub checks: Plain<HashMap<String, Check>>,
    /// The programs a person updated: their agents are asked for their models once that's done.
    pub pressed: Plain<std::collections::HashSet<String>>,
    pub elsewhere: std::sync::OnceLock<Arc<dyn Elsewhere>>,
    pub elsewhere_new: Plain<Arrivals>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Tone {
    /// Nothing to act on.
    Quiet,
    Plain,
    Warning,
    /// Under way.
    Busy,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Action {
    /// `update`: each of `providers`' programs; `updateAll`: every program with a newer version;
    /// `getEarly`: each of `providers`' programs to its newest early version, this once; `look`:
    /// asks again.
    pub id: &'static str,
    pub label: &'static str,
    pub providers: Vec<String>,
}

/// A line's words. `{ago}` in them is how long ago `since` is, which the client counts.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Line {
    pub tone: Tone,
    pub title: String,
    /// The same in two or three words, where there's nothing to act on: for beside a refresh
    /// button.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub short: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub since: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub action: Option<Action>,
}

impl Line {
    fn new(tone: Tone, title: impl Into<String>) -> Self {
        Self { tone, title: title.into(), short: None, detail: None, since: None, action: None }
    }

    /// A look that brought nothing: `short` and when that was.
    fn nothing(short: &'static str, at: u64) -> Self {
        Self { short: Some(short), ..Self::new(Tone::Quiet, format!("{short}. Checked {{ago}}.")).since(at) }
    }

    fn detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = Some(detail.into());
        self
    }

    fn since(mut self, at: u64) -> Self {
        self.since = Some(at);
        self
    }
}

/// What a list's line says at rest, and what the last look or update said over it.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Lines {
    pub rest: Line,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub news: Option<Line>,
    /// When the news ended: a picker opened since shows its line at rest. None while it's under
    /// way, and for what still needs the person.
    #[serde(rename = "newsAt", skip_serializing_if = "Option::is_none")]
    pub news_at: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct New {
    #[serde(rename = "providerID")]
    pub provider: String,
    pub id: String,
    pub at: u64,
}

/// `kuvo/models/look`'s answer.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Look {
    pub at: u64,
    /// Each coding agent account's, by provider.
    pub agents: BTreeMap<String, Lines>,
    /// Any other provider's: OpenCode lists them. None where it isn't here.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub others: Option<Lines>,
    /// Every agent's together, for a list with more than one's models.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub all: Option<Lines>,
    pub new: Vec<New>,
}

/// All there is to say about one account's models and program.
#[derive(Clone, Debug, Default)]
pub(crate) struct Facts {
    pub kind: Option<AgentKind>,
    pub provider: String,
    pub looked: Option<Looked>,
    pub listed_at: Option<u64>,
    pub arrivals: Vec<Arrival>,
    /// It has a program of its own, with versions.
    pub program: bool,
    pub maintenance: Option<Maintenance>,
    pub check: Option<Check>,
    pub update: Option<ProgramUpdate>,
    pub can_update: bool,
    /// A turn of its runs now.
    pub working: bool,
}

impl Facts {
    fn name(&self) -> &'static str {
        self.kind.map_or("The agent", AgentKind::display_name)
    }

    fn updating(&self) -> bool {
        matches!(self.update, Some(ProgramUpdate::Updating { .. }))
            // (Updated, and asked what it brought: still the same wait for the person.)
            || self.asking() && self.looked.as_ref().is_some_and(|looked| looked.updated_to.is_some())
    }

    fn asking(&self) -> bool {
        self.looked.as_ref().is_some_and(|looked| looked.at.is_none())
    }

    fn failed(&self) -> Option<(&Option<String>, u64)> {
        match &self.update {
            Some(ProgramUpdate::Failed { reason, at, .. }) => Some((reason, *at)),
            _ => None,
        }
    }

    /// The last look, once it ended.
    fn ended(&self) -> Option<(&Looked, u64)> {
        let looked = self.looked.as_ref()?;
        Some((looked, looked.at?))
    }

    /// The names the last look brought, each once.
    fn brought(&self) -> Vec<&str> {
        let Some((looked, _)) = self.ended() else { return Vec::new() };
        let mut names: Vec<&str> = Vec::new();
        for one in self.arrivals.iter().filter(|one| one.at >= looked.started) {
            if !names.contains(&one.name.as_str()) {
                names.push(&one.name);
            }
        }
        names
    }

    /// The newer version it can be updated to.
    fn newer(&self) -> Option<&str> {
        let value = self.maintenance.as_ref().filter(|value| value.is_outdated() && self.can_update)?;
        value.latest.as_deref()
    }

    fn only_early(&self) -> Option<&str> {
        self.maintenance.as_ref()?.only_early()
    }

    fn update_action(&self, label: &'static str) -> Action {
        Action { id: "update", label, providers: vec![self.provider.clone()] }
    }

    fn look_action(&self) -> Action {
        look_again(vec![self.provider.clone()])
    }

    fn rest(&self) -> Line {
        match self.listed_at {
            Some(at) => Line::new(Tone::Quiet, "Checked {ago}").since(at),
            None => Line::new(Tone::Quiet, "Not checked yet"),
        }
    }

    pub fn lines(&self) -> Lines {
        let rest = self.rest();
        match self.news() {
            Some((news, news_at)) => Lines { rest, news: Some(news), news_at },
            None => Lines { rest, news: None, news_at: None },
        }
    }

    fn news(&self) -> Option<(Line, Option<u64>)> {
        let name = self.name();
        if self.updating() {
            let line = Line::new(Tone::Busy, format!("Updating {name}…")).detail("You can keep working");
            return Some((line, None));
        }
        if self.asking() {
            return Some((Line::new(Tone::Busy, format!("Asking {name}…")), None));
        }
        let ended = self.ended();
        if let Some((reason, at)) = self.failed()
            && ended.is_none_or(|(_, ended)| ended < at)
        {
            let mut line = Line::new(Tone::Warning, "Update didn’t finish");
            line.detail = Some(reason.clone().unwrap_or_else(|| format!("{name} stays as it was")));
            // (What didn't finish is what's still newer: an early version is taken by itself.)
            let id = if self.only_early().is_some() { "getEarly" } else { "update" };
            line.action = Some(Action { id, ..self.update_action("Try Again") });
            return Some((line, None));
        }
        let (looked, at) = ended?;
        Some((self.found(looked, at), Some(at)))
    }

    /// What the last look found. Only what was really asked is said: "Nothing new" takes both the
    /// models and the version.
    fn found(&self, looked: &Looked, at: u64) -> Line {
        let name = self.name();
        let newer = self.newer();
        let brought = self.brought();
        if !looked.answered {
            let title = match &looked.updated_to {
                Some(version) => format!("{name} is now {version}"),
                None => format!("Couldn’t ask {name}"),
            };
            let mut line = Line::new(Tone::Warning, title);
            line.action = Some(self.look_action());
            if looked.updated_to.is_some() {
                return line.detail("It didn’t list its models");
            }
            if let Some(newer) = newer {
                line.action = Some(self.update_action("Update"));
                return line.detail(format!("{newer} is out"));
            }
            return match self.listed_at {
                Some(listed) => line.detail("List from {ago}").since(listed),
                None => line,
            };
        }
        if !brought.is_empty() {
            let line = Line::new(Tone::Plain, new_words(&brought));
            return match newer {
                Some(newer) => {
                    let mut line = line.detail(format!("{name} {newer} is out too"));
                    line.action = Some(self.update_action("Update"));
                    line
                }
                None => line,
            };
        }
        if let Some(newer) = newer {
            let mut line = Line::new(Tone::Plain, format!("{name} {newer} is out"));
            line.action = Some(self.update_action("Update"));
            line.detail = if self.working {
                Some("Running turns finish first".into())
            } else {
                self.maintenance.as_ref().and_then(|value| value.installed.as_ref()).map(|installed| format!("You have {installed}"))
            };
            return line;
        }
        if let Some(version) = &looked.updated_to {
            return Line::new(Tone::Plain, format!("{name} is now {version}")).detail("No new models in it");
        }
        if let Some(early) = self.only_early() {
            let mut line = Line::new(Tone::Plain, format!("{name} {early}")).detail("Early version. Can have bugs.");
            line.action = Some(Action { id: "getEarly", ..self.update_action("Get It") });
            return line;
        }
        match self.version() {
            Version::Newest | Version::None => Line::nothing(NOTHING_NEW, at),
            Version::Unknown => Line::nothing(NO_NEW_MODELS, at),
            Version::Unasked => {
                let mut line = Line::new(Tone::Plain, NO_NEW_MODELS).detail(format!("Couldn’t check for a newer {name}"));
                line.action = Some(self.look_action());
                line
            }
        }
    }

    fn version(&self) -> Version {
        if !self.program {
            return Version::None;
        }
        match (&self.maintenance, self.check) {
            (Some(value), Some(Check::Checked { .. })) if value.latest.is_some() && value.installed.is_some() && !value.needs_update() => Version::Newest,
            (Some(_), Some(Check::Checked { .. })) => Version::Unknown,
            _ => Version::Unasked,
        }
    }
}

enum Version {
    /// It has no program of its own.
    None,
    Newest,
    /// Asked, and its installer doesn't say which is newest.
    Unknown,
    Unasked,
}

const NOTHING_NEW: &str = "Nothing new";
const NO_NEW_MODELS: &str = "No new models";

fn look_again(providers: Vec<String>) -> Action {
    Action { id: "look", label: "Try Again", providers }
}

fn new_words(names: &[&str]) -> String {
    match names {
        [one] => format!("{one} is new"),
        many => format!("{} new models", many.len()),
    }
}

fn names(facts: &[&Facts]) -> String {
    let mut names: Vec<&str> = Vec::new();
    for one in facts {
        if !names.contains(&one.name()) {
            names.push(one.name());
        }
    }
    names.join(", ")
}

fn several(facts: &[&Facts], one: impl Fn(&str) -> String, many: impl Fn(usize) -> String) -> String {
    let named = names(facts);
    match named.split(", ").count() {
        1 => one(&named),
        count => many(count),
    }
}

fn unanswered(silent: &[&Facts]) -> String {
    several(silent, |one| format!("Couldn’t ask {one}"), |count| format!("Couldn’t ask {count} agents"))
}

/// Every agent's together. None where there's no agent.
pub(crate) fn together(facts: &[Facts]) -> Option<Lines> {
    let [_, ..] = facts else { return None };
    if let [one] = facts {
        return Some(one.lines());
    }
    // (One that never listed has no time: the others' isn't its.)
    let rest = match facts.iter().map(|one| one.listed_at).collect::<Option<Vec<_>>>() {
        Some(at) => Line::new(Tone::Quiet, "Checked {ago}").since(at.into_iter().min().unwrap_or_default()),
        None => Line::new(Tone::Quiet, "Not all checked yet"),
    };
    let which = |keep: &dyn Fn(&Facts) -> bool| facts.iter().filter(|one| keep(one)).collect::<Vec<_>>();
    let said = |news: Line, news_at| Some(Lines { rest: rest.clone(), news: Some(news), news_at });
    let updating = which(&|one| one.updating());
    if !updating.is_empty() {
        let title = several(&updating, |one| format!("Updating {one}…"), |count| format!("Updating {count} agents…"));
        return said(Line::new(Tone::Busy, title).detail("You can keep working"), None);
    }
    let asking = which(&|one| one.asking());
    if !asking.is_empty() {
        let title = several(&asking, |one| format!("Asking {one}…"), |count| format!("Asking {count} agents…"));
        return said(Line::new(Tone::Busy, title), None);
    }
    let failed = which(&|one| one.news().is_some_and(|(line, at)| line.tone == Tone::Warning && at.is_none()));
    if let Some(first) = failed.first() {
        let mut line = Line::new(Tone::Warning, several(&failed, |one| format!("{one}’s update didn’t finish"), |count| format!("{count} updates didn’t finish")));
        line.detail = match first.failed() {
            Some((Some(reason), _)) if names(&failed) == first.name() => Some(reason.clone()),
            _ => Some(names(&failed)),
        };
        line.action = Some(Action { id: "update", label: "Try Again", providers: one_each(&failed) });
        return said(line, None);
    }
    let looked = which(&|one| one.ended().is_some());
    let Some(at) = looked.iter().filter_map(|one| Some(one.ended()?.1)).max() else {
        return Some(Lines { rest, news: None, news_at: None });
    };
    // One agent asked on its own says it as in its own list.
    if let [one] = looked[..] {
        return said(one.news()?.0, Some(at));
    }
    let mut brought: Vec<&str> = Vec::new();
    for name in looked.iter().flat_map(|one| one.brought()) {
        if !brought.contains(&name) {
            brought.push(name);
        }
    }
    let newer: Vec<_> = looked.iter().copied().filter(|one| one.newer().is_some()).collect();
    let silent: Vec<_> = looked.iter().copied().filter(|one| one.ended().is_some_and(|(looked, _)| !looked.answered)).collect();
    let update = (!newer.is_empty()).then(|| match one_each(&newer) {
        one if one.len() == 1 => Action { id: "update", label: "Update", providers: one },
        many => Action { id: "updateAll", label: "Update All", providers: many },
    });
    let mut line = if !brought.is_empty() {
        let line = Line::new(Tone::Plain, new_words(&brought));
        if !newer.is_empty() {
            line.detail(several(&newer, |one| format!("{one} has an update"), |count| format!("{count} agents have updates")))
        } else if !silent.is_empty() {
            line.detail(unanswered(&silent))
        } else {
            line
        }
    } else if let [one] = newer[..] {
        one.found(one.ended()?.0, at)
    } else if !newer.is_empty() {
        let title = several(&newer, |one| format!("{one} has an update"), |count| format!("{count} agents have updates"));
        Line::new(Tone::Plain, title).detail(names(&newer))
    } else if !silent.is_empty() {
        let mut line = Line::new(Tone::Warning, unanswered(&silent));
        line.detail = if names(&silent).contains(", ") {
            Some(names(&silent))
        } else {
            (silent.len() < looked.len()).then(|| "No new models from the others".into())
        };
        line.action = Some(look_again(silent.iter().map(|one| one.provider.clone()).collect()));
        line
    } else {
        let unasked: Vec<_> = looked.iter().copied().filter(|one| matches!(one.version(), Version::Unasked)).collect();
        if unasked.is_empty() {
            let known = looked.iter().all(|one| !matches!(one.version(), Version::Unknown));
            Line::nothing(if known { NOTHING_NEW } else { NO_NEW_MODELS }, at)
        } else {
            let mut line = Line::new(Tone::Plain, NO_NEW_MODELS).detail(several(&unasked, |one| format!("Couldn’t check for a newer {one}"), |count| format!("Couldn’t check {count} agents for updates")));
            line.action = Some(look_again(unasked.iter().map(|one| one.provider.clone()).collect()));
            line
        }
    };
    line.action = update.or(line.action);
    said(line, Some(at))
}

/// One account for each program: an update is its program's.
fn one_each(facts: &[&Facts]) -> Vec<String> {
    let mut kinds = Vec::new();
    facts
        .iter()
        .filter(|one| {
            let first = !kinds.contains(&one.kind);
            kinds.push(one.kind);
            first
        })
        .map(|one| one.provider.clone())
        .collect()
}

impl AccountRows {
    /// Where OpenCode's models are listed (the engine).
    pub fn use_elsewhere(&self, elsewhere: Arc<dyn Elsewhere>) {
        let _ = self.0.looks.elsewhere.set(elsewhere);
    }

    /// The accounts a list of `provider`'s models is from (none: every agent's). A provider that
    /// isn't a coding agent's is OpenCode's.
    fn looked_at(&self, provider: Option<&str>) -> Vec<Entry> {
        let roster = self.0.agents.roster();
        let removed = self.0.agents.removed();
        let wanted = provider.map(|id| Provider::parse(id).filter(|one| one.kind != AgentKind::OpenCode));
        let kept = roster.all().iter().filter(|entry| !removed.has(entry.account.kind) && !entry.account.pending_sign_in);
        kept.filter(|entry| match &wanted {
            None => true,
            Some(Some(one)) => &entry.account.provider() == one,
            Some(None) => entry.account.kind == AgentKind::OpenCode,
        })
        .cloned()
        .collect()
    }

    /// Asks the agent of `provider` (none: every agent signed in here) for its models and whether
    /// a newer version is out: started, not waited for. `model.updated` says it ended.
    pub async fn look_again(&self, provider: Option<&str>) {
        let mut by_program: Vec<(AgentKind, Vec<Entry>)> = Vec::new();
        for entry in self.looked_at(provider) {
            if !entry.status(false).await.is_ok_and(|status| status.installed && status.signed_in) {
                continue;
            }
            match by_program.iter_mut().find(|(kind, _)| *kind == entry.account.kind) {
                Some((_, entries)) => entries.push(entry),
                None => by_program.push((entry.account.kind, vec![entry])),
            }
        }
        for (_, entries) in by_program {
            self.ask(entries, None);
        }
    }

    /// One program's accounts asked, each once at a time.
    fn ask(&self, entries: Vec<Entry>, updated_to: Option<String>) {
        let started = now_ms();
        let entries: Vec<Entry> = {
            let mut looked = lock(&self.0.looks.looked);
            entries
                .into_iter()
                .filter(|entry| {
                    let provider = entry.account.provider().to_string();
                    let under_way = looked.get(&provider).is_some_and(|one| one.at.is_none());
                    if !under_way {
                        looked.insert(provider, Looked { started, at: None, answered: false, updated_to: updated_to.clone() });
                    }
                    !under_way
                })
                .collect()
        };
        let Some(first) = entries.first().cloned() else { return };
        let rows = self.clone();
        tokio::spawn(async move {
            let models = join_all(entries.iter().map(|entry| async {
                let answer = tokio::time::timeout(ANSWER, rows.ask_one(entry)).await;
                match answer {
                    Ok(Ok(())) => true,
                    Ok(Err(error)) => {
                        eprintln!("{} didn't list its models: {error}", entry.account.provider());
                        false
                    }
                    Err(_) => {
                        eprintln!("{} didn't list its models in time.", entry.account.provider());
                        false
                    }
                }
            }));
            // After an update, the version it left is noted before the look ends: until then the
            // line would still offer the version that's just been installed.
            let version = async {
                if updated_to.is_none() {
                    rows.check(&first).await;
                } else {
                    rows.read_program(&first, Newest::Kept, true).await;
                }
            };
            let (answered, ()) = tokio::join!(models, version);
            {
                let mut looked = lock(&rows.0.looks.looked);
                for (entry, answered) in entries.iter().zip(answered) {
                    if let Some(one) = looked.get_mut(&entry.account.provider().to_string()) {
                        one.answered = answered;
                        one.at = Some(now_ms());
                    }
                }
            }
            rows.feed().emit("model.updated", json!({ "program": first.account.kind.name() }));
        });
    }

    async fn ask_one(&self, entry: &Entry) -> io::Result<()> {
        if entry.account.kind != AgentKind::OpenCode {
            return entry.ask().await.map(drop);
        }
        let Some(elsewhere) = self.0.looks.elsewhere.get() else {
            return Err(io::ErrorKind::Unsupported.into());
        };
        // (What's kept is what the answer is compared with.)
        if let Some(kept) = elsewhere.kept().await {
            lock(&self.0.looks.elsewhere_new).compare(kept.compared());
        }
        let listed = elsewhere.ask().await?;
        lock(&self.0.looks.elsewhere_new).compare(listed.compared());
        Ok(())
    }

    /// Asks `provider`'s installer (none: every agent's) for its newest version: started, not
    /// waited for. `integration.updated` says it started and ended.
    pub fn check_again(&self, provider: Option<&str>) {
        let mut seen = Vec::new();
        for entry in self.looked_at(provider) {
            if !seen.contains(&entry.account.kind) && entry.agent.program().is_some() {
                seen.push(entry.account.kind);
                // (Before it's answered: whoever asked reads the rows next.)
                lock(&self.0.looks.checks).insert(entry.account.kind.name().into(), Check::Checking { at: now_ms() });
                let rows = self.clone();
                tokio::spawn(async move { rows.check(&entry).await });
            }
        }
    }

    /// One program's newest version, asked now: whether it could be is kept for its row.
    async fn check(&self, entry: &Entry) {
        if entry.agent.program().is_none() {
            return;
        }
        let program = entry.account.kind.name();
        let kept = |check| lock(&self.0.looks.checks).insert(program.to_owned(), check);
        kept(Check::Checking { at: now_ms() });
        tell(self.feed(), &self.0.agents, program);
        let read = self.read_program(entry, Newest::Asked, false).await;
        let at = now_ms();
        kept(match read {
            Some((value, _)) if !value.unconfirmed => Check::Checked { at },
            _ => Check::Failed { at },
        });
        tell(self.feed(), &self.0.agents, program);
    }

    /// How the last check of `program`'s newest version went, while that's news.
    pub(super) fn checked(&self, program: &str) -> Option<Check> {
        let check = lock(&self.0.looks.checks).get(program).copied()?;
        let fresh = matches!(check, Check::Checking { .. }) || now_ms().saturating_sub(check.at()) < crate::program_updates::NEWS_KEPT;
        fresh.then_some(check)
    }

    /// A person updated `program`.
    pub(super) fn pressed(&self, program: &str) {
        lock(&self.0.looks.pressed).insert(program.to_owned());
    }

    /// An update ended. One a person asked for goes on: its agent is asked what the new version
    /// brought, before anyone's told the update is over.
    pub(super) fn look_after_update(&self, program: &str, result: &UpdateResult) {
        if !lock(&self.0.looks.pressed).remove(program) || !result.updated {
            return;
        }
        let entries: Vec<Entry> = self
            .looked_at(None)
            .into_iter()
            .filter(|entry| entry.account.kind.name() == program)
            .collect();
        self.ask(entries, Some(result.version.clone().unwrap_or_default()).filter(|version| !version.is_empty()));
    }

    /// How every list's line stands. Nothing's asked. `working`: the agents with a turn under way.
    pub async fn look(&self, working: &[String]) -> Look {
        let entries = self.looked_at(None);
        let read = join_all(entries.iter().map(|entry| self.facts(entry, working))).await;
        let (facts, new): (Vec<_>, Vec<_>) = read.into_iter().flatten().unzip();
        let others = facts.iter().find(|one| one.kind == Some(AgentKind::OpenCode)).map(Facts::lines);
        Look {
            all: together(&facts),
            others,
            agents: facts
                .iter()
                .filter(|one| one.kind != Some(AgentKind::OpenCode))
                .map(|one| (one.provider.clone(), one.lines()))
                .collect(),
            new: new.into_iter().flatten().collect(),
            at: now_ms(),
        }
    }

    /// None for an account with no models to look for: not signed in, or OpenCode where it never
    /// listed any and wasn't asked.
    async fn facts(&self, entry: &Entry, working: &[String]) -> Option<(Facts, Vec<New>)> {
        let kind = entry.account.kind;
        let provider = entry.account.provider().to_string();
        let program = kind.name();
        // Read as one, as an update's end is told: its look has started once the update is over,
        // never neither. The look comes first: what it found is there before it ends.
        let (looked, maintenance, check, update) = self.0.updates.with_running(program, |_| {
            let looked = lock(&self.0.looks.looked).get(&provider).cloned();
            let maintenance = lock(&self.0.maintained).get(program).cloned();
            let update = self.0.updates.update_of(program, maintenance.as_ref().and_then(|value| value.installed.as_deref()));
            let check = lock(&self.0.looks.checks).get(program).copied();
            (looked, maintenance, check, update)
        });
        let (listed_at, arrivals, new) = if kind == AgentKind::OpenCode {
            entry.agent.program()?;
            let kept = match self.0.looks.elsewhere.get() {
                Some(elsewhere) => elsewhere.kept().await,
                None => None,
            };
            if kept.is_none() && looked.is_none() {
                return None;
            }
            let arrivals = {
                let mut arrivals = lock(&self.0.looks.elsewhere_new);
                if let Some(kept) = &kept {
                    arrivals.compare(kept.compared());
                }
                arrivals.new().to_vec()
            };
            let new = arrivals.iter().filter_map(|one| {
                let (provider, id) = one.id.split_once('/')?;
                Some(New { provider: provider.into(), id: id.into(), at: one.at })
            });
            (kept.and_then(|kept| kept.at), arrivals.clone(), new.collect())
        } else {
            let catalog = entry.catalog(false).await;
            if !catalog.status.is_ok_and(|status| status.installed && status.signed_in) {
                return None;
            }
            let arrivals = entry.arrivals().await;
            let new = arrivals.iter().map(|one| New { provider: provider.clone(), id: one.id.clone(), at: one.at }).collect();
            (catalog.models.and_then(|models| models.listed_at), arrivals, new)
        };
        let facts = Facts {
            kind: Some(kind),
            looked,
            listed_at,
            arrivals,
            program: entry.agent.program().is_some(),
            can_update: maintenance.as_ref().is_some_and(|value| self.0.updates.can_update(program, value)),
            update,
            check,
            maintenance,
            working: working.iter().any(|one| one == program),
            provider,
        };
        Some((facts, new))
    }
}

#[cfg(test)]
mod tests;
