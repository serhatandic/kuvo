//! What completed and active subagents the owning computer already lists: the one list both the
//! Activity card's Subagents row and the side panel's Subagents tab read (#5601), so they can't
//! disagree. One rule says which are at work, the same for every coding agent, and the session
//! list marks each subagent's row by it too (`atWork`, #5606), so the sidebar agrees
//! (`kuvo_store::background::subagent_at_work`):
//!
//! - one its agent keeps going in the background (`run/work/background.json`, held by the child's
//!   own handle, and no longer than background work counts: [`AT_WORK_LIMIT`]), or
//! - one whose own turn runs while what started it is at work (the conversation's own turn, or a
//!   subagent at work above it). A foreground subagent can't outlive its starter's turn, so one
//!   whose end was never seen stops counting when that turn ends.
//!
//! Commands a conversation or a subagent left running are never subagents: they're Processes.
use super::Listed;
use kuvo_agents::background::AT_WORK_LIMIT;
use kuvo_engine::ListedRow;
use kuvo_protocol::{display_words::{self, CountPiece}, section_lines::{self, SectionLine}};
use kuvo_protocol::routes::{
    get_kuvo_work_subagents_session as panel,
    get_kuvo_work_subagents_session_done as done_page,
    types::{
        GetKuvoWorkSubagentsSessionStatus200ActiveItem as Active,
        GetKuvoWorkSubagentsSessionStatus200DoneItem as Done,
        GetKuvoWorkSubagentsSessionStatus200DoneItemState as State,
        GetKuvoWorkSubagentsSessionStatus200Line as Line,
        GetKuvoWorkSubagentsSessionStatus200LineWordsItem as LinePiece,
        GetKuvoWorkSubagentsSessionStatus200WordsItem as Piece,
    },
};
use serde::Deserialize;
use serde_json::Value;
use std::{collections::HashSet, io, path::Path};

const DEPTH: usize = 3;
/// How many of those done are listed at once: the rest are read as they're scrolled to
/// (`kuvo/work/subagents/<session>/done`).
const DONE_PAGE: usize = 100;

/// The inventory fields the panel uses.
#[derive(Deserialize)]
struct Row {
    facts: Facts,
    #[serde(default)]
    work: Option<Work>,
    #[serde(default)]
    provider: Option<String>,
    /// Its own turn runs (`running` also says so of what it left running); none from a list an
    /// earlier Kuvo kept.
    #[serde(default)]
    turn: Option<bool>,
    #[serde(default, rename = "workSince")]
    work_since: Option<u64>,
}
#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct Facts {
    title: Option<String>,
    #[serde(default)]
    created: u64,
    #[serde(default)]
    updated: u64,
    asked: Option<u64>,
    /// Its own ask waits on you (`asked` is said on its top conversation alone).
    #[serde(default)]
    own_ask: bool,
    unread: Option<u64>,
    #[serde(default)]
    running: bool,
    /// At work only through its subagents, not itself.
    #[serde(default)]
    child_only: bool,
    #[serde(default)]
    away: bool,
    #[serde(default)]
    review_part: bool,
    #[serde(default)]
    subagents: Vec<String>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Work {
    idle: Option<u64>,
    outcome: Option<Outcome>,
    model: Option<Model>,
    ran_on: Option<String>,
    requested_model: Option<String>,
}
#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Outcome {
    Failed,
    Interrupted,
    Succeeded,
    #[serde(other)]
    Other,
}
#[derive(Deserialize)]
struct Model {
    #[serde(rename = "providerID")]
    provider: String,
    id: String,
}

/// As the list has it in memory: every subagent is looked at each time, so none is written out as
/// JSON for it.
impl From<ListedRow<'_>> for Row {
    fn from(row: ListedRow<'_>) -> Self {
        let at = |name: &str| row.fact(name).and_then(Value::as_u64);
        Self {
            facts: Facts {
                title: row.title().map(str::to_owned),
                created: row.created(),
                updated: row.updated(),
                asked: at("asked"),
                own_ask: row.flag("ownAsk"),
                unread: at("unread"),
                running: row.flag("running"),
                child_only: row.flag("childOnly"),
                away: row.flag("away"),
                review_part: row.flag("reviewPart"),
                subagents: row.fact("subagents").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect(),
            },
            work: row.work().and_then(|work| Work::deserialize(work).ok()),
            provider: row.provider().map(str::to_owned),
            turn: row.turn(),
            work_since: row.work_since(),
        }
    }
}

fn display_model(id: &str) -> String {
    let name = kuvo_services::usage::insights::display_model_name(id);
    let lower = id.to_lowercase();
    let claude = lower.match_indices("claude").any(|(at, _)| {
        (at == 0 || lower[..at].ends_with(['.', '/', '-']))
            && (at + 6 == lower.len() || lower[at + 6..].starts_with('-'))
    });
    if claude && !name.starts_with("Claude") {
        format!("Claude {name}")
    } else {
        name
    }
}
struct Models(Vec<(String, String, String)>);
impl Models {
    fn read(home: &Path) -> Self {
        let value: Value = std::fs::read(home.join("box/model-names.json"))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        Self(
            value["names"]
                .as_array()
                .into_iter()
                .flatten()
                .rev()
                .take(2000)
                .filter_map(|row| serde_json::from_value(row.clone()).ok())
                .collect(),
        )
    }
    fn shown(&self, work: Option<&Work>) -> Option<String> {
        let work = work?;
        if let Some(id) = work.ran_on.as_deref().filter(|id| !id.is_empty()) {
            return Some(display_model(id));
        }
        if let Some(id) = work.requested_model.as_deref().filter(|id| !id.is_empty()) {
            return Some(format!("{} (requested)", display_model(id)));
        }
        let model = work.model.as_ref()?;
        Some(
            self.0
                .iter()
                .find(|(p, m, _)| p == &model.provider && m == &model.id)
                .map(|(_, _, name)| name.clone())
                .unwrap_or_else(|| display_model(&model.id)),
        )
    }
}
impl Facts {
    fn title(&self) -> String {
        self.title
            .as_deref()
            .map(str::trim)
            .filter(|title| !title.is_empty())
            .unwrap_or("Subagent")
            .to_owned()
    }
}
impl Row {
    /// Its own turn runs. (A row an earlier Kuvo kept says only `running`, which counts what it
    /// left running and a subagent at work under it too: read so only until the row is listed
    /// again, which writes `turn`.)
    fn turn(&self) -> bool {
        self.turn
            .unwrap_or(self.facts.running && !self.facts.child_only)
    }
    fn provider(&self) -> Option<String> {
        let work = self.work.as_ref();
        let model = work.and_then(|w| w.model.as_ref());
        let provider = kuvo_engine::session_provider::resolve_session_provider(self.provider.as_deref(), None, None);
        provider.or_else(|| kuvo_engine::session_provider::work_provider(&serde_json::json!({
            "ranOn": work.and_then(|w| w.ran_on.as_deref()),
            "requestedModel": work.and_then(|w| w.requested_model.as_deref()),
            "model": model.map(|m| serde_json::json!({"providerID": m.provider, "id": m.id})),
        })))
    }
    fn idle(&self) -> Option<u64> {
        self.work
            .as_ref()
            .and_then(|work| work.idle)
            .or(self.facts.unread)
    }
    fn finished(&self) -> Option<State> {
        match self.work.as_ref().and_then(|work| work.outcome.as_ref()) {
            Some(Outcome::Failed) => Some(State::Failed),
            Some(Outcome::Interrupted) => Some(State::Stopped),
            Some(Outcome::Succeeded) => Some(State::Finished),
            _ if self.idle().is_some_and(|at| at != 0) => Some(State::Finished),
            _ => None,
        }
    }
}
impl Listed {
    /// `session`'s subagents, and when that list next changes by itself (a helper stops counting).
    pub(super) fn subagents(&self, file: &Path, session: &str) -> io::Result<(panel::Status200, Option<u64>)> {
        let list = self.sessions.catalog();
        let models = Models::read(self.bots.parent().unwrap_or(&self.bots));
        let now = super::now();
        let found = listed(|id| list.row(id).map(Row::from), &models, session, helpers(file), now, None);
        Ok(worded(found.panel, found.all_done, found.due, now))
    }

    /// Those of `session`'s subagents done before `before` (when it ended, and its id): the next of
    /// the list, and whether there are more after them.
    pub(super) fn subagents_done(&self, file: &Path, session: &str, before: Option<&(u64, String)>) -> done_page::Status200 {
        let list = self.sessions.catalog();
        let models = Models::read(self.bots.parent().unwrap_or(&self.bots));
        let now = super::now();
        let found = listed(|id| list.row(id).map(Row::from), &models, session, helpers(file), now, before);
        let (panel, _) = worded(found.panel, found.all_done, None, now);
        let done = panel.done.into_iter().filter_map(|row| serde_json::to_value(row).and_then(serde_json::from_value).ok()).collect();
        done_page::Status200 { done, more: found.more }
    }
}

impl Listed {
    /// Whether a subagent of `session` is at work by the one rule and not waiting on you (the
    /// Subagents tab's Active, without the names it shows), and when that changes by itself.
    pub(super) fn helping(&self, file: &Path, session: &str) -> (bool, Option<u64>) {
        let list = self.sessions.catalog();
        let found = listed(|id| list.row(id).map(Row::from), &Models(Vec::new()), session, helpers(file), super::now(), None);
        (found.panel.active.iter().any(|row| !row.asking), found.due)
    }
}

/// The subagents the agents here keep going in the background, each with the session that started
/// it: every session's, as one a subagent started is filed under that subagent.
fn helpers(file: &Path) -> Vec<(String, String, u64)> {
    super::kept(file)
        .into_values()
        .flat_map(|place| place.sessions)
        .flat_map(|(parent, work)| work.subagents.into_iter().map(move |helper| (parent.clone(), helper.id, helper.since)))
        .collect()
}

/// What a look at a conversation's subagents found.
struct Found {
    /// Every one at work, and a page of those done.
    panel: panel::Status200,
    /// How many are done, whatever the page has.
    all_done: usize,
    /// There are more done after the page.
    more: bool,
    /// When it next changes by itself (a helper listed stops counting).
    due: Option<u64>,
}

/// `session`'s subagents at work and done, from the list's rows (`listed`) and the helpers the
/// agents here keep going in the background (`helpers`: the session that started each, its id and
/// since when), at `now`. `before`: only those done before it (when it ended, and its id).
fn listed(
    listed: impl Fn(&str) -> Option<Row>,
    models: &Models,
    session: &str,
    helpers: Vec<(String, String, u64)>,
    now: u64,
    before: Option<&(u64, String)>,
) -> Found {
    // (A helper whose end was never seen stops counting when background work does.)
    let helpers: Vec<(String, String, u64)> = helpers
        .into_iter()
        .filter(|(_, _, since)| now.saturating_sub(*since) < AT_WORK_LIMIT)
        .collect();
    let mut due: Option<u64> = None;
    let mut active: Vec<Active> = Vec::new();
    // (When each ended, its id and how: its row is made only if it's on the page.)
    let mut done: Vec<(u64, String, State)> = Vec::new();
    let active_row = |id: &str, row: Option<&Row>, since: u64| Active {
        session: id.to_owned(),
        title: row.map_or_else(|| "Subagent".into(), |row| row.facts.title()),
        since: since.into(),
        since_words: None,
        since_short: None,
        asking: row.is_some_and(|row| row.facts.asked.is_some() || row.facts.own_ask),
        model: models.shown(row.and_then(|row| row.work.as_ref())),
        provider: row.and_then(Row::provider),
    };
    // Each level's rows, and whether each is at work: the conversation by its own turn.
    let mut seen: HashSet<String> = HashSet::from([session.to_owned()]);
    let mut above: Vec<(Row, bool)> = listed(session)
        .into_iter()
        .map(|root| {
            let at_work = root.turn();
            (root, at_work)
        })
        .collect();
    for _ in 0..DEPTH {
        if above.is_empty() {
            break;
        }
        let parents = std::mem::take(&mut above);
        for (id, parent_at_work) in parents
            .into_iter()
            .flat_map(|(parent, at_work)| parent.facts.subagents.into_iter().map(move |id| (id, at_work)))
        {
            let Some(row) = listed(&id) else {
                continue;
            };
            if !seen.insert(id.clone()) {
                continue;
            }
            let facts = &row.facts;
            let background = helpers.iter().find(|(_, helper, _)| *helper == id).map(|(_, _, since)| since);
            let at_work = kuvo_store::background::subagent_at_work(
                background.is_some(),
                row.turn(),
                parent_at_work,
                !facts.away && !facts.review_part && row.work.is_some(),
            );
            if let Some(since) = background {
                due = Some(due.map_or(since + AT_WORK_LIMIT, |due: u64| due.min(since + AT_WORK_LIMIT)));
                active.push(active_row(&id, Some(&row), *since));
            } else if at_work {
                let since = row.work_since.unwrap_or(facts.created);
                active.push(active_row(&id, Some(&row), since));
            } else if !(facts.away || facts.review_part || row.work.is_none())
                // (The inventory keeps children of retired review/engine sessions without work
                // fields: they are not subagent work.)
                && let Some(state) = row.finished()
            {
                done.push((row.idle().unwrap_or(facts.updated), id, state));
            }
            above.push((row, at_work));
        }
    }
    // (Its own helpers the list doesn't name under it yet.)
    for (_, id, since) in helpers.iter().filter(|(parent, _, _)| parent == session) {
        if seen.insert(id.clone()) {
            due = Some(due.map_or(since + AT_WORK_LIMIT, |due: u64| due.min(since + AT_WORK_LIMIT)));
            let row = listed(id);
            active.push(active_row(id, row.as_ref(), *since));
        }
    }
    active.sort_by(|a, b| {
        b.since
            .as_u64()
            .cmp(&a.since.as_u64())
            .then_with(|| b.session.cmp(&a.session))
    });
    let all_done = done.len();
    if let Some((ended, id)) = before {
        done.retain(|one| (one.0, one.1.as_str()) < (*ended, id.as_str()));
    }
    done.sort_unstable_by(|a, b| (b.0, &b.1).cmp(&(a.0, &a.1)));
    let more = done.len() > DONE_PAGE;
    done.truncate(DONE_PAGE);
    let done = done
        .into_iter()
        .filter_map(|(ended, session, state)| {
            let row = listed(&session)?;
            Some(Done {
                session,
                title: row.facts.title(),
                started: row.facts.created.into(),
                started_words: None,
                started_short: None,
                ended: ended.into(),
                ended_words: None,
                ended_short: None,
                state,
                model: models.shown(row.work.as_ref()),
                provider: row.provider(),
            })
        })
        .collect();
    Found { panel: panel::Status200 { active, done, words: None, row_words: None, line: None }, all_done, more, due }
}

fn pieces(pieces: Vec<CountPiece>) -> Option<Vec<Piece>> {
    Some(pieces.into_iter().map(|piece| Piece { text: piece.text, short: piece.short, attention: piece.attention.then_some(true), failed: piece.failed.then_some(true) }).collect())
}

fn line(line: SectionLine) -> Line {
    let words = line.words.into_iter().map(|piece| LinePiece {
        text: piece.text,
        short: piece.short,
        attention: piece.attention.then_some(true),
        failed: piece.failed.then_some(true),
    });
    Line { words: words.collect(), count: line.count.into(), mark: line.mark }
}

/// Only the client's read needs the words and their deadline; at-work decisions do not. `done`: how
/// many are, on the page or not.
fn worded(mut panel: panel::Status200, done: usize, mut due: Option<u64>, now: u64) -> (panel::Status200, Option<u64>) {
    let mut age = |at: &serde_json::Number| {
        let said = display_words::age(at.as_f64()?, now as f64)?;
        due = due.into_iter().chain(said.changes_at.and_then(|at| u64::try_from(at).ok())).min();
        Some(said)
    };
    let asking = panel.active.iter().filter(|row| row.asking).count();
    let working = panel.active.len() - asking;
    panel.words = pieces(display_words::at_work(working, asking));
    panel.row_words = pieces(display_words::subagents_row(working, asking, done));
    panel.line = Some(line(section_lines::subagents(working, asking, done)));
    for row in &mut panel.active {
        if let Some(said) = age(&row.since) {
            row.since_words = Some(said.words);
            row.since_short = Some(said.short);
        }
    }
    for row in &mut panel.done {
        if let Some(said) = age(&row.started) {
            row.started_words = Some(said.words);
            row.started_short = Some(said.short);
        }
        if let Some(said) = age(&row.ended) {
            row.ended_words = Some(said.words);
            row.ended_short = Some(said.short);
        }
    }
    (panel, due)
}

#[cfg(test)]
mod tests {
    //! The one list the Activity card's Subagents row and the side panel's Subagents tab both read
    //! (#5601: the card said "3 working" while the panel said "Active · 0"). The rule is the box's
    //! and the same for every coding agent, so each case runs for each.
    use super::*;
    use serde_json::json;
    use std::collections::BTreeMap;

    const NOW: u64 = 100 * AT_WORK_LIMIT;
    /// Each coding agent that reports subagents, by the provider its rows carry.
    const AGENTS: [&str; 6] = ["claude-code", "codex", "opencode", "cursor", "grok", "antigravity"];

    /// The first of `rows` listed, each as the list keeps it on disk.
    fn listed(row: impl Fn(&str) -> Option<Value>, models: &Models, session: &str, helpers: Vec<(String, String, u64)>, now: u64) -> (panel::Status200, Option<u64>) {
        let found = super::listed(|id| Row::deserialize(row(id)?).ok(), models, session, helpers, now, None);
        (found.panel, found.due)
    }

    /// A conversation's list: `ses_lead` and its subagents, each row as the list keeps it.
    struct List(BTreeMap<String, Value>);

    impl List {
        fn new(lead_turn: bool, children: &[&str]) -> Self {
            let mut rows = BTreeMap::new();
            rows.insert("ses_lead".to_owned(), json!({
                "facts": { "kind": "project", "directory": "/w", "created": 1, "updated": 2, "title": "Lead",
                    "running": lead_turn, "subagents": children },
                "seq": 1, "turn": lead_turn,
            }));
            Self(rows)
        }

        /// A subagent of `parent`: its own turn running or not, and how it ended, if it has.
        fn child(&mut self, provider: &str, id: &str, parent: &str, turn: bool, outcome: Option<&str>) -> &mut Self {
            let mut work = json!({ "model": { "providerID": provider, "id": "some-model" } });
            if let Some(outcome) = outcome {
                work["outcome"] = json!(outcome);
                work["idle"] = json!(NOW - 10);
            }
            self.0.insert(id.to_owned(), json!({
                "facts": { "kind": "subagent", "directory": "/w", "created": NOW - 1_000, "updated": NOW - 10,
                    "title": format!("Child {id}"), "parent": parent, "running": turn },
                "seq": 2, "work": work, "provider": provider, "turn": turn, "workSince": NOW - 500,
            }));
            self
        }

        fn fact(&mut self, id: &str, name: &str, value: Value) -> &mut Self {
            self.0.get_mut(id).unwrap()["facts"][name] = value;
            self
        }

        fn due(&self, helpers: &[(&str, u64)]) -> Option<u64> {
            listed(|id| self.0.get(id).cloned(), &Models(Vec::new()), "ses_lead", self.helpers(helpers), NOW).1
        }

        /// Each filed under the session that started it, as the agents file them.
        fn helpers(&self, helpers: &[(&str, u64)]) -> Vec<(String, String, u64)> {
            helpers.iter().map(|(id, since)| {
                let parent = self.0.get(*id).and_then(|row| row["facts"]["parent"].as_str()).unwrap_or("ses_lead");
                (parent.to_owned(), (*id).to_owned(), *since)
            }).collect()
        }

        fn read(&self, helpers: &[(&str, u64)]) -> (Vec<String>, Vec<String>) {
            let models = Models(Vec::new());
            let (list, _) = listed(|id| self.0.get(id).cloned(), &models, "ses_lead", self.helpers(helpers), NOW);
            (
                list.active.into_iter().map(|row| row.session).collect(),
                list.done.into_iter().map(|row| row.session).collect(),
            )
        }
    }

    fn ids(ids: &[&str]) -> Vec<String> {
        ids.iter().map(|id| (*id).to_owned()).collect()
    }

    /// A foreground subagent is at work while its turn runs under the lead's, and done once it
    /// ends; a background one while its agent keeps it going: one list, so the card's count and
    /// the panel's Active are the same rows.
    #[test]
    fn subagents_are_at_work_then_done_as_they_start_and_finish() {
        for agent in AGENTS {
            let mut list = List::new(true, &["ses_fg", "ses_bg"]);
            list.child(agent, "ses_fg", "ses_lead", true, None).child(agent, "ses_bg", "ses_lead", true, None);
            assert_eq!(list.read(&[("ses_bg", NOW - 100)]), (ids(&["ses_bg", "ses_fg"]), ids(&[])), "{agent}: both start");

            list.child(agent, "ses_fg", "ses_lead", false, Some("succeeded"));
            assert_eq!(list.read(&[("ses_bg", NOW - 100)]), (ids(&["ses_bg"]), ids(&["ses_fg"])), "{agent}: the foreground one ends");

            // The lead's turn ends; the background one goes on, then ends.
            *list.0.get_mut("ses_lead").unwrap() = List::new(false, &["ses_fg", "ses_bg"]).0.remove("ses_lead").unwrap();
            assert_eq!(list.read(&[("ses_bg", NOW - 100)]), (ids(&["ses_bg"]), ids(&["ses_fg"])), "{agent}: in the background past the turn");
            list.child(agent, "ses_bg", "ses_lead", false, Some("failed"));
            assert_eq!(list.read(&[]), (ids(&[]), ids(&["ses_fg", "ses_bg"])), "{agent}: both done");
        }
    }

    /// A command left running is never a subagent: a subagent at work only through what it left
    /// running (`running` without its own turn) isn't counted, and the lead's own commands add
    /// nothing (they're Processes).
    #[test]
    fn a_command_left_running_never_counts_as_a_subagent() {
        for agent in AGENTS {
            let mut list = List::new(true, &["ses_cmd"]);
            list.child(agent, "ses_cmd", "ses_lead", false, None).fact("ses_cmd", "running", json!(true));
            assert_eq!(list.read(&[]), (ids(&[]), ids(&[])), "{agent}");
            // (A list an earlier Kuvo kept says only `running`: at work only through its own
            // subagents, `childOnly`, isn't its own work either.)
            list.0.get_mut("ses_cmd").unwrap().as_object_mut().unwrap().remove("turn");
            list.fact("ses_cmd", "childOnly", json!(true));
            assert_eq!(list.read(&[]), (ids(&[]), ids(&[])), "{agent}: an earlier list");
        }
    }

    /// A subagent whose own ask waits on you is listed waiting on you (`ownAsk`: the list says
    /// `asked` on its top conversation alone), so it lights no Activity dot (#5606).
    #[test]
    fn a_subagent_asking_you_is_listed_waiting() {
        for agent in AGENTS {
            let mut list = List::new(true, &["ses_ask"]);
            list.child(agent, "ses_ask", "ses_lead", true, None).fact("ses_ask", "ownAsk", json!(true));
            let models = Models(Vec::new());
            let (read, _) = listed(|id| list.0.get(id).cloned(), &models, "ses_lead", Vec::new(), NOW);
            assert_eq!(read.active.iter().map(|row| (row.session.as_str(), row.asking)).collect::<Vec<_>>(), [("ses_ask", true)], "{agent}");
        }
    }

    /// The list says its own heading and row: how many wait on you and work, and how many are done
    /// (or, with none done, the heading's words); nothing where there are none.
    #[test]
    fn the_list_words_its_heading_and_its_row() {
        let words = |list: &List| {
            let (read, due) = listed(|id| list.0.get(id).cloned(), &Models(Vec::new()), "ses_lead", Vec::new(), NOW);
            let done = read.done.len();
            let (read, _) = worded(read, done, due, NOW);
            let said = serde_json::to_value(read).unwrap();
            (said["words"].clone(), said["rowWords"].clone())
        };
        let asking = json!({ "text": "1 waiting on you", "short": "1 waiting", "attention": true });
        assert_eq!(words(&List::new(true, &[])), (json!([]), json!([])), "none");

        let mut list = List::new(true, &["ses_a", "ses_b"]);
        list.child("codex", "ses_a", "ses_lead", true, None).child("codex", "ses_b", "ses_lead", true, None);
        assert_eq!(words(&list), (json!([{ "text": "2 at work" }]), json!([{ "text": "2 at work" }])), "at work, none done");

        list.fact("ses_b", "ownAsk", json!(true));
        let mixed = json!([asking, { "text": " · 1 at work" }]);
        assert_eq!(words(&list), (mixed.clone(), mixed), "one waiting on you, said first");

        list.child("codex", "ses_a", "ses_lead", false, Some("succeeded"));
        assert_eq!(words(&list), (json!([asking]), json!([{ "text": "1 done" }])), "one done");

        list.child("codex", "ses_b", "ses_lead", false, Some("failed"));
        assert_eq!(words(&list), (json!([]), json!([{ "text": "2 done" }])), "all done");
    }

    /// Every subagent is counted and can be reached, however many: a page of those done at once,
    /// each once, ones that ended together too.
    #[test]
    fn subagents_done_are_all_counted_and_all_reached_a_page_at_a_time() {
        for count in [0, 1, DONE_PAGE, 101, 2_345] {
            let ids: Vec<String> = (0..count).map(|at| format!("ses_{at:05}")).collect();
            let mut list = List::new(true, &ids.iter().map(String::as_str).chain(["ses_now"]).collect::<Vec<_>>());
            list.child("codex", "ses_now", "ses_lead", true, None);
            for (at, id) in ids.iter().enumerate() {
                list.child("codex", id, "ses_lead", false, Some("succeeded"));
                list.0.get_mut(id).unwrap()["work"]["idle"] = json!(1_000 + at / 2);
            }
            let (mut reached, mut before) = (Vec::new(), None);
            loop {
                let found = super::listed(|id| Row::deserialize(list.0.get(id).cloned()?).ok(), &Models(Vec::new()), "ses_lead", Vec::new(), NOW, before.as_ref());
                assert!(found.panel.done.len() <= DONE_PAGE);
                let (more, (panel, _)) = (found.more, worded(found.panel, found.all_done, None, NOW));
                let count_said = panel.line.as_ref().and_then(|line| line.count.as_u64());
                assert_eq!((count_said, panel.active.len()), (Some(count as u64 + 1), 1), "the number is of all of them");
                before = panel.done.last().map(|last| (last.ended.as_u64().unwrap(), last.session.clone()));
                reached.extend(panel.done.into_iter().map(|row| row.session));
                if !more { break; }
            }
            assert!(reached.iter().eq(ids.iter().rev()), "{count}");
        }
    }

    /// An end never seen doesn't leave a subagent at work for good: a foreground one stops
    /// counting when the lead's turn ends, a background one when background work stops counting.
    #[test]
    fn a_missed_end_stops_counting_when_the_turn_or_background_limit_ends() {
        for agent in AGENTS {
            let mut list = List::new(true, &["ses_lost"]);
            list.child(agent, "ses_lost", "ses_lead", true, None);
            assert_eq!(list.read(&[]), (ids(&["ses_lost"]), ids(&[])), "{agent}: at work under the lead's turn");
            *list.0.get_mut("ses_lead").unwrap() = List::new(false, &["ses_lost"]).0.remove("ses_lead").unwrap();
            assert_eq!(list.read(&[]), (ids(&[]), ids(&[])), "{agent}: the lead's turn ended");

            // A nested one counts only while the one above it is at work.
            let mut list = List::new(false, &["ses_bg"]);
            list.child(agent, "ses_bg", "ses_lead", false, None).fact("ses_bg", "subagents", json!(["ses_nested"]));
            list.child(agent, "ses_nested", "ses_bg", true, None);
            assert_eq!(list.read(&[("ses_bg", NOW - 100)]), (ids(&["ses_bg", "ses_nested"]), ids(&[])), "{agent}: under one at work");
            assert_eq!(list.read(&[]), (ids(&[]), ids(&[])), "{agent}: the one above ended");

            // A background helper whose end was never seen, past the background work limit; a list
            // followed is read again as it gets there.
            assert_eq!(list.read(&[("ses_bg", NOW - AT_WORK_LIMIT)]), (ids(&[]), ids(&[])), "{agent}: too long ago");
            assert_eq!(list.due(&[("ses_bg", NOW - 100)]), Some(NOW - 100 + AT_WORK_LIMIT), "{agent}: read again then");
        }
    }

    /// A subagent a subagent keeps going in the background is at work though the one that
    /// started it has ended (its agent files it under that one).
    #[test]
    fn a_background_subagent_of_a_subagent_that_ended_is_at_work() {
        for agent in AGENTS {
            let mut list = List::new(false, &["ses_a"]);
            list.child(agent, "ses_a", "ses_lead", false, Some("succeeded")).fact("ses_a", "subagents", json!(["ses_b"]));
            list.child(agent, "ses_b", "ses_a", true, None);
            // (As the agents keep `run/work/background.json`: under the subagent that started it.)
            let folder = tempfile::tempdir().unwrap();
            let file = folder.path().join("background.json");
            std::fs::write(&file, json!({ "bridge": { "sessions": { "ses_a": { "subagents": [{ "id": "ses_b", "since": NOW - 100 }] } } } }).to_string()).unwrap();
            let (read, _) = listed(|id| list.0.get(id).cloned(), &Models(Vec::new()), "ses_lead", helpers(&file), NOW);
            let read = (read.active.into_iter().map(|row| row.session).collect::<Vec<_>>(), read.done.into_iter().map(|row| row.session).collect::<Vec<_>>());
            assert_eq!(read, (ids(&["ses_b"]), ids(&["ses_a"])), "{agent}");
        }
    }
}
