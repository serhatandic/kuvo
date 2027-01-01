//! Setup list and catalog snapshots. Origins always come from the receiving computer's roster.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

use kuvo_engine::Beside;
use kuvo_protocol::{
    json::{Null, Nullable},
    later,
    routes::{self, types::*},
};
use serde::{Deserialize, Serialize};
use serde_json::Number;

use crate::{
    directory::{ComputerKey, Ownership, RecordScope},
    kept,
    reach::{Millis, Standing},
    setup_lists::View,
};

pub type Computer = GetKuvoSetupOutputsStatus200PendingComputersItem;
pub type Facts = GetKuvoSessionsListStatus200SessionsItem;
pub type ProjectFacts = GetKuvoSessionsListStatus200ProjectsItem;
pub type Kind = GetKuvoSessionsListStatus200SessionsItemKind;
pub type SessionAction = GetKuvoSessionsListStatus200ProjectsItemOnActionsItem;
pub type RowComputer = GetKuvoSessionsListStatus200ProjectsItemOn;
pub type Ask = GetKuvoSessionsListStatus200NeedsYouItemAsks;
pub type Queue = GetKuvoSessionsQueuesEventsStatus200QueuesItem;
type NeedsYou = GetKuvoSessionsListStatus200NeedsYouItem;
/// Chats or Pinned, cut as a project's list is.
type CutList = GetKuvoSessionsListStatus200Chats;
/// The sessions bots started in a project or Chats, counted.
type ByBots = GetKuvoSessionsListStatus200ProjectsItemByBots;

/// One of your other computers' bots as it last told this box (`View::bots_told`).
pub struct BotsTold<'a> {
    pub computer: &'a crate::directory::Member,
    /// When it was last heard from.
    pub heard: Millis,
    pub standing: Standing,
    /// Where a bot deleted there ends up, as it said (`trash` or `kuvo`).
    pub trash: Option<&'a str>,
    pub bots: Vec<&'a crate::directory::AnnouncedAgent>,
    pub activity: Option<&'a BTreeMap<String, BotActivity>>,
}

pub const FEATURE: &str = "line.setup-lists";
pub const BOT_FEATURE: &str = "bots.peer-activity";
pub const QUEUE_FEATURE: &str = "work-queue.elsewhere";

/// The coding agent a conversation runs on, by its model's provider (`claude-code@work` is
/// `claude-code`), as its id.
pub fn coding_agent(provider: &str) -> Option<&'static str> {
    kuvo_agents::accounts::Provider::of_model(provider).map(|provider| provider.kind.provider())
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub struct Session {
    pub id: String,
    #[serde(deserialize_with = "later::field")]
    pub facts: Facts,
    #[serde(deserialize_with = "later::field")]
    pub actions: Vec<SessionAction>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "hasRun")]
    pub has_run: Option<bool>,
    /// The coding agent it runs on, by id (`coding_agent`): never its account or model. None where
    /// its computer doesn't know, or runs a Kuvo that doesn't say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub struct Project {
    pub directory: String,
    #[serde(deserialize_with = "later::field")]
    pub facts: ProjectFacts,
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub struct Waiting {
    #[serde(default, rename = "askForBot", skip_serializing_if = "std::ops::Not::not")]
    pub ask_for_bot: bool,
    pub session: String,
    pub since: Number,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(deserialize_with = "later::field")]
    pub asks: Ask,
    #[serde(deserialize_with = "later::field")]
    pub actions: Vec<GetKuvoSetupWaitingEventsStatus200WaitingItemActionsItem>,
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub struct Queued {
    pub session: String,
    #[serde(deserialize_with = "later::field")]
    pub queue: Queue,
    #[serde(deserialize_with = "later::field")]
    pub actions: Vec<GetKuvoSetupQueuesEventsStatus200QueuesItemActionsItem>,
}

/// What a computer says that tells the others its models as they are. One that doesn't may still send
/// a list from long ago.
pub const MODELS_FEATURE: &str = "models.told";

/// A computer's models as the others keep them (`run/peers/<key>/models-v1.json`), under a short
/// fingerprint of what they are: two lists with the same one are the same, whenever they were told.
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub struct ToldModels {
    /// Local time we received changed names, never set on our outgoing catalog.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) received: Option<Millis>,
    pub fingerprint: String,
    /// The version here that couldn't read all of it: a later one asks for it once more.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub short: Option<String>,
    pub catalog: Catalog,
}

impl ToldModels {
    pub fn new(catalog: Catalog) -> Self {
        use sha2::{Digest, Sha256};
        let hash = Sha256::digest(serde_json::to_vec(&catalog).expect("models serialize"));
        Self { received: None, fingerprint: hash[..8].iter().map(|byte| format!("{byte:02x}")).collect(), short: None, catalog }
    }
}

/// The models a computer can run (`models.told`).
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub struct Catalog {
    #[serde(deserialize_with = "later::field")]
    pub offered: GetKuvoSetupRunsOnEventsStatus200ComputersItemOffered,
    #[serde(deserialize_with = "later::field")]
    pub agents: Vec<Computer>,
}

impl Default for Catalog {
    fn default() -> Self {
        Self {
            offered: GetKuvoSetupRunsOnEventsStatus200ComputersItemOffered {
                known: GetKuvoSetupRunsOnEventsStatus200ComputersItemOfferedKnown {
                    engine: false,
                    agents: false,
                },
                models: vec![],
                providers: None,
                listing: None,
                note: None,
                generations: None,
                scoped: None,
                starred: None,
                start_choice: None,
                starting: None,
                unavailable: None,
            },
            agents: vec![],
        }
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub struct BotActivity {
    pub session: String,
    #[serde(default, rename = "lastReply", skip_serializing_if = "Option::is_none")]
    pub last_reply: Option<String>,
    /// How its first work goes, where an agent proposed it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first: Option<FirstWork>,
    /// When it was made, for the order bots are listed in on every computer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created: Option<String>,
    /// The name of a bot here, for the menu announcements (not sent with its activity).
    #[serde(default, skip_serializing)]
    pub name: Option<String>,
    #[serde(deserialize_with = "later::field")]
    pub now: GetKuvoBotsStatus200BotsItemNow,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub paused: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wakes: Option<Number>,
    /// Its look and job, for what this computer tells the others its agents are (`agents`), not
    /// sent with its lists.
    #[serde(default, skip_serializing)]
    pub look: Option<serde_json::Value>,
    #[serde(default, skip_serializing)]
    pub job: Option<String>,
    #[serde(default, rename = "marketplaceAgent", skip_serializing)]
    pub marketplace_agent: Option<String>,
    #[serde(default, skip_serializing)]
    pub unfinished: Option<bool>,
    /// The setup that originally made this guide. Announced, but not sent with activity.
    #[serde(default, rename = "primarySetup", skip_serializing)]
    pub primary_setup: Option<String>,
    #[serde(default, rename = "primaryOnboardingDone", skip_serializing)]
    pub primary_onboarding_done: Option<bool>,
}

/// How the first work of a bot an agent proposed goes, for the card it was created on.
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub struct FirstWork {
    /// `working`, `done` or `stopped`; a word this version doesn't know is only passed on.
    pub state: String,
    pub words: String,
    /// The start of what it said once it was through.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub struct Lists {
    /// (In the order of their ids, each shared with the lists told before while it's the same.)
    #[serde(deserialize_with = "later::rows")]
    pub sessions: Vec<std::sync::Arc<Session>>,
    #[serde(deserialize_with = "later::rows")]
    pub projects: Vec<Project>,
    #[serde(deserialize_with = "later::rows")]
    pub waiting: Vec<Waiting>,
    #[serde(deserialize_with = "later::rows")]
    pub queues: Vec<Queued>,
    /// Empty from a computer with `models.told`, which tells its models by themselves (`ToldModels`).
    #[serde(deserialize_with = "later::part")]
    pub catalog: Catalog,
    /// A confirmed account on this computer, independent of whether its model catalog is ready.
    #[serde(default, rename = "agentSignedIn", skip_serializing_if = "Option::is_none")]
    pub agent_signed_in: Option<bool>,
    /// Its coding agents and their accounts. None until they're read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accounts: Option<std::sync::Arc<accounts::Accounts>>,
    /// What was asked on it this week. None until it's read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asked: Option<std::sync::Arc<asked::Week>>,
    #[serde(default, deserialize_with = "later::rows", skip_serializing_if = "Option::is_none")]
    pub bots: Option<BTreeMap<String, BotActivity>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pull_reason: Option<String>,
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Place {
    Engine,
    Bridge,
}

#[derive(Clone, Debug, Deserialize)]
pub struct LocalSession {
    pub facts: Facts,
    pub place: Option<Place>,
    /// Whether its own turn runs, beside its facts: `facts.running` says it's at work, as it also
    /// is while only what it left running goes. None in a list an earlier Kuvo kept.
    #[serde(default)]
    pub turn: Option<bool>,
    #[serde(default, rename = "workProvider")]
    pub work_provider: Option<String>,
    #[serde(default, rename = "workSince")]
    pub work_since: Option<Number>,
    #[serde(default, rename = "askingMessage")]
    pub asking_message: Option<String>,
    #[serde(default, rename = "waitingForAskNews")]
    pub waiting_for_ask_news: bool,
    #[serde(default, rename = "askForBot")]
    pub ask_for_bot: bool,
    /// The provider or coding agent its model is from, kept beside its facts.
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default, rename = "hasRun")]
    pub has_run: bool,
}

/// Whether a row is at work by its box's one rule (`atWork`, #5751): a turn, its own or a
/// subagent's, never only a command left running. A row from a box before `atWork` goes by
/// `running`.
pub(crate) fn at_work(facts: &Facts) -> bool {
    facts.at_work.unwrap_or(facts.running == Some(true))
}

impl LocalSession {
    /// Its turn runs (where the list doesn't say, as it's at work).
    pub fn turn_runs(&self) -> bool {
        self.turn.unwrap_or(self.facts.running == Some(true))
    }

    /// The coding agent it runs on, by id.
    pub fn agent(&self) -> Option<String> {
        self.work_provider.as_deref().and_then(coding_agent).map(str::to_owned)
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalList {
    /// Only for Activity. A command doesn't turn a sidebar row or a bot's
    /// own conversation into a running turn.
    #[serde(skip)]
    pub command_waits: BTreeSet<String>,
    pub epoch: String,
    pub seq: u64,
    /// (Each row shared, and the rows in runs shared: a list followed again copies only the runs
    /// of rows that changed, #5346.)
    pub sessions: kuvo_engine::Rows<String, std::sync::Arc<LocalSession>>,
    pub projects: BTreeMap<String, ProjectFacts>,
    #[serde(default)]
    pub gone: BTreeMap<String, serde_json::Value>,
    pub needs_you: Option<Vec<NeedsYou>>,
    pub pending: Option<Vec<String>>,
    pub pull_reason: Option<String>,
}

impl LocalList {
    /// This computer's list as `catalog` has it, from `previous`: only the rows changed since it
    /// was read, rather than every row again from the list as JSON (#5263). `None` before the
    /// list is read.
    pub fn follow(previous: Option<&LocalList>, catalog: &kuvo_engine::SessionCatalog) -> Option<LocalList> {
        let revision = catalog.revision()?;
        let since = previous.filter(|list| {
            list.epoch == revision.epoch && (revision.floor..=revision.seq).contains(&list.seq)
        });
        let mut list = match since {
            Some(previous) => previous.clone(),
            None => LocalList { epoch: revision.epoch.to_owned(), ..LocalList::default() },
        };
        let since = since.map(|list| list.seq);
        for (id, row) in catalog.rows_since(since) {
            match serde_json::from_value::<LocalSession>(row.record()) {
                Ok(session) => {
                    list.sessions.insert(id.to_owned(), std::sync::Arc::new(session));
                }
                // (A row its readers can't read is left out, as a list that couldn't be read was.)
                Err(_) => {
                    list.sessions.remove(id);
                }
            }
        }
        for (id, seq, at) in catalog.gone_since(since) {
            list.sessions.remove(id);
            list.gone.insert(id.to_owned(), serde_json::json!({"seq": seq, "at": at}));
        }
        list.gone.retain(|id, _| !list.sessions.contains_key(id));
        if since.is_some() && list.gone.len() > catalog.gone_since(None).count() {
            // (Gone long enough ago that the list forgot it.)
            let kept: BTreeSet<&str> = catalog.gone_since(None).map(|(id, _, _)| id).collect();
            list.gone.retain(|id, _| kept.contains(id.as_str()));
        }
        list.seq = revision.seq;
        list.projects = catalog
            .projects()
            .filter_map(|(id, row)| Some((id.to_owned(), serde_json::from_value(row.clone()).ok()?)))
            .collect();
        list.needs_you = catalog
            .needs_you()
            .map(|rows| rows.iter().filter_map(|row| serde_json::from_value(row.clone()).ok()).collect());
        list.pending = Some(catalog.pending().to_vec()).filter(|pending| !pending.is_empty());
        list.pull_reason = catalog.pull_reason().map(str::to_owned);
        Some(list)
    }

    fn visible(&self) -> impl Iterator<Item = (&String, &Facts)> {
        self.sessions
            .iter()
            .map(|(id, row)| (id, &row.facts))
            .filter(|(_, facts)| {
                facts.archived != Some(true)
                    && facts.away != Some(true)
                    && !matches!(facts.kind, Kind::Subagent | Kind::Hidden)
            })
    }

    /// Local sessions at work, newest first; asking sessions aren't working.
    pub fn working(&self) -> Vec<(&String, &Facts)> {
        let mut rows: Vec<_> = self
            .visible()
            .filter(|(_, facts)| at_work(facts) && facts.asked.is_none())
            .collect();
        rows.sort_by(|(a_id, a), (b_id, b)| {
            b.updated
                .as_f64()
                .unwrap_or_default()
                .total_cmp(&a.updated.as_f64().unwrap_or_default())
                .then(a_id.cmp(b_id))
        });
        rows
    }

    /// A project's display name, not a session's folder (which may be a worktree).
    pub fn work_project(&self, facts: &Facts) -> Option<String> {
        let directory = facts
            .project
            .as_deref()
            .or_else(|| (facts.kind == Kind::Project).then_some(facts.directory.as_str()))?;
        let name = self.projects.get(directory).and_then(|project| project.name.as_deref());
        kuvo_store::projects::project_name(name, directory).and_then(crate::directory::work_title)
    }

    /// The session's own bot, or the one that sent it to work. Use names, not bot ids.
    pub fn work_bot<'a>(
        id: &str,
        facts: &Facts,
        bots: impl Iterator<Item = (&'a str, &'a str, &'a str)> + Clone,
    ) -> Option<String> {
        bots.clone()
            .find(|(_, session, _)| *session == id)
            .or_else(|| bots.into_iter().find(|(bot, _, _)| Some(*bot) == facts.bot.as_deref()))
            .and_then(|(_, _, name)| crate::directory::work_title(name))
    }

    /// One of the menu's session rows, from this computer's own list and bot names.
    pub fn work_session(
        &self,
        id: &str,
        facts: &Facts,
        bot: Option<String>,
    ) -> GetKuvoComputersStatus200ComputersItemAtWorkItem {
        GetKuvoComputersStatus200ComputersItemAtWorkItem {
            id: id.to_owned(),
            title: facts.title.as_deref().and_then(crate::directory::work_title),
            project: self.work_project(facts),
            bot,
            bot_id: None,
            agent: None,
            since: None,
            since_words: None,
            since_short: None,
            waiting: None,
        }
    }

    /// Local sessions waiting on you, newest ask first, with the list's summary.
    pub fn asking(
        &self,
        bot_name: impl Fn(&str, &Facts) -> Option<String>,
    ) -> Vec<GetKuvoBoxAtWorkStatus200AskingItem> {
        let summaries: BTreeMap<_, _> = self
            .needs_you
            .iter()
            .flatten()
            .map(|row| (row.session.as_str(), row.asks.summary.as_str()))
            .collect();
        let mut rows: Vec<_> = self
            .visible()
            .filter_map(|(id, facts)| Some((id, facts, facts.asked.as_ref()?.as_f64()?)))
            .filter(|(id, _, _)| !self.sessions[*id].ask_for_bot)
            .collect();
        rows.sort_by(|(a_id, _, a), (b_id, _, b)| b.total_cmp(a).then(a_id.cmp(b_id)));
        rows.into_iter()
            .map(|(id, facts, _)| GetKuvoBoxAtWorkStatus200AskingItem {
                id: id.clone(),
                title: facts
                    .title
                    .as_deref()
                    .and_then(crate::directory::work_title),
                project: self.work_project(facts),
                bot: bot_name(id, facts),
                asks: summaries
                    .get(id.as_str())
                    .filter(|text| !text.is_empty())
                    .map(|text| (*text).to_owned()),
            })
            .collect()
    }
}

#[derive(Clone, Debug, Default)]
pub struct Local {
    pub list: Option<LocalList>,
    /// The models it can run. None until they're read.
    pub models: Option<std::sync::Arc<ToldModels>>,
    pub agent_signed_in: Option<bool>,
    pub accounts: Option<std::sync::Arc<accounts::Accounts>>,
    pub asked: Option<std::sync::Arc<asked::Week>>,
    pub queues: Vec<Queued>,
    pub bots: Option<BTreeMap<String, BotActivity>>,
    pub ownership: Ownership,
    /// Sessions created before the engine list reports them.
    pub created: BTreeMap<String, (Place, Option<String>)>,
    /// `list` is the one kept when this computer last ran, not read since it started: it may miss
    /// conversations that came after it was kept.
    pub from_last_run: bool,
}

/// The open items in the Work Queue, as merged by its own store. Each entry is
/// one item, even if several of its linked conversations are asking.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct QueueWaiting {
    pub items: Vec<QueueWaitingItem>,
    pub copies: BTreeSet<ComputerKey>,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct QueueWaitingItem {
    pub needs_you: bool,
    pub sessions: Vec<String>,
}

impl Local {
    pub fn load(run: &Path) -> Self {
        // Layout 23 predates project counts in some kept files.
        let list = kuvo_store::session_seed::read(run,
            |mut value| {
                for facts in value.get_mut("projects")?.as_object_mut()?.values_mut() {
                    let facts = facts.as_object_mut()?;
                    for field in ["asking", "working"] {
                        facts.entry(field).or_insert(0.into());
                    }
                }
                serde_json::from_value(value).ok()
            },
        );
        Self::load_with_list(run, list)
    }

    pub fn load_with_list(run: &Path, list: Option<LocalList>) -> Self {
        Self {
            list,
            ownership: load_ownership(run),
            ..Self::default()
        }
    }

    /// Whether `list` says what this computer's conversations are now: read since it started,
    /// none of it still to be read. Until then, one missing from it may just have come since.
    pub(crate) fn knows_its_own(&self) -> bool {
        !self.from_last_run
            && self
                .list
                .as_ref()
                .is_some_and(|list| list.pending.as_ref().is_none_or(Vec::is_empty))
    }

    pub(crate) fn holds(&self, id: &str) -> bool {
        self.list
            .as_ref()
            .and_then(|list| list.sessions.get(id))
            .is_some_and(|row| row.facts.away != Some(true))
    }

    /// Whether a conversation that lived elsewhere for a move isn't in `now`'s list any more.
    pub(crate) fn a_moved_one_left(&self, now: &Self) -> bool {
        let (Some(was), Some(list)) = (&self.list, &now.list) else { return false };
        list.sessions.changed_since(&was.sessions, std::sync::Arc::ptr_eq).1.into_iter()
            .any(|id| was.sessions.get(id).is_some_and(|row| row.facts.away == Some(true)))
    }

    /// What this computer tells your others of its lists.
    pub fn publication(&self) -> Option<Lists> {
        self.publication_after(None)
    }

    /// As `publication`, from `before` (a `Local` and what it told): only the rows changed since
    /// are made again, the rest shared with it (#5346).
    pub fn publication_after(&self, before: Option<(&Local, &Lists)>) -> Option<Lists> {
        let list = self.list.as_ref()?;
        let session = |id: &String, row: &LocalSession| {
            let actions = if self.ownership.frozen.contains(id) {
                vec![]
            } else if matches!(row.facts.kind, Kind::Subagent | Kind::Hidden | Kind::Seat) {
                vec![SessionAction::Open]
            } else {
                vec![SessionAction::Open, SessionAction::Manage]
            };
            std::sync::Arc::new(Session {
                id: id.clone(),
                facts: row.facts.clone(),
                actions,
                has_run: row.has_run.then_some(true),
                agent: row.agent(),
            })
        };
        let told = |id: &String, row: &std::sync::Arc<LocalSession>| {
            (row.facts.away != Some(true)).then(|| session(id, row))
        };
        let earlier = before.and_then(|(local, lists)| {
            let previous = local.list.as_ref()?;
            // (Told in the order of their ids, as they're made here.)
            lists.sessions.is_sorted_by(|a, b| a.id < b.id).then_some((previous, &local.ownership.frozen, lists))
        });
        let sessions: Vec<_> = match earlier {
            Some((previous, frozen, lists)) => {
                let (changed, gone) = list.sessions.changed_since(&previous.sessions, std::sync::Arc::ptr_eq);
                let mut touched: BTreeSet<&String> = changed.into_iter().map(|(id, _)| id).chain(gone).collect();
                touched.extend(frozen.symmetric_difference(&self.ownership.frozen));
                let mut sessions = Vec::with_capacity(lists.sessions.len() + touched.len());
                let mut kept = lists.sessions.iter().peekable();
                for id in touched {
                    while let Some(row) = kept.next_if(|row| row.id < *id) {
                        sessions.push(std::sync::Arc::clone(row));
                    }
                    kept.next_if(|row| row.id == *id);
                    sessions.extend(list.sessions.get(id.as_str()).and_then(|row| told(id, row)));
                }
                sessions.extend(kept.cloned());
                sessions
            }
            None => list.sessions.iter().filter_map(|(id, row)| told(id, row)).collect(),
        };
        let asks: BTreeMap<_, _> = list
            .needs_you
            .iter()
            .flatten()
            .map(|row| (&row.session, &row.asks))
            .collect();
        let waiting = sessions
            .iter()
            .filter(|row| waits(&row.facts))
            .map(|row| Waiting {
                session: row.id.clone(),
                ask_for_bot: list.sessions.get(&row.id).is_some_and(|local| local.ask_for_bot),
                since: row.facts.asked.clone().expect("waiting session has an ask"),
                title: row.facts.title.clone(),
                asks: asks
                    .get(&row.id)
                    .map_or_else(default_ask, |ask| (*ask).clone()),
                actions: if row.actions.is_empty() {
                    vec![]
                } else {
                    vec![GetKuvoSetupWaitingEventsStatus200WaitingItemActionsItem::Review]
                },
            })
            .collect();
        let queues = self
            .queues
            .iter()
            .filter(|row| self.holds(&row.session))
            .map(|row| {
                let mut row = row.clone();
                if self.ownership.frozen.contains(&row.session) {
                    row.actions.clear();
                }
                row
            })
            .collect();
        let projects = list
            .projects
            .iter()
            .map(|(directory, facts)| Project {
                directory: directory.clone(),
                facts: facts.clone(),
            })
            .collect();
        Some(Lists {
            sessions,
            projects,
            waiting,
            queues,
            catalog: Catalog::default(),
            agent_signed_in: self.agent_signed_in,
            accounts: self.accounts.clone(),
            asked: self.asked.clone(),
            bots: self.bots.clone(),
            pull_reason: list.pull_reason.clone(),
        })
    }
}

fn load_ownership(run: &Path) -> Ownership {
    let mut ownership = Ownership::default();
    crate::moves::locate(run, &mut ownership);
    if let Some(home) = run.parent() {
        for (id, folder) in matching_paths(&home.join("bots"), "bot_", None) {
            let Some(bot) = kept::read::<BotDescription>(&folder.join("bot.json")) else {
                continue;
            };
            let Ok(session) = fs::read_to_string(folder.join("session")) else {
                continue;
            };
            let session = session.trim();
            if bot.version == 1 && bot.id == id && !session.is_empty() {
                ownership.held.insert((RecordScope::Bot, id));
                ownership.held.insert((RecordScope::Bot, session.into()));
            }
        }
        ownership.held.extend(
            matching_paths(&home.join("groups"), "grp_", None)
                .filter(|(_, folder)| folder.join("group.json").is_file())
                .map(|(id, _)| (RecordScope::Group, id)),
        );
    }
    ownership
}

#[derive(Deserialize)]
struct BotDescription {
    id: String,
    #[serde(rename = "kuvo")]
    version: u32,
    #[serde(rename = "name")]
    _name: String,
}

pub(crate) fn matching_paths<'a>(
    directory: &Path,
    prefix: &'a str,
    extension: Option<&'a str>,
) -> impl Iterator<Item = (String, PathBuf)> + use<'a> {
    fs::read_dir(directory)
        .into_iter()
        .flatten()
        .filter_map(move |entry| {
            let entry = entry.ok()?;
            let name = entry.file_name().into_string().ok()?;
            let id = match extension {
                Some(ext) => name.strip_suffix(ext)?,
                None => &name,
            };
            let suffix = id.strip_prefix(prefix)?;
            (!suffix.is_empty() && suffix.bytes().all(|byte| byte.is_ascii_alphanumeric()))
                .then(|| (id.to_owned(), entry.path()))
        })
}

pub(crate) fn record(id: &str) -> (RecordScope, String) {
    let scope = if id.starts_with("bot_") {
        RecordScope::Bot
    } else if id.starts_with("grp_") {
        RecordScope::Group
    } else {
        RecordScope::Session
    };
    (scope, id.to_owned())
}

fn default_ask() -> Ask {
    Ask {
        kind: GetKuvoSessionsListStatus200NeedsYouItemAsksKind::Other,
        summary: "waits on you".into(),
    }
}

/// A line of the merged list (`kuvo/setup/sessions/list/events`).
pub type SidebarLine = routes::get_kuvo_setup_sessions_list_events::Status200;

/// The merged list's line after `before`: the sessions changed since (`gone`: those that left),
/// every other field whole; none when nothing changed. What a follower that asked for only what
/// changed (`changes=rows`) is told when the list was made whole again (`merged::MergedList`).
fn sidebar_changes(before: &SidebarLine, next: &SidebarLine) -> Option<SidebarLine> {
    let SidebarLine {
        pending_computers,
        at,
        full: _,
        sessions,
        gone: _,
        projects,
        project_order,
        start_project,
        archived_groups,
        needs_you,
        pending,
        pull_reasons,
        unread_sessions,
        chats,
        pinned,
    } = next;
    let changed: BTreeMap<String, Facts> = sessions
        .iter()
        .filter(|(id, facts)| before.sessions.get(*id) != Some(*facts))
        .map(|(id, facts)| (id.clone(), facts.clone()))
        .collect();
    let gone: Vec<String> = before.sessions.keys().filter(|id| !sessions.contains_key(*id)).cloned().collect();
    let same = changed.is_empty()
        && gone.is_empty()
        && *pending_computers == before.pending_computers
        && *at == before.at
        && *projects == before.projects
        && *project_order == before.project_order
        && *start_project == before.start_project
        && *archived_groups == before.archived_groups
        && *needs_you == before.needs_you
        && *pending == before.pending
        && *pull_reasons == before.pull_reasons
        && *unread_sessions == before.unread_sessions
        && *chats == before.chats
        && *pinned == before.pinned;
    (!same).then(|| SidebarLine {
        pending_computers: pending_computers.clone(),
        at: at.clone(),
        full: None,
        sessions: changed,
        gone: (!gone.is_empty()).then_some(gone),
        projects: projects.clone(),
        project_order: project_order.clone(),
        start_project: start_project.clone(),
        archived_groups: archived_groups.clone(),
        needs_you: needs_you.clone(),
        pending: pending.clone(),
        pull_reasons: pull_reasons.clone(),
        unread_sessions: unread_sessions.clone(),
        chats: chats.clone(),
        pinned: pinned.clone(),
    })
}

#[derive(Clone)]
pub struct Origin {
    pub computer: Computer,
    pub standing: Standing,
    pub here: bool,
    pub rental: bool,
}

impl Origin {
    pub fn remote(&self, actions: &[SessionAction]) -> RowComputer {
        RowComputer {
            id: self.computer.id.clone(),
            name: self.computer.name.clone(),
            away: self.away(),
            updating: self.standing.updating(),
            last_seen: self.last_seen(),
            actions: self.session_actions(actions),
        }
    }

    fn session_actions(&self, actions: &[SessionAction]) -> Vec<SessionAction> {
        if self.rental && self.standing.away() {
            actions.to_vec()
        } else { self.actions(actions) }
    }

    fn actions<T: Clone>(&self, actions: &[T]) -> Vec<T> {
        if self.standing.away() {
            vec![]
        } else {
            actions.to_vec()
        }
    }

    fn last_seen(&self) -> Option<Number> {
        if self.rental { return None; }
        self.standing.last_seen().map(Number::from)
    }

    /// Whether its rows are said to be away. A rented computer stopped while idle is on standby:
    /// it wakes by itself when its work is opened or sent, so it's never listed as away.
    fn away(&self) -> bool {
        self.standing.away() && !self.rental
    }
    fn here(&self) -> Option<bool> {
        self.here.then_some(true)
    }
}

impl View {
    /// The model names already heard from the other computers. An account row
    /// can be newer than its catalog (for example, just after signing out).
    pub fn other_models(&self) -> kuvo_engine::OtherModels {
        let mut nobody = self.local.agent_signed_in == Some(false);
        let mut computers = Vec::new();
        for member in self.roster.members_by_name() {
            let Some(copy) = self.lists.get(&member.key) else { nobody = false; continue };
            nobody &= copy.value.agent_signed_in == Some(false);
            if copy.value.agent_signed_in == Some(false) { continue; }
            let Some(told) = self.models.get(&member.key).filter(|told| told.received.is_some()) else { continue };
            let names = told.catalog.offered.models.iter().filter(|model| {
                copy.value.accounts.as_ref().is_some_and(|accounts| accounts.rows.iter().any(|row| {
                    row["id"] == model.provider_id && row["state"] == "signedIn"
                }))
            }).filter_map(|model| {
                let mut name = serde_json::to_value(model).ok()?;
                if name["side"] == "engine" {
                    let provider = copy.value.accounts.as_ref()?.rows.iter().find(|row| row["id"] == model.provider_id)?;
                    name["providerName"] = provider["name"].clone();
                }
                Some(name)
            }).collect();
            computers.push((told.received, names));
        }
        computers.sort_by_key(|(at, _)| std::cmp::Reverse(*at));
        kuvo_engine::OtherModels { nobody, computers: computers.into_iter().map(|(_, rows)| rows).collect() }
    }

    pub fn list_origins(&self, now: Millis) -> impl Iterator<Item = (&Lists, Origin)> {
        self.roster.members.iter().filter_map(move |peer| {
            let copy = self.lists.get(&peer.key)?;
            Some((
                &copy.value,
                Origin {
                    computer: peer.computer(),
                    standing: self.copy_standing(peer.key, copy.seen, now),
                    here: false,
                    rental: self.wakes_by_itself(&peer.key),
                },
            ))
        })
    }

    fn all_origins<'a>(
        &'a self,
        now: Millis,
        local: &'a Option<std::sync::Arc<Lists>>,
    ) -> impl Iterator<Item = (&'a Lists, Origin)> {
        local
            .iter()
            .map(|lists| {
                (
                    lists.as_ref(),
                    Origin {
                        computer: self.roster.local(),
                        standing: Standing::Live,
                        here: true,
                        rental: false,
                    },
                )
            })
            .chain(self.list_origins(now))
    }

    pub fn pending_lists(&self) -> Vec<Computer> {
        self.pending(FEATURE, |key| self.lists.contains_key(key))
    }

    /// Your other computers whose bots this box hasn't heard yet (`kuvo/bots`).
    pub fn pending_bots(&self) -> Vec<Computer> {
        self.pending(BOT_FEATURE, |key| {
            self.lists
                .get(key)
                .is_some_and(|copy| copy.value.bots.is_some())
        })
    }

    /// What each of your other computers last told this box of its bots, by computer as this box
    /// knows them: each named, with what it was doing as its lists said it (`activity`). One with
    /// no name isn't there: nothing to show it by.
    pub fn bots_told(&self, now: Millis) -> Vec<BotsTold<'_>> {
        self.roster
            .members
            .iter()
            .filter_map(|member| {
                let key = kuvo_wire::keys::encode(&member.key);
                let told = self.announced.get(&key)?;
                let seen = told.heard.unwrap_or(told.at);
                let quiet = self.reach.peer_is_away(&key, told.heard, now);
                let standing = self
                    .reach
                    .standing_of(&key, quiet, Some(seen), told.release(), now);
                Some(BotsTold {
                    computer: member,
                    heard: seen,
                    standing,
                    trash: told.trash.as_deref(),
                    bots: told
                        .list
                        .iter()
                        .filter(|agent| {
                            agent.kind == crate::directory::AgentKind::Bot
                                && agent.id.is_some()
                                && !agent.name.is_empty()
                        })
                        .collect(),
                    activity: self
                        .lists
                        .get(&member.key)
                        .and_then(|copy| copy.value.bots.as_ref()),
                })
            })
            .collect()
    }

    /// The confirmed sign-in fact from every accepted computer. Older peers may only
    /// have a model catalog; a free model alone is not a sign-in.
    pub fn agent_signed_in(&self, now: Millis) -> bool {
        self.all_origins(now, &self.local_lists).any(|(lists, _)| signed_in(lists))
    }

    /// Every computer's coding agents and their accounts, this one's first, then the others by
    /// name; one not heard of yet is among them, with none.
    pub fn accounts(&self, now: Millis) -> Vec<accounts::Told> {
        let here = accounts::Told {
            origin: Origin { computer: self.roster.local(), standing: Standing::Live, here: true, rental: false },
            accounts: self.local.accounts.clone(),
            checking: self.local.accounts.is_none(),
            older: false,
        };
        std::iter::once(here).chain(self.roster.members_by_name().into_iter().map(|member| {
            let accounts = self.lists.get(&member.key).and_then(|copy| copy.value.accounts.clone());
            let standing = self.standing(member.key, now);
            let older = accounts.is_none() && self.lacks(&member.key, accounts::FEATURE);
            accounts::Told {
                checking: accounts.is_none() && !older && standing == Standing::Live,
                accounts: accounts.or_else(|| self.earlier_accounts.get(&member.key).cloned()),
                origin: Origin { computer: member.computer(), standing, here: false, rental: self.wakes_by_itself(&member.key) },
                older,
            }
        })).collect()
    }

    /// Whether the bot whose conversation on the computer `key` is `session` has nothing to answer
    /// with: that computer says no coding agent is signed in there, and the conversation isn't on a
    /// model of OpenCode's, which may need none. Never while that computer hasn't said.
    pub fn needs_sign_in_on(&self, key: &str, session: Option<&str>, now: Millis) -> bool {
        let opencode = Some(kuvo_agents::accounts::AgentKind::OpenCode.provider());
        self.all_origins(now, &self.local_lists).filter(|(_, origin)| origin.computer.id == key).any(|(lists, _)| {
            let on_opencode = || lists.sessions.iter().any(|row| Some(row.id.as_str()) == session && row.agent.as_deref() == opencode);
            lists.agent_signed_in == Some(false) && !on_opencode()
        })
    }

    /// Has a normal session run on an accepted computer? Older peers still provide the
    /// running/unread evidence. New peers report the fact even after the user reads the reply.
    pub fn first_session_run(&self, now: Millis) -> bool {
        self.all_origins(now, &self.local_lists).any(|(lists, _)| lists.sessions.iter().any(|row| {
            matches!(row.facts.kind, Kind::Chat | Kind::Project)
                && (row.has_run == Some(true) || row.facts.running == Some(true) || row.facts.unread.is_some())
        }))
    }

    /// Only what the current owner offered on this specific row. These are
    /// suggestions for the menu. All mutations still run the owner's live checks.
    pub fn standby_menu(&self, from: &str, id: &str, now: Millis) -> Option<serde_json::Value> {
        use serde_json::json;
        let (lists, _) = self.list_origins(now).find(|(_, origin)| origin.computer.id == from && origin.rental)?;
        let row = lists.sessions.iter().find(|session| session.id == id)?;
        if !self.lists_owner(id, from, now) || !row.actions.contains(&SessionAction::Manage)
            || !matches!(row.facts.kind, Kind::Chat | Kind::Project)
        {
            return None;
        }
        let standing = kuvo_protocol::session_menu::Standing {
            archived: row.facts.archived == Some(true),
            pinned: row.facts.pinned == Some(true),
            can_move: row.facts.kind == Kind::Chat && row.facts.project.is_none()
                && row.facts.archived != Some(true) && row.facts.running != Some(true),
            ..Default::default()
        };
        // Only the owner's live question can name a worktree. If its words
        // differ, the client asks again before sending anything destructive.
        let confirm = kuvo_protocol::session_menu::delete_question(row.facts.title.as_deref().unwrap_or_default());
        let actions = kuvo_protocol::session_menu::actions(standing, confirm);
        let confirm = actions.iter().find_map(|action| action.get("confirm"))?;
        let sides: serde_json::Map<_, _> = lists.sessions.iter().filter(|s| s.facts.side_of.as_deref() == Some(id))
            .map(|s| (s.id.clone(), json!([s.facts.created, s.facts.updated, s.facts.title.as_deref().unwrap_or_default()]))).collect();
        let seen = json!({"confirm":confirm, "created":row.facts.created, "used":row.facts.updated, "sides":sides});
        Some(json!({"session": id, "actions": actions, "seen":seen}))
    }

    pub fn sessions(&self, now: Millis) -> routes::get_kuvo_setup_sessions_events::Status200 {
        let local = &self.local_lists;
        let mut sessions = Vec::new();
        let mut projects = Vec::new();
        for (lists, origin) in self.all_origins(now, local) {
            sessions.extend(
                lists
                    .sessions
                    .iter()
                    .filter(|row| self.lists_owner(&row.id, &origin.computer.id, now))
                    .map(|row| GetKuvoSetupSessionsEventsStatus200SessionsItem {
                        id: row.id.clone(),
                        facts: {
                            let mut facts = named_session(row.facts.clone(), row.agent.clone());
                            self.read_here(&origin.computer.id, &row.id, &mut facts);
                            facts
                        },
                        actions: origin.session_actions(&row.actions),
                        computer: origin.computer.clone(),
                        away: origin.away(),
                        last_seen: origin.last_seen(),
                        updating: origin.standing.updating(),
                        here: origin.here(),
                    }),
            );
            projects.extend(lists.projects.iter().map(|row| {
                GetKuvoSetupSessionsEventsStatus200ProjectsItem {
                    directory: row.directory.clone(),
                    facts: named_project(&row.directory, row.facts.clone()),
                    computer: origin.computer.clone(),
                    away: origin.away(),
                    last_seen: origin.last_seen(),
                    updating: origin.standing.updating(),
                    here: origin.here(),
                }
            }));
        }
        sessions.sort_by(|a, b| newest(&a.facts.updated, &b.facts.updated).then(a.id.cmp(&b.id)));
        routes::get_kuvo_setup_sessions_events::Status200 {
            sessions,
            projects,
            pending_computers: Some(self.pending_lists()),
        }
    }

    pub fn waiting(&self, now: Millis) -> routes::get_kuvo_setup_waiting_events::Status200 {
        let local = &self.local_lists;
        let mut rows = Vec::new();
        for (lists, origin) in self.all_origins(now, local) {
            rows.extend(
                lists
                    .waiting
                    .iter()
                    .filter(|row| self.lists_owner(&row.session, &origin.computer.id, now))
                    .map(|row| GetKuvoSetupWaitingEventsStatus200WaitingItem {
                        session: row.session.clone(),
                        since: row.since.clone(),
                        title: row.title.clone(),
                        asks: row.asks.clone(),
                        actions: origin.actions(&row.actions),
                        computer: origin.computer.clone(),
                        away: origin.away(),
                        last_seen: origin.last_seen(),
                        updating: origin.standing.updating(),
                        here: origin.here(),
                    }),
            );
        }
        rows.sort_by(|a, b| newest(&a.since, &b.since));
        routes::get_kuvo_setup_waiting_events::Status200 {
            waiting: rows,
            pending_computers: Some(self.pending_lists()),
        }
    }

    pub fn queues(&self, now: Millis) -> routes::get_kuvo_setup_queues_events::Status200 {
        let local = &self.local_lists;
        let mut queues = Vec::new();
        for (lists, origin) in self.all_origins(now, local) {
            queues.extend(
                lists
                    .queues
                    .iter()
                    .filter(|row| self.lists_owner(&row.session, &origin.computer.id, now))
                    .map(|row| GetKuvoSetupQueuesEventsStatus200QueuesItem {
                        session: row.session.clone(),
                        queue: row.queue.clone(),
                        actions: origin.actions(&row.actions),
                        computer: origin.computer.clone(),
                        away: origin.away(),
                        last_seen: origin.last_seen(),
                        updating: origin.standing.updating(),
                        here: origin.here(),
                    }),
            );
        }
        routes::get_kuvo_setup_queues_events::Status200 {
            queues,
            pending_computers: Some(self.pending_lists()),
        }
    }

    pub fn runs_on(&self, now: Millis) -> routes::get_kuvo_setup_runs_on_events::Status200 {
        let models = |told: Option<&std::sync::Arc<ToldModels>>| told.map(|told| told.catalog.clone()).unwrap_or_default();
        let own = models(self.local.models.as_ref());
        let here = GetKuvoSetupRunsOnEventsStatus200ComputersItem {
            computer: self.roster.local(),
            agents: own.agents,
            offered: own.offered,
            here: Some(true),
            pending: self.local.models.is_none().then_some(true),
            away: None,
            last_seen: None,
            updating: None,
        };
        let computers = std::iter::once(here)
            .chain(self.list_origins(now).map(|(_, origin)| {
                let catching_up = self.in_bridge_handoff(&origin.computer.id);
                let standing = match origin.standing {
                    Standing::Live if catching_up => Standing::Updating,
                    current => current,
                };
                // (What its lists carry may be from long ago.)
                let told = kuvo_wire::keys::decode_exact::<32>(&origin.computer.id)
                    .filter(|key| self.advertises(key, MODELS_FEATURE))
                    .and_then(|key| self.models.get(&key));
                let catalog = models(told);
                GetKuvoSetupRunsOnEventsStatus200ComputersItem {
                    computer: origin.computer.clone(),
                    agents: catalog.agents,
                    offered: catalog.offered,
                    here: None,
                    pending: None,
                    away: (standing != Standing::Live && !(origin.rental && standing.away())).then_some(true),
                    last_seen: origin.last_seen(),
                    updating: standing.updating(),
                }
            }))
            .collect();
        routes::get_kuvo_setup_runs_on_events::Status200 {
            computers,
            pending_computers: Some(self.pending_lists()),
        }
    }

    /// The local ownership view's moving and departed conversations, without rereading a
    /// move journal or visiting every session for each list line.
    pub(crate) fn read_excluded(&self) -> BTreeSet<String> {
        let ownership = &self.local.ownership;
        let mut excluded = ownership.frozen.clone();
        for ((scope, id), moved) in &ownership.journal {
            if *scope == RecordScope::Session
                && Some(*ownership.replacements.get(&moved.key).unwrap_or(&moved.key)) != self.roster.here
            {
                excluded.insert(id.clone());
            }
        }
        excluded
    }

    pub fn sidebar(
        &self,
        now: Millis,
    ) -> Option<routes::get_kuvo_setup_sessions_list_events::Status200> {
        self.sidebar_made(now).map(|made| made.line)
    }

    /// Name a peer row the same way on the first read and on every edit.
    fn peer_session(&self, row: &Session, origin: &Origin, local: &Computer) -> Facts {
        let mut facts = named_session(row.facts.clone(), row.agent.clone());
        facts.computer = Some(origin.computer.clone());
        facts.on = Some(origin.remote(&row.actions));
        self.read_here(&origin.computer.id, &row.id, &mut facts);
        in_home_project(facts, local)
    }

    /// A follower keeps the first merge and applies subsequent row changes to it.
    fn sidebar_made(&self, now: Millis) -> Option<merged::Made> {
        let pending_computers = self.pending_lists();
        let local = self.roster.local();
        let local_list = self.local.list.as_ref();
        if local_list.is_none() && self.lists.is_empty() && pending_computers.is_empty() {
            return None;
        }
        let mut peers = merged::PeerParts::default();
        let mut sessions: BTreeMap<_, _> = local_list
            .iter()
            .flat_map(|list| list.sessions.iter())
            .chain(self.still_left(now))
            .map(|(id, row)| {
                // The engine counted a visitor on the host's unprefixed
                // page. Recut that page too, even if it will now be empty.
                if row.facts.home.is_some() && let Some(key) = &row.facts.project {
                    peers.visiting.entry(key.clone()).or_default();
                }
                (id.clone(), local_session(row, &local))
            })
            .collect();
        let mut projects: BTreeMap<_, _> = local_list
            .iter()
            .flat_map(|list| list.projects.iter())
            .map(|(id, facts)| {
                let mut facts = facts.clone();
                facts.computer = Some(local.clone());
                (id.clone(), named_project(id, facts))
            })
            .collect();
        let mut archived_groups = archived(&sessions, &projects);
        let local_archived = archived_groups.clone();
        let mut needs: BTreeMap<_, _> = local_list
            .map(|list| {
                list.needs_you.clone().unwrap_or_else(|| {
                    sessions
                        .iter()
                        .filter(|(_, facts)| needs_you(facts))
                        .map(|(id, _)| NeedsYou {
                            session: id.clone(),
                            asks: default_ask(),
                        })
                        .collect()
                })
            })
            .unwrap_or_default()
            .into_iter()
            .map(|row| (row.session.clone(), row))
            .collect();

        let mut pull_reasons = BTreeMap::new();
        if let Some(reason) = local_list.and_then(|list| list.pull_reason.as_ref()) {
            pull_reasons.insert(local.id.clone(), reason.clone());
        }
        let mut origins = Vec::new();
        for (lists, origin) in self.list_origins(now) {
            if let Some(reason) = &lists.pull_reason {
                pull_reasons.insert(origin.computer.id.clone(), reason.clone());
                peers.pull_reasons.insert(origin.computer.id.clone(), reason.clone());
            }
            let mut remote = BTreeMap::new();
            for row in &lists.sessions {
                let moved_here = self
                    .moved(&row.id, now)
                    .is_some_and(|owner| owner == origin.computer.id);
                if sessions.get(&row.id).is_some_and(|before| {
                    !(before.away == Some(true) && before.on.is_none() && moved_here)
                }) || !self.lists_owner(&row.id, &origin.computer.id, now)
                {
                    continue;
                }
                let facts = self.peer_session(row, &origin, &local);
                if facts.archived == Some(true) {
                    remote.insert(row.id.clone(), facts.clone());
                }
                sessions.insert(row.id.clone(), facts);
            }
            for row in &lists.waiting {
                if sessions
                    .get(&row.session)
                    .is_some_and(|facts| facts.computer.as_ref() == Some(&origin.computer)
                        && matches!(facts.kind, Kind::Chat | Kind::Project))
                {
                    let need = NeedsYou {
                        session: row.session.clone(),
                        asks: row.asks.clone(),
                    };
                    peers.needs.push(need.clone());
                    needs.insert(row.session.clone(), need);
                }
            }
            origins.push((lists, origin, remote));
        }
        // A visiting session can arrive before or after its home computer's
        // list. Choose the owner of each row before cutting any project page.
        let mut by_home = BTreeMap::<&str, Vec<_>>::new();
        for (id, facts) in &sessions {
            if let Some(home) = shared_project_home(facts) {
                by_home.entry(home).or_default().push((id, facts));
            }
        }
        if let Some(away) = by_home.remove(local.id.as_str()) {
            for (_, facts) in away {
                if let Some(key) = &facts.project {
                    peers.visiting.entry(key.clone()).or_default();
                }
            }
        }
        if !peers.visiting.is_empty() {
            for (id, facts) in &sessions {
                peers.track(id, facts, true);
            }
            peers.local_pages(&sessions, &mut projects);
        }
        let project_order = ordered_projects(&projects);
        for (lists, origin, remote) in origins {
            let rows = by_home.remove(origin.computer.id.as_str()).unwrap_or_default();
            let remote_projects = peer_projects(rows.into_iter(), lists, &origin);
            let remote_archived = archived(&remote, &remote_projects);
            peers.archived.extend(remote_archived.iter().cloned());
            archived_groups.extend(remote_archived);
            peers.projects.extend(remote_projects.iter().map(|(key, facts)| (key.clone(), facts.clone())));
            projects.extend(remote_projects);
        }
        let leads = sub_sessions::Leads::tell(&mut sessions);
        let mut needs_you: Vec<_> = needs.into_values().filter(|need| !sessions.get(&need.session).is_some_and(of_group_chat)).collect();
        needs_you.sort_by(|a, b| {
            let at = |id: &str| {
                sessions
                    .get(id)
                    .and_then(|facts| facts.asked.as_ref())
                    .and_then(Number::as_f64)
                    .unwrap_or_default()
            };
            at(&b.session)
                .total_cmp(&at(&a.session))
                .then(a.session.cmp(&b.session))
        });
        let excluded = self.read_excluded();
        let unread = kuvo_protocol::session_unread::targets(
            sessions.iter().map(|(id, facts)| (id.as_str(), unread_row(facts))),
            |id| sessions.get(id).map(unread_row),
            |id| sessions.get(id).is_some_and(|facts| facts.on.is_some() || !excluded.contains(id)),
        );
        let line = routes::get_kuvo_setup_sessions_list_events::Status200 {
            unread_sessions: Some(unread.into_iter().map(|target| GetKuvoSessionsListStatus200UnreadSessionsItem {
                session: target.session, root: target.root, project: target.project, unread: target.unread.into(), by_bot: None,
            }).collect()),
            chats: Some(cut_list(sessions.iter().filter(|(_, facts)| in_chats(facts)), FIRST_SHOWN)),
            pinned: Some(cut_list(sessions.iter().filter(|(_, facts)| in_pinned(facts)), FIRST_SHOWN)),
            at: local_list.map_or_else(
                || "peers".into(),
                |list| format!("{}.{}", list.epoch, list.seq),
            ),
            full: Some(true),
            gone: None,
            sessions,
            projects,
            start_project: Some(
                project_order
                    .first()
                    .cloned()
                    .map_or(Nullable::Null(Null), Nullable::Value),
            ),
            project_order: Some(project_order),
            archived_groups,
            needs_you,
            pending: local_list
                .and_then(|list| list.pending.clone())
                .filter(|pending| !pending.is_empty()),
            pending_computers: Some(pending_computers),
            pull_reasons: (!pull_reasons.is_empty()).then_some(pull_reasons),
        };
        Some(merged::Made { line, peers, leads, local_archived })
    }

    pub fn waiting_counts(
        &self,
        now: Millis,
    ) -> Option<routes::get_kuvo_setup_waiting_counts::Status200> {
        let listing = self.sidebar(now)?;
        let asked = listing.sessions.iter().filter(|(_, facts)| facts.asked.is_some()).map(|(id, _)| id.as_str()).collect();
        self.waiting_counts_of(&listing, &asked, now)
    }

    /// What waits on you (`waiting_counts`), from the merged list as it is (`listing`), and those
    /// of its sessions that ask (`asked`): only they can wait.
    pub(crate) fn waiting_counts_of(
        &self,
        listing: &SidebarLine,
        asked: &BTreeSet<&str>,
        now: Millis,
    ) -> Option<routes::get_kuvo_setup_waiting_counts::Status200> {
        let queue_waiting = self.queue_waiting.as_ref()?;
        // Keep all asks on the sidebar. Only the ones for the user count on the Dock.
        let mut for_bots = BTreeSet::new();
        for (lists, origin) in self.all_origins(now, &self.local_lists) {
            for row in lists.waiting.iter().filter(|row| row.ask_for_bot) {
                if listing.sessions.get(&row.session).and_then(|facts| facts.computer.as_ref()) == Some(&origin.computer) {
                    for_bots.insert(row.session.as_str());
                }
            }
        }
        // Each bot asking, with its own conversation.
        let mut bots = BTreeMap::new();
        if let Some(local) = &self.local.bots {
            bots.extend(
                local
                    .iter()
                    .filter(|(_, bot)| number(&bot.now.asking) > 0.0)
                    .map(|(id, bot)| (id.clone(), &bot.session)),
            );
        }
        for (lists, origin) in self.list_origins(now) {
            bots.extend(
                lists
                    .bots
                    .iter()
                    .flatten()
                    .filter(|(_, bot)| {
                        number(&bot.now.asking) > 0.0
                            && listing
                                .sessions
                                .get(&bot.session)
                                .and_then(|facts| facts.computer.as_ref())
                                == Some(&origin.computer)
                    })
                    .map(|(id, bot)| (id.clone(), &bot.session)),
            );
        }
        let (asking, waiting): (BTreeSet<_>, Vec<_>) = asked
            .iter()
            .filter_map(|id| listing.sessions.get_key_value(*id))
            .filter(|(_, facts)| waits(facts))
            .unzip();
        let counted: BTreeSet<_> = waiting
            .iter()
            .flat_map(|facts| {
                facts.bot.iter().chain(
                    facts
                        .line
                        .iter()
                        .flatten()
                        .filter_map(|id| listing.sessions.get(id)?.bot.as_ref()),
                )
            })
            .collect();
        // (A bot whose own conversation asks is counted with it.)
        let dock = asking.iter().filter(|id| !for_bots.contains(id.as_str())).count()
            + bots
                .iter()
                .filter(|(id, session)| !counted.contains(id) && !asking.contains(*session))
                .count();
        let queue = queue_waiting
            .items
            .iter()
            .filter(|item| {
                item.needs_you || item.sessions.iter().any(|id| {
                    listing.sessions.get(id).is_some_and(|facts| {
                        facts.asked.is_some()
                            && !for_bots.contains(id.as_str())
                            && facts.archived != Some(true)
                            && facts.away != Some(true)
                    })
                })
            })
            .count();
        let mut pending: BTreeMap<_, _> = listing
            .pending_computers
            .iter()
            .flatten()
            .cloned()
            .chain(self.pending(BOT_FEATURE, |key| {
                self.lists
                    .get(key)
                    .is_some_and(|copy| copy.value.bots.is_some())
            }))
            .chain(self.pending(QUEUE_FEATURE, |key| queue_waiting.copies.contains(key)))
            .map(|computer| (computer.id.clone(), computer))
            .collect();
        let mut pending: Vec<_> = std::mem::take(&mut pending).into_values().collect();
        pending.sort_by(|a, b| {
            a.name
                .to_lowercase()
                .cmp(&b.name.to_lowercase())
                .then(a.id.cmp(&b.id))
        });
        // (Sessions counts chats and projects; a bot's own conversation asking is the bot's, under
        // Bots, and the dock counts each once.)
        let sessions = waiting.iter().filter(|facts| needs_you(facts)).count();
        Some(routes::get_kuvo_setup_waiting_counts::Status200 {
            sessions: sessions.into(),
            bots: bots.len().into(),
            queue: queue.into(),
            dock: Some(dock.into()),
            pending_computers: Some(pending),
        })
    }
}

/// A computer's confirmed sign-in fact. An older peer may only have a model catalog; a free model
/// alone is not a sign-in.
fn signed_in(lists: &Lists) -> bool {
    lists.agent_signed_in.unwrap_or_else(|| {
        let offered = &lists.catalog.offered;
        offered.listing.as_ref().is_some_and(|listing| !listing.is_empty()) ||
            offered.models.iter().any(|model| {
                model.provider_id != "auto" && model.free != Some(true)
                    && model.retiring != Some(true) && model.hidden != Some(true)
            })
    })
}

fn number(value: &Number) -> f64 {
    value.as_f64().unwrap_or_default()
}

fn newest(a: &Number, b: &Number) -> std::cmp::Ordering {
    number(b).total_cmp(&number(a))
}

pub(crate) fn unread_row(facts: &Facts) -> kuvo_protocol::session_unread::Row<'_> {
    use kuvo_protocol::session_unread::{Kind as Mark, Row};
    Row {
        kind: match facts.kind {
            Kind::Project => Mark::Project,
            Kind::Chat => Mark::Chat,
            Kind::Subagent => Mark::Subagent,
            Kind::Bot => Mark::Bot,
            _ => Mark::Other,
        },
        parent: facts.parent.as_deref(),
        project: (facts.kind == Kind::Project).then(|| facts.project.as_deref().unwrap_or(&facts.directory)),
        computer: facts.computer.as_ref().map(|computer| computer.id.as_str()),
        unread: facts.unread.as_ref().filter(|_| !of_group_chat(facts)).and_then(Number::as_u64),
        archived: facts.archived == Some(true),
        away: facts.away == Some(true) || facts.on.as_ref().is_some_and(|on|
            on.away || !on.actions.contains(&SessionAction::Open)),
    }
}

fn needs_you(facts: &Facts) -> bool {
    waits(facts) && matches!(facts.kind, Kind::Chat | Kind::Project)
}

fn waits(facts: &Facts) -> bool {
    facts.asked.is_some()
        && matches!(facts.kind, Kind::Chat | Kind::Project | Kind::Bot)
        && facts.archived != Some(true)
        && facts.away != Some(true)
}

/// A folder's own name, on whichever computer it is: a Windows path's parts end at either slash.
fn base_name(path: &str) -> &str {
    let bytes = path.as_bytes();
    let drive = bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && matches!(bytes[2], b'\\' | b'/');
    let ends: &[char] = if drive || path.starts_with("\\\\") { &['/', '\\'] } else { &['/'] };
    path.trim_end_matches(ends)
        .rsplit(ends)
        .next()
        .filter(|part| !part.is_empty())
        .unwrap_or(path)
}

/// A session's row with the words to show for it (`displayTitle`), its title kept as it is, and the
/// coding agent it runs on. (Made here for another computer's row too: one from an earlier Kuvo says
/// none.)
fn named_session(mut facts: Facts, agent: Option<String>) -> Facts {
    facts.agent = agent;
    facts.display_title = Some(kuvo_protocol::display_words::session_title(facts.title.as_deref()).to_owned());
    facts
}

/// The project in `directory` with the name to show for it (`displayName`): its own, else its
/// folder's.
fn named_project(directory: &str, mut facts: ProjectFacts) -> ProjectFacts {
    facts.display_name = Some(facts.name.as_deref().filter(|name| !name.is_empty()).unwrap_or_else(|| base_name(directory)).to_owned());
    facts
}

/// Whether Chats lists a session: a conversation of no project, on any of your computers.
fn in_chats(facts: &Facts) -> bool {
    facts.kind == Kind::Chat && facts.archived != Some(true) && !of_group_chat(facts)
}

/// Made to take part in a group chat. It's opened from there, and that chat's row shows what it
/// needs: only Pinned lists it, where you pinned it.
fn of_group_chat(facts: &Facts) -> bool {
    facts.group_chat.is_some()
}

/// Whether what a session asks shows on the group chat it was made for.
pub(crate) fn asks_in_group_chat(facts: &Facts) -> bool {
    of_group_chat(facts) && waits(facts)
}

/// Whether Pinned lists a session.
fn in_pinned(facts: &Facts) -> bool {
    facts.pinned == Some(true) && facts.archived != Some(true) && matches!(facts.kind, Kind::Chat | Kind::Project)
}

/// How many sessions a list shows before "Show more".
const FIRST_SHOWN: usize = 6;
/// The most a list shows however often it's opened.
const MOST_SHOWN: usize = 5000;

#[cfg(test)]
thread_local! {
    static CUTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Chats' or Pinned's rows as they show, pinned first, then the newest, cut at `shown`. "Show more"
/// adds all the rest at once; its cursor names this list, of all your computers (`m`), beside the
/// one `kuvo/sessions/list` gives for this computer's alone.
fn cut_list<'a>(rows: impl Iterator<Item = (&'a String, &'a Facts)>, shown: usize) -> CutList {
    #[cfg(test)]
    CUTS.set(CUTS.get() + 1);
    let mut rows: Vec<_> = rows.collect();
    let total = rows.len();
    let updated = rows
        .iter()
        .map(|(_, facts)| &facts.updated)
        .max_by(|a, b| number(a).total_cmp(&number(b)))
        .cloned();
    let order = |(id, a): &(&String, &Facts), (other, b): &(&String, &Facts)| {
        (b.pinned == Some(true))
            .cmp(&(a.pinned == Some(true)))
            .then(newest(&a.updated, &b.updated))
            .then(id.cmp(other))
    };
    if shown < total {
        rows.select_nth_unstable_by(shown, order);
        rows.truncate(shown);
    }
    rows.sort_by(order);
    let count = total.min(MOST_SHOWN).saturating_sub(shown);
    CutList {
        shown: rows.into_iter().map(|(id, _)| id.clone()).collect(),
        total: total.into(),
        updated,
        more: (count > 0).then(|| GetKuvoSessionsListStatus200ChatsMore {
            cursor: format!("m{MOST_SHOWN}.0"),
            count: count.into(),
        }),
        by_bots: None,
    }
}

fn ordered_projects(projects: &BTreeMap<String, ProjectFacts>) -> Vec<String> {
    let mut rows: Vec<_> = projects.iter().collect();
    rows.sort_by(|(a, one), (b, two)| {
        let one_at = one.updated.as_ref().map_or(0.0, number);
        let two_at = two.updated.as_ref().map_or(0.0, number);
        let one_name = one
            .name
            .as_deref()
            .unwrap_or_else(|| base_name(a))
            .to_lowercase();
        let two_name = two
            .name
            .as_deref()
            .unwrap_or_else(|| base_name(b))
            .to_lowercase();
        two_at
            .total_cmp(&one_at)
            .then(one_name.cmp(&two_name))
            .then(a.cmp(b))
    });
    rows.into_iter().map(|(id, _)| id.clone()).collect()
}

fn archived(
    sessions: &BTreeMap<String, Facts>,
    projects: &BTreeMap<String, ProjectFacts>,
) -> Vec<GetKuvoSessionsListStatus200ArchivedGroupsItem> {
    use GetKuvoSessionsListStatus200ArchivedGroupsItemKind as Archive;
    let mut rows: Vec<_> = sessions
        .iter()
        .filter(|(_, facts)| facts.archived == Some(true) && facts.away != Some(true))
        .collect();
    rows.sort_by(|(id, a), (other, b)| newest(&a.updated, &b.updated).then(id.cmp(other)));
    let mut groups: Vec<GetKuvoSessionsListStatus200ArchivedGroupsItem> = vec![];
    for (id, facts) in rows {
        let kind = match facts.kind {
            Kind::Chat => Archive::Chat,
            Kind::Project => Archive::Project,
            Kind::Bot => Archive::Bot,
            _ => continue,
        };
        // (Chats have no folder in common, often one each: a computer's are one group.)
        let directory = match kind {
            Archive::Chat => "",
            _ => facts.project.as_ref().unwrap_or(&facts.directory),
        };
        if let Some(group) = groups
            .iter_mut()
            .find(|group| group.kind == kind && group.directory == directory)
        {
            group.sessions.push(id.clone());
            continue;
        }
        let title = if kind == Archive::Chat {
            "Chats".into()
        } else {
            projects
                .get(directory)
                .and_then(|project| project.name.clone())
                .unwrap_or_else(|| base_name(directory).into())
        };
        groups.push(GetKuvoSessionsListStatus200ArchivedGroupsItem {
            directory: directory.to_owned(),
            kind,
            title,
            sessions: vec![id.clone()],
        });
    }
    groups
}

fn rank(facts: &Facts) -> u8 {
    if facts.pinned == Some(true) {
        0
    } else if facts.away != Some(true) && (facts.asked.is_some() || at_work(facts)) {
        1
    } else {
        2
    }
}

pub fn page(
    sessions: &BTreeMap<String, Facts>,
    project: &str,
    shown: usize,
    step: u32,
) -> routes::get_kuvo_sessions_page::Status200 {
    page_beside(sessions, project, shown, step, &sub_sessions::Under::default())
}

/// A page of a list as `list_under` makes it, or of only the sessions bots started.
pub(crate) fn page_listed(
    view: &View,
    now: Millis,
    project: &str,
    shown: usize,
    step: u32,
    listed: Beside,
) -> Option<routes::get_kuvo_sessions_page::Status200> {
    let made = view.sidebar_made(now)?;
    let sessions = &made.line.sessions;
    let mut page = match listed {
        Beside::All => page(sessions, project, shown, step),
        Beside::Under => page_beside(sessions, project, shown, step, &made.leads.under(sessions)),
        Beside::BotsApart => page_beside(sessions, project, shown, step, &without_bots(&made.leads, sessions, &by_bots(sessions))),
        Beside::ByBots => page_by_bots(sessions, project, shown, step),
    };
    if let Nullable::Value(more) = &mut page.more {
        more.cursor = listed.cursor(&more.cursor);
    }
    Some(page)
}

/// The sessions a project or Chats lists that a bot started, itself or by one it started: their rows
/// are the bots' own, but one you pinned stays among yours.
fn by_bots(sessions: &BTreeMap<String, Facts>) -> BTreeMap<&str, &Facts> {
    let a_bots = |facts: &Facts| facts.bot.is_some();
    sessions
        .iter()
        .filter(|(_, facts)| {
            matches!(facts.kind, Kind::Project | Kind::Chat)
                && facts.pinned != Some(true)
                && facts.archived != Some(true)
                && !of_group_chat(facts)
                && (a_bots(facts) || facts.line.iter().flatten().any(|id| sessions.get(id).is_some_and(a_bots)))
        })
        .map(|(id, facts)| (id.as_str(), facts))
        .collect()
}

/// The rows left out of your own lists where the sessions bots started are apart.
fn without_bots<'a>(leads: &'a sub_sessions::Leads, sessions: &'a BTreeMap<String, Facts>, by_bots: &BTreeMap<&'a str, &'a Facts>) -> sub_sessions::Under<'a> {
    let mut under = leads.under(sessions);
    under.rows.extend(by_bots.keys());
    under
}

/// The sessions bots started in a project, or in Chats: those waiting on you, those at work, then
/// the newest.
fn page_by_bots(sessions: &BTreeMap<String, Facts>, project: &str, shown: usize, step: u32) -> routes::get_kuvo_sessions_page::Status200 {
    let mut rows: Vec<_> = by_bots(sessions)
        .into_iter()
        .filter(|(_, facts)| match facts.kind {
            Kind::Chat => project == "chats",
            _ => facts.project.as_deref() == Some(project),
        })
        .collect();
    let rank = |facts: &Facts| match facts.away {
        Some(true) => 2,
        _ if facts.asked.is_some() => 0,
        _ if at_work(facts) => 1,
        _ => 2,
    };
    rows.sort_by(|(id, a), (other, b)| rank(a).cmp(&rank(b)).then(newest(&a.updated, &b.updated)).then(id.cmp(other)));
    let total = rows.len();
    let count = total.saturating_sub(shown).min(10 << step).min(MOST_SHOWN - shown);
    routes::get_kuvo_sessions_page::Status200 {
        project: project.into(),
        sessions: rows.into_iter().take(shown).map(|(id, _)| id.to_owned()).collect(),
        total: total.into(),
        more: (count > 0)
            .then(|| GetKuvoSessionsListStatus200ProjectsItemMore { cursor: format!("s{}.{}", shown + count, step + 1), count: count.into() })
            .map_or(Nullable::Null(Null), Nullable::Value),
    }
}

/// How many sessions bots started in each project (by its key) and in Chats (none).
fn counts_by_bots<'a>(by_bots: &BTreeMap<&str, &'a Facts>) -> BTreeMap<Option<&'a str>, ByBots> {
    let mut counts: BTreeMap<Option<&str>, [u64; 3]> = BTreeMap::new();
    for facts in by_bots.values() {
        let place = if facts.kind == Kind::Chat { None } else { Some(facts.project.as_deref().unwrap_or(&facts.directory)) };
        let [total, working, unread] = counts.entry(place).or_default();
        *total += 1;
        *working += u64::from(facts.away != Some(true) && facts.asked.is_none() && at_work(facts));
        *unread += u64::from(facts.away != Some(true) && facts.unread.is_some());
    }
    counts
        .into_iter()
        .map(|(place, [total, working, unread])| (place, ByBots { total: total.into(), working: working.into(), unread: unread.into() }))
        .collect()
}

/// The lists as a client that keeps the sessions bots started apart draws them (`bots=apart`):
/// without those rows, with how many there are. A project is as new as your own newest session
/// there, so none moves because a bot works.
fn list_apart(
    sessions: &BTreeMap<String, Facts>,
    by_bots: &BTreeMap<&str, &Facts>,
    projects: &mut BTreeMap<String, ProjectFacts>,
    chats: &mut Option<CutList>,
) {
    let mut counts = counts_by_bots(by_bots);
    if let Some(chats) = chats {
        chats.by_bots = counts.remove(&None);
    }
    if counts.is_empty() { return; }
    let mut own: BTreeMap<&str, &Number> = BTreeMap::new();
    for (_, facts) in sessions.iter().filter(|(id, facts)| in_projects(facts) && !by_bots.contains_key(id.as_str())) {
        let updated = own.entry(facts.project.as_deref().unwrap_or(&facts.directory)).or_insert(&facts.updated);
        if number(&facts.updated) > number(updated) {
            *updated = &facts.updated;
        }
    }
    for (key, facts) in projects {
        if let Some(count) = counts.remove(&Some(key.as_str())) {
            facts.by_bots = Some(count);
            facts.updated = own.get(key.as_str()).map(|updated| (*updated).clone());
        }
    }
}

/// The projects' lists and Chats for a client that draws what a session started under it
/// (`started=under`): such a row is only there, not beside it too (`sub_sessions::Under`). Pinned
/// is as it was. With `bots=apart` the sessions bots started are left out too (`list_apart`).
fn list_under(
    leads: &sub_sessions::Leads,
    sessions: &BTreeMap<String, Facts>,
    projects: &mut BTreeMap<String, ProjectFacts>,
    chats: &mut Option<CutList>,
    unread: &mut Option<Vec<GetKuvoSessionsListStatus200UnreadSessionsItem>>,
    listed: Beside,
) {
    let by_bots = if listed == Beside::BotsApart { by_bots(sessions) } else { BTreeMap::new() };
    let under = without_bots(leads, sessions, &by_bots);
    let rows = || under.rows.iter().filter_map(|id| sessions.get(*id));
    let fewer: BTreeSet<&str> = rows().filter(|facts| facts.kind == Kind::Project).filter_map(|facts| facts.project.as_deref()).collect();
    // (Every project's rows in one pass over them all, however many projects there are.)
    let mut listed_in: BTreeMap<&str, Vec<(&String, &Facts)>> = fewer.iter().map(|key| (*key, Vec::new())).collect();
    if !listed_in.is_empty() {
        for (id, facts) in sessions.iter().filter(|(id, facts)| in_projects(facts) && !under.rows.contains(id.as_str())) {
            if let Some(rows) = facts.project.as_deref().and_then(|key| listed_in.get_mut(key)) {
                rows.push((id, facts));
            }
        }
    }
    for (key, facts) in &mut *projects {
        if let Some(rows) = listed_in.remove(key.as_str()) {
            let page = page_of(rows, key, FIRST_SHOWN, 0, &under);
            facts.shown = Some(page.sessions);
            facts.total = Some(page.total);
            facts.more = match page.more {
                Nullable::Value(more) => Some(more),
                Nullable::Null(_) => None,
            };
        }
        if let Some(more) = &mut facts.more {
            more.cursor = listed.cursor(&more.cursor);
        }
    }
    if rows().any(|facts| facts.kind == Kind::Chat) {
        *chats = Some(cut_list(sessions.iter().filter(|(id, facts)| in_chats(facts) && !under.rows.contains(id.as_str())), FIRST_SHOWN));
    }
    if let Some(more) = chats.as_mut().and_then(|chats| chats.more.as_mut()) {
        more.cursor = listed.cursor(&more.cursor);
    }
    if listed == Beside::BotsApart {
        list_apart(sessions, &by_bots, projects, chats);
        for target in unread.iter_mut().flatten().filter(|target| by_bots.contains_key(target.root.as_str())) {
            target.by_bot = Some(true);
        }
    }
}

/// A page of a list without the rows that are only `under` another.
fn page_beside(
    sessions: &BTreeMap<String, Facts>,
    project: &str,
    shown: usize,
    step: u32,
    under: &sub_sessions::Under,
) -> routes::get_kuvo_sessions_page::Status200 {
    // (A project's key is a whole path: never one of these.)
    let holds: Option<fn(&Facts) -> bool> = match project {
        "chats" => Some(in_chats),
        "pinned" => Some(in_pinned),
        _ => None,
    };
    if let Some(holds) = holds {
        let beside = |id: &str| project == "pinned" || !under.rows.contains(id);
        let list = cut_list(sessions.iter().filter(|(id, facts)| holds(facts) && beside(id)), shown);
        return routes::get_kuvo_sessions_page::Status200 {
            project: project.into(),
            sessions: list.shown,
            total: list.total,
            more: list.more.map_or(Nullable::Null(Null), Nullable::Value),
        };
    }
    let rows = sessions
        .iter()
        .filter(|(id, facts)| in_projects(facts) && facts.project.as_deref() == Some(project) && !under.rows.contains(id.as_str()))
        .collect();
    page_of(rows, project, shown, step, under)
}

fn in_projects(facts: &Facts) -> bool {
    facts.kind == Kind::Project && facts.archived != Some(true) && !of_group_chat(facts)
}

/// A page of a project's `rows`, in the order it shows them.
fn page_of(
    mut rows: Vec<(&String, &Facts)>,
    project: &str,
    shown: usize,
    step: u32,
    under: &sub_sessions::Under,
) -> routes::get_kuvo_sessions_page::Status200 {
    // (One with a row under it at work or waiting on you is up with those that are.)
    let rank = |id: &String, facts: &Facts| rank(facts).min(if under.busy.contains(id.as_str()) { 1 } else { 2 });
    let order = |(id, a): &(&String, &Facts), (other, b): &(&String, &Facts)| {
        rank(id, a)
            .cmp(&rank(other, b))
            .then(newest(&a.updated, &b.updated))
            .then(id.cmp(other))
    };
    let total = rows.len();
    if shown < total {
        rows.select_nth_unstable_by(shown, order);
        rows.truncate(shown);
    }
    rows.sort_by(order);
    let count = total
        .saturating_sub(shown)
        .min(10 << step)
        .min(5000 - shown);
    let more = (count > 0).then(|| GetKuvoSessionsListStatus200ProjectsItemMore {
        cursor: format!("s{}.{}", shown + count, step + 1),
        count: count.into(),
    });
    routes::get_kuvo_sessions_page::Status200 {
        project: project.into(),
        sessions: rows
            .into_iter()
            .take(shown)
            .map(|(id, _)| id.clone())
            .collect(),
        total: total.into(),
        more: more.map_or(Nullable::Null(Null), Nullable::Value),
    }
}

fn local_session(row: &LocalSession, local: &Computer) -> Facts {
    let mut facts = named_session(row.facts.clone(), row.agent());
    facts.computer = Some(local.clone());
    in_home_project(facts, local)
}

/// The computer running the session and the one owning its project can differ.
fn in_home_project(mut facts: Facts, local: &Computer) -> Facts {
    if facts.kind == Kind::Project && (facts.home.is_some() || facts.on.is_some()) {
        let folder = facts.project.as_deref().unwrap_or(&facts.directory);
        let home = facts.home.as_ref().map(|home| &home.computer).or_else(|| facts.computer.as_ref().map(|c| &c.id));
        if let Some(home) = home {
            facts.project = Some(if *home == local.id { folder.to_owned() } else { format!("{home}:{folder}") });
        }
    }
    facts
}

fn shared_project_home(facts: &Facts) -> Option<&str> {
    if !in_projects(facts) { return None; }
    match &facts.home {
        Some(home) => Some(&home.computer),
        None if facts.on.is_some() => Some(&facts.computer.as_ref()?.id),
        None => None,
    }
}

fn set_project_page(project: &str, facts: &mut ProjectFacts, rows: Vec<(&String, &Facts)>) {
    let mut asking = 0usize;
    let mut working = 0usize;
    facts.updated = None;
    for (_, row) in &rows {
        if facts.updated.as_ref().is_none_or(|before| number(before) < number(&row.updated)) {
            facts.updated = Some(row.updated.clone());
        }
        if row.away != Some(true) {
            if row.asked.is_some() {
                asking += 1;
            } else if at_work(row) {
                working += 1;
            }
        }
    }
    let page = page_of(rows, project, FIRST_SHOWN, 0, &sub_sessions::Under::default());
    facts.asking = asking.into();
    facts.working = working.into();
    facts.shown = Some(page.sessions);
    facts.total = Some(page.total);
    facts.more = match page.more {
        Nullable::Value(more) => Some(more),
        Nullable::Null(_) => None,
    };
}

/// Take the rows by reference so an edit needs no second copy of the peer's sessions.
fn peer_projects<'a>(
    sessions: impl Iterator<Item = (&'a String, &'a Facts)>,
    lists: &Lists,
    origin: &Origin,
) -> BTreeMap<String, ProjectFacts> {
    let mut names: BTreeMap<_, _> = lists.projects.iter().map(|row| {
        let key = format!("{}:{}", origin.computer.id, row.directory);
        let name = row.facts.name.clone().unwrap_or_else(|| base_name(&row.directory).to_owned());
        (key, (name, row.facts.id.clone()))
    }).collect();
    let mut rows = BTreeMap::<&str, Vec<_>>::new();
    for (id, facts) in sessions {
        let Some(project) = facts.project.as_deref() else { continue };
        rows.entry(project).or_default().push((id, facts));
    }
    let keys: BTreeSet<_> = names.keys().cloned().chain(rows.keys().map(|key| key.to_string())).collect();
    keys.into_iter()
        .map(|project| {
            let listed = rows.remove(project.as_str()).unwrap_or_default();
            let directory = project.strip_prefix(origin.computer.id.as_str()).and_then(|rest| rest.strip_prefix(':')).unwrap_or(&project);
            let (name, id) = names.remove(&project).unzip();
            let mut facts = named_project(directory, ProjectFacts {
                id: id.flatten(),
                folders: None,
                display_name: None,
                name,
                updated: None,
                asking: 0.into(),
                working: 0.into(),
                computer: Some(origin.computer.clone()),
                on: Some(origin.remote(&[])),
                shown: None,
                total: None,
                more: None,
                by_bots: None,
            });
            set_project_page(&project, &mut facts, listed);
            (project, facts)
        })
        .collect()
}

pub mod accounts;
pub mod asked;
mod merged;
pub use merged::{MergedList, Next};

mod sub_sessions;
pub use sub_sessions::FEATURE as SUB_SESSIONS_FEATURE;
/// The merged list may keep the sessions bots started apart, and page them alone.
pub const BY_BOTS_FEATURE: &str = "sessions.by-bots";

#[cfg(test)]
mod tests {
    use super::LocalSession;

    fn row(more: serde_json::Value) -> LocalSession {
        let mut row = serde_json::json!({ "facts": { "kind": "project", "directory": "/work", "created": 1, "updated": 2, "running": true }, "place": "bridge" });
        row.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        serde_json::from_value(row).unwrap()
    }

    /// At work while only a command it left runs, its turn over: where it is says no turn runs
    /// (#5087); a list an earlier Kuvo kept, which doesn't say, goes by its being at work.
    #[test]
    fn a_turn_runs_as_the_list_says_beside_its_facts() {
        assert!(!row(serde_json::json!({ "turn": false })).turn_runs());
        assert!(row(serde_json::json!({ "turn": true })).turn_runs());
        assert!(row(serde_json::json!({})).turn_runs());
    }

    /// Your other computers hear which coding agent each conversation runs on, at work or not,
    /// and nothing of its account or model.
    #[test]
    fn a_row_told_names_its_coding_agent_and_never_its_account() {
        use super::{Local, LocalList, Session};
        use serde_json::json;
        let told = |more: serde_json::Value| {
            let mut list = LocalList { epoch: "fixture".into(), seq: 1, ..LocalList::default() };
            list.sessions.insert("ses_one".into(), std::sync::Arc::new(row(more)));
            let lists = Local { list: Some(list), ..Local::default() }.publication().unwrap();
            serde_json::to_value(&lists.sessions[0]).unwrap()
        };
        let idle = json!({ "kind": "project", "directory": "/work", "created": 1, "updated": 2, "running": false });
        for (provider, agent) in [
            ("claude-code", "claude-code"),
            ("claude-code@work", "claude-code"),
            ("codex-cli@second", "codex-cli"),
            ("opencode-go", "opencode-agent"),
        ] {
            let working = told(json!({ "workProvider": provider, "turn": true }));
            let idle = told(json!({ "workProvider": provider, "turn": false, "facts": idle }));
            for row in [working, idle] {
                assert_eq!(row["agent"], agent);
                let mut fields: Vec<_> = row.as_object().unwrap().keys().map(String::as_str).collect();
                fields.sort_unstable();
                assert_eq!(fields, ["actions", "agent", "facts", "id"]);
                let text = row.to_string();
                assert!(!text.contains('@') && !text.contains("opencode-go"), "{text}");
            }
        }
        // Its mark alone (an API's and its coding agent's are the same) or a title says nothing.
        for unknown in [
            json!({}),
            json!({ "workProvider": "auto" }),
            json!({ "provider": "claude", "facts": { "kind": "chat", "directory": "/work", "created": 1, "updated": 2, "title": "Claude Code" } }),
        ] {
            let row = told(unknown);
            assert!(row.get("agent").is_none(), "{row}");
            // As a computer on an earlier Kuvo tells it.
            assert_eq!(serde_json::from_value::<Session>(row).unwrap().agent, None);
        }
    }

    /// What this computer tells your others of its lists, made from what it told before, is what
    /// it tells made whole: whatever changed (a title, one away or back, one moving, one gone or
    /// come, a subagent's actions), and only the rows changed are made again (#5346).
    #[test]
    fn lists_told_from_the_ones_before_are_the_lists_made_whole() {
        use super::{Local, LocalList};
        use std::sync::Arc;
        let chat = |title: &str, more: serde_json::Value| {
            let mut facts = serde_json::json!({ "kind": "chat", "directory": "/work", "created": 1, "updated": 2, "title": title });
            facts.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            Arc::new(serde_json::from_value::<LocalSession>(serde_json::json!({ "facts": facts, "hasRun": true })).unwrap())
        };
        let mut list = LocalList { epoch: "fixture".into(), seq: 1, needs_you: Some(vec![]), ..LocalList::default() };
        for n in 0..300 {
            list.sessions.insert(format!("ses_{n:04}"), chat(&format!("Conversation {n}"), serde_json::json!({})));
        }
        list.sessions.insert("ses_away".into(), chat("Away", serde_json::json!({ "away": true })));
        let mut before = Local { list: Some(list), ..Local::default() };
        let mut told = before.publication().unwrap();
        let changes: [&dyn Fn(&mut Local); 6] = [
            &|local| { local.list.as_mut().unwrap().sessions.insert("ses_0007".into(), chat("Renamed", serde_json::json!({}))); },
            &|local| { local.list.as_mut().unwrap().sessions.insert("ses_0008".into(), chat("Gone away", serde_json::json!({ "away": true }))); },
            &|local| { local.list.as_mut().unwrap().sessions.insert("ses_away".into(), chat("Back", serde_json::json!({}))); },
            &|local| { local.ownership.frozen.insert("ses_0009".into()); },
            &|local| {
                let sessions = &mut local.list.as_mut().unwrap().sessions;
                sessions.remove("ses_0010");
                sessions.insert("ses_0300".into(), chat("Come", serde_json::json!({})));
                sessions.insert("ses_0011".into(), chat("Helping", serde_json::json!({ "kind": "subagent", "parent": "ses_0001" })));
            },
            &|local| { local.ownership.frozen.remove("ses_0009"); },
        ];
        for change in changes {
            let mut after = before.clone();
            change(&mut after);
            let made = after.publication_after(Some((&before, &told))).unwrap();
            assert_eq!(made, after.publication().unwrap());
            let again = made.sessions.iter().filter(|row| !told.sessions.iter().any(|was| Arc::ptr_eq(was, row))).count();
            assert!(again <= 3, "{again} rows made again");
            (before, told) = (after, made);
        }
    }
}

/// `LocalList::follow` on this computer's real list, in a scratch home, its conversations from a
/// stand-in for the coding agents' store: a list followed from the one before it is the list read
/// whole, and shares every row that didn't change with the one before.
#[cfg(test)]
mod follow_tests {
    use std::{
        collections::BTreeMap,
        sync::{Arc, Mutex},
        time::Duration,
    };

    use kuvo_engine::{AgentSessionRead, AgentSessionRow, AgentSessionSource, Engine, LocalSessions, SessionCatalog};
    use serde_json::{Map, Value, json};

    use super::LocalList;

    /// The coding agents' conversations, by id.
    #[derive(Default)]
    struct Stand(Mutex<BTreeMap<String, Map<String, Value>>>);

    impl Stand {
        fn write(&self, id: &str, title: &str) {
            let header = json!({
                "id": id, "title": title, "location": {"directory": "/scratch/chat"},
                "time": {"created": 1_700_000_000_000u64},
            });
            self.0.lock().unwrap().insert(id.to_owned(), header.as_object().unwrap().clone());
        }

        fn remove(&self, id: &str) {
            self.0.lock().unwrap().remove(id);
        }
    }

    impl AgentSessionSource for Stand {
        fn inventory(&self) -> AgentSessionRead<'_> {
            Box::pin(async move {
                Ok(self.0.lock().unwrap().values().map(|header| AgentSessionRow { header: header.clone(), running: false }).collect())
            })
        }
    }

    /// The list once it says what `holds` asks of it.
    async fn until(list: &mut LocalSessions, holds: impl Fn(&SessionCatalog) -> bool) -> SessionCatalog {
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let catalog = list.catalog();
                if catalog.is_listed() && catalog.pending().is_empty() && holds(&catalog) {
                    return catalog;
                }
                assert!(list.changed().await, "the list stopped");
            }
        })
        .await
        .expect("the list said it")
    }

    /// Everything a list says, to compare.
    fn said(list: &LocalList) -> String {
        format!("{list:?}")
    }

    /// The rows of `list` that are another row than `before`'s (or that `before` hasn't).
    fn made_again(before: &LocalList, list: &LocalList) -> Vec<String> {
        list.sessions
            .iter()
            .filter(|(id, row)| before.sessions.get(id.as_str()).is_none_or(|was| !Arc::ptr_eq(was, row)))
            .map(|(id, _)| id.clone())
            .collect()
    }

    #[tokio::test]
    async fn a_list_followed_again_is_the_list_read_whole_and_shares_the_rows_that_did_not_change() {
        let home = tempfile::tempdir().unwrap();
        let stand = Arc::new(Stand::default());
        for n in 0..200 {
            stand.write(&format!("ses_{n:04}"), &format!("Conversation {n}"));
        }
        let engine = Engine::new(home.path().to_owned(), Default::default())
            .unwrap()
            .with_agent_sessions(stand.clone());
        let mut list = engine.register(&mut kuvo_server::Registry::new());
        let whole = |catalog: &SessionCatalog| LocalList::follow(None, catalog).expect("the list is read");

        let first = until(&mut list, |catalog| catalog.rows().count() == 200).await;
        let followed = whole(&first);
        assert_eq!(followed.sessions.len(), 200);
        assert_eq!(followed.seq, first.revision().unwrap().seq);
        // (Nothing changed since: the same list, every row shared.)
        let again = LocalList::follow(Some(&followed), &first).unwrap();
        assert_eq!(said(&again), said(&followed));
        assert!(made_again(&followed, &again).is_empty());

        // A title written again: that row alone is read again.
        stand.write("ses_0007", "Conversation 7, renamed");
        list.request_read_refresh();
        let renamed = until(&mut list, |catalog| catalog.title("ses_0007") == Some("Conversation 7, renamed")).await;
        let next = LocalList::follow(Some(&followed), &renamed).unwrap();
        assert_eq!(said(&next), said(&whole(&renamed)));
        assert_eq!(made_again(&followed, &next), ["ses_0007"]);
        assert_eq!(next.sessions["ses_0007"].facts.title.as_deref(), Some("Conversation 7, renamed"));
        // (The list it was followed from is as it was.)
        assert_eq!(followed.sessions["ses_0007"].facts.title.as_deref(), Some("Conversation 7"));

        // One gone and one come: the one gone is said gone, and only the one come is new.
        stand.remove("ses_0003");
        stand.write("ses_0500", "Conversation 500");
        list.request_read_refresh();
        let moved = until(&mut list, |catalog| catalog.row("ses_0500").is_some() && catalog.row("ses_0003").is_none()).await;
        let after = LocalList::follow(Some(&next), &moved).unwrap();
        assert_eq!(said(&after), said(&whole(&moved)));
        assert_eq!(made_again(&next, &after), ["ses_0500"]);
        assert!(!after.sessions.contains_key("ses_0003"));
        assert!(after.gone.contains_key("ses_0003"));
        // Back again: no longer gone.
        stand.write("ses_0003", "Conversation 3");
        list.request_read_refresh();
        let back = until(&mut list, |catalog| catalog.row("ses_0003").is_some()).await;
        let returned = LocalList::follow(Some(&after), &back).unwrap();
        assert_eq!(said(&returned), said(&whole(&back)));
        assert!(!returned.gone.contains_key("ses_0003"));

        // A list from another run of it (another epoch), or one ahead of it, is read whole: none of
        // its rows is taken as this list's.
        for stranger in [
            LocalList { epoch: "another run".into(), ..returned.clone() },
            LocalList { seq: returned.seq + 1, ..returned.clone() },
        ] {
            let read = LocalList::follow(Some(&stranger), &back).unwrap();
            assert_eq!(said(&read), said(&whole(&back)));
            assert_eq!(made_again(&stranger, &read).len(), read.sessions.len());
        }
    }
}
