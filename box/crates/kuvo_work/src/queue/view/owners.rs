//! Whose each item is, as the Owner filter has it: you, a bot or a coding agent, each once. Never
//! a session: its work is the bot's it belongs to (the bot's own conversation, or one it started,
//! however far down), else the coding agent's it runs on. The sessions stay on the item itself.

use crate::queue::{
    assignees::{AGENTS, Assignees},
    sessions::Sessions,
};
use kuvo_peers::{
    lists::{self, coding_agent},
    setup_lists::View,
};
use serde_json::{Value, json};
use std::{
    cell::RefCell,
    cmp::Reverse,
    collections::{HashMap, HashSet, VecDeque},
};

const YOU: &str = "usr_you";
/// The one coding agent no item is assigned to: conversations run on it all the same.
const OPENCODE: (&str, &str) = ("opencode-agent", "OpenCode");

fn agents() -> impl Iterator<Item = (&'static str, &'static str)> {
    AGENTS.into_iter().chain([OPENCODE])
}

/// What says whose a conversation is.
#[derive(Clone, Default, PartialEq)]
struct Facts<'a> {
    /// The bot it was started for, by id.
    bot: Option<&'a str>,
    /// The conversations it was started from, the nearest last.
    line: Vec<&'a str>,
    /// The coding agent it runs on, by id.
    agent: Option<&'static str>,
}

impl<'a> Facts<'a> {
    /// Of a conversation here.
    fn here(row: &kuvo_engine::ListedRow<'a>) -> Self {
        let line = row.fact("line").and_then(Value::as_array).into_iter().flatten();
        Self {
            bot: row.text("bot"),
            line: line.filter_map(Value::as_str).chain(row.text("parent")).collect(),
            agent: row.model_provider().and_then(coding_agent),
        }
    }

    /// Of another computer's conversation, as it last told them. One on an earlier Kuvo doesn't
    /// say which coding agent it runs on, and a later one may name one not known here: none then.
    fn told(row: &'a lists::Session) -> Self {
        let (facts, agent) = (&row.facts, row.agent.as_deref());
        Self {
            bot: facts.bot.as_deref(),
            line: facts.line.iter().flatten().map(String::as_str).chain(facts.parent.as_deref()).collect(),
            agent: agents().map(|(id, _)| id).find(|id| Some(*id) == agent),
        }
    }
}

/// The bots your other computers told of, by id, name and conversation: the latest heard first.
fn far_bots(peers: &View, now: i64) -> impl Iterator<Item = (&str, &str, &str)> {
    let mut told = peers.bots_told(now);
    told.sort_by_key(|computer| Reverse(computer.heard));
    told.into_iter()
        .flat_map(|computer| computer.bots)
        .filter(|bot| bot.unfinished != Some(true))
        .filter_map(|bot| Some((bot.id.as_deref()?, bot.name.as_str(), bot.session.as_str())))
}

/// The conversations your other computers told of, by id.
fn far_sessions(peers: &View, now: i64) -> HashMap<&str, &lists::Session> {
    peers.list_origins(now)
        .flat_map(|(lists, _)| &lists.sessions)
        .map(|session| (session.id.as_str(), session.as_ref()))
        .collect()
}

/// Whether your other computers now tell otherwise whose a conversation is, as one heard of after
/// the item it works on. (Its title, its turns and which computer was heard last say nothing of it.)
pub(in crate::queue) fn changed(before: &View, after: &View, now: i64) -> bool {
    fn bots(peers: &View, now: i64) -> HashSet<(&str, &str, &str)> {
        far_bots(peers, now).collect()
    }
    fn facts(peers: &View, now: i64) -> HashMap<&str, Facts<'_>> {
        far_sessions(peers, now).into_iter()
            .map(|(id, session)| (id, Facts::told(session)))
            .filter(|(_, facts)| *facts != Facts::default())
            .collect()
    }
    bots(before, now) != bots(after, now) || facts(before, now) != facts(after, now)
}

/// All that a list says of the conversations here (whose each is, its title, whether it's at
/// work), as one digest.
pub(in crate::queue) fn shown(sessions: &Sessions) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    let mut digest = Sha256::new();
    for (id, row) in sessions.rows() {
        let Facts { bot, line, agent } = Facts::here(&row);
        // (Who started it, too, which only its line says.)
        let row = json!([id, row.title(), sessions.at_work(id), sessions.started_by(id), bot, line, agent]);
        digest.update(row.to_string());
    }
    digest.finalize().into()
}

type FactsOf<'a> = Box<dyn Fn(&str) -> Option<Facts<'a>> + 'a>;

pub(super) struct Owners<'a> {
    /// Each bot once, by its id and name: two with the same name are still two.
    bots: Vec<(&'a str, &'a str)>,
    /// The bot each bot's conversation is of, by id.
    conversations: HashMap<&'a str, &'a str>,
    facts: FactsOf<'a>,
    /// Those already looked up: many items share a conversation.
    found: RefCell<HashMap<String, Option<&'a str>>>,
}

impl<'a> Owners<'a> {
    /// From the bots and conversations here, and what your other computers last told of theirs.
    pub fn read(assignees: &'a Assignees, sessions: &'a Sessions, peers: &'a View, now: i64) -> Self {
        let far = far_sessions(peers, now);
        let facts = move |id: &str| {
            if let Some(row) = sessions.row(id) {
                return Some(Facts::here(&row));
            }
            far.get(id).copied().map(Facts::told)
        };
        Self::new(assignees.bots().chain(far_bots(peers, now)), Box::new(facts))
    }

    /// `bots`: each by id, name and conversation; one said twice (it's moving between computers)
    /// is one bot, by the name said first.
    fn new(bots: impl Iterator<Item = (&'a str, &'a str, &'a str)>, facts: FactsOf<'a>) -> Self {
        let mut owners = Self { bots: Vec::new(), conversations: HashMap::new(), facts, found: RefCell::default() };
        for (id, name, session) in bots {
            if !owners.bots.iter().any(|(known, _)| *known == id) {
                owners.bots.push((id, name));
            }
            owners.conversations.entry(session).or_insert(id);
        }
        owners
    }

    /// Whose an item is, by id: yours, the bot's or coding agent's it's for, and those of the
    /// conversations that keep it or work on it.
    pub fn of(&self, owner: &str, sessions: &[Value], assignee: &Value) -> Vec<&'a str> {
        let assigned = assignee["id"].as_str().and_then(|id| match assignee["kind"].as_str() {
            Some("bot") => self.bot(id),
            Some("agent") => agents().map(|(agent, _)| agent).find(|agent| *agent == id),
            _ => None,
        });
        let linked = sessions.iter().filter_map(|link| link["session"].as_str());
        (owner == YOU)
            .then_some(YOU)
            .into_iter()
            .chain(assigned)
            .chain(std::iter::once(owner).chain(linked).filter_map(|session| self.of_session(session)))
            .collect()
    }

    /// Those of `whose` as the filter lists them, each once: you, your bots, the coding agents.
    pub fn choices(&self, whose: &HashSet<&str>) -> Vec<Value> {
        std::iter::once(("you", YOU, "Your own"))
            .chain(self.bots.iter().map(|(id, name)| ("bot", *id, *name)))
            .chain(agents().map(|(id, name)| ("agent", id, name)))
            .filter(|(_, id, _)| whose.contains(id))
            .map(|(kind, id, name)| json!({"kind": kind, "id": id, "name": name}))
            .collect()
    }

    fn bot(&self, id: &str) -> Option<&'a str> {
        self.bots.iter().map(|(bot, _)| *bot).find(|bot| *bot == id)
    }

    fn of_session(&self, session: &str) -> Option<&'a str> {
        let known = self.found.borrow().get(session).copied();
        if let Some(found) = known {
            return found;
        }
        let found = self.bot_of(session).or_else(|| (self.facts)(session).and_then(|facts| facts.agent));
        self.found.borrow_mut().insert(session.to_owned(), found);
        found
    }

    /// The bot a conversation belongs to: its own, else the nearest above it.
    fn bot_of(&self, session: &str) -> Option<&'a str> {
        let mut above = VecDeque::from([session.to_owned()]);
        let mut seen = HashSet::<String>::new();
        while let Some(id) = above.pop_front().filter(|_| seen.len() < 24) {
            if let Some(bot) = self.conversations.get(id.as_str()) {
                return Some(*bot);
            }
            if let Some(facts) = (self.facts)(&id).filter(|_| !seen.contains(&id)) {
                if let Some(bot) = facts.bot.and_then(|bot| self.bot(bot)) {
                    return Some(bot);
                }
                above.extend(facts.line.iter().rev().map(|id| (*id).to_owned()));
            }
            seen.insert(id);
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::queue::view::Query;

    /// Two bots named Mira, one of them heard of from two computers, and what they started.
    fn owners() -> Owners<'static> {
        let sessions: HashMap<&str, Facts<'static>> = HashMap::from([
            ("ses_mira", Facts { agent: Some("claude-code"), ..Facts::default() }),
            ("ses_task", Facts { line: vec!["ses_mira"], agent: Some("codex-cli"), ..Facts::default() }),
            ("ses_deep", Facts { line: vec!["ses_task"], agent: Some("codex-cli"), ..Facts::default() }),
            ("ses_told", Facts { bot: Some("bot_other"), ..Facts::default() }),
            ("ses_mine", Facts { agent: Some("claude-code"), ..Facts::default() }),
            ("ses_mine2", Facts { line: vec!["ses_mine"], agent: Some("claude-code"), ..Facts::default() }),
            // (A line that goes round ends all the same.)
            ("ses_round", Facts { line: vec!["ses_round"], agent: Some("opencode-agent"), ..Facts::default() }),
        ]);
        Owners::new(
            [("bot_mira", "Mira", "ses_mira"), ("bot_other", "Mira", "ses_other"), ("bot_mira", "Mira", "ses_mira0")].into_iter(),
            Box::new(move |id| sessions.get(id).cloned()),
        )
    }

    fn item(id: &str, owner: &str, sessions: &[&str], assignee: Value) -> Value {
        let sessions: Vec<_> = sessions.iter().map(|id| json!({"session": id, "title": "New Session"})).collect();
        json!({"id": id, "owner": owner, "sessions": sessions, "assignee": assignee})
    }

    fn items() -> Vec<Value> {
        vec![
            item("yours", "usr_you", &[], Value::Null),
            item("kept", "ses_mira", &[], Value::Null),
            item("worked", "usr_you", &["ses_task", "ses_deep"], Value::Null),
            item("told", "usr_you", &["ses_told"], Value::Null),
            item("for", "usr_you", &[], json!({"kind": "bot", "id": "bot_other"})),
            item("plain", "ses_mine", &["ses_mine2", "ses_round"], Value::Null),
            item("codex", "usr_you", &[], json!({"kind": "agent", "id": "codex-cli"})),
            // Nothing says whose these are: a deleted conversation, a group chat.
            item("gone", "ses_gone", &["ses_gone"], Value::Null),
            item("group", "grp_launch", &[], Value::Null),
        ]
    }

    /// The items a view lists with `owners=` these.
    fn found(owner: &str) -> Vec<String> {
        let (owners, query) = (owners(), Query::read(&format!("kuvo/work-queue?owner=all&owners={owner}")));
        items().iter().filter(|item| query.includes(&super::super::Row::told((*item).clone()), "", &owners)).map(|item| item["id"].as_str().unwrap().to_owned()).collect()
    }

    #[test]
    fn the_filter_lists_you_bots_and_coding_agents_once_each_and_no_session() {
        let (owners, items) = (owners(), items());
        let whose: HashSet<&str> = items
            .iter()
            .flat_map(|item| owners.of(item["owner"].as_str().unwrap(), item["sessions"].as_array().unwrap(), &item["assignee"]))
            .collect();
        assert_eq!(
            json!(owners.choices(&whose)),
            json!([
                {"kind": "you", "id": "usr_you", "name": "Your own"},
                {"kind": "bot", "id": "bot_mira", "name": "Mira"},
                {"kind": "bot", "id": "bot_other", "name": "Mira"},
                {"kind": "agent", "id": "claude-code", "name": "Claude Code"},
                {"kind": "agent", "id": "codex-cli", "name": "Codex"},
                {"kind": "agent", "id": "opencode-agent", "name": "OpenCode"},
            ])
        );
    }

    #[test]
    fn a_bot_finds_the_items_its_sessions_worked_on_and_not_those_of_a_bot_with_its_name() {
        assert_eq!(found("bot_mira"), ["kept", "worked"]);
        assert_eq!(found("bot_other"), ["told", "for"]);
        assert_eq!(found("bot_mira,bot_other"), ["kept", "worked", "told", "for"]);
    }

    #[test]
    fn a_coding_agent_finds_its_own_work_and_not_what_it_did_for_a_bot() {
        assert_eq!(found("claude-code"), ["plain"]);
        assert_eq!(found("codex-cli"), ["codex"]);
        assert_eq!(found("usr_you"), ["yours", "worked", "told", "for", "codex"]);
    }

    /// A conversation as another computer tells it, at work or not.
    fn told(id: &str, agent: Value, running: bool, more: Value) -> lists::Session {
        let mut facts = json!({
            "kind": "chat", "directory": "/work", "created": 1, "updated": 2, "title": "New Session", "running": running,
        });
        facts.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        let mut row = json!({"id": id, "facts": facts, "actions": ["open"]});
        if !agent.is_null() {
            row["agent"] = agent;
        }
        serde_json::from_value(row).unwrap()
    }

    /// Mira's conversation and one of Claude Code's are here; the rest are on two other computers,
    /// some rows from an earlier Kuvo and one from a later.
    #[test]
    fn a_coding_agent_finds_what_its_sessions_on_your_other_computers_worked_on() {
        let far = [
            told("ses_working", json!("claude-code"), true, json!({})),
            told("ses_idle", json!("claude-code"), false, json!({})),
            told("ses_nested", json!("codex-cli"), false, json!({"kind": "subagent", "parent": "ses_idle"})),
            // Started by the bot, from one here or one there, whatever it runs on.
            told("ses_task", json!("claude-code"), true, json!({"line": ["ses_mira"]})),
            told("ses_deep", json!("codex-cli"), false, json!({"kind": "subagent", "parent": "ses_task"})),
            told("ses_named", json!("antigravity"), false, json!({"bot": "bot_mira"})),
            // An earlier Kuvo says no agent, and a later one may name one not known here: its title
            // and its being at work say nothing.
            told("ses_old", Value::Null, true, json!({"title": "Claude Code"})),
            told("ses_later", json!("some-later-agent"), false, json!({})),
        ];
        let here: HashMap<&str, Facts<'_>> = HashMap::from([
            ("ses_mira", Facts { agent: Some("claude-code"), ..Facts::default() }),
            ("ses_here", Facts { agent: Some("claude-code"), ..Facts::default() }),
        ]);
        let far: HashMap<&str, &lists::Session> = far.iter().map(|row| (row.id.as_str(), row)).collect();
        // (The bot is known from both computers.)
        let bots = [("bot_mira", "Mira", "ses_mira"), ("bot_mira", "Mira", "ses_mira")];
        let owners = Owners::new(
            bots.into_iter(),
            Box::new(move |id| here.get(id).cloned().or_else(|| far.get(id).copied().map(Facts::told))),
        );
        let items = [
            item("here", "usr_you", &["ses_here"], Value::Null),
            item("working", "usr_you", &["ses_working"], Value::Null),
            item("idle", "ses_idle", &["ses_idle"], Value::Null),
            item("nested", "usr_you", &["ses_nested"], Value::Null),
            item("bots", "usr_you", &["ses_task", "ses_deep", "ses_named"], Value::Null),
            item("old", "usr_you", &["ses_old", "ses_later"], Value::Null),
        ];
        let whose: HashSet<&str> = items
            .iter()
            .flat_map(|item| owners.of(item["owner"].as_str().unwrap(), item["sessions"].as_array().unwrap(), &item["assignee"]))
            .collect();
        assert_eq!(
            json!(owners.choices(&whose)),
            json!([
                {"kind": "you", "id": "usr_you", "name": "Your own"},
                {"kind": "bot", "id": "bot_mira", "name": "Mira"},
                {"kind": "agent", "id": "claude-code", "name": "Claude Code"},
                {"kind": "agent", "id": "codex-cli", "name": "Codex"},
            ])
        );
        let found = |owner: &str| {
            let query = Query::read(&format!("kuvo/work-queue?owner=all&owners={owner}"));
            items.iter().filter(|item| query.includes(&super::super::Row::told((*item).clone()), "", &owners)).map(|item| item["id"].as_str().unwrap()).collect::<Vec<_>>()
        };
        assert_eq!(found("claude-code"), ["here", "working", "idle"]);
        assert_eq!(found("codex-cli"), ["nested"]);
        assert_eq!(found("bot_mira"), ["bots"]);
        // The conversation that keeps it still finds it too.
        assert_eq!(found("ses_idle"), ["idle"]);
        assert!(found("antigravity").is_empty());
    }

    /// What a released client and an agent's `queue_list` ask by: the item's owner as it is.
    #[test]
    fn a_conversation_or_group_chat_still_finds_the_items_it_keeps() {
        assert_eq!(found("ses_mira"), ["kept"]);
        assert_eq!(found("ses_gone,grp_launch"), ["gone", "group"]);
    }

    /// Whose a conversation is can be told after the item it works on. Only that counts as a
    /// change: another computer tells of its conversations' titles and turns all the time.
    #[tokio::test]
    async fn only_whose_a_conversation_is_counts_as_told_otherwise() {
        use kuvo_peers::{directory::{Member, Roster}, session::ComputerKind, setup_lists::{ResidentPeers, system_clock}};
        let now = system_clock();
        let view = async |sessions: Vec<lists::Session>, bot: &str, heard: i64| {
            let home = tempfile::tempdir().unwrap();
            let far = [7; 32];
            let key = kuvo_wire::keys::encode(&far);
            let run = home.path().join("run");
            std::fs::create_dir_all(run.join("peers").join(&key)).unwrap();
            std::fs::write(run.join("peers").join(&key).join("lists-v1.json"), json!({
                "at": 1, "seen": heard, "sessions": sessions, "projects": [], "queues": [], "waiting": [],
                "catalog": {"agents": [], "offered": {"known": {"engine": false, "agents": false}, "models": []}},
            }).to_string()).unwrap();
            std::fs::write(run.join("peer-agents.json"), json!({key: {"at": 1, "heard": heard, "kind": "machine", "list": [
                {"session": "ses_mira", "name": bot, "kind": "bot", "id": "bot_mira"},
            ]}}).to_string()).unwrap();
            let roster = Roster { here: None, main: None, name: "Here".into(), members: vec![
                Member { id: None, key: far, address: None, name: "Far".into(), kind: ComputerKind::Machine },
            ] };
            let peers = ResidentPeers::start(home.path(), roster, None, None, std::sync::Arc::new(system_clock)).await.unwrap();
            peers.reader().view()
        };
        let claude = || told("ses_far", json!("claude-code"), false, json!({}));
        let first = view(vec![claude()], "Mira", now - 10).await;
        assert_eq!(first.list_origins(now).map(|(lists, _)| lists.sessions.len()).sum::<usize>(), 1);
        assert_eq!(first.bots_told(now)[0].bots.len(), 1);

        // Heard again, another title, at work, and one that says nothing of whose it is.
        let quiet = vec![told("ses_far", json!("claude-code"), true, json!({"title": "Another title"})), told("ses_plain", Value::Null, true, json!({}))];
        assert!(!changed(&first, &*view(quiet, "Mira", now).await, now));

        for (sessions, bot) in [
            (vec![claude(), told("ses_new", json!("codex-cli"), false, json!({}))], "Mira"),
            (vec![told("ses_far", json!("codex-cli"), false, json!({}))], "Mira"),
            (vec![told("ses_far", json!("claude-code"), false, json!({"bot": "bot_mira"}))], "Mira"),
            (vec![told("ses_far", json!("claude-code"), false, json!({"line": ["ses_mira"]}))], "Mira"),
            (Vec::new(), "Mira"),
            (vec![claude()], "Miranda"),
        ] {
            let after = view(sessions, bot, now).await;
            assert!(changed(&first, &after, now) && changed(&after, &first, now), "{bot}");
        }
    }
}
