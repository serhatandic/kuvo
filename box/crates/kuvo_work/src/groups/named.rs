//! The group owner resolves the agents named by a message and ranks suggestions.
use super::view::Member;
use kuvo_peers::directory::Look;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};

#[derive(Clone, Debug, Deserialize)]
pub struct Agent {
    pub session: String,
    pub name: String,
    pub kind: AgentKind,
    pub machine: Option<String>,
    pub project: Option<String>,
    pub about: Option<String>,
    pub bot: Option<BotFace>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct BotFace {
    id: String,
    look: Look,
}

impl BotFace {
    fn of(member: &Member) -> Self {
        let look = member.look.clone().and_then(|value| serde_json::from_value(value).ok());
        Self::new(member.id.clone(), look)
    }

    fn new(id: String, look: Option<Look>) -> Self {
        // The sidebar's plain face for a bot that never got one.
        let look = look.unwrap_or_else(|| Look {
            color: "graphite".into(),
            shape: "round".into(),
            face: "calm".into(),
        });
        Self { id, look }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum AgentKind {
    Bot,
    Session,
}

#[derive(Default, Deserialize)]
pub struct Directory {
    pub machine: Option<String>,
    pub agents: Vec<Agent>,
}

pub fn directory(
    home: &std::path::Path,
    view: &kuvo_peers::setup_lists::View,
    local: Option<&kuvo_peers::lists::LocalList>,
    group: bool,
) -> Directory {
    let mut agents = Vec::new();
    let mut known = HashSet::new();
    for member in super::view::local_members(home) {
        known.insert(member.session.clone());
        let about = crate::bots::here::BotHere::read(&home.join("bots"), &member.id)
            .map(|bot| crate::bots::primary::shown(&bot.id, &crate::bots::job::job_of(&bot, false).line).to_owned());
        agents.push(Agent {
            bot: Some(BotFace::of(&member)),
            session: member.session,
            name: member.name,
            kind: AgentKind::Bot,
            project: None,
            machine: group.then(|| view.roster.name.clone()),
            about,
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
                || matches!(row.facts.kind, Kind::Subagent | Kind::Hidden)
                || (!group && row.facts.kind == Kind::Seat)
            {
                continue;
            }
            if let Some(name) = row
                .facts
                .title
                .as_ref()
                .filter(|name| !name.is_empty() && (group || *name != "New session"))
                && known.insert(session.clone())
            {
                let project = row.facts.project.as_deref().and_then(|path| {
                    // (A group names each by its folder.)
                    let name = (!group).then(|| list.projects.get(path).and_then(|row| row.name.as_deref())).flatten();
                    kuvo_store::projects::project_name(name, path).map(str::to_owned)
                });
                agents.push(Agent {
                    session: session.clone(),
                    name: name.clone(),
                    kind: AgentKind::Session,
                    project: if !group && row.facts.kind == Kind::Chat {
                        Some("Chats".into())
                    } else {
                        project
                    },
                    machine: group.then(|| view.roster.name.clone()),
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
                        Some(id) => agent.about.map(|about| crate::bots::primary::shown(id, &about).to_owned()),
                        None => agent.about,
                    },
                    bot: agent.id.map(|id| BotFace::new(id, agent.look)),
                });
            }
        }
    }
    // (In every @ list, bots from every computer come before the sessions.)
    agents.sort_by_key(|agent| agent.kind != AgentKind::Bot);
    Directory {
        machine: group.then(|| view.roster.name.clone()),
        agents,
    }
}

fn folded(text: &str) -> String {
    text.nfd()
        .filter(|ch| !is_combining_mark(*ch))
        .flat_map(char::to_lowercase)
        .collect()
}

fn word(ch: Option<char>) -> bool {
    ch.is_some_and(char::is_alphanumeric)
}

impl Directory {
    pub fn named<'a>(&'a self, text: &str, excluding: &HashSet<&str>) -> Vec<&'a Agent> {
        if !text.contains('@') {
            return vec![];
        }
        let mut names = BTreeMap::new();
        for agent in &self.agents {
            if !agent.session.starts_with("ses_") || excluding.contains(agent.session.as_str()) {
                continue;
            }
            let name = folded(&agent.name);
            if !name.is_empty() {
                names.entry(name).or_insert(agent);
            }
        }
        let mut names: Vec<_> = names.into_iter().collect();
        names.sort_by_key(|(name, _)| std::cmp::Reverse(name.chars().count()));
        let text = folded(text);
        let mut found = Vec::<(usize, usize, &Agent)>::new();
        for (name, agent) in names {
            let needle = format!("@{name}");
            for (start, _) in text.match_indices(&needle) {
                let end = start + needle.len();
                if word(text[..start].chars().next_back()) || word(text[end..].chars().next()) {
                    continue;
                }
                if found.iter().any(|(from, to, _)| start < *to && *from < end) {
                    continue;
                }
                found.push((start, end, agent));
            }
        }
        found.sort_by_key(|(start, _, _)| *start);
        let mut seen = HashSet::new();
        found
            .into_iter()
            .filter_map(|(_, _, agent)| seen.insert(&agent.session).then_some(agent))
            .collect()
    }

    pub fn block(&self, text: &str, excluding: &HashSet<&str>) -> Option<String> {
        let named = self.named(text, excluding);
        if named.is_empty() {
            return None;
        }
        let mut block = "<named-agents>\nAgents the user named in this message, by their address. Read one's conversation (read_conversation) only when what the user asks needs what it knows or did, and write to it (send_message) only to ask it something or hand it work; when one is only mentioned, do neither:".to_owned();
        for agent in named {
            let kind = match agent.kind {
                AgentKind::Bot => "bot",
                AgentKind::Session => "session",
            };
            let place = match agent.machine.as_deref() {
                None => "on this computer".into(),
                Some(machine) if Some(machine) == self.machine.as_deref() => "here".into(),
                Some(machine) => format!("on {machine}"),
            };
            block += &format!("\n- @{} ({}): {kind}, {place}", agent.name, agent.session);
            if let Some(project) = agent.project.as_deref().filter(|s| !s.is_empty()) {
                block += &format!(", in {project}");
            }
            if let Some(about) = agent.about.as_deref().filter(|s| !s.is_empty()) {
                block += &format!(": {about}");
            }
        }
        block += "\n</named-agents>";
        Some(block)
    }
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

pub fn mentions(query: &str, members: &[Member], agents: &[Agent], limit: usize) -> Vec<Mention> {
    let query = folded(query);
    let mut inside: Vec<_> = members
        .iter()
        .filter_map(|member| rank(&query, &member.name, None).map(|rank| (rank, member)))
        .collect();
    inside.sort_by_key(|(rank, _)| *rank);
    let mut result: Vec<_> = inside
        .into_iter()
        .take(limit)
        .map(|(_, member)| Mention {
            text: format!("@{}", member.name),
            bot: Some(BotFace::of(member)),
            title: member.name.clone(),
            detail: format!(
                "In this chat{}",
                member
                    .computer
                    .as_ref()
                    .map_or_else(String::new, |computer| format!(" · on {computer}"))
            ),
            kind: AgentKind::Bot,
            session: (!member.session.is_empty()).then(|| member.session.clone()),
        })
        .collect();
    let sessions: HashSet<_> = members
        .iter()
        .filter(|member| !member.session.is_empty())
        .map(|member| member.session.as_str())
        .collect();
    let names: HashSet<_> = members.iter().map(|member| folded(&member.name)).collect();
    let mut guests: Vec<_> = agents
        .iter()
        .filter(|agent| {
            !sessions.contains(agent.session.as_str()) && !names.contains(&folded(&agent.name))
        })
        .filter_map(|agent| {
            rank(&query, &agent.name, agent.project.as_deref()).map(|rank| (rank, agent))
        })
        .collect();
    guests.sort_by_key(|(rank, _)| *rank);
    result.extend(
        guests
            .into_iter()
            .take(limit.saturating_sub(result.len()))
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
            }),
    );
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn members_rank_first_and_are_not_named_again() {
        let directory: Directory = serde_json::from_value(json!({"machine":"Lab","agents":[
            {"session":"ses_mira","name":"Mira’s desk","kind":"session","machine":"Lab"},
            {"session":"ses_max","name":"Max","kind":"bot","machine":"Studio"},
            {"session":"ses_map","name":"Mapping work","kind":"session","project":"app","machine":"Lab"},
            {"session":"ses_notes","name":"Max’s notes","kind":"session","project":"app"}
        ]})).unwrap();
        let member = |id: &str, name: &str, session: &str, computer: Option<&str>| Member {
            id: id.into(),
            name: name.into(),
            session: session.into(),
            directory: String::new(),
            agents: true,
            look: Some(json!({"shape":"gem","color":"sky","face":"calm"})),
            computer: computer.map(str::to_owned),
            key: None,
            joinable: true,
        };
        let members = [
            member("bot_mira", "Mira", "ses_mira", None),
            member("bot_max", "Max", "", Some("Studio")),
        ];
        let shown = mentions("ma", &members, &directory.agents, 8);
        assert_eq!(
            shown.iter().map(|m| m.title.as_str()).collect::<Vec<_>>(),
            ["Max", "Mapping work", "Max’s notes"]
        );
        assert_eq!(shown[0].detail, "In this chat · on Studio");
        assert!(shown[0].session.is_none());
        let face = shown[0].bot.as_ref().unwrap();
        assert_eq!(face.id, "bot_max");
        assert_eq!(face.look.shape, "gem");
        assert!(shown[1].bot.is_none());
        assert!(mentions("?ma", &members, &directory.agents, 8).is_empty());
        let block = directory
            .block(
                "@Mapping work and @Mira’s desk",
                &HashSet::from(["ses_mira"]),
            )
            .unwrap();
        assert!(block.contains("- @Mapping work (ses_map): session, here, in app"));
        assert!(!block.contains("ses_mira"));
        assert!(directory.block("x@Mapping work and &Mapping work", &HashSet::new()).is_none());
    }
}
