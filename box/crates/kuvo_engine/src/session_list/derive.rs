//! The list kept from what changed (#5263). Each conversation's own facts are made again only when
//! its header, its run, what it left running or its activity changed, or what files every
//! conversation (the projects, the worktree records) changed. What one conversation adds to others
//! (a running subagent's parent at work, its subagents, the asks under it) is worked out from the
//! typed rows, and only the rows it changes are made again. With 2,000 conversations, each header
//! written made all of them again from JSON, and compared every one.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    path::{Path, PathBuf},
    sync::Arc,
};

use serde_json::{Map, Value, json};

use super::{Facts, Filing, Kind, Project, engine_facts::EngineFacts, facts};
use crate::{Engine, sessions::Session};
use kuvo_store::background::AtWork;

/// A coding agent's conversation as the list reads it: its typed header, shared for as long as
/// the header is the same one, and whether its turn runs.
#[derive(Clone)]
pub(super) struct Row {
    pub(super) session: Arc<Session>,
    pub(super) running: bool,
}

impl PartialEq for Row {
    fn eq(&self, other: &Self) -> bool {
        self.running == other.running
            && (Arc::ptr_eq(&self.session, &other.session) || self.session == other.session)
    }
}

/// The coding agents' headers as last typed. A listing comes in the order of its ids, so each row
/// is first matched with the row in its place last time: the same header there (the same `Arc`)
/// is a pointer's compare, and only a header written again is typed again. Only when rows came or
/// went are they matched by id (#5263).
#[derive(Default)]
pub(super) struct Typed {
    last: Vec<Typing>,
    rows: Arc<Vec<Row>>,
}

#[derive(Clone)]
struct Typing {
    header: Arc<Map<String, Value>>,
    session: Arc<Session>,
    running: bool,
}

impl Typing {
    fn id(&self) -> &str {
        &self.session.id
    }
}

fn type_header(header: &Arc<Map<String, Value>>, running: bool) -> Option<Typing> {
    let session = Session::from_header(Arc::clone(header)).ok()?;
    Some(Typing { header: Arc::clone(header), session: Arc::new(session), running })
}

impl Typed {
    /// The coding agents' conversations by id, or `None` when they can't be read.
    pub(super) async fn read(&mut self, engine: &Engine) -> Option<Arc<Vec<Row>>> {
        let source = engine.agent_sessions.get()?;
        let listed = source.listing().await.ok()?;
        Some(self.update(&listed))
    }

    fn update(&mut self, listed: &[crate::agent_sessions::AgentListedRow]) -> Arc<Vec<Row>> {
        if self.last.len() == listed.len() && self.last.iter().zip(listed).all(|(last, row)| {
            Arc::ptr_eq(&last.header, &row.header) && last.running == row.running
        }) {
            return Arc::clone(&self.rows);
        }
        let mut typed = Vec::with_capacity(listed.len());
        let mut by_id: Option<HashMap<&str, &Typing>> = None;
        for row in listed {
            let id = || row.header.get("id").and_then(Value::as_str);
            // (In the place it had among those typed: one that couldn't be is in neither.)
            let same = self.last.get(typed.len()).filter(|last| {
                Arc::ptr_eq(&last.header, &row.header) || id() == Some(last.id())
            });
            let found = match same {
                Some(last) => Some(last),
                // (Rows came or went before it: matched by id.)
                None => {
                    let Some(id) = id() else { continue };
                    by_id
                        .get_or_insert_with(|| self.last.iter().map(|last| (last.id(), last)).collect())
                        .get(id)
                        .copied()
                }
            };
            let typing = match found {
                Some(last)
                    if Arc::ptr_eq(&last.header, &row.header) || *last.header == *row.header =>
                {
                    Typing { header: Arc::clone(&row.header), session: Arc::clone(&last.session), running: row.running }
                }
                _ => {
                    let Some(typing) = type_header(&row.header, row.running) else { continue };
                    typing
                }
            };
            typed.push(typing);
        }
        drop(by_id);
        let mut rows: Vec<Row> = typed
            .iter()
            .map(|typing| Row { session: Arc::clone(&typing.session), running: typing.running })
            .collect();
        self.last = typed;
        if !rows.is_sorted_by(|left, right| left.session.id <= right.session.id) {
            rows.sort_unstable_by(|left, right| left.session.id.cmp(&right.session.id));
        }
        self.rows = Arc::new(rows);
        Arc::clone(&self.rows)
    }
}

/// What every conversation's own facts are read with: when it changes, all are made again.
#[derive(PartialEq)]
struct Filed {
    bot_sessions: Arc<BTreeMap<String, String>>,
    projects: Vec<Project>,
    worktrees: BTreeMap<String, String>,
    engine: (BTreeMap<PathBuf, PathBuf>, BTreeMap<PathBuf, PathBuf>),
}

/// A conversation's own facts, and what they were made from.
struct Base {
    row: Row,
    left_running: Option<AtWork>,
    activity: Option<u64>,
    stall: Option<Value>,
    facts: Facts,
    /// The last measure that saw it.
    seen: u64,
}

/// What other conversations add to one's own facts.
#[derive(Clone, Default, PartialEq)]
struct Decor {
    /// A subagent under it runs.
    running: bool,
    subagents: Option<Vec<String>>,
    helper_note: Option<String>,
    asked: Option<u64>,
    unread_ask: bool,
    quiet_child: bool,
    /// What it asks for first is your OK, not an answer.
    asks_ok: bool,
    child_ask: bool,
    own_ask: bool,
    ask_for_bot: bool,
    asking_message: Option<String>,
    /// Its direct ask is still to be told to its starter, before the news has an ID.
    waiting_for_ask_news: bool,
    /// A subagent's: whether it's at work, by the box's one rule (#5606).
    at_work: Option<bool>,
}

impl Decor {
    fn apply(&self, facts: &mut Facts) {
        if self.running {
            facts.extra.insert("running".into(), json!(true));
        }
        if let Some(subagents) = &self.subagents {
            facts.extra.insert("subagents".into(), json!(subagents));
        }
        if let Some(note) = &self.helper_note {
            if let Some(messages) = facts.extra.get_mut("messages") {
                messages["note"] = json!(note);
            }
        }
        if self.quiet_child {
            facts.extra.remove("unread");
        }
        if let Some(at) = self.asked {
            facts.extra.insert("asked".into(), json!(at));
            if self.unread_ask {
                facts.extra.insert("unread".into(), json!(at));
            }
        }
        if self.asks_ok {
            facts.extra.insert("asksOk".into(), json!(true));
        }
        if self.child_ask {
            facts.extra.insert("childAsk".into(), json!(true));
        }
        if self.own_ask {
            facts.extra.insert("ownAsk".into(), json!(true));
        }
        if let Some(at_work) = self.at_work {
            facts.extra.insert("atWork".into(), json!(at_work));
        }
        facts.ask_for_bot = self.ask_for_bot && self.asked.is_none() && !self.own_ask;
        facts.asking_message.clone_from(&self.asking_message);
        facts.waiting_for_ask_news = self.waiting_for_ask_news;
    }
}

/// What one measure found: the rows to change (`None`: gone), and whether every row was made again.
pub(super) struct Measured {
    pub(super) rows: Vec<(String, Option<Facts>)>,
    pub(super) all: bool,
    pub(super) needs_you: Vec<Value>,
}

/// What the last measure was made from, beside its rows.
struct Inputs {
    rows: Arc<Vec<Row>>,
    background: HashMap<String, AtWork>,
    kept_subagents: HashSet<String>,
    stalls: BTreeMap<String, Value>,
    databases: Arc<super::engine_facts::Databases>,
}

/// The list's own record of how each row was made.
#[derive(Default)]
pub(super) struct Derive {
    filed: Option<Filed>,
    last: Option<Inputs>,
    base: BTreeMap<String, Base>,
    decor: BTreeMap<String, Decor>,
    generation: u64,
    /// The projects listed with no conversation in them (`projects.json`), as last read in full.
    listed: BTreeSet<String>,
    /// The rows others add to or that add to others (`decorate`): subagents, and the helpers
    /// whose messages go by their lead. Only those are looked at for what they add, not every
    /// row (#5346).
    related: BTreeSet<String>,
    /// Each project's rows, and the project each row is in: a project's row is made from its own
    /// rows, not by looking at every row for them (#5346).
    by_project: BTreeMap<String, BTreeSet<String>>,
    project_of: HashMap<String, String>,
    /// The rows with a bot, and those archived: what bots' work and the archived groups are made
    /// from (#5346).
    pub(super) with_bot: BTreeSet<String>,
    pub(super) archived: BTreeSet<String>,
}

/// Whether a row's own facts make it add to others, or others to it (`decorate`).
fn related(facts: &Facts) -> bool {
    facts.kind == Kind::Subagent || facts.extra.get("messages").is_some_and(|messages| messages["via"] == "none")
}

impl Derive {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn measure(
        &mut self,
        rows: &Arc<Vec<Row>>,
        home: &Path,
        projects: &[Project],
        worktrees: &BTreeMap<String, String>,
        bot_sessions: &Arc<BTreeMap<String, String>>,
        engine: &EngineFacts,
        asks: &crate::asks::Book,
        bot_starter: &dyn Fn(&str) -> bool,
    ) -> Measured {
        let filed = Filed {
            bot_sessions: Arc::clone(bot_sessions),
            projects: projects.to_vec(),
            worktrees: worktrees.clone(),
            engine: engine.filing(),
        };
        let all = self.filed.as_ref() != Some(&filed);
        self.filed = Some(filed);
        self.generation += 1;
        let generation = self.generation;
        let filing = Filing::new(projects, worktrees, bot_sessions, engine);
        if all {
            self.listed = projects
                .iter()
                .filter(|project| !project.removed && filing.known(&project.directory).is_none())
                .map(|project| project.directory.clone())
                .collect();
        }
        let kept = kuvo_store::background::Kept::read(&home.join("run"));
        let now = crate::disk::now();
        let (background, kept_subagents) = (kept.at_work(now), kept.subagents(now));
        let stalls: BTreeMap<String, Value> = kuvo_store::files::text_of(&home.join("run/work/stalls.json"))
            .and_then(|text| serde_json::from_str::<Value>(&text).ok())
            .and_then(|value| value.as_object().cloned())
            .map(|object| object.into_iter().collect())
            .unwrap_or_default();
        let mut dirty = BTreeSet::new();
        // (The rows in the same places as last time, what they left running and their activity
        // the same: only those whose header or run changed are looked at.)
        let changed = self.last.as_ref().filter(|last| {
            !all
                && last.rows.len() == rows.len()
                && last.background == background
                && last.stalls == stalls
                && Arc::ptr_eq(&last.databases, &engine.databases)
        });
        let changed = changed.and_then(|last| {
            let mut changed = Vec::new();
            for (row, was) in rows.iter().zip(last.rows.iter()) {
                if Arc::ptr_eq(&row.session, &was.session) && row.running == was.running {
                    continue;
                }
                if row.session.id != was.session.id {
                    return None;
                }
                changed.push(row);
            }
            Some(changed)
        });
        let (looked, every) = match changed {
            Some(changed) => (changed, false),
            None => (rows.iter().collect(), true),
        };
        for row in looked {
            let id = &row.session.id;
            let left_running = background.get(id).copied();
            let activity = engine.activity(id);
            let stall = stalls.get(id).cloned();
            if let Some(base) = self.base.get_mut(id) {
                base.seen = generation;
                if !all
                    && base.row == *row
                    && base.left_running == left_running
                    && base.activity == activity
                    && base.stall == stall
                {
                    continue;
                }
                let mut made = facts(&row.session, home, &filing, row.running, left_running);
                if let Some(stall) = &stall {
                    made.extra.insert("stalled".into(), stall.clone());
                }
                base.row = row.clone();
                base.left_running = left_running;
                base.activity = activity;
                base.stall = stall;
                if base.facts != made {
                    base.facts = made;
                    dirty.insert(id.clone());
                }
                continue;
            }
            let mut made = facts(&row.session, home, &filing, row.running, left_running);
            if let Some(stall) = &stall {
                made.extra.insert("stalled".into(), stall.clone());
            }
            self.base.insert(
                id.clone(),
                Base { row: row.clone(), left_running, activity, stall, facts: made, seen: generation },
            );
            dirty.insert(id.clone());
        }
        let mut gone = Vec::new();
        if every {
            self.base.retain(|id, base| {
                let kept = base.seen == generation;
                if !kept {
                    gone.push(id.clone());
                }
                kept
            });
        }
        self.last = Some(Inputs {
            rows: Arc::clone(rows),
            background,
            kept_subagents,
            stalls,
            databases: Arc::clone(&engine.databases),
        });
        for id in dirty.iter().chain(&gone) {
            self.index(id);
        }

        let kept = self.last.as_ref().map(|last| &last.kept_subagents);
        let (decor, needs) = decorate(&self.base, &self.related, kept.unwrap_or(&HashSet::new()), home, asks, bot_starter);
        // (Those whose decoration came, went or changed.)
        let mut old = self.decor.iter().peekable();
        let mut new = decor.iter().peekable();
        loop {
            match (old.peek(), new.peek()) {
                (None, None) => break,
                (Some((id, _)), None) => {
                    dirty.insert((*id).clone());
                    old.next();
                }
                (None, Some((id, _))) => {
                    dirty.insert((*id).clone());
                    new.next();
                }
                (Some((a, was)), Some((b, now))) => match a.cmp(b) {
                    std::cmp::Ordering::Less => {
                        dirty.insert((*a).clone());
                        old.next();
                    }
                    std::cmp::Ordering::Greater => {
                        dirty.insert((*b).clone());
                        new.next();
                    }
                    std::cmp::Ordering::Equal => {
                        if was != now {
                            dirty.insert((*a).clone());
                        }
                        old.next();
                        new.next();
                    }
                },
            }
        }
        self.decor = decor;

        let mut changed = Vec::with_capacity(dirty.len() + gone.len());
        for id in dirty {
            let Some(base) = self.base.get(&id) else { continue };
            let mut facts = base.facts.clone();
            if let Some(decor) = self.decor.get(&id) {
                decor.apply(&mut facts);
            }
            changed.push((id, Some(facts)));
        }
        changed.extend(gone.into_iter().map(|id| (id, None)));
        let needs_you = needs
            .into_iter()
            .filter_map(|(session, at, asks)| {
                let facts = self.final_facts(&session)?;
                (facts.waiting() && matches!(facts.kind, Kind::Project | Kind::Chat))
                    .then_some((session, at, asks))
            })
            .collect::<Vec<_>>();
        let mut needs_you = needs_you;
        needs_you.sort_by(|(a, one, _), (b, other, _)| other.cmp(one).then(a.cmp(b)));
        Measured {
            rows: changed,
            all,
            needs_you: needs_you
                .into_iter()
                .map(|(session, _, asks)| json!({"session": session, "asks": asks}))
                .collect(),
        }
    }

    /// Note a row's own facts, as they are now, in what's kept of every row (`related`,
    /// `by_project`).
    fn index(&mut self, id: &str) {
        let facts = self.base.get(id).map(|base| &base.facts);
        for (set, belongs) in [
            (&mut self.related, facts.is_some_and(related)),
            (&mut self.with_bot, facts.is_some_and(|facts| facts.extra.contains_key("bot"))),
            (&mut self.archived, facts.is_some_and(|facts| facts.flag("archived"))),
        ] {
            if !belongs {
                set.remove(id);
            } else if !set.contains(id) {
                set.insert(id.to_owned());
            }
        }
        let project = facts.and_then(Facts::local_project);
        if self.project_of.get(id).map(String::as_str) == project {
            return;
        }
        if let Some(was) = self.project_of.remove(id)
            && let Some(rows) = self.by_project.get_mut(&was)
        {
            rows.remove(id);
            if rows.is_empty() {
                self.by_project.remove(&was);
            }
        }
        if let Some(project) = project {
            self.by_project.entry(project.to_owned()).or_default().insert(id.to_owned());
            self.project_of.insert(id.to_owned(), project.to_owned());
        }
    }

    /// Whether a conversation here has this row.
    pub(super) fn has(&self, id: &str) -> bool {
        self.base.contains_key(id)
    }

    fn final_facts(&self, id: &str) -> Option<Facts> {
        let mut facts = self.base.get(id)?.facts.clone();
        if let Some(decor) = self.decor.get(id) {
            decor.apply(&mut facts);
        }
        Some(facts)
    }

    /// The projects to list again: those the changed rows were or are in, or every one.
    pub(super) fn projects(
        &self,
        sessions: &super::Sessions,
        previous: &BTreeMap<String, Value>,
        touched: Option<BTreeSet<String>>,
        projects: &[Project],
    ) -> BTreeMap<String, Value> {
        let directories = match touched {
            None => {
                let mut all = self.listed.clone();
                all.extend(
                    sessions
                        .values()
                        .filter(|row| !row.facts.flag("archived"))
                        .filter_map(|row| row.facts.local_project().map(str::to_owned)),
                );
                let mut listed = BTreeMap::new();
                for directory in all {
                    if let Some(project) = project(self.in_project(sessions, &directory), &directory, projects) {
                        listed.insert(directory, project);
                    }
                }
                return listed;
            }
            Some(touched) => touched,
        };
        let mut listed = previous.clone();
        for directory in directories {
            match project(self.in_project(sessions, &directory), &directory, projects) {
                Some(project) if self.listed.contains(&directory) || project["total"] != 0 => {
                    listed.insert(directory, project);
                }
                _ => {
                    listed.remove(&directory);
                }
            }
        }
        listed
    }

    /// The rows in project `directory`, from those kept of it (`by_project`).
    fn in_project<'a>(
        &'a self,
        sessions: &'a super::Sessions,
        directory: &str,
    ) -> impl Iterator<Item = (&'a str, &'a Facts)> {
        self.by_project
            .get(directory)
            .into_iter()
            .flatten()
            .filter_map(|id| Some((id.as_str(), &sessions.get(id)?.facts)))
    }
}

/// A project's row, from its rows: what's in it, its first few, and how many more.
fn project<'a>(
    rows: impl Iterator<Item = (&'a str, &'a Facts)>,
    directory: &str,
    projects: &[Project],
) -> Option<Value> {
    let rows = super::project_rows(rows, directory, Some(6));
    let (shown, more) = super::project_page(&rows.rows, 6, 0, rows.total);
    let mut project = json!({ "asking": rows.asking, "working": rows.working,
        "shown": shown, "total": rows.total });
    if let Some(updated) = rows.updated {
        project["updated"] = json!(updated);
    }
    if let Some(listed) = projects.iter().find(|project| project.directory == directory) {
        if let Some(name) = &listed.name {
            project["name"] = json!(name);
        }
        if let Some(id) = &listed.id {
            project["id"] = json!(id);
        }
    }
    if let Some(more) = more {
        project["more"] = more;
    }
    Some(project)
}

type Needs = Vec<(String, u64, Value)>;

/// What conversations add to one another: a running subagent's parents at work, each one's
/// subagents, and the asks under each. Also who may wait on you, with when and what's asked.
fn decorate(
    base: &BTreeMap<String, Base>,
    related: &BTreeSet<String>,
    kept: &HashSet<String>,
    home: &Path,
    asks: &crate::asks::Book,
    bot_starter: &dyn Fn(&str) -> bool,
) -> (BTreeMap<String, Decor>, Needs) {
    let mut decor = BTreeMap::<String, Decor>::new();
    let parent = |id: &str| -> Option<&str> {
        base.get(id)?.facts.extra.get("parent").and_then(Value::as_str)
    };
    // (Only the rows that add to others, or others to them: `related`.)
    let related = || related.iter().filter_map(|id| base.get_key_value(id));
    for (id, row) in related() {
        if row.facts.extra.get("messages").is_some_and(|messages| messages["via"] == "none") {
            let title = parent(id)
                .and_then(|up| base.get(up))
                .and_then(|row| row.facts.extra.get("title"))
                .and_then(Value::as_str);
            decor.entry(id.clone()).or_default().helper_note =
                Some(kuvo_store::helper_message_note(title));
        }
    }
    let subagents = related().filter(|(_, row)| row.facts.kind == Kind::Subagent);
    let mut busy_ancestors = BTreeSet::new();
    for (_, row) in subagents.clone().filter(|(_, row)| row.facts.flag("running")) {
        let mut current = &row.facts;
        for _ in 0..100 {
            let Some(up) = current.extra.get("parent").and_then(Value::as_str) else {
                break;
            };
            let Some(next) = base.get(up) else {
                break;
            };
            if !busy_ancestors.insert(up.to_owned()) {
                break;
            }
            current = &next.facts;
        }
    }
    // Each subagent at work or not, by the box's one rule, as the Subagents tab says it (#5606).
    let mut at_work = HashMap::new();
    for (id, _) in subagents.clone() {
        let at = at_work_of(id, base, kept, &mut at_work);
        decor.entry(id.clone()).or_default().at_work = Some(at);
    }
    // The conversation a subagent at work is under is at work too (#5751): by the same rule, never
    // for a command one of them left running (#5633).
    for (id, at) in &at_work {
        let unread = base.get(*id).is_some_and(|row| row.facts.extra.contains_key("unread"));
        if !*at && !unread {
            continue;
        }
        let mut current = *id;
        for _ in 0..100 {
            let Some(up) = parent(current) else { break };
            let Some(row) = base.get(up) else { break };
            if row.facts.kind != Kind::Subagent {
                if *at {
                    decor.entry(up.to_owned()).or_default().at_work = Some(true);
                }
                // Hidden subagents would otherwise put their dot on another agent's conversation.
                if unread && super::another_agents(&row.row.session, row.facts.kind) {
                    decor.entry((*id).to_owned()).or_default().quiet_child = true;
                }
                break;
            }
            current = up;
        }
    }
    let mut by_parent: BTreeMap<&str, Vec<(&str, bool, u64)>> = BTreeMap::new();
    for (id, row) in subagents {
        let Some(up) = row.facts.extra.get("parent").and_then(Value::as_str) else {
            continue;
        };
        let running = row.facts.flag("running") || busy_ancestors.contains(id);
        by_parent.entry(up).or_default().push((id, running, row.facts.created));
    }
    for id in &busy_ancestors {
        if base.contains_key(id) {
            decor.entry(id.clone()).or_default().running = true;
        }
    }
    for (up, mut children) in by_parent {
        if base.contains_key(up) {
            children.sort_by(|a, b| {
                b.1.cmp(&a.1).then_with(|| b.2.cmp(&a.2)).then_with(|| a.0.cmp(b.0))
            });
            decor.entry(up.to_owned()).or_default().subagents =
                Some(children.into_iter().map(|(id, _, _)| id.to_owned()).collect());
        }
    }

    let mut asked = BTreeMap::<String, &crate::asks::Pending>::new();
    let mut direct = BTreeMap::<&str, (&str, u64)>::new();
    let news_starter = |id: &str| -> Option<&str> {
        crate::start_session::ask_starter(base.get(id)?.row.session.notes())
    };
    // What the work watcher noted of asks and of the news of them.
    let whose = if asks.keys().any(|key| key.starts_with("agents:")) {
        crate::asks::whose::Whose::read_now(home)
    } else {
        crate::asks::whose::Whose::default()
    };
    for (key, ask) in asks {
        // An offer shows in its chat and in the bell alone.
        if ask.offer {
            continue;
        }
        // Posted questions stay on the conversation's own stream. Count
        // them as needing attention when the turn ends. Permissions and
        // other blocking requests still take precedence during the turn.
        if ask.posted && base.get(&ask.session).is_some_and(|row| row.row.running) {
            continue;
        }
        let mut root = ask.session.as_str();
        for _ in 0..10 {
            let Some(up) = parent(root) else {
                break;
            };
            root = up;
        }
        // The watcher forwards native asks under the root conversation. Keep
        // them on their cards, out of both the user's direct and rolled-up
        // asks, while they're the starter's. A simultaneous Vault, sign-in or
        // reset request still counts.
        let here = |starter: &str| {
            let facts = &base.get(starter)?.facts;
            (!facts.flag("away")).then(|| facts.flag("archived"))
        };
        let notes = || base.get(root)?.row.session.notes();
        if key.strip_prefix("agents:").is_some_and(|ask| whose.is_starters(root, ask, notes(), here, bot_starter)) {
            decor.entry(ask.session.clone()).or_default().ask_for_bot = true;
            continue;
        }
        let entry = direct.entry(&ask.session).or_insert((key, ask.at));
        if (ask.at, key.as_str()) < (entry.1, entry.0) {
            *entry = (key, ask.at);
        }
        let entry = asked.entry(root.to_owned()).or_insert(ask);
        if ask.at < entry.at {
            *entry = ask;
        }
    }
    // The work watcher records the message ID against the ask ID, never against
    // the last news of the session. A new ask has no news ID until it is assigned.
    let stopped: Value = if direct.is_empty() {
        Value::Null
    } else {
        kuvo_store::files::text_of(&home.join("run/work/stopped.json"))
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    };
    for (&session, &(key, at)) in &direct {
        if !base.contains_key(session) {
            continue;
        }
        let Some(ask) = key.strip_prefix("agents:") else { continue };
        // The watcher tells a native subagent's news as its root conversation's.
        let mut root = session;
        for _ in 0..5 {
            let Some(up) = parent(root) else { break };
            root = up;
        }
        let record = whose.of(root);
        let message = record["askNews"][ask].as_str().map(str::to_owned);
        let has = |field: &str| record[field].as_array()
            .is_some_and(|asks| asks.iter().any(|each| each == ask));
        // A new ask may precede the watcher. Once told, only hold one that the
        // watcher explicitly kept pending. Old releases recorded asks without
        // their message IDs; those must remain visible and not wait forever.
        let reachable_lead = news_starter(root)
            .and_then(|starter| base.get(starter))
            .is_some_and(|lead| !lead.facts.flag("archived") && !lead.facts.flag("away"));
        let can_tell = reachable_lead
            && base.get(root).is_some_and(|row| !row.facts.flag("archived"))
            && stopped[root].as_u64().is_none_or(|stop| at > stop);
        let waiting = message.is_none() && can_tell
            && !has("askNewsSuppressed")
            && (!has("asks") || has("askNewsPending"));
        if message.is_some() || waiting {
            let entry = decor.entry(session.to_owned()).or_default();
            entry.asking_message = message;
            entry.waiting_for_ask_news = waiting;
        }
    }
    let mut needs = Vec::new();
    for (session, ask) in &asked {
        let Some(row) = base.get(session) else { continue };
        let entry = decor.entry(session.clone()).or_default();
        entry.asked = Some(ask.at);
        entry.asks_ok = row.facts.kind == Kind::Bot && ask.asks.wants_ok();
        entry.unread_ask = super::another_agents(&row.row.session, row.facts.kind)
            && ask.at > row.row.session.time.viewed.unwrap_or_default();
        entry.child_ask = !direct.contains_key(session.as_str());
        needs.push((session.clone(), ask.at, json!(ask.asks)));
    }
    for session in direct.keys() {
        if base.contains_key(*session) && !asked.contains_key(*session) {
            decor.entry((*session).to_owned()).or_default().own_ask = true;
        }
    }
    (decor, needs)
}

/// Whether subagent `id` is at work by the box's one rule
/// (`kuvo_store::background::subagent_at_work`): what started it is worked out first, up to the
/// conversation, whose own turn is what counts for it. Each is worked out once (`known`).
fn at_work_of<'a>(
    id: &'a str,
    base: &'a BTreeMap<String, Base>,
    kept: &HashSet<String>,
    known: &mut HashMap<&'a str, bool>,
) -> bool {
    let mut chain: Vec<(&'a str, &'a Base)> = Vec::new();
    let mut current = id;
    let starter = loop {
        if let Some(&at) = known.get(current) {
            break at;
        }
        let Some((key, row)) = base.get_key_value(current) else { break false };
        if row.facts.kind != Kind::Subagent {
            break row.row.running;
        }
        // (A loop in what started what is never at work.)
        if chain.len() > 100 || chain.iter().any(|(seen, _)| *seen == key.as_str()) {
            break false;
        }
        chain.push((key.as_str(), row));
        let Some(up) = row.facts.extra.get("parent").and_then(Value::as_str) else { break false };
        current = up;
    };
    let mut at = starter;
    for (key, row) in chain.into_iter().rev() {
        let counts = !row.facts.flag("away") && !row.facts.flag("reviewPart") && row.facts.work.is_some();
        at = kuvo_store::background::subagent_at_work(kept.contains(key), row.row.running, at, counts);
        known.insert(key, at);
    }
    known.get(id).copied().unwrap_or(at)
}

#[cfg(test)]
mod typed_tests {
    use super::*;
    use crate::agent_sessions::AgentListedRow;

    #[test]
    fn a_visitor_neither_creates_a_local_project_nor_counts_towards_one() {
        let directory = "/work/app";
        let mut derive = Derive::default();
        let mut sessions: super::super::Sessions = serde_json::from_value(json!({
            "ses_visit": {"seq": 1, "facts": {
                "kind": "project", "directory": "/trip/work", "created": 1, "updated": 3,
                "project": directory, "home": {"computer": "A", "name": "Studio", "trip": "trip_1"},
                "running": true
            }}
        })).unwrap();
        derive.by_project.insert(directory.into(), BTreeSet::from(["ses_visit".into()]));
        let touched = || Some(BTreeSet::from([directory.to_owned()]));
        let empty = BTreeMap::new();
        let mut previous = BTreeMap::from([(directory.to_owned(), json!({"total": 1}))]);
        for added in [false, true] {
            let mut projects = Vec::new();
            if added {
                derive.listed.insert(directory.to_owned());
                projects.push(serde_json::from_value(json!({"directory":directory, "name":"Local"})).unwrap());
            }
            let full = derive.projects(&sessions, &empty, None, &projects);
            assert_eq!(full.len(), usize::from(added));
            assert_eq!(derive.projects(&sessions, &previous, touched(), &projects), full);
            if added {
                assert_eq!(full[directory], json!({"name":"Local","shown":[], "asking":0, "working":0, "total":0}));
            }
            previous = full;
        }
        sessions.insert("ses_here".into(), Arc::new(serde_json::from_value(json!({
            "seq": 2, "facts": {"kind":"project", "directory":directory, "project":directory, "created":1, "updated":2}
        })).unwrap()));
        derive.by_project.get_mut(directory).unwrap().insert("ses_here".into());
        let mixed = derive.projects(&sessions, &previous, touched(), &[]);
        assert_eq!(mixed[directory]["shown"], json!(["ses_here"]));
        assert_eq!(mixed[directory]["working"], 0);
        assert_eq!(mixed[directory]["updated"], 2);
    }

    #[test]
    fn only_changed_conversation_is_typed_again() {
        let mut typed = Typed::default();
        let header = |id: &str, title: &str| {
            Arc::new(json!({"id":id,"title":title,"metadata":{"kuvo":{"sideOf":"ses_original"}}})
                .as_object().unwrap().clone())
        };
        let mut input = vec![
            AgentListedRow { header: header("ses_a", "A"), running: false },
            AgentListedRow { header: header("ses_b", "B"), running: false },
        ];
        let before = typed.update(&input);
        // Even the first listing should use the agent's notes in place.
        let original = input[0].header["metadata"]["kuvo"].as_object().unwrap();
        assert!(std::ptr::eq(original, before[0].session.notes().unwrap()));
        assert!(Arc::ptr_eq(&before, &typed.update(&input)));
        input[1].header = header("ses_b", "B changed");
        let after = typed.update(&input);
        assert!(Arc::ptr_eq(&before[0].session, &after[0].session));
        assert!(!Arc::ptr_eq(&before[1].session, &after[1].session));
        assert_eq!(after[1].session.title, "B changed");
        assert!(Arc::ptr_eq(&after, &typed.update(&input)));
    }
}
