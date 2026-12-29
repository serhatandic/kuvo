//! What waits for a sign-in, as a box with `sign-in.waits` plays it: a conversation or a new one
//! whose agent isn't signed in says what it `needs`, takes what's sent and holds it, and goes on
//! by itself once that account is signed in to here.

use std::collections::{HashMap, HashSet};

use serde_json::{Value, json};

use super::{Followed, StandIn, State, now_ms, user, waiting};

#[derive(Default)]
pub struct Waits {
    on: bool,
    /// The agent each conversation waits for.
    sessions: HashMap<String, Agent>,
    /// Those whose account was refused again right after its sign-in changed: signed in to, as far
    /// as is known, and tried again only by the person.
    refused_again: HashSet<String>,
    /// The agents used on other computers and not signed in here.
    agents: Vec<Agent>,
    /// What a new one starts on: the first of those.
    starts: bool,
    /// The conversations a sign-in was started for (`for`), as asked.
    pub asked_for: Vec<Value>,
}

/// An agent (or a provider of OpenCode's) to sign in to, with the models it brings.
#[derive(Clone, Debug)]
pub struct Agent {
    pub id: &'static str,
    pub name: &'static str,
    pub agent: bool,
    /// `signIn`, `key` or `install`.
    pub first: &'static str,
    /// Its sign-in ended; else there never was one.
    pub ended: bool,
    pub models: &'static [(&'static str, &'static str)],
    /// Who starts once it's signed in to ("and Otto starts on this").
    pub who: &'static str,
}

pub const CLAUDE: Agent = Agent { id: "claude-code", name: "Claude Code", agent: true, first: "signIn", ended: false, models: &[("opus", "Claude Opus 5.5"), ("sonnet", "Claude Sonnet 5.5")], who: "it starts" };
pub const CLAUDE_AT_WORK: Agent = Agent { id: "claude-code@w0rk1a2b", name: "Claude Code · Work", ended: true, ..CLAUDE };
pub const CODEX: Agent = Agent { id: "codex-cli", name: "Codex", models: &[("gpt-6.2-sol", "GPT-6.2-Sol")], ..CLAUDE };
pub const OPENROUTER: Agent = Agent { id: "openrouter", name: "OpenRouter", agent: false, first: "key", models: &[("deepseek-r2", "DeepSeek R2")], ..CLAUDE };
/// A maker's plan with several ways in, each an account of its own.
pub const ALIBABA: Agent = Agent { id: "alibaba-coding-plan", name: "Alibaba Coding Plan", models: &[("qwen4-coder", "Qwen4 Coder")], ..OPENROUTER };

impl Agent {
    /// What's needed, as a box says it: with `sent`, something waits for it.
    pub fn needs(&self, sent: bool) -> Value {
        let (name, who) = (self.name, self.who);
        let words = match (sent, self.ended) {
            (false, false) => format!("{name} isn’t signed in on {{computer}} yet."),
            (false, true) => format!("{name} is signed out on {{computer}}."),
            (true, false) => format!("Sign in to {name} on {{computer}}, and {who}."),
            (true, true) => format!("{name} is signed out on {{computer}}. Your message is waiting."),
        };
        json!({ "first": self.first, "why": if self.ended { "ended" } else { "never" }, "account": self.account(), "side": self.side(), "words": words })
    }

    fn account(&self) -> Value {
        json!({ "id": self.id, "name": self.name, "shortName": self.name.split_once(" · ").map_or(self.name, |(_, own)| own) })
    }

    fn side(&self) -> &'static str {
        if self.agent { "agents" } else { "engine" }
    }

    fn listed(&self) -> Vec<Value> {
        self.models.iter().map(|(id, name)| json!({ "providerID": self.id, "id": id, "name": name, "side": self.side(), "efforts": ["low", "medium", "high"], "aliases": [] })).collect()
    }

    fn first_model(&self) -> Value {
        json!({ "providerID": self.id, "id": self.models[0].0, "variant": "high" })
    }
}

impl StandIn {
    /// It keeps what's sent to an agent that isn't signed in, and says what's missing.
    pub fn sign_ins_wait(&self) {
        self.state().sign_in_waits.on = true;
    }

    /// Nothing runs here: these are used on your other computers, and a new one starts on the
    /// first of them. With none, nobody uses any anywhere.
    pub fn agents_to_sign_in(&self, agents: &[Agent]) {
        let mut state = self.state();
        (state.sign_in_waits.on, state.sign_in_waits.agents, state.sign_in_waits.starts, state.nothing_runs) = (true, agents.to_vec(), true, true);
    }

    /// `agent` isn't signed in, beside those that are.
    pub fn agent_to_sign_in(&self, agent: Agent) {
        let mut state = self.state();
        state.sign_in_waits.on = true;
        state.sign_in_waits.agents.push(agent);
    }

    /// The conversation `session` runs on `agent`'s first model, which waits for its sign-in.
    pub fn waits_for(&self, session: &str, agent: Agent) {
        let mut state = self.state();
        state.sign_in_waits.on = true;
        state.models.insert(session.to_owned(), agent.first_model());
        state.sign_in_waits.sessions.insert(session.to_owned(), agent);
        state.told(session, Followed::Queue);
    }

    /// What waits in `session` was tried once by itself and refused again: Resume tries it by hand.
    pub fn refuses_again(&self, session: &str) {
        let mut state = self.state();
        state.sign_in_waits.refused_again.insert(session.to_owned());
        state.told(session, Followed::Queue);
    }

    /// `words` were sent in `session` and wait there.
    pub fn hold_in_queue(&self, session: &str, words: &str) {
        self.set_queue(session, vec![json!({ "id": "msg_held", "words": words, "files": [], "from": null, "on": "engine", "delivery": "queue", "held": false })]);
    }

    /// The conversations sign-ins were started for.
    pub fn signed_in_for(&self) -> Vec<Value> {
        self.state().sign_in_waits.asked_for.clone()
    }
}

impl State {
    pub(super) fn sign_ins_wait(&self) -> bool {
        self.sign_in_waits.on
    }

    pub(super) fn is_in(&self, agent: &Agent) -> bool {
        self.settings.is_signed_in(agent.agent, agent.id)
    }

    /// The agent `session` waits for, while that isn't signed in here.
    pub(super) fn waits_for_agent(&self, session: &str) -> Option<&Agent> {
        self.sign_in_waits.sessions.get(session).filter(|agent| self.sign_in_waits.refused_again.contains(session) || !self.is_in(agent))
    }

    /// How the model of a conversation that waits stands.
    pub(super) fn waiting_model(&self, session: &str) -> Option<Value> {
        let agent = self.waits_for_agent(session)?;
        Some(json!({
            "provider": agent.id.split(['-', '@']).next(), "model": self.models.get(session), "name": agent.models[0].1, "runs": false,
            "missing": agent.first, "account": agent.account(), "refusal": format!("{} isn’t signed in here. Sign in, or choose another model.", agent.name),
            "action": { "do": "signIn", "label": "Sign In", "help": format!("Sign in to {}", agent.name) },
            // (Said of what waits, as a box says it: not once it's stopped or taken back.)
            "needs": agent.needs(!self.paused.contains(session) && self.queues.get(session).is_some_and(|items| !items.is_empty())),
        }))
    }

    /// Its queue, held for the sign-in; one that was stopped waits for the person.
    pub(super) fn hold_for_sign_in(&self, session: &str, queue: &mut Value) {
        if self.paused.contains(session) {
            return;
        }
        let Some(agent) = self.waits_for_agent(session) else { return };
        let items = queue["items"].as_array_mut().map(Vec::as_mut_slice).unwrap_or_default();
        let again = self.sign_in_waits.refused_again.contains(session);
        if items.is_empty() && !again {
            return;
        }
        items.iter_mut().for_each(|item| waiting::for_a_model(item, Some(&format!("Waits for a sign-in to {}.", agent.name))));
        queue["needs"] = agent.needs(true);
        if again {
            queue["paused"] = json!(true);
            queue["bar"]["idle"] = json!({ "line": "Queue paused", "go": { "id": "resume", "title": "Resume", "tooltip": "Send the waiting messages, one after another" } });
        }
    }

    /// The agents signed in to since are among those that run.
    pub(super) fn list_signed_in(&self, said: &mut Value) {
        for agent in self.sign_in_waits.agents.iter().filter(|agent| self.is_in(agent)) {
            let Some(models) = said["models"].as_array_mut().filter(|models| models.iter().all(|model| model["providerID"] != agent.id)) else { continue };
            models.extend(agent.listed());
            let mut provider = json!({ "id": agent.id, "name": agent.name });
            if agent.agent {
                let (program, short) = agent.name.split_once(" · ").unwrap_or((agent.name, agent.name));
                provider["account"] = json!({ "agent": agent.id.split(['-', '@']).next(), "id": agent.id.split_once('@').map_or("default", |(_, id)| id), "agentName": program, "name": agent.name, "shortName": short });
            }
            match said["providers"].as_array_mut() {
                Some(providers) => providers.push(provider),
                None => said["providers"] = json!([provider]),
            }
            if said["starting"].is_null() {
                said["starting"] = agent.first_model();
            }
        }
    }

    /// What's offered for new ones: those that wait for a sign-in too, where it's asked for;
    /// the list `known` names isn't sent again.
    pub(super) fn offer_to_sign_in(&self, said: &mut Value, known: Option<&str>) {
        if !self.sign_in_waits.on {
            return;
        }
        // (Your stars are said with none signed in too.)
        if said["starred"].is_null() && !self.no_stars {
            said["starred"] = json!(self.starred);
        }
        let out: Vec<&Agent> = self.sign_in_waits.agents.iter().filter(|agent| !self.is_in(agent)).collect();
        let list: Value = out.iter().map(|agent| json!({ "needs": agent.needs(false), "models": agent.listed() })).collect();
        let revision = format!("{:016x}", list.to_string().bytes().fold(0u64, |sum, byte| sum.wrapping_mul(31).wrapping_add(byte.into())));
        if known == Some(revision.as_str()) {
            said["signInsUnchanged"] = json!(true);
        } else {
            said["toSignIn"] = list;
        }
        said["signInsRevision"] = json!(revision);
        if said["starting"].is_null() && self.sign_in_waits.starts {
            match out.first() {
                Some(first) => said["startsOn"] = json!({ "model": first.first_model(), "needs": first.needs(false) }),
                None => said["nobody"] = json!(true),
            }
        }
    }

    /// A new conversation on `model`: it waits where that one's agent isn't signed in.
    pub(super) fn starts_waiting(&mut self, session: &str, model: &Value) -> Option<Value> {
        let agent = self.sign_in_waits.agents.iter().find(|agent| model["providerID"] == agent.id && !self.is_in(agent))?.clone();
        let needs = agent.needs(false);
        self.models.insert(session.to_owned(), model.clone());
        self.sign_in_waits.sessions.insert(session.to_owned(), agent);
        Some(needs)
    }

    /// What waited for an account signed in to meanwhile goes, in its order; one refused again only
    /// with a sign-in made `here`.
    pub(super) fn let_go_of_signed_in(&mut self, here: bool) {
        let ready: Vec<String> = self.sign_in_waits.sessions.iter().filter(|(session, agent)| self.is_in(agent) && (here || !self.sign_in_waits.refused_again.contains(*session))).map(|(session, _)| session.clone()).collect();
        for session in ready {
            self.waiting_goes(&session);
        }
    }

    /// Resume where the same account was refused again: what waits is tried once more.
    pub(super) fn try_refused_again(&mut self, session: &str) {
        if self.sign_in_waits.refused_again.contains(session) {
            self.waiting_goes(session);
        }
    }

    fn waiting_goes(&mut self, session: &str) {
        self.sign_in_waits.sessions.remove(session);
        self.sign_in_waits.refused_again.remove(session);
        for item in self.queues.remove(session).unwrap_or_default() {
            let message = user(item["id"].as_str().unwrap_or_default(), now_ms(), item["words"].as_str().unwrap_or_default());
            self.messages.entry(session.to_owned()).or_default().push(message);
        }
        self.told(session, Followed::Queue);
        self.emit("session.inbox.delivered", json!({ "sessionID": session }));
        self.emit("model.updated", json!({}));
    }
}
