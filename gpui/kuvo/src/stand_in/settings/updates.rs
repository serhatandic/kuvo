//! Updates across all your computers, as the box makes the page
//! (`kuvo_protocol::settings_pages::updates`) from how each computer's updater and agents stand
//! here. What's pressed is noted, and what a computer then does is a test's to say.

use kuvo_protocol::settings_pages::updates::{self, AgentUpdates, Chosen, Computer, Kuvo};
use serde_json::{Value, json};

/// How your computers stand with their updates.
#[derive(Clone, Debug)]
pub struct Updates {
    pub computers: Vec<Its>,
    pub chosen: Chosen,
    /// What was asked, in order: "look", "again key_devbox", "update codex-cli".
    pub asked: Vec<String>,
}

/// One of them.
#[derive(Clone, Debug)]
pub struct Its {
    pub key: &'static str,
    pub name: &'static str,
    pub away: bool,
    pub can: bool,
    pub kuvo: Kuvo<'static>,
    pub agents: Vec<Value>,
}

impl Its {
    /// One that has the version `runs` and nothing newer to get.
    pub fn new(key: &'static str, name: &'static str, runs: &'static str) -> Its {
        Its { key, name, away: false, can: true, kuvo: Kuvo { runs: Some(runs), betas: runs.contains("-beta"), ..Kuvo::default() }, agents: Vec::new() }
    }
}

impl Default for Updates {
    fn default() -> Updates {
        Updates { computers: vec![Its::new(HERE, "This Mac", "0.8.0-beta.102")], chosen: Chosen { agents: AgentUpdates::Itself, ..Chosen::default() }, asked: Vec::new() }
    }
}

/// This computer, first in the list.
pub const HERE: &str = "key_stand_in";

/// A coding agent as its computer tells of it, with `version`, and `latest` where one is out.
pub fn agent(service: &str, name: &str, version: &str, latest: Option<&str>) -> Value {
    let mut metadata = json!({ "version": version });
    if let Some(latest) = latest {
        metadata["latestVersion"] = json!(latest);
        metadata["outdated"] = json!(true);
    }
    json!({ "id": service, "service": service, "name": name, "side": "agents", "state": "signedIn", "metadata": metadata, "actions": [{ "id": "update" }] })
}

impl Updates {
    pub(super) fn page(&self) -> Value {
        let computers: Vec<Computer> = self.computers.iter().map(|its| Computer { id: its.key, name: its.name, here: its.key == HERE, away: its.away, can: its.can && !its.away, kuvo: its.kuvo.clone(), agents: (!its.away).then_some(&its.agents[..]) }).collect();
        super::pages::stamped(updates::page(&computers, &self.chosen))
    }

    /// A choice made: whether it's one of the row's.
    pub(super) fn choose(&mut self, id: &str, value: &Value) -> bool {
        match (id, value.as_str()) {
            (updates::KUVO, Some(updates::RELEASES)) => self.chosen.betas = Some(false),
            (updates::KUVO, Some(updates::BETAS)) => self.chosen.betas = Some(true),
            (updates::AGENTS, Some(chosen)) if let Some(chosen) = AgentUpdates::parse(chosen) => self.chosen.agents = chosen,
            _ => return false,
        }
        if let (updates::KUVO, Some(betas)) = (id, self.chosen.betas) {
            self.computers.iter_mut().for_each(|its| its.kuvo.betas = betas);
        }
        true
    }

    pub(super) fn act(&mut self, id: &str, action: &str) {
        self.asked.push(match action {
            updates::AGAIN => format!("again {}", id.trim_start_matches("computer-")),
            "update" => format!("update {}", id.trim_start_matches("agent-")),
            action => action.to_owned(),
        });
    }
}
