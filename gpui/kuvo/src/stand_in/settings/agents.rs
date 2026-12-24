//! The stand-in's subagents (`kuvo/settings/agents`), as a box describes them (PROTOCOL.md, "A box's
//! settings", Subagents): the page, its forms' checks and what a form changes are the box's own
//! (`kuvo_protocol::settings_pages::agents`), over made-up subagents and Claude Code's; what's sent is
//! kept for tests.

use kuvo_protocol::settings_pages::agents::{self, Facts};
use serde_json::{Value, json};

use super::Settings;

#[derive(Clone, Debug)]
pub struct Agents {
    /// Its section is listed (tests that don't look at it leave it out).
    pub on: bool,
    pub facts: Facts,
    /// Claude Code's own on this computer, as its listing says them.
    pub claude: Vec<Value>,
    /// What was sent, in order: the row, the action, its values.
    pub sent: Vec<(String, String, Value)>,
}

fn sample_facts() -> Facts {
    let models = [
        ("anthropic/claude-sonnet-4-5", "Claude Sonnet 4.5", "anthropic", "claude-sonnet-4-5"),
        ("anthropic/claude-haiku-4-5", "Claude Haiku 4.5", "anthropic", "claude-haiku-4-5"),
        ("anthropic/claude-opus-4-1", "Claude Opus 4.1", "anthropic", "claude-opus-4-1"),
        ("openai/gpt-5", "GPT-5", "openai", "gpt-5"),
        ("openai/gpt-5-mini", "GPT-5 mini", "openai", "gpt-5-mini"),
    ]
    .into_iter()
    .map(|(id, title, provider, model)| {
        json!({
            "id": id,
            "title": title,
            "line": provider,
            "model": {"providerID": provider, "id": model}
        })
    })
    .collect();
    Facts {
        config: json!({
            "agents": {
                "docs-writer": {
                    "mode": "subagent",
                    "description": "Writes and updates the docs for a change.",
                    "disabled": true
                },
                "reviewer": {
                    "mode": "subagent",
                    "description": "Reviews a change and says what's wrong, without fixing it.",
                    "model": "anthropic/claude-opus-4-1",
                    "system": "Read the diff, then the code around it. Say what breaks, for whom, and how you know.",
                    "permissions": [
                        {"action": "edit", "resource": "*", "effect": "deny"},
                        {"action": "shell", "resource": "git diff *", "effect": "allow"},
                        {"action": "shell", "resource": "git log *", "effect": "allow"},
                        {"action": "shell", "resource": "git push *", "effect": "deny"}
                    ]
                },
                "security-auditor": {
                    "mode": "subagent",
                    "description": "Checks a change for security problems.",
                    "system": "Look for injection."
                }
            }
        }),
        models: Some(models),
        computer: "This Mac".into(),
        only_told: vec!["Codex".into(), "Antigravity".into()],
    }
}

fn claude_agents() -> Vec<Value> {
    vec![
        json!({
            "name": "Test Writer",
            "description": "Writes the tests a change is missing.",
            "path": ["agents", "test-writer"],
            "settings": {"mode": "subagent", "description": "Writes the tests a change is missing.", "system": "Write focused tests."},
            "imported": false
        }),
        json!({
            "name": "Security Auditor",
            "description": "Checks a change for security problems.",
            "path": ["agents", "security-auditor"],
            "settings": {"mode": "subagent", "description": "Checks a change for security problems.", "system": "Look for injection."},
            "imported": true
        }),
    ]
}

impl Default for Agents {
    fn default() -> Agents {
        Agents { on: false, facts: sample_facts(), claude: claude_agents(), sent: Vec::new() }
    }
}

fn refused(status: u16, message: &str) -> (u16, Value) {
    (status, json!({ "message": message }))
}

impl Agents {
    pub fn page(&self) -> Value {
        let mut page = agents::page(&self.facts, Some(&self.claude));
        for row in kuvo_protocol::settings_pages::rows_mut(&mut page) {
            // (Of the whole row: a subagent's words are its own, and changed in its form.)
            row["revision"] = json!(super::pages::hashed(&row.to_string()));
        }
        page
    }

    fn change(&mut self, changes: &[Value]) {
        for change in changes {
            let Some(name) = change["path"][1].as_str() else { continue };
            let Some(all) = self.facts.config["agents"].as_object_mut() else { continue };
            if change["value"].is_null() { all.remove(name); } else { all.insert(name.to_owned(), change["value"].clone()); }
        }
    }
}

impl Settings {
    pub(super) fn agents_answer(&mut self, method: &str, rest: &[&str], body: &Value) -> Option<(u16, Value)> {
        let ["agents", tail @ ..] = rest else { return None };
        if !self.agent_settings.on {
            return None;
        }
        let page = if self.damaged { super::pages::damaged_page("agents", "Subagents") } else { self.agent_settings.page() };
        Some(match (method, tail) {
            ("GET", []) | ("GET", ["events"]) => (200, page),
            ("POST", [row, action, rest @ ..]) => {
                let at = page["groups"].as_array().into_iter().flatten().flat_map(|group| group["rows"].as_array().into_iter().flatten()).find(|each| each["id"] == json!(row)).cloned();
                let Some(at) = at else { return Some(refused(404, "That isn’t on this page now.")) };
                let offered = at["actions"].as_array().into_iter().flatten().any(|each| each["id"] == json!(action));
                if !offered {
                    return Some(refused(404, "That isn't something it does."));
                }
                if at["revision"] != body["was"] {
                    return Some((409, json!({ "message": "It changed since you read it.", "page": page })));
                }
                let editing = (*action == "edit").then(|| row.strip_prefix("agent-")).flatten();
                let checked = agents::checked(&self.agent_settings.facts, editing, &body["values"]);
                if rest == ["check"] {
                    return Some((200, checked.answer));
                }
                self.agent_settings.sent.push((row.to_string(), action.to_string(), body["values"].clone()));
                match *action {
                    "delete" => self.agent_settings.change(&[json!({ "path": ["agents", row.trim_start_matches("agent-")], "value": null })]),
                    agents::IMPORT => {
                        let theirs: Vec<Value> = self.agent_settings.claude.iter_mut().filter(|each| each["imported"] != true).map(|each| {
                            each["imported"] = json!(true);
                            json!({ "path": each["path"], "value": each["settings"] })
                        }).collect();
                        self.agent_settings.change(&theirs);
                    }
                    _ => self.agent_settings.change(&checked.changes),
                }
                (200, self.agent_settings.page())
            }
            _ => return None,
        })
    }
}
