//! New sessions on this computer, where nothing else says: the coding agent they start on, how
//! hard its model thinks, and the mode they start in (the one picked last in a conversation's mode
//! menu, changed here too). The model is Models' own.

use super::*;
use kuvo_store::new_sessions::{self as kept, NewSessions, OPENCODE, THINKING};

/// No choice made: as the model for new sessions says.
const AUTOMATIC: &str = "automatic";

/// The modes a new session can start in, as approvals name them.
const MODES: [(&str, &str); 3] = [("askFirst", "Ask First"), ("acceptEdits", "Accept Edits"), ("fullAccess", "Full Access")];

fn thinking_title(level: &str) -> &'static str {
    match level {
        "low" => "Low",
        "medium" => "Medium",
        "high" => "High",
        _ => "The Most It Offers",
    }
}

/// The coding agents that run here, by provider and name (OpenCode first, where its models are).
fn agents_offered(offered: &Value) -> Vec<(String, String)> {
    let models = offered["models"].as_array().map(Vec::as_slice).unwrap_or_default();
    let name = |id: &str| {
        offered["providers"]
            .as_array()
            .and_then(|providers| providers.iter().find(|provider| provider["id"] == id))
            .and_then(|provider| provider["name"].as_str())
            .unwrap_or(id)
            .to_owned()
    };
    let mut agents = Vec::new();
    if models.iter().any(|model| model["side"] == "engine") {
        agents.push((OPENCODE.to_owned(), "OpenCode".to_owned()));
    }
    for model in models.iter().filter(|model| model["side"] == "agents") {
        let Some(provider) = model["providerID"].as_str().filter(|provider| *provider != "auto") else {
            continue;
        };
        if !agents.iter().any(|(id, _)| id == provider) {
            agents.push((provider.to_owned(), name(provider)));
        }
    }
    agents
}

pub async fn read(ctx: &Context) -> Value {
    let chosen = kept::read(&ctx.settings.home);
    let mut notes = Vec::new();
    let agents = match ctx.ask(Method::GET, "kuvo/models/offered", None).await {
        Ok(offered) => agents_offered(&offered),
        Err(_) => {
            notes.push(json!({"words": "The agents here couldn't be read now.", "tone": "warning"}));
            Vec::new()
        }
    };
    let mut agent_choices = vec![json!({"id": AUTOMATIC, "title": "Automatic", "line": "The one the model for new sessions is on."})];
    agent_choices.extend(agents.iter().map(|(id, name)| json!({"id": id, "title": name})));
    if let Some(agent) = chosen.agent.as_deref().filter(|agent| !agents.iter().any(|(id, _)| id == agent)) {
        agent_choices.push(json!({"id": agent, "title": format!("{agent} (not here now)")}));
    }
    let mut thinking_choices = vec![json!({"id": AUTOMATIC, "title": "The Model's Own"})];
    thinking_choices.extend(THINKING.iter().map(|level| json!({"id": level, "title": thinking_title(level)})));
    let mut rows = vec![
        row(json!({"id": "agent", "title": "Agent", "line": "The coding agent a new session starts on, with its first model.", "kind": "choice",
            "value": chosen.agent.as_deref().unwrap_or(AUTOMATIC), "choices": agent_choices, "can": true})),
        row(json!({"id": "thinking", "title": "Thinking", "line": "How hard its model thinks, where the model offers that level.", "kind": "choice",
            "value": chosen.thinking.as_deref().unwrap_or(AUTOMATIC), "choices": thinking_choices, "can": true})),
    ];
    match ctx.ask(Method::GET, "kuvo/approval", None).await {
        Ok(approval) => {
            let confirmed = approval["fullAccess"] == true;
            let value = match approval["default"].as_str() {
                Some("acceptEdits") => "acceptEdits",
                Some("fullAccess") if confirmed => "fullAccess",
                _ => "askFirst",
            };
            let choices: Vec<Value> = MODES
                .iter()
                .filter(|(id, _)| *id != "fullAccess" || confirmed)
                .map(|(id, title)| json!({"id": id, "title": title}))
                .collect();
            let line = if confirmed {
                "Picking another in a conversation's mode menu changes it too."
            } else {
                "Picking another in a conversation's mode menu changes it too. Full Access is offered once you've confirmed it in one."
            };
            rows.push(row(json!({"id": "mode", "title": "Mode", "line": line, "kind": "choice", "value": value, "choices": choices, "can": true})));
        }
        Err(_) => notes.push(json!({"words": "The mode new sessions start in couldn't be read now.", "tone": "warning"})),
    }
    json!({"id": "new-sessions", "title": "New Sessions", "groups": [{"id": "new-sessions", "title": "New Sessions",
        "note": "For a session started on this computer with nothing else picked. Its model is the one in Models.", "rows": rows}], "notes": notes})
}

pub async fn change(ctx: &Context, at: &Value, value: &Value) -> Result<(), Refusal> {
    let picked = value.as_str().filter(|picked| at["choices"].as_array().is_some_and(|choices| choices.iter().any(|choice| choice["id"] == *picked)));
    let Some(picked) = picked else {
        return Err(bad("Pick one of its choices."));
    };
    let saved = |error: std::io::Error| refused(StatusCode::INTERNAL_SERVER_ERROR, format!("It couldn't be saved: {error}"));
    let home = &ctx.settings.home;
    let chosen = |picked: &str| (picked != AUTOMATIC).then(|| picked.to_owned());
    match at["id"].as_str() {
        Some("agent") => kept::write(home, &NewSessions { agent: chosen(picked), ..kept::read(home) }).map_err(saved),
        Some("thinking") => kept::write(home, &NewSessions { thinking: chosen(picked), ..kept::read(home) }).map_err(saved),
        Some("mode") => {
            kept::keep_approvals(home, serde_json::Map::from_iter([("last".to_owned(), json!(picked))])).map_err(saved)
        }
        _ => Err(bad("That isn't something to change.")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_agents_offered_are_opencode_then_each_coding_agent_once() {
        let offered = json!({
            "models": [
                {"providerID": "anthropic", "id": "a", "side": "engine"},
                {"providerID": "claude-code", "id": "sonnet", "side": "agents"},
                {"providerID": "claude-code", "id": "opus", "side": "agents"},
                {"providerID": "auto", "id": "list", "side": "agents"},
                {"providerID": "codex-cli", "id": "gpt", "side": "agents"},
            ],
            "providers": [{"id": "claude-code", "name": "Claude Code"}, {"id": "codex-cli", "name": "Codex"}],
        });
        assert_eq!(agents_offered(&offered), [("opencode", "OpenCode"), ("claude-code", "Claude Code"), ("codex-cli", "Codex")].map(|(id, name)| (id.to_owned(), name.to_owned())));
    }
}
