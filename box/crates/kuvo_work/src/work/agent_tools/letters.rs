//! Agents writing to each other (PROTOCOL.md, "Agents' tools"): who else there is (list_agents),
//! a message to one (send_message) and one's conversation read (read_conversation), here or on
//! another of your computers, where it goes by mail as a letter left in the outbox (the peers send
//! it, and its answer comes back the same way).

use std::time::Duration;

use kuvo_engine::{
    BotEngine, LetterDelivery, LetterDeliveryError, LetterPrompt, LetterText, LetterTiming, SendOutcome, SendResult, TranscriptScope, folded,
};
use kuvo_peers::{
    calls::plain,
    directory::{AgentKind, Member},
};
use kuvo_store::messages::done;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use super::{
    Caller, Said,
    calls::name_of,
    listing::{Wanted, page_of, some},
    refused, said, session_id,
};
use crate::work::{
    Work,
    watch::{is_archived, reports_to, tools::under},
};

/// How long a read by mail is waited for, and how much of it is taken.
const READ_WAIT: Duration = Duration::from_secs(660);
const READ_BY_MAIL: usize = 20_000;

/// Someone a tool here can name: this computer's own, or another's (`computer`, its name).
#[derive(Clone)]
pub struct Agent {
    pub session: String,
    pub name: String,
    pub bot: bool,
    pub project: Option<String>,
    pub about: Option<String>,
    pub computer: Option<String>,
    /// Among the latest, where a name is looked for first (so an older one of the same name
    /// doesn't stand in the way of the one in use).
    pub latest: bool,
    /// Whether list_agents lists it by default: a bot, or a session at work, stopped on an error
    /// or active in the last day (on another computer, one of its latest few).
    pub now: bool,
}

/// How many of a computer's latest conversations a name is looked for among first.
const LATEST: usize = 40;
/// How many of another computer's sessions list_agents lists by default: it tells no times, only
/// its latest first.
const LATEST_THERE: usize = 5;

/// Where the agent named is: its conversation here, or the computer it's on.
pub(super) enum Place {
    Here(Value),
    Away(Member),
}

enum LetterSaveError {
    Before(std::io::Error),
    Uncertain(std::io::Error),
}

/// What a list of agents begins with.
const AGENTS_HEAD: &str = "Agents you can write to with send_message, or whose conversation you can read with read_conversation (by name or address):";

fn letter_id() -> String {
    let mut bytes = [0u8; 16];
    let _ = getrandom::fill(&mut bytes);
    format!("ltr_{}", kuvo_wire::keys::encode(&bytes))
}

fn cut(text: &str, most: usize) -> String {
    text.chars().take(most).collect()
}

impl Work {
    /// Everyone, as they are now: this computer's bots, then its latest conversations (not a
    /// subagent's, a seat, nor one put away), then each other computer's it alone lists; and
    /// whether this computer's own could be listed now and another is still reading its list.
    pub(super) async fn everyone(&self, engine: Option<&BotEngine>) -> (Vec<Agent>, bool, bool) {
        let bots: Vec<_> = crate::wakes::folder::names(&self.bots)
            .into_iter()
            .filter_map(|id| crate::bots::here::BotHere::read(&self.bots, &id))
            .collect();
        let mut agents: Vec<Agent> = bots
            .iter()
            .map(|bot| {
                let text = |field: &str| {
                    bot.described
                        .get(field)
                        .and_then(Value::as_str)
                        .filter(|text| !text.is_empty())
                        .map(str::to_owned)
                };
                Agent {
                    session: bot.session.clone(),
                    name: text("name").unwrap_or_default(),
                    bot: true,
                    project: None,
                    about: text("job"),
                    computer: None,
                    latest: true,
                    now: true,
                }
            })
            .collect();
        let fresh = engine.is_some();
        let mut sessions: Vec<(Value, bool)> = Vec::new();
        if let Some(engine) = engine {
            sessions.extend(engine.agent_sessions().await);
        }
        let frozen = self.peers.view().local.ownership.frozen.clone();
        sessions.retain(|(data, _)| {
            let id = data["id"].as_str().unwrap_or_default();
            data["parentID"].is_null()
                && !bots.iter().any(|bot| bot.session == id)
                && !frozen.contains(id)
                && !kuvo_engine::old_seat::is(data)
                && !is_archived(data)
        });
        let updated = |data: &Value| data["time"]["updated"].as_f64().unwrap_or(0.0);
        sessions.sort_by(|(a, _), (b, _)| updated(b).total_cmp(&updated(a)));
        let projects = kuvo_services::git::read_projects(&self.home).unwrap_or_default();
        let chats = self.home.join("chats");
        let day_ago = (kuvo_store::now_ms() - super::listing::DAY_MS) as f64;
        // (Every one, for a name to reach an older one too.)
        for (index, (data, running)) in sessions.iter().enumerate() {
            let folder = data["location"]["directory"]
                .as_str()
                .or(data["directory"].as_str());
            let project = folder.and_then(|folder| {
                let named = projects
                    .iter()
                    .find(|each| each.get("directory").and_then(Value::as_str) == Some(folder))
                    .and_then(|project| project.get("name"))
                    .and_then(Value::as_str);
                if named.is_none() && std::path::Path::new(folder).starts_with(&chats) {
                    return Some("Chats".to_owned());
                }
                kuvo_store::projects::project_name(named, folder).map(str::to_owned)
            });
            let title = data["title"]
                .as_str()
                .filter(|title| !title.is_empty())
                .unwrap_or("New session");
            agents.push(Agent {
                session: data["id"].as_str().unwrap_or_default().into(),
                name: plain(title, 200),
                bot: false,
                project,
                about: None,
                computer: None,
                latest: index < LATEST,
                now: *running || data["outcome"] == "failed" || updated(data) >= day_ago,
            });
        }
        // Each other computer's, those it alone lists.
        let view = self.peers.view();
        let members = view.roster.members.clone();
        let told: Vec<_> = members
            .iter()
            .map(|member| (member, view.told_agents(&member.key)))
            .collect();
        for (member, list) in &told {
            // (It tells its sessions the latest first, without times.)
            let mut sessions_there = 0;
            let standby = self.standby_copy(member);
            for agent in list {
                let listing = told
                    .iter()
                    .filter(|(_, list)| list.iter().any(|each| each.session == agent.session))
                    .count();
                if listing > 1 || agents.iter().any(|each| each.session == agent.session) {
                    continue;
                }
                let bot = agent.kind == AgentKind::Bot;
                if !bot {
                    sessions_there += 1;
                }
                agents.push(Agent {
                    session: agent.session.clone(),
                    name: agent.name.clone(),
                    bot,
                    project: None,
                    about: standby.clone(),
                    computer: Some(name_of(member)),
                    latest: true,
                    now: bot || sessions_there <= LATEST_THERE,
                });
            }
        }
        (agents, fresh, view.sessions_starting(self.peers.now()))
    }

    /// What an agent is, for one here to read: "bot, on this computer", "session, on this computer, in api",
    /// "session, on devbox".
    fn what_agent(&self, agent: &Agent) -> String {
        let place = match &agent.computer {
            Some(computer) => format!("on {computer}"),
            None => "on this computer".into(),
        };
        let kind = if agent.bot { "bot" } else { "session" };
        let project = agent
            .project
            .as_ref()
            .map(|project| format!(", in {project}"))
            .unwrap_or_default();
        format!("{kind}, {place}{project}")
    }

    /// The list, for an agent to read (not the one asking; the one its report reaches by itself,
    /// `starter`, marked so).
    pub(super) fn describe_agents(
        &self,
        agents: &[Agent],
        caller: Option<&str>,
        starter: Option<&str>,
    ) -> String {
        let lines: Vec<String> = agents
            .iter()
            .filter(|agent| Some(agent.session.as_str()) != caller)
            .map(|agent| self.agent_line(agent, starter))
            .collect();
        if lines.is_empty() {
            return "No other agents yet.".into();
        }
        format!("{AGENTS_HEAD}\n{}", lines.join("\n"))
    }

    /// One agent in a line, for one here to read (the one its report reaches by itself, `starter`,
    /// marked so).
    fn agent_line(&self, agent: &Agent, starter: Option<&str>) -> String {
        let about = agent
            .about
            .as_ref()
            .map(|about| format!(": {about}"))
            .unwrap_or_default();
        let gets = if Some(agent.session.as_str()) == starter {
            " (your starter: your last message reaches them by itself, once for each of their requests, when your turn ends, and what you say after it once nothing you left running goes on; report that way, not with send_message)"
        } else {
            ""
        };
        format!(
            "- {} ({}) address: {}{gets}{about}",
            agent.name,
            self.what_agent(agent),
            agent.session
        )
    }

    /// list_agents: by default the bots, and the sessions at work, stopped on an error or active
    /// in the last day (a few of each other computer's latest), with a line for the rest; every one
    /// with `all`, those a search finds with `search`; a page at a time.
    pub(super) async fn list_agents_tool(
        &self,
        engine: &BotEngine,
        caller: Option<&Caller>,
        args: &Map<String, Value>,
    ) -> Said {
        let wanted = match Wanted::of(args) {
            Ok(wanted) => wanted,
            Err(why) => return refused(why),
        };
        let (agents, _, _) = self.everyone(Some(engine)).await;
        let me = caller.map(|caller| caller.session.as_str());
        let starter = caller.and_then(|caller| reports_to(&caller.data));
        let others: Vec<&Agent> = agents
            .iter()
            .filter(|agent| Some(agent.session.as_str()) != me)
            .collect();
        if others.is_empty() {
            return said("No other agents yet.");
        }
        let mut not_listed = 0;
        let mut lines = Vec::new();
        for agent in &others {
            let kept = match &wanted.search {
                Some(_) => {
                    let what = self.what_agent(agent);
                    let about = agent.about.as_deref().unwrap_or_default();
                    wanted.finds(&[&agent.name, &agent.session, &what, about])
                }
                None => wanted.all || agent.now || Some(agent.session.as_str()) == starter,
            };
            if kept {
                lines.push(self.agent_line(agent, starter));
            } else {
                not_listed += 1;
            }
        }
        let (page, pages) = match page_of(lines, String::len, wanted.page) {
            Ok(page) => page,
            Err(pages) => {
                return refused(format!(
                    "There's no page {} of this list: it has {}.",
                    wanted.page,
                    some(pages, "page", "pages")
                ));
            }
        };
        let mut parts = Vec::new();
        if page.is_empty() {
            parts.push(match &wanted.search {
                Some(search) => format!(
                    "No agent has {} in its name, address, project or computer.",
                    Value::from(search.as_str())
                ),
                None => "No bots, and no sessions at work, stopped on an error or active in the last day.".into(),
            });
        } else {
            parts.push(format!("{AGENTS_HEAD}\n{}", page.join("\n")));
        }
        let mut after = Vec::new();
        if wanted.page < pages {
            after.push(format!(
                "That's page {} of {pages}: list_agents with {} gives the next.",
                wanted.page,
                wanted.again(wanted.page + 1)
            ));
        } else if pages > 1 {
            after.push(format!("That's the last page, {pages} of {pages}."));
        }
        if wanted.search.is_none() && !wanted.all && not_listed > 0 {
            after.push(format!(
                "{} not listed: none of them at work, stopped on an error or active in the last day (on another computer, older than its latest {LATEST_THERE}). list_agents with all: true lists every one; with search: and words from a name, it finds one. send_message and read_conversation take any one's name or address.",
                some(not_listed, "older session is", "older sessions are")
            ));
        }
        if !after.is_empty() {
            parts.push(after.join("\n"));
        }
        said(parts.join("\n\n"))
    }

    /// The agent `wanted` names (its name, with "@" or not, or its address), and where it is; or
    /// why it can't be written to (`reading`: read).
    pub(super) async fn find_agent(
        &self,
        engine: Option<&BotEngine>,
        wanted: &str,
        caller: Option<&str>,
        (agents, fresh, starting): &(Vec<Agent>, bool, bool),
        reading: bool,
    ) -> Result<(Agent, Place), Said> {
        let mut name = wanted.trim();
        if name.starts_with('@') && !agents.iter().any(|agent| agent.name == name) {
            name = &name[1..];
        }
        let address = session_id(name);
        let mut matches: Vec<&Agent> = agents
            .iter()
            .filter(|agent| agent.session == name)
            .collect();
        if matches.is_empty() && !address {
            // (Among the latest first, as before older ones could be named: one of their names
            // in use now is still the one meant.)
            let named = |agent: &&Agent| folded(&agent.name) == folded(name);
            matches = agents.iter().filter(|agent| agent.latest).filter(named).collect();
            if matches.is_empty() {
                matches = agents.iter().filter(named).collect();
            }
        }
        if matches.len() > 1 {
            let listed: Vec<Agent> = matches.into_iter().cloned().collect();
            return Err(refused(format!(
                "More than one agent is called {name}: use one's address.\n{}",
                self.describe_agents(&listed, caller, None)
            )));
        }
        if matches.is_empty() && !address {
            if !fresh {
                return Err(refused(format!(
                    "Couldn't look up {name}: this computer's agents didn't finish listing their conversations. Try again, or use the conversation's address."
                )));
            }
            if *starting {
                return Err(refused(format!(
                    "Couldn't look up {name}: another computer is still starting and reading its conversations. Try again shortly."
                )));
            }
            // Part of a name ("Release" for "Release notes"): those it could be.
            let close: Vec<Agent> = agents
                .iter()
                .filter(|agent| folded(&agent.name).contains(&folded(name)))
                .take(8)
                .cloned()
                .collect();
            let hint = if close.is_empty() {
                "Use list_agents to see who there is.".to_owned()
            } else {
                format!(
                    "Did you mean one of these?\n{}",
                    self.describe_agents(&close, caller, None)
                )
            };
            return Err(refused(format!("There's no agent called {name}. {hint}")));
        }
        let listed = matches.first().map(|agent| (*agent).clone());
        let session = listed
            .as_ref()
            .map_or(name, |agent| agent.session.as_str())
            .to_owned();
        if Some(session.as_str()) == caller {
            return Err(refused(if reading {
                "That's this conversation: you have it already."
            } else {
                "That's you."
            }));
        }
        let title = listed
            .as_ref()
            .map_or(session.clone(), |agent| agent.name.clone());
        let denied = |why: &str| {
            refused(format!(
                "Couldn't {} {title}: {why}",
                if reading { "read" } else { "write to" }
            ))
        };
        if !reading && self.peers.view().local.ownership.frozen.contains(&session) {
            return Err(refused(format!(
                "{title} is moving to another computer. Try again in a minute."
            )));
        }
        let data = match engine {
            Some(engine) => engine
                .session_data(&session)
                .await
                .ok()
                .filter(|data| data["id"] == session.as_str()),
            None => None,
        };
        let Some(data) = data else {
            let view = self.peers.view();
            let Some(peer) = self.box_of(&session, &view) else {
                return Err(denied(view.unconfirmed_session_location(self.peers.now())));
            };
            let agent = listed.unwrap_or(Agent {
                session: session.clone(),
                name: "New session".into(),
                bot: false,
                project: None,
                about: None,
                computer: None,
                latest: false,
                now: false,
            });
            return Ok((
                Agent {
                    computer: Some(agent.computer.clone().unwrap_or_else(|| name_of(&peer))),
                    ..agent
                },
                Place::Away(peer),
            ));
        };
        if !data["parentID"].is_null() {
            return Err(denied("It's a subagent's conversation."));
        }
        if kuvo_engine::old_seat::is(&data) {
            return Err(denied("It's a seat in a group chat."));
        }
        if is_archived(&data) {
            // (One of the caller's own sessions it may still read.)
            let all = match (reading, caller, engine) {
                (true, Some(_), Some(engine)) => {
                    super::super::watch::tools::all_work_archived(engine)
                        .await
                        .unwrap_or_default()
                }
                _ => Vec::new(),
            };
            if !caller.is_some_and(|caller| {
                under(caller, &all)
                    .iter()
                    .any(|each| each["id"] == session.as_str())
            }) {
                return Err(denied("It's archived."));
            }
        }
        let bot = crate::wakes::folder::names(&self.bots).iter().any(|id| {
            crate::bots::here::BotHere::read(&self.bots, id)
                .is_some_and(|bot| bot.session == session)
        });
        let title = data["title"]
            .as_str()
            .filter(|title| !title.is_empty())
            .unwrap_or("New session");
        let agent = listed.unwrap_or(Agent {
            session: session.clone(),
            name: title.into(),
            bot,
            project: None,
            about: None,
            computer: None,
            latest: false,
            now: false,
        });
        Ok((agent, Place::Here(data)))
    }

    /// Who a conversation is to the others: its name in the list, else where it is.
    fn sender_name(&self, caller: Option<&Caller>) -> String {
        match caller {
            Some(caller) => caller.name.clone(),
            None if self.settings.is_mac() => "another agent".into(),
            None => format!("an agent on {}", self.own_name()),
        }
    }

    /// `letter` left in the outbox for the peers to send (`run/outbox/sending`, the TypeScript
    /// box's too): its id.
    fn leave_letter(&self, letter: Value) -> std::io::Result<String> {
        self.leave_letter_as(letter_id(), letter).map_err(|error| match error {
            LetterSaveError::Before(error) | LetterSaveError::Uncertain(error) => error,
        })
    }

    /// A publication error is uncertain: the entry could have been visible
    /// even if the final flush returned an error.
    fn leave_letter_as(&self, id: String, letter: Value) -> Result<String, LetterSaveError> {
        let folder = self.home.join("run/outbox/sending");
        kuvo_store::files::private_folder(&folder).map_err(LetterSaveError::Before)?;
        let mut letter = letter;
        let path = folder.join(format!("{id}.json"));
        let _publication = if letter.get("delivery").is_some() {
            // A replay has its original position even if the clock changed.
            let published = || -> std::io::Result<bool> {
                Ok(path.try_exists()? || path.with_extension("done").try_exists()?
                    || path.with_extension("failed").try_exists()?)
            };
            if published().map_err(LetterSaveError::Before)? { return Ok(id); }
            let order = kuvo_store::send_order::begin(&self.home.join("run")).map_err(LetterSaveError::Before)?;
            if published().map_err(LetterSaveError::Before)? { return Ok(id); }
            letter["queueNumber"] = json!(order.number);
            Some(order)
        } else { None };
        letter["at"] = json!(kuvo_store::now_ms());
        let bytes = serde_json::to_vec(&letter).map_err(|error| LetterSaveError::Before(error.into()))?;
        // Recovery reuses the saved operation ID. A resident may already
        // have stamped the letter with its destination or settled it.
        if letter.get("delivery").is_none() {
            kuvo_store::files::write_atomic(&path, &bytes).map_err(LetterSaveError::Uncertain)?;
            return Ok(id);
        }
        match kuvo_store::files::write_new(&path, &bytes) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(LetterSaveError::Uncertain(error)),
        }
        Ok(id)
    }

    /// A read reply to a specific news letter. On rollback a reader that doesn't
    /// know this field discards the unsolicited read reply, never waking an agent.
    pub(in crate::work) fn return_ask_turn(&self, peer: &str, session: &str, letter: &str, blocked: bool) -> bool {
        let id = Sha256::digest(format!("turn {letter}"));
        self.leave_letter_as(format!("ltr_{}", kuvo_wire::keys::encode(&id[..16])), json!({
            "to": session, "peer": peer, "text": if blocked { "blocked" } else { "ended" },
            "answers": letter, "read": { "askTurn": true },
        })).is_ok()
    }

    /// News of its sessions here, for a conversation on another of your computers: `news`, shown
    /// there as `line`, left as a note under an id `message` gives, so the same news left again is
    /// the same note. None where no computer is known to have the conversation.
    pub(in crate::work) async fn news_elsewhere(
        &self,
        starter: &str,
        message: &str,
        news: &[kuvo_store::session_news::Line],
        line: &str,
        steer: bool,
        asks: Vec<crate::work::watch::told::AskLine>,
    ) -> Option<std::io::Result<()>> {
        let peer = self.box_of(starter, &self.peers.view())?;
        let id = Sha256::digest(message.as_bytes());
        let text = news.iter().map(|line| line.text.as_str()).collect::<Vec<_>>().join("\n\n");
        // (`news` stays here: what it says as it's sent, however long that takes, is made of it.)
        let mut letter = json!({
            "to": starter, "peer": kuvo_wire::keys::encode(&peer.key), "wait": false, "text": text, "news": news,
            "note": {
                "from": kuvo_engine::SESSION_NEWS_FROM, "line": line, "words": line,
                "delivery": if steer { "steer" } else { "queue" },
            }
        });
        let id = format!("ltr_{}", kuvo_wire::keys::encode(&id[..16]));
        if let Some(first) = asks.first() {
            let view = self.peers.view();
            let tracked = view.advertises(&peer.key, kuvo_peers::calls::ASK_TURN);
            if tracked {
                letter["note"]["askTurn"] = json!(first.session);
            }
            let before = view.peer_sessions(&peer.key)
                .and_then(|rows| rows.iter().find(|row| row.id == starter))
                .map(|row| json!(row.facts.updated)).unwrap_or(json!(0));
            let delivery = crate::work::watch::told::AskLetter {
                peer: kuvo_wire::keys::encode(&peer.key), starter: starter.to_owned(), id: id.clone(),
                before, receipt: None, reminder: false, legacy: !tracked,
            };
            if let Err(error) = self.note_ask_letters(asks, delivery).await {
                return Some(Err(error));
            }
        }
        let left = self.leave_letter_as(id, letter);
        Some(left.map(drop).map_err(|error| match error {
            LetterSaveError::Before(error) | LetterSaveError::Uncertain(error) => error,
        }))
    }

    /// A message can arrive before the receiving computer checks the account.
    /// A refusal is saved before the prompt leaves the inbox. Read only the
    /// immediate end after that exact prompt, never a later turn's failure.
    pub(in crate::work) async fn report_letter_refusal(&self, session: &Value, event: &Value) {
        let Some(sender) = event["message"]["metadata"]["kuvo"]["parts"]["mail"]["session"]
            .as_str().filter(|id| session_id(id)) else { return };
        let (Some(to), Some(prompt)) = (session["id"].as_str(), event["inboxID"].as_str()) else { return };
        let Some(engine) = self.list.engine().agent_move() else { return };
        let Ok(rows) = engine.messages_after(to, prompt, 1).await else { return };
        let Some(end) = rows.first() else { return };
        if end["type"] != "idle" || end["outcome"] != "failed"
            || !matches!(end["error"]["type"].as_str(), Some("signin" | "folder" | "removed"))
        {
            return;
        }
        let Some(reason) = end["error"]["message"].as_str() else { return };
        let view = self.peers.view();
        let peer = match engine.lookup(sender).await {
            Ok(Some(_)) => view.roster.here,
            Ok(None) => self.box_of(sender, &view).map(|member| member.key),
            Err(_) => return,
        };
        let Some(peer) = peer else { return };
        let name = session["title"].as_str().unwrap_or(to);
        let line = format!("{name} received your message but couldn’t start. {reason}");
        let mut result = SendResult::failed(name);
        result.words = line.clone();
        if let Err(error) = self.leave_letter(json!({
            "to":sender, "peer":kuvo_wire::keys::encode(&peer), "wait":false,
            "text":format!("[Session failed] {line} (address {to})"),
            "note":{"from":"Kuvo","line":line,"words":line,"delivery":"queue","sendResult":result}
        })) {
            eprintln!("Could not report the failed start in {to} to {sender}: {error}");
        }
    }

    /// send_message: a message from `caller` to the agent `args.to` names, wherever it runs. One
    /// cut short (`operation`) goes again under the id it had, so it's never there twice.
    pub(super) async fn send_message_tool(
        &self,
        engine: Option<&BotEngine>,
        caller: Option<&Caller>,
        args: &Map<String, Value>,
        operation: Option<&super::receipts::Operation>,
    ) -> Result<Said, String> {
        let text = |field: &str| {
            args.get(field)
                .and_then(Value::as_str)
                .filter(|text| !text.trim().is_empty())
        };
        let Some(to) = text("to") else {
            return Ok(refused("Say who to write to (to)."));
        };
        let Some(words) = text("text") else {
            return Ok(refused("Say what to write (text)."));
        };
        let timing = match args.get("delivery") {
            None => Some(LetterTiming::Now),
            Some(Value::String(value)) => LetterTiming::parse(Some(value)),
            _ => None,
        };
        let Some(timing) = timing else {
            return Ok(refused(
                "Choose delivery: now, steer (at its next step), or queue (after the turn).",
            ));
        };
        let all = self.everyone(engine).await;
        let (target, place) = match self
            .find_agent(
                engine,
                to,
                caller.map(|caller| caller.session.as_str()),
                &all,
                false,
            )
            .await
        {
            Ok(found) => found,
            Err(said) => return Ok(said),
        };
        // Its starter hears of it once it's done, and only that way.
        if let Some(caller) = caller
            && reports_to(&caller.data) == Some(target.session.as_str())
        {
            return Ok(refused(starter_words(&target.name, &caller.data)));
        }
        // A side chat's answers stay on the side: it reads its conversation, never writes into it.
        if let Some(caller) = caller
            && caller.data["metadata"]["kuvo"]["sideOf"].as_str() == Some(target.session.as_str())
        {
            return Ok(refused(format!(
                "You're a side chat beside {}: your answers stay here, so answer the user here. Read it with read_conversation.",
                target.name
            )));
        }
        // A few at a time: two agents shouldn't keep writing to each other unattended. Taken back
        // if it doesn't go, so one tried again isn't counted twice.
        let key = caller.map_or("outside", |caller| caller.session.as_str());
        // (One cut short and sent again was counted the first time.)
        let got = match operation {
            Some(operation) => operation.progress().await
                .map_err(|_| "Waiting for this computer's records of the message; retry the same operation.".to_owned())?,
            None => Value::Null,
        };
        let again = got["to"] == target.session.as_str();
        // A retry that could not confirm a previous write must not turn it
        // into a definite refusal just because this attempt could not reach it.
        let prior_send = again.then(|| super::receipts::pending_send(&got, &target.name)).flatten();
        let counted = if again {
            Some(0)
        } else {
            self.count_message(key)
                .map_err(|error| format!("This computer couldn't count the message, so it wasn't sent. Try again: {error}"))?
        };
        let Some(counted) = counted else {
            return Ok(refused(
                "You've sent a lot of messages in the last few minutes. Wait a while, or ask the user how to go on.",
            ));
        };
        let not_sent = |why: String| {
            self.message_back(key, counted);
            Ok(Said {
                wake: Default::default(),
                send_result: Some(SendResult::not_sent(&target.name, "It couldn't be sent.")),
                ..refused(why)
            })
        };
        let from = caller.map_or("unknown", |caller| caller.session.as_str());
        let sender = self.sender_name(caller);
        let mut delivery = None;
        let mut result = SendResult::sent(&target.name);
        let answer = match place {
            Place::Here(data) => {
                // (Chief of this setup: a former one, kept after a join, is an ordinary bot. On
                // another computer, that one tells it from what this one announces.)
                let setup = self.setup.setup_id();
                let chief = caller.and_then(|caller| caller.bot.as_ref()).is_some_and(|bot| {
                    crate::bots::is_primary(&bot.id)
                        && setup.is_some()
                        && bot.field("primarySetup") == setup.as_deref()
                });
                let immediate = LetterText::from_agent(
                    &sender, from, words, &data, chief, target.bot, false,
                );
                let kept = got["message"].as_str().filter(|_| again);
                let id = match kept {
                    Some(id) => Some(id.to_owned()),
                    None => self.list.engine().letter_id().ok(),
                };
                let Some(id) = id else {
                    return not_sent(format!(
                        "Couldn't send to {}: this computer couldn't make a message ID.",
                        target.name
                    ));
                };
                if let Some(operation) = operation.filter(|_| kept.is_none())
                    && let Err(error) = operation.keep(json!({ "to": target.session, "message": id, "sendResult": prior_send })).await
                {
                    return not_sent(format!("Not sent to {}: {}", target.name, done::not_begun(&error)));
                }
                let prompt = LetterPrompt {
                    id: id.clone(),
                    immediate,
                    when_queued: None,
                    from: sender.clone(),
                    words: words.to_owned(),
                    timing,
                };
                let went = match self
                    .list
                    .engine()
                    .deliver_letter_checked(&target.session, prompt)
                    .await
                {
                    Ok(went) => went,
                    // (Its operation's to be sent again, and goes under the same id.)
                    Err(error) if operation.is_some() => {
                        let name = &target.name;
                        let result = match error {
                            LetterDeliveryError::Before(_) => prior_send.unwrap_or_else(|| {
                                SendResult::not_sent(name, "It couldn't be sent.")
                            }),
                            LetterDeliveryError::Accepted(_) | LetterDeliveryError::Uncertain(_) => {
                                SendResult::pending(name)
                            }
                        };
                        // The late native tool step is recovered by its exact reply.
                        // Distinct acceptance facts must not share the same retry text.
                        let retry = if result.outcome == SendOutcome::Refused {
                            format!("It wasn't sent to {name} yet; retry the same operation.")
                        } else {
                            format!("Waiting for {name}'s conversation to confirm a message that may have been sent; retry the same operation.")
                        };
                        if let Some(operation) = operation {
                            // (Its ID is kept already. Without this, it's only said to be uncertain.)
                            let _ = operation.keep(json!({ "to": target.session, "message": id, "sendResult": result })).await;
                        }
                        return Err(retry);
                    }
                    Err(LetterDeliveryError::Before(refusal)) => {
                        return not_sent(format!(
                            "Couldn't send to {}: {}",
                            target.name,
                            super::super::watch::tools::refusal_words(refusal).await
                        ));
                    }
                    Err(LetterDeliveryError::Accepted(_)) => {
                        if let Some(caller) = caller {
                            self.note_told(&caller.session, &data);
                        }
                        return Ok(Said {
                            wake: Default::default(),
                            send_result: Some(SendResult::pending(&target.name)),
                            ..said(format!("Saved the message to {}, but its delivery couldn't be confirmed. Don't send it again.", target.name))
                        });
                    }
                    Err(LetterDeliveryError::Uncertain(_)) => {
                        return Ok(Said {
                            wake: Default::default(),
                            send_result: Some(SendResult::pending(&target.name)),
                            ..said(format!("Delivery to {} couldn't be confirmed. It may have reached its conversation; check before trying again.", target.name))
                        });
                    }
                };
                if let Some(caller) = caller {
                    let mut data = data;
                    data["id"] = json!(target.session);
                    self.note_told(&caller.session, &data);
                }
                delivery = match &went.delivery {
                    LetterDelivery::Steered => Some("steered"),
                    LetterDelivery::Started => Some("started a turn"),
                    LetterDelivery::Queued(_) => Some("queued"),
                    _ => None,
                };
                let now = kuvo_store::now_ms_u64();
                let tool = went.step.map(|step| {
                    let what = if step.command { "command" } else { "tool call" };
                    match step.tool_started {
                        Some(started) => format!(" Its current {what} has been running for {}.", elapsed_since(now, started)),
                        None => format!(" It is running a {what}."),
                    }
                }).unwrap_or_default();
                match went.delivery {
                    LetterDelivery::Steered => format!(
                        "{} received your message for its next step.{} Its answer, if it writes one, comes to you as a message.",
                        target.name, tool
                    ),
                    LetterDelivery::Accepted | LetterDelivery::Started => format!(
                        "Sent to {}. Its answer, if it writes one, comes to you as a message.",
                        target.name
                    ),
                    LetterDelivery::Queued(reason) => {
                        result = SendResult::on_its_way(&target.name);
                        if let Some(started) = went.turn_started {
                            let until = if timing == LetterTiming::Turn {
                                "the end of its current turn"
                            } else {
                                "its next available step or the end of this turn"
                            };
                            format!("Your message to {} is waiting for {until}. The turn has been running for {}.{tool}",
                                target.name, elapsed_since(now, started))
                        } else {
                            format!("{}{tool}", named_reason(&reason, &target.name))
                        }
                    },
                }
            }
            Place::Away(peer) => {
                // Whole or not at all, by the outbox's own test: parts only to a computer that's
                // said it puts them together; any other takes less in one message.
                let (parts, older) = {
                    let view = self.peers.view();
                    let told = view.announcement(&kuvo_wire::keys::encode(&peer.key));
                    (
                        view.advertises(&peer.key, kuvo_peers::outbox::LETTER_PARTS),
                        told.is_some_and(|told| told.features.is_some() && !told.features_cut),
                    )
                };
                if !(again && got["left"] == true) && !kuvo_peers::outbox::goes_whole(words, parts) {
                    const SHORTER: &str = "send it as a few shorter messages (under 15,000 characters each), in order.";
                    return not_sent(if parts {
                        format!("That's too long to send to {} on another computer (at most about 500 KB): send it as a few shorter messages, in order.", target.name)
                    } else if older {
                        format!("{} has an older Kuvo, which can't take a message this long: {SHORTER}", peer.name)
                    } else {
                        format!("{} hasn't said yet whether it takes a message this long: {SHORTER}", peer.name)
                    });
                }
                let mut letter = json!({ "to": target.session, "text": words, "peer": kuvo_wire::keys::encode(&peer.key), "wait": false, "delivery": timing.as_str() });
                if let Some(caller) = caller {
                    letter["from"] = json!(caller.session);
                }
                if !(again && got["left"] == true) {
                    // (Its ID first, so that one cut short is left again as the same letter.)
                    let kept = got["letter"].as_str().filter(|_| again);
                    let id = kept.map_or_else(letter_id, str::to_owned);
                    if let Some(operation) = operation.filter(|_| kept.is_none())
                        && let Err(error) = operation.keep(json!({ "to": target.session, "letter": id })).await
                    {
                        return not_sent(format!("Not sent to {}: {}", target.name, done::not_begun(&error)));
                    }
                    match self.leave_letter_as(id, letter) {
                        Ok(_) => {}
                        Err(LetterSaveError::Before(_)) => return not_sent(format!("It couldn't be sent to {}.", target.name)),
                        Err(LetterSaveError::Uncertain(_)) => {
                            return Ok(Said {
                                wake: Default::default(),
                                send_result: Some(SendResult::pending(&target.name)),
                                ..said(format!("Delivery to {} couldn't be confirmed. It may be on its way; check before trying again.", target.name))
                            });
                        }
                    }
                }
                result = SendResult::on_its_way(&target.name);
                if let Some(operation) = operation {
                    let _ = operation.keep(json!({ "to": target.session, "left": true, "sendResult": result })).await;
                }
                if !self.peers.view().relay_connected {
                    format!(
                        "Your other computers can't be reached through the relay now: it goes once {}'s back on it, and its answer comes to you as a message.",
                        self.settings.here()
                    )
                } else {
                    let on = target
                        .computer
                        .as_ref()
                        .map(|computer| format!(" on {computer}"))
                        .unwrap_or_default();
                    format!(
                        "On its way to {}{on}. Its answer, if it writes one, comes to you as a message.",
                        target.name
                    )
                }
            }
        };
        Ok(Said {
            delivery,
            wake: Default::default(),
            send_result: Some(result),
            ..said(answer)
        })
    }

    /// read_conversation: the conversation of the agent `args.of` names, as you'd read it (a long
    /// one as its start and latest part; with `query`, the parts that mention it). One on another
    /// computer comes by mail from one that shares them (`letters-read`).
    pub(super) async fn read_conversation_tool(
        &self,
        engine: Option<&BotEngine>,
        caller: Option<&Caller>,
        args: &Map<String, Value>,
    ) -> Said {
        let of = args
            .get("of")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default();
        if of.is_empty() {
            return refused("Say whose conversation to read (of).");
        }
        let stopped = args.get("stopped") == Some(&Value::Bool(true));
        // (Its own last turn it can't know: that one ended before this.)
        if stopped && let Some(caller) = caller.filter(|caller| of == "this" || of == caller.session) {
            return match self.list.engine().how_it_ended(&caller.session, &caller.name, true).await {
                Ok(words) => said(words),
                Err(error) => refused(format!("Couldn't read how this conversation's last turn ended: {error}")),
            };
        }
        let query = args
            .get("query")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|query| !query.is_empty());
        let all = self.everyone(engine).await;
        let (target, place) = match self
            .find_agent(
                engine,
                of,
                caller.map(|caller| caller.session.as_str()),
                &all,
                true,
            )
            .await
        {
            Ok(found) => found,
            Err(said) => return said,
        };
        let name = &target.name;
        let intro = format!(
            "{name}'s conversation ({}, address {}), oldest first. What's under **User** is the user's; under **{name}**, its agent's.\n\n",
            self.what_agent(&target),
            target.session
        );
        let unreadable = |why: &str| refused(format!("Couldn't read {name}'s conversation: {why}"));
        match place {
            Place::Here(data) if stopped => match self.list.engine().how_it_ended(&target.session, name, false).await {
                Ok(words) => {
                    if let Some(caller) = caller {
                        self.note_read(&caller.session, &data);
                    }
                    said(words)
                }
                Err(error) => unreadable(&error.to_string()),
            },
            Place::Here(data) => {
                let cancel = tokio_util::sync::CancellationToken::new();
                match self
                    .list
                    .engine()
                    .transcript(
                        &target.session,
                        name,
                        query,
                        TranscriptScope::Local,
                        &cancel,
                    )
                    .await
                {
                    Ok(words) => {
                        if let Some(caller) = caller {
                            self.note_read(&caller.session, &data);
                        }
                        said(format!("{intro}{words}"))
                    }
                    Err(error) => unreadable(&error.to_string()),
                }
            }
            Place::Away(peer) => {
                let Some(caller) = caller else {
                    return unreadable(
                        "the other computer needs a conversation to send its answer to.",
                    );
                };
                let view = self.peers.view();
                if !view.relay_connected {
                    return unreadable("this computer isn't connected to the relay.");
                }
                if !view.advertises(&peer.key, "letters-read") {
                    return refused(format!(
                        "{name}'s computer runs an older version of Kuvo that can't share conversations yet. Ask it what you need with send_message."
                    ));
                }
                if stopped && !view.advertises(&peer.key, kuvo_peers::calls::HOW_IT_ENDED) {
                    return refused(format!(
                        "{name}'s computer runs an older Kuvo, which can't say how a turn ended. Read the conversation without stopped: its end says an error where there was one."
                    ));
                }
                let asleep = if view.wakes_by_itself(&peer.key) {
                    format!("{} is on standby. Its conversation can be read when it wakes.", name_of(&peer))
                } else {
                    format!("{} isn't answering (it may be asleep, off or offline), so {name}'s conversation can't be read now. Try again later.", name_of(&peer))
                };
                if view.away(&peer.key) || self.standby_copy(&peer).is_some() {
                    return refused(asleep);
                }
                let read = match query {
                    _ if stopped => json!({ "stopped": true }),
                    Some(query) => json!({ "query": query }),
                    None => json!({}),
                };
                let letter = json!({ "from": caller.session, "to": target.session, "text": query.unwrap_or("read"), "peer": kuvo_wire::keys::encode(&peer.key), "wait": true, "read": read });
                let Ok(id) = self.leave_letter(letter) else {
                    return unreadable("this computer couldn't save the request to send it.");
                };
                match self.letter_answer(&id, &peer).await {
                    Some(Ok(answer)) if stopped => said(format!("On {}: {answer}", name_of(&peer))),
                    Some(Ok(answer)) => said(format!("{intro}{}", cut(&answer, READ_BY_MAIL))),
                    Some(Err(why)) => unreadable(&why),
                    None if self.peers.view().away(&peer.key) => refused(asleep),
                    None => unreadable(&format!("{} didn't send it back in time.", name_of(&peer))),
                }
            }
        }
    }

    /// The answer to letter `id` (`run/replies/<id>.json`), its words or why none will come; none
    /// once it's waited long enough or `peer` isn't there. Then it's given up on, and one that
    /// comes later reaches the conversation as a message.
    async fn letter_answer(&self, id: &str, peer: &Member) -> Option<Result<String, String>> {
        let (mut peers, key) = (self.peers.clone(), peer.key);
        let away = async move {
            while !peers.view().away(&key) {
                if peers.changed().await.is_err() {
                    std::future::pending::<()>().await;
                }
            }
        };
        reply_to(&self.home.join("run/replies"), id, READ_WAIT, away).await
    }

    /// A bot's conversation telling or reading one of its sessions, for clients to show it
    /// looking after it.
    fn note_told(&self, by: &str, data: &Value) {
        self.note_looked(by, data, "told");
    }

    fn note_read(&self, by: &str, data: &Value) {
        self.note_looked(by, data, "read");
    }

    fn note_looked(&self, by: &str, data: &Value, kind: &str) {
        if let (Some(bot), Some(id)) = (super::super::watch::works_for(data), data["id"].as_str())
            && self
                .bot_of_conversation(by)
                .is_some_and(|here| here.id == bot)
        {
            self.records.note_oversight(bot, id, kind);
        }
    }
}

/// How often a tool waiting on a letter's answer says so (`<id>.alive`): the peers forward an
/// answer as a message once that's 10 seconds old. It's looked for again then, too, in case a
/// claim on it was let go with nothing written.
const STILL_WAITING: Duration = Duration::from_secs(3);

/// What became of taking a letter's answer.
enum Taking {
    /// None there yet, or another's claim on it.
    NotYet,
    /// Its words, or why none will come.
    Taken(Result<String, String>),
    /// It couldn't be let go; try again.
    Again,
}

/// The answer in `file`, taken (read and let go) under the claim the peers' fallback shares.
async fn take_reply(file: &std::path::Path, until: tokio::time::Instant) -> Taking {
    if !file.is_file() {
        return Taking::NotYet;
    }
    let Ok(_claim) = kuvo_store::locks::try_file_lock(&file.with_extension("consume.lock")) else {
        return Taking::NotYet;
    };
    let Some(reply) = std::fs::read(file)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
    else {
        return Taking::NotYet;
    };
    // The resident's fallback claim shares this lock. Re-seal the
    // name if its publication was interrupted before consuming it.
    if kuvo_store::files::seal_file(file).is_err() {
        return Taking::Again;
    }
    // Unlink may succeed before syncing its parent fails. Keep the parsed reply and retry the
    // barrier, not the file read: a disk tells nothing when it works again, so each second.
    while kuvo_store::files::remove_file_synced(file).is_err() {
        if tokio::time::Instant::now() >= until {
            return Taking::Again;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    Taking::Taken(
        match (reply["text"].as_str(), reply["failed"].as_str().or(reply["note"].as_str())) {
            (Some(text), _) => Ok(text.to_owned()),
            (None, why) => Err(why.unwrap_or("it couldn't be read").to_owned()),
        },
    )
}

/// The answer to letter `id` (`<id>.json` in `replies`), its words or why none will come, taken as
/// it's written there; none once `wait` goes by or `away` (its computer is) ends first. Then it's
/// given up on (`<id>.gaveup`), and one that comes later reaches the conversation as a message.
async fn reply_to(
    replies: &std::path::Path,
    id: &str,
    wait: Duration,
    away: impl std::future::Future<Output = ()>,
) -> Option<Result<String, String>> {
    let _ = kuvo_store::files::create_private_dirs(replies);
    let (file, alive) = (replies.join(format!("{id}.json")), replies.join(format!("{id}.alive")));
    let until = tokio::time::Instant::now() + wait;
    // (Watched before it's first looked for: one written in between is still heard of.)
    let mut written = kuvo_os::watch::FileSet::new(kuvo_os::watch::WatchHub::default());
    written.set_files(vec![file.clone()]);
    let _ = std::fs::write(&alive, "");
    let mut still = tokio::time::interval_at(until.min(tokio::time::Instant::now() + STILL_WAITING), STILL_WAITING);
    tokio::pin!(away);
    let answer = loop {
        if let Taking::Taken(answer) = take_reply(&file, until).await {
            break Some(answer);
        }
        if tokio::time::Instant::now() >= until {
            break None;
        }
        let ended = tokio::select! {
            biased;
            () = written.changed() => false,
            _ = still.tick() => { let _ = std::fs::write(&alive, ""); false }
            () = &mut away => true,
            () = tokio::time::sleep_until(until) => true,
        };
        if ended {
            // (One written as its computer went away, or as time ran out, is still taken.)
            break match take_reply(&file, until).await {
                Taking::Taken(answer) => Some(answer),
                Taking::NotYet | Taking::Again => None,
            };
        }
    };
    if answer.is_none() {
        let _ = std::fs::write(replies.join(format!("{id}.gaveup")), "");
    }
    let _ = std::fs::remove_file(&alive);
    answer
}

/// What a session is told when it writes to its starter, which gets its turn's end instead.
fn starter_words(name: &str, data: &Value) -> String {
    let provider = data["model"]["providerID"].as_str().unwrap_or_default();
    let ask = if kuvo_engine::asks_with_its_tool(provider) {
        "ask with your question tool"
    } else {
        "end your turn with your question"
    };
    format!(
        "Not sent: Kuvo sends {name} your result by itself, once you're done. Report by ending your turn when your work and checks are done, or {ask}."
    )
}

fn elapsed_since(now: u64, start: u64) -> String {
    match now.saturating_sub(start) / 60_000 {
        0 => "less than a minute".into(),
        1 => "1 minute".into(),
        n => format!("{n} minutes"),
    }
}

/// Why a message waits, naming the conversation it waits in.
fn named_reason(reason: &str, name: &str) -> String {
    if reason.starts_with("That conversation is stopped: the user paused it.") {
        return reason.replacen(
            "That conversation is stopped: the user paused it.",
            &format!("{name} is stopped: the user paused its conversation."),
            1,
        );
    }
    reason
        .replacen("that conversation", name, 1)
        .replacen("That conversation", name, 1)
}

#[cfg(test)]
mod reply_tests {
    //! A tool's wait for a letter's answer, as the peers write it to `run/replies` (here, the test
    //! writes it as they do). Real files and folder watch; the other computer is a future.

    use std::time::Duration;

    use tokio::time::Instant;

    use super::reply_to;

    const ID: &str = "ltr_readBack";
    /// Well under the second the tool once waited between looks, and its own looks now.
    const TAKEN_AT_ONCE: Duration = Duration::from_millis(900);

    /// Once the tool watches for it (what's written then is heard of as it's written, not by the
    /// look its watch takes as it starts), the answer as the peers leave it: a whole file put in
    /// place. When it was left.
    async fn answered_once_waiting(replies: std::path::PathBuf, reply: &'static str) -> Instant {
        let hub = kuvo_os::watch::WatchHub::default();
        tokio::time::timeout(Duration::from_secs(30), async {
            while hub.watched_folders().await.unwrap_or(0) < 1 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the tool never watched for its answer");
        let left = Instant::now();
        let staged = replies.join(format!("{ID}.staged"));
        std::fs::write(&staged, reply).unwrap();
        std::fs::rename(&staged, replies.join(format!("{ID}.json"))).unwrap();
        left
    }

    /// The answer is taken as it's written, not on a later look (the tool once looked each
    /// second). Taken, it's gone, and the tool no longer says it waits.
    #[tokio::test]
    async fn an_answer_is_taken_as_its_written() {
        let home = tempfile::tempdir().unwrap();
        let replies = home.path().join("run/replies");
        let (answer, left) = tokio::join!(
            reply_to(&replies, ID, Duration::from_secs(60), std::future::pending()),
            answered_once_waiting(replies.clone(), r#"{"text":"Three files changed."}"#),
        );
        assert_eq!(answer, Some(Ok("Three files changed.".to_owned())));
        assert!(left.elapsed() < TAKEN_AT_ONCE, "taken after {:?}", left.elapsed());
        assert!(!replies.join(format!("{ID}.json")).exists());
        assert!(!replies.join(format!("{ID}.alive")).exists());
        assert!(!replies.join(format!("{ID}.gaveup")).exists());
    }

    /// An answer saying why none will come is that reason.
    #[tokio::test]
    async fn an_answer_that_none_will_come_is_its_reason() {
        let home = tempfile::tempdir().unwrap();
        let replies = home.path().join("run/replies");
        let (answer, _) = tokio::join!(
            reply_to(&replies, ID, Duration::from_secs(60), std::future::pending()),
            answered_once_waiting(replies.clone(), r#"{"failed":"That conversation isn't there."}"#),
        );
        assert_eq!(answer, Some(Err("That conversation isn't there.".to_owned())));
    }

    /// Its computer going away ends the wait at once, long before its deadline: it's given up on,
    /// so an answer that comes later reaches the conversation as a message.
    #[tokio::test]
    async fn the_wait_ends_as_the_other_computer_goes_away() {
        let home = tempfile::tempdir().unwrap();
        let replies = home.path().join("run/replies");
        let (gone, away) = tokio::sync::oneshot::channel::<()>();
        let began = Instant::now();
        let (answer, ()) = tokio::join!(
            reply_to(&replies, ID, Duration::from_secs(600), async { let _ = away.await; }),
            async {
                tokio::time::sleep(Duration::from_millis(50)).await;
                let _ = gone.send(());
            },
        );
        assert_eq!(answer, None);
        assert!(began.elapsed() < Duration::from_secs(10), "ended after {:?}", began.elapsed());
        assert!(replies.join(format!("{ID}.gaveup")).exists());
        assert!(!replies.join(format!("{ID}.alive")).exists());
    }

    /// With no answer and its computer still there, it ends at its deadline, given up on.
    #[tokio::test]
    async fn the_wait_ends_at_its_deadline() {
        let home = tempfile::tempdir().unwrap();
        let replies = home.path().join("run/replies");
        let began = Instant::now();
        let answer = reply_to(&replies, ID, Duration::from_millis(300), std::future::pending()).await;
        assert_eq!(answer, None);
        assert!(began.elapsed() >= Duration::from_millis(300));
        assert!(replies.join(format!("{ID}.gaveup")).exists());
    }
}
