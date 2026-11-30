//! New sessions on this computer, where nothing else says: the coding agent they start on and how
//! hard its model thinks. The model is Models' own; the mode they start in is on Permissions.

use super::*;
use kuvo_store::new_sessions::{self as kept, NewSessions, OPENCODE, THINKING};

/// No choice made: as the model for new sessions says.
const AUTOMATIC: &str = "automatic";

/// A level's name, as model pickers say it.
fn thinking_title(level: &str) -> String {
    match level {
        "highest" => "The Most It Offers".into(),
        "xhigh" => "Extra".into(),
        "none" => "Off".into(),
        _ => {
            let mut chars = level.chars();
            chars.next().map(|first| first.to_uppercase().chain(chars).collect()).unwrap_or_default()
        }
    }
}

/// The levels the model for new sessions offers here, least first (none: it isn't set, isn't
/// offered here, or has none).
fn model_levels(offered: &Value, config: &Value, agent: Option<&str>) -> Option<Vec<String>> {
    let models = offered["models"].as_array()?;
    // (A coding agent picked starts on its first model, as a new session does; else the model for
    // new sessions.)
    let model = match agent.filter(|agent| *agent != OPENCODE) {
        Some(agent) => models.iter().find(|model| model["providerID"] == agent && model["side"] == "agents")?,
        None => {
            let (provider, id) = config["model"].as_str()?.split_once('/')?;
            models.iter().find(|model| model["providerID"] == provider && model["id"] == id)?
        }
    };
    let levels: Vec<String> = model["efforts"].as_array()?.iter().filter_map(Value::as_str).map(str::to_owned).collect();
    (!levels.is_empty()).then_some(levels)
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
    let offered = ctx.ask(Method::GET, "kuvo/models/offered", None).await;
    let agents = match &offered {
        Ok(offered) => agents_offered(offered),
        Err(_) => {
            notes.push(json!({"words": "The agents here couldn't be read now.", "tone": "warning"}));
            Vec::new()
        }
    };
    let config = ctx.ask(Method::GET, "kuvo/config", None).await.unwrap_or_default();
    let levels = offered.as_ref().ok().and_then(|offered| model_levels(offered, &config, chosen.agent.as_deref()));
    // (Short choices, each with its agent's mark; the row says what Automatic is.)
    let mut agent_choices = vec![json!({"id": AUTOMATIC, "title": "Automatic"})];
    agent_choices.extend(agents.iter().map(|(id, name)| json!({"id": id, "title": name, "mark": id})));
    if let Some(agent) = chosen.agent.as_deref().filter(|agent| !agents.iter().any(|(id, _)| id == agent)) {
        agent_choices.push(json!({"id": agent, "title": format!("{agent} (not here now)")}));
    }
    // The model for new sessions' own levels where it's known here (as its picker shows them),
    // else the ones every model is asked for by; the one kept stays offered either way.
    let mut thinking_choices = vec![json!({"id": AUTOMATIC, "title": "The Model's Own"})];
    let listed: Vec<String> = levels.clone().unwrap_or_else(|| THINKING.iter().map(|level| (*level).to_owned()).collect());
    thinking_choices.extend(listed.iter().map(|level| json!({"id": level, "title": thinking_title(level)})));
    if let Some(level) = chosen.thinking.as_deref().filter(|level| !listed.iter().any(|each| each == level)) {
        thinking_choices.push(json!({"id": level, "title": thinking_title(level)}));
    }
    let rows = vec![
        row(json!({"id": "agent", "title": "Agent", "line": "The coding agent a new session starts on. Automatic: the one your model for new sessions runs on.", "kind": "choice",
            "value": chosen.agent.as_deref().unwrap_or(AUTOMATIC), "choices": agent_choices, "can": true})),
        row(json!({"id": "thinking", "title": "Thinking", "line": if levels.is_some() { "How hard the model for new sessions thinks." } else { "How hard its model thinks, where the model offers that level." }, "kind": "choice",
            "value": chosen.thinking.as_deref().unwrap_or(AUTOMATIC), "choices": thinking_choices, "can": true})),
    ];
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

    #[test]
    fn the_levels_are_the_model_for_new_sessions_own_where_its_offered_here() {
        let offered = json!({"models": [
            {"providerID": "openai", "id": "gpt-6", "efforts": ["low", "medium", "high", "xhigh"]},
            {"providerID": "deepseek", "id": "flash", "efforts": []},
            {"providerID": "claude-code", "id": "sonnet", "side": "agents", "efforts": ["low", "high"]},
            {"providerID": "claude-code", "id": "opus", "side": "agents", "efforts": ["max"]},
        ]});
        assert_eq!(model_levels(&offered, &json!({"model": "openai/gpt-6"}), None), Some(["low", "medium", "high", "xhigh"].map(str::to_owned).to_vec()));
        assert_eq!(model_levels(&offered, &json!({"model": "openai/gpt-6"}), Some(OPENCODE)), Some(["low", "medium", "high", "xhigh"].map(str::to_owned).to_vec()));
        assert_eq!(model_levels(&offered, &json!({"model": "deepseek/flash"}), None), None, "none of its own");
        assert_eq!(model_levels(&offered, &json!({"model": "gone/model"}), None), None, "not offered here");
        assert_eq!(model_levels(&offered, &json!({}), None), None, "none set");
        // An agent picked: its first model's, as a new session starts on it.
        assert_eq!(model_levels(&offered, &json!({"model": "openai/gpt-6"}), Some("claude-code")), Some(["low", "high"].map(str::to_owned).to_vec()));
        assert_eq!([thinking_title("xhigh"), thinking_title("highest"), thinking_title("minimal")], ["Extra", "The Most It Offers", "Minimal"]);
    }
}
