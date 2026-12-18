//! The stand-in's Agents (`kuvo/settings/agents`), as a box describes it (PROTOCOL.md, "A box's
//! settings", Agents): the page built by the box's own builder
//! (`kuvo_protocol::settings_pages::agents`) from made-up agents and Claude Code's, the checks its
//! forms answer, and what's sent kept for tests. No agent logic is copied here: a switch flips its
//! row, Delete takes its row out, Import takes its row out, and a form's values are kept as they're
//! sent.

use kuvo_protocol::settings_pages::agents::{self, Facts};
use serde_json::{Value, json};

use super::Settings;

#[derive(Clone, Debug)]
pub struct Agents {
    /// Its section is listed (tests that don't look at it leave it out).
    pub on: bool,
    page: Value,
    facts: Facts,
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
        where_: "this Mac".into(),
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

/// A row with its revision, its list items and forms too.
fn stamped_row(mut value: Value) -> Value {
    if let Some(items) = value.get_mut("items").and_then(Value::as_array_mut) {
        for item in items {
            *item = stamped_row(item.take());
        }
    }
    if let Some(actions) = value.get_mut("actions").and_then(Value::as_array_mut) {
        for action in actions {
            if let Some(form) = action.get_mut("form") {
                *form = stamped_row(form.take());
            }
        }
    }
    if let Some(form) = value.get_mut("add").and_then(|add| add.get_mut("form")) {
        *form = stamped_row(form.take());
    }
    super::pages::row(value)
}

fn stamped_page(mut page: Value) -> Value {
    if let Some(groups) = page.get_mut("groups").and_then(Value::as_array_mut) {
        for group in groups {
            if let Some(rows) = group.get_mut("rows").and_then(Value::as_array_mut) {
                for row in rows {
                    *row = stamped_row(row.take());
                }
            }
        }
    }
    page
}

impl Default for Agents {
    fn default() -> Agents {
        let facts = sample_facts();
        let claude = claude_agents();
        let page = stamped_page(agents::page(&facts, Some(&claude)));
        Agents { on: false, page, facts, sent: Vec::new() }
    }
}

fn refused(status: u16, message: &str) -> (u16, Value) {
    (status, json!({ "message": message }))
}

/// Each row on the page, a list's items too, changed in place by `change`.
fn each_row(page: &mut Value, change: &mut dyn FnMut(&mut Value)) {
    // (`get_mut`, never `[…]`, which would add the key to a row without it.)
    for group in page.get_mut("groups").and_then(Value::as_array_mut).into_iter().flatten() {
        for row in group.get_mut("rows").and_then(Value::as_array_mut).into_iter().flatten() {
            for item in row.get_mut("items").and_then(Value::as_array_mut).into_iter().flatten() {
                change(item);
            }
            change(row);
        }
    }
}

fn find(page: &Value, id: &str) -> Option<Value> {
    page["groups"].as_array()?.iter().flat_map(|group| group["rows"].as_array().into_iter().flatten()).flat_map(|row| std::iter::once(row).chain(row["items"].as_array().into_iter().flatten())).find(|row| row["id"] == json!(id)).cloned()
}

/// A row's revision once it changed.
fn changed(row: &mut Value) {
    let revision = row["revision"].as_str().unwrap_or_default().to_owned();
    row["revision"] = json!(format!("{revision}~"));
}

impl Agents {
    pub fn page(&self) -> Value {
        self.page.clone()
    }
}

impl Settings {
    pub(super) fn agents_answer(&mut self, method: &str, rest: &[&str], body: &Value) -> Option<(u16, Value)> {
        let ["agents", tail @ ..] = rest else { return None };
        if !self.agent_settings.on {
            return None;
        }
        let page = self.agent_settings.page();
        Some(match (method, tail) {
            ("GET", []) | ("GET", ["events"]) => (200, page),
            ("PATCH", []) => {
                let Some(id) = body["row"].as_str() else { return Some(refused(400, "Name the row to change (row).")) };
                let Some(at) = find(&page, id) else { return Some(refused(404, "That isn’t on this page now.")) };
                if at["revision"] != body["was"] {
                    return Some((409, json!({ "message": "It changed since you read it.", "page": page })));
                }
                let Some(on) = body["value"].as_bool() else { return Some(refused(400, "Send true or false.")) };
                each_row(&mut self.agent_settings.page, &mut |row| {
                    if row["id"] == json!(id) {
                        row["value"] = json!(on);
                        changed(row);
                    }
                });
                (200, self.agent_settings.page())
            }
            ("POST", [row, action, rest @ ..]) => {
                let Some(at) = find(&page, row) else { return Some(refused(404, "That isn’t on this page now.")) };
                let offered = at["actions"].as_array().into_iter().flatten().chain(at.get("add")).find(|each| each["id"] == json!(action)).cloned();
                let Some(offered) = offered else { return Some(refused(404, "That isn't something it does.")) };
                let was = offered["form"]["revision"].as_str().map(|form| json!(form)).unwrap_or_else(|| at["revision"].clone());
                if was != body["was"] {
                    return Some((409, json!({ "message": "It changed since you read it.", "page": page })));
                }
                if rest == ["check"] {
                    let editing = (*action == "edit").then(|| row.strip_prefix("agent-")).flatten();
                    let checked = agents::checked(&self.agent_settings.facts, editing, &body["values"]);
                    return Some((200, checked.answer));
                }
                self.agent_settings.sent.push((row.to_string(), action.to_string(), body["values"].clone()));
                match *action {
                    "delete" => {
                        each_row(&mut self.agent_settings.page, &mut |list| {
                            if let Some(items) = list.get_mut("items").and_then(Value::as_array_mut) {
                                items.retain(|item| item["id"] != json!(row));
                                changed(list);
                            }
                        });
                    }
                    "import" => {
                        // (One imported is among your agents: it leaves the card, and the card goes with its last.)
                        if let Some(groups) = self.agent_settings.page["groups"].as_array_mut() {
                            for group in groups.iter_mut() {
                                if let Some(rows) = group["rows"].as_array_mut() {
                                    rows.retain(|each| each["id"] != json!(row));
                                }
                            }
                            groups.retain(|group| group["id"] != json!("claude-code") || group["rows"].as_array().is_some_and(|rows| !rows.is_empty()));
                        }
                    }
                    _ => {}
                }
                (200, self.agent_settings.page())
            }
            _ => return None,
        })
    }
}
