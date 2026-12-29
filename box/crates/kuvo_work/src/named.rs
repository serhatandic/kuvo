//! The agents a message can name with @, and which of them what was typed so far means.
use crate::bots::{here::BotHere, job::job_of, primary};
use kuvo_peers::directory::Look;
use serde::Serialize;
use std::collections::HashSet;
use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};

pub struct Agent {
    pub session: String,
    pub name: String,
    pub kind: AgentKind,
    pub machine: Option<String>,
    pub project: Option<String>,
    pub about: Option<String>,
    pub bot: Option<BotFace>,
}

#[derive(Clone, Debug, Serialize)]
pub struct BotFace {
    id: String,
    look: Look,
}

impl BotFace {
    fn new(id: String, look: Option<Look>) -> Self {
        // The sidebar's plain face for a bot that never got one.
        let look = look.unwrap_or_else(|| Look {
            color: "graphite".into(),
            shape: "round".into(),
            face: "calm".into(),
            material: None,
            paint: None,
        });
        Self { id, look }
    }
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum AgentKind {
    Bot,
    Session,
}

pub fn directory(
    home: &std::path::Path,
    view: &kuvo_peers::setup_lists::View,
    local: Option<&kuvo_peers::lists::LocalList>,
) -> Vec<Agent> {
    let mut agents = Vec::new();
    let mut known = HashSet::new();
    let root = home.join("bots");
    let mut bots: Vec<_> = kuvo_store::files::list_of(&root)
        .into_iter()
        .filter_map(|id| BotHere::read(&root, &id.to_string_lossy()))
        .collect();
    let created = |bot: &BotHere| bot.field("created").unwrap_or_default().to_owned();
    bots.sort_by(|a, b| created(a).cmp(&created(b)).then_with(|| a.name().cmp(b.name())));
    for bot in bots {
        known.insert(bot.session.clone());
        let look = bot.look().and_then(|look| serde_json::from_value(look).ok());
        agents.push(Agent {
            bot: Some(BotFace::new(bot.id.clone(), look)),
            session: bot.session.clone(),
            name: bot.name().to_owned(),
            kind: AgentKind::Bot,
            project: None,
            machine: None,
            about: Some(primary::shown(&bot.id, &job_of(&bot, false).line).to_owned()),
        });
    }
    if let Some(list) = local {
        let mut sessions: Vec<_> = list.sessions.iter().collect();
        sessions.sort_by(|(_, a), (_, b)| {
            b.facts
                .updated
                .as_f64()
                .unwrap_or_default()
                .total_cmp(&a.facts.updated.as_f64().unwrap_or_default())
        });
        for (session, row) in sessions {
            use kuvo_peers::lists::Kind;
            if row.facts.archived == Some(true)
                || row.facts.away == Some(true)
                || matches!(row.facts.kind, Kind::Subagent | Kind::Hidden | Kind::Seat)
            {
                continue;
            }
            if let Some(name) = row
                .facts
                .title
                .as_ref()
                .filter(|name| !name.is_empty() && *name != "New session")
                && known.insert(session.clone())
            {
                let project = row.facts.project.as_deref().and_then(|path| {
                    let name = list.projects.get(path).and_then(|row| row.name.as_deref());
                    kuvo_store::projects::project_name(name, path).map(str::to_owned)
                });
                agents.push(Agent {
                    session: session.clone(),
                    name: name.clone(),
                    kind: AgentKind::Session,
                    project: if row.facts.kind == Kind::Chat {
                        Some("Chats".into())
                    } else {
                        project
                    },
                    machine: None,
                    about: None,
                    bot: None,
                });
            }
        }
    }
    for computer in &view.roster.members {
        for agent in view.told_agents(&computer.key) {
            if known.insert(agent.session.clone()) {
                agents.push(Agent {
                    session: agent.session,
                    name: agent.name,
                    kind: if agent.kind == kuvo_peers::directory::AgentKind::Bot {
                        AgentKind::Bot
                    } else {
                        AgentKind::Session
                    },
                    machine: Some(computer.name.clone()),
                    project: agent.project,
                    about: match &agent.id {
                        Some(id) => agent.about.map(|about| primary::shown(id, &about).to_owned()),
                        None => agent.about,
                    },
                    bot: agent.id.map(|id| BotFace::new(id, agent.look)),
                });
            }
        }
    }
    // (In every @ list, bots from every computer come before the sessions.)
    agents.sort_by_key(|agent| agent.kind != AgentKind::Bot);
    agents
}

fn folded(text: &str) -> String {
    text.nfd()
        .filter(|ch| !is_combining_mark(*ch))
        .flat_map(char::to_lowercase)
        .collect()
}

#[derive(Debug, Serialize)]
pub struct Mention {
    pub text: String,
    pub title: String,
    pub detail: String,
    pub kind: AgentKind,
    pub session: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bot: Option<BotFace>,
}

fn rank(query: &str, name: &str, project: Option<&str>) -> Option<u8> {
    let name = folded(name);
    if query.is_empty() || name == query {
        Some(0)
    } else if name.starts_with(query) {
        Some(1)
    } else if query.chars().any(char::is_whitespace) {
        name.contains(query).then_some(3)
    } else if name
        .split(|ch: char| !ch.is_alphanumeric())
        .any(|word| word.starts_with(query))
    {
        Some(2)
    } else if name.contains(query) {
        Some(3)
    } else {
        project
            .is_some_and(|project| folded(project).contains(query))
            .then_some(4)
    }
}

pub fn mentions(query: &str, agents: &[Agent], limit: usize) -> Vec<Mention> {
    let query = folded(query);
    let mut found: Vec<_> = agents
        .iter()
        .filter_map(|agent| {
            rank(&query, &agent.name, agent.project.as_deref()).map(|rank| (rank, agent))
        })
        .collect();
    found.sort_by_key(|(rank, _)| *rank);
    found
        .into_iter()
        .take(limit)
        .map(|(_, agent)| {
            let detail = match agent.kind {
                AgentKind::Bot => agent
                    .about
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .unwrap_or("Bot"),
                AgentKind::Session => match agent.project.as_deref() {
                    Some("Chats") => "Chat",
                    Some(project) => project,
                    None => "Session",
                },
            };
            Mention {
                text: format!("@{}", agent.name),
                bot: agent.bot.clone(),
                title: agent.name.clone(),
                detail: format!(
                    "{detail}{}",
                    agent
                        .machine
                        .as_ref()
                        .map_or_else(String::new, |machine| format!(" · on {machine}"))
                ),
                kind: agent.kind,
                session: Some(agent.session.clone()),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_was_typed_finds_the_nearest_names_first() {
        let agent = |name: &str, kind, project: Option<&str>, machine: Option<&str>, look| Agent {
            session: format!("ses_{name}"),
            name: name.into(),
            kind,
            machine: machine.map(str::to_owned),
            project: project.map(str::to_owned),
            about: None,
            bot: look,
        };
        let face = BotFace::new("bot_max".into(), None);
        let agents = [
            agent("Mapping work", AgentKind::Session, Some("app"), None, None),
            agent("Plan of the map", AgentKind::Session, Some("app"), None, None),
            agent("Max", AgentKind::Bot, None, Some("Studio"), Some(face)),
            agent("Màx’s notes", AgentKind::Session, Some("Chats"), None, None),
        ];
        let shown = mentions("max", &agents, 8);
        assert_eq!(shown.iter().map(|m| m.title.as_str()).collect::<Vec<_>>(), ["Max", "Màx’s notes"]);
        assert_eq!((shown[0].text.as_str(), shown[0].detail.as_str()), ("@Max", "Bot · on Studio"));
        assert!(shown[0].bot.is_some() && shown[1].bot.is_none());
        assert_eq!(shown[1].detail, "Chat");
        assert_eq!(mentions("ma", &agents, 8).last().unwrap().title, "Plan of the map");
        assert_eq!(mentions("", &agents, 2).len(), 2);
        assert!(mentions("?ma", &agents, 8).is_empty());
    }
}
