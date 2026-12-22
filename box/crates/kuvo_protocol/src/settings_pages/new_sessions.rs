//! New Sessions: for a session started with nothing else picked, the coding agent it starts on and
//! how hard its model thinks. The model is Models' own; the mode it starts in is on Permissions.

use serde_json::{Value, json};

use super::{page as made, titled};

/// No choice made: as the model for new sessions says.
pub const AUTOMATIC: &str = "automatic";

/// OpenCode, as a coding agent a session starts on (its models are the engine's).
pub const OPENCODE: &str = "opencode";

/// The levels every model is asked for by, where the model for new sessions' own aren't known.
pub const THINKING: [&str; 4] = ["low", "medium", "high", "highest"];

/// A level's name, as model pickers say it.
pub fn thinking_title(level: &str) -> String {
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

/// The levels the model for new sessions offers (none: it isn't set, isn't offered, or has none),
/// from the models offered (`kuvo/models/offered`) and the engine's settings (`kuvo/config`).
pub fn model_levels(offered: &Value, config: &Value, agent: Option<&str>) -> Option<Vec<String>> {
    let models = offered["models"].as_array()?;
    let configured = config["model"].as_str().and_then(|named| {
        let (provider, id) = named.split_once('/')?;
        models.iter().find(|model| {
            model["providerID"] == provider
                && (model["id"] == id
                    || model["aliases"].as_array().is_some_and(|aliases| aliases.iter().any(|alias| alias == id)))
        })
    });
    // (The default model wins; else a coding agent picked starts on its first model, as a new
    // session does.)
    let model = configured.or_else(|| {
        let agent = agent.filter(|agent| *agent != OPENCODE)?;
        models.iter().find(|model| model["providerID"] == agent && model["side"] == "agents")
    })?;
    let levels: Vec<String> = model["efforts"].as_array()?.iter().filter_map(Value::as_str).map(str::to_owned).collect();
    (!levels.is_empty()).then_some(levels)
}

/// The coding agents that run, by provider and name (OpenCode first, where its models are), from the
/// models offered (`kuvo/models/offered`).
pub fn agents_offered(offered: &Value) -> Vec<(String, String)> {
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
        let Some(provider) = model["providerID"].as_str() else { continue };
        if !agents.iter().any(|(id, _)| id == provider) {
            agents.push((provider.to_owned(), name(provider)));
        }
    }
    agents
}

/// The page: the agents that run (none read: `None`), the model for new sessions' levels where
/// they're known, and what's chosen.
pub fn page(agents: Option<&[(String, String)]>, levels: Option<&[String]>, agent: Option<&str>, thinking: Option<&str>) -> Value {
    let listed_agents = agents.unwrap_or_default();
    // (Short choices, each with its agent's mark; the row says what Automatic is.)
    let mut agent_choices = vec![json!({ "id": AUTOMATIC, "title": "Automatic" })];
    agent_choices.extend(listed_agents.iter().map(|(id, name)| json!({ "id": id, "title": name, "mark": id })));
    if let Some(agent) = agent.filter(|agent| !listed_agents.iter().any(|(id, _)| id == agent)) {
        agent_choices.push(json!({ "id": agent, "title": format!("{agent} (not here now)") }));
    }
    // The model for new sessions' own levels where they're known (as its picker shows them), else
    // the ones every model is asked for by; the one kept stays offered either way.
    let mut thinking_choices = vec![json!({ "id": AUTOMATIC, "title": "The Model’s Own" })];
    let listed: Vec<String> = levels.map(<[String]>::to_vec).unwrap_or_else(|| THINKING.iter().map(|level| (*level).to_owned()).collect());
    thinking_choices.extend(listed.iter().map(|level| json!({ "id": level, "title": thinking_title(level) })));
    if let Some(level) = thinking.filter(|level| !listed.iter().any(|each| each == level)) {
        thinking_choices.push(json!({ "id": level, "title": thinking_title(level) }));
    }
    let mut card = titled("new-sessions", "New Sessions", vec![
        json!({ "id": "agent", "title": "Agent", "line": "The coding agent a new session starts on. Automatic: the one your model for new sessions runs on.", "kind": "choice",
            "value": agent.unwrap_or(AUTOMATIC), "choices": agent_choices, "can": true }),
        json!({ "id": "thinking", "title": "Thinking", "line": if levels.is_some() { "How hard the model for new sessions thinks." } else { "How hard its model thinks, where the model offers that level." }, "kind": "choice",
            "value": thinking.unwrap_or(AUTOMATIC), "choices": thinking_choices, "can": true }),
    ]);
    card["note"] = json!("Checking which model will start…");
    let mut page = made("new-sessions", "New Sessions", vec![card]);
    page["notes"] = json!(if agents.is_none() { vec![json!({ "words": "The agents here couldn’t be read now.", "tone": "warning" })] } else { Vec::new() });
    page
}

/// Use the same confirmed start as an unscoped composer. A model in the
/// configured fallback menu alone says nothing about a pinned account.
pub fn start_note(offered: &Value) -> String {
    let pending = "Checking which model will start…";
    if offered["note"].is_string() {
        return pending.into();
    }
    let both_known = offered["known"]["agents"] == true && offered["known"]["engine"] == true;
    let Some(start) = offered.get("starting") else { return pending.into() };
    if start.is_null() {
        return if both_known {
            "Choose a model before sending your first message.".into()
        } else {
            pending.into()
        };
    }
    let Some(model) = offered["models"].as_array().and_then(|models| models.iter().find(|model| {
        model["providerID"] == start["providerID"] && model["id"] == start["id"]
    })) else { return pending.into() };
    let Some(name) = model["name"].as_str() else { return pending.into() };
    let provider = offered["providers"].as_array()
        .and_then(|providers| providers.iter().find(|provider| provider["id"] == start["providerID"]))
        .and_then(|provider| provider["name"].as_str());
    let mut words = name.to_owned();
    if let Some(level) = start["variant"].as_str() {
        words.push_str(" · ");
        words.push_str(&thinking_title(level));
    }
    if let Some(provider) = provider {
        words.push_str(" · ");
        words.push_str(provider);
    }
    format!("If you don’t pick a model, new sessions start with {words}.")
}

/// The same stored choice and available modes as on Permissions.
pub fn add_access(page: &mut Value, approval: &Value) {
    let mut mode = crate::approval::default_mode_row(approval["fullAccess"] == true, approval["default"].as_str());
    for choice in mode["choices"].as_array_mut().into_iter().flatten() {
        if let Some(option) = choice["id"].as_str().and_then(crate::approval::offered) {
            choice["line"] = json!(option.detail);
        }
    }
    page["groups"][0]["rows"].as_array_mut().unwrap().push(mode);
}

/// What an agent may do here by itself (`marks`). Anything not named asks the person.
pub const MARKS: &[super::marks::Marked] = &[
    super::marks::does("agent", None),
    super::marks::does("thinking", None),
];

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_agents_offered_are_opencode_then_each_coding_agent_once() {
        let offered = json!({
            "models": [
                {"providerID": "anthropic", "id": "a", "side": "engine"},
                {"providerID": "claude-code", "id": "sonnet", "side": "agents"},
                {"providerID": "claude-code", "id": "opus", "side": "agents"},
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
        // An agent picked, with no configured default: its first model's, as a new session starts on it.
        assert_eq!(model_levels(&offered, &json!({}), Some("claude-code")), Some(["low", "high"].map(str::to_owned).to_vec()));
        // The configured default wins over an older pinned agent, including a coding agent's own model.
        assert_eq!(model_levels(&offered, &json!({"model": "openai/gpt-6"}), Some("claude-code")), Some(["low", "medium", "high", "xhigh"].map(str::to_owned).to_vec()));
        assert_eq!(model_levels(&offered, &json!({"model": "claude-code/opus"}), None), Some(["max"].map(str::to_owned).to_vec()));
        assert_eq!(model_levels(&offered, &json!({"model": "claude-code/opus"}), Some("codex-cli")), Some(["max"].map(str::to_owned).to_vec()));
        assert_eq!([thinking_title("xhigh"), thinking_title("highest"), thinking_title("minimal")], ["Extra", "The Most It Offers", "Minimal"]);
    }
}
