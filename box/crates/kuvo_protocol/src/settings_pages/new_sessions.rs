//! New Sessions: what a session starts on where nothing else is picked (its model, and how hard that
//! thinks), and how its branch is named. The mode it starts in is Permissions'.

use serde_json::{Value, json};

use super::{models, page as made, titled};

pub use super::models::AUTOMATIC;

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

/// The levels the model for new sessions offers (none: it isn't offered here, or has none), from the
/// models offered (`kuvo/models/offered`) and the settings (`kuvo/config`).
fn model_levels(offered: &Value, config: &Value) -> Option<Vec<String>> {
    let (provider, id) = config["model"].as_str()?.split_once('/')?;
    let model = offered["models"].as_array()?.iter().find(|model| {
        model["providerID"] == provider
            && (model["id"] == id || model["aliases"].as_array().is_some_and(|aliases| aliases.iter().any(|alias| alias == id)))
    })?;
    let levels: Vec<String> = model["efforts"].as_array()?.iter().filter_map(Value::as_str).map(str::to_owned).collect();
    (!levels.is_empty()).then_some(levels)
}

/// The branch prefix where none is set.
pub const DEFAULT_PREFIX: &str = "kuvo/";

/// A branch prefix as git takes it: no spaces, control characters or what a ref can't hold, and
/// not starting with `-`, `/` or `.`.
pub fn clean_prefix(raw: &str) -> String {
    let mut result = String::new();
    for ch in raw.chars() {
        if ch.is_whitespace() || ch.is_ascii_control() || matches!(ch, '~' | '^' | ':' | '?' | '*' | '[' | '\\' | '\u{feff}') {
            continue;
        }
        if result.is_empty() && matches!(ch, '-' | '/' | '.') || ch == '.' && result.ends_with('.') {
            continue;
        }
        result.push(ch);
    }
    result
}

/// How branches' names start, as kept (`branch_prefix` of `kuvo/config`; null: nothing chosen).
pub fn prefix(kept: &Value) -> String {
    kept.as_str().map_or_else(|| DEFAULT_PREFIX.to_owned(), clean_prefix)
}

/// The row of how branches' names start.
pub const PREFIX: &str = "branch-prefix";
/// The row of how hard the model thinks, only beside a chosen one: the one used last thinks as it did.
pub const LEVEL: &str = "thinking";

/// The page, from the settings (`kuvo/config`), the models offered (`kuvo/models/offered`; none:
/// they couldn't be read) and how hard the chosen one thinks.
pub fn page(config: &Value, offered: Option<&Value>, thinking: Option<&str>) -> Value {
    let mut model = models::row(&models::NEW, config, offered);
    let mut rows = Vec::new();
    if config["model"].is_string() {
        // The model's own levels where they're known (as its picker shows them), else
        // the ones every model is asked for by; the one kept stays offered either way.
        let mut choices = vec![json!({ "id": AUTOMATIC, "title": "The Model’s Own" })];
        let listed = offered.and_then(|offered| model_levels(offered, config))
            .unwrap_or_else(|| THINKING.iter().map(|level| (*level).to_owned()).collect());
        choices.extend(listed.iter().map(|level| json!({ "id": level, "title": thinking_title(level) })));
        if let Some(level) = thinking.filter(|level| !listed.iter().any(|each| each == level)) {
            choices.push(json!({ "id": level, "title": thinking_title(level) }));
        }
        if let (Some(level), Some(words)) = (thinking, model["words"].as_str()) {
            model["words"] = json!(format!("{words} · {}", thinking_title(level)));
        }
        rows.push(json!({ "id": LEVEL, "title": "Thinking", "kind": "choice", "value": thinking.unwrap_or(AUTOMATIC), "choices": choices, "can": true }));
    }
    rows.insert(0, model);
    let kept = &config["branch_prefix"];
    let can = if kept.is_null() || kept.is_string() { json!(true) } else { json!({ "why": "This value is set in the settings file as something other than text, so it can’t be changed here." }) };
    rows.push(json!({ "id": PREFIX, "title": "Branch names start with", "placeholder": "Nothing", "kind": "text", "value": prefix(kept), "can": can }));
    made("new-sessions", "New Sessions", vec![titled("new-sessions", "New Sessions", rows)])
}

/// What an agent may do here by itself (`marks`). Anything not named asks the person.
pub const MARKS: &[super::marks::Marked] = &[
    super::marks::does(models::NEW.id, None),
    super::marks::does(LEVEL, None),
    super::marks::does(PREFIX, None),
];

#[cfg(test)]
mod tests {
    use super::*;

    fn offered() -> Value {
        json!({ "known": { "agents": true }, "providers": [], "models": [
            {"providerID": "openai", "id": "gpt-6", "name": "GPT-6", "side": "engine", "efforts": ["low", "xhigh"], "aliases": ["six"]},
            {"providerID": "claude-code", "id": "opus", "name": "Opus", "side": "agents", "efforts": []},
        ] })
    }

    fn row(page: &Value, id: &str) -> Option<Value> {
        page["groups"][0]["rows"].as_array().unwrap().iter().find(|row| row["id"] == id).cloned()
    }

    fn levels(row: &Value) -> Vec<String> {
        row["choices"].as_array().unwrap().iter().map(|choice| choice["id"].as_str().unwrap().to_owned()).collect()
    }

    #[test]
    fn a_chosen_model_has_its_own_levels_beside_it_and_the_one_used_last_has_none() {
        let last = page(&json!({}), Some(&offered()), Some("high"));
        assert_eq!(row(&last, "new-model").unwrap()["words"], "The one I used last");
        assert!(row(&last, "thinking").is_none());
        for named in ["openai/gpt-6", "openai/six"] {
            let chosen = page(&json!({ "model": named }), Some(&offered()), Some("xhigh"));
            assert_eq!(levels(&row(&chosen, "thinking").unwrap()), ["automatic", "low", "xhigh"]);
        }
        let chosen = page(&json!({ "model": "openai/gpt-6" }), Some(&offered()), Some("xhigh"));
        assert_eq!(row(&chosen, "new-model").unwrap()["words"], "GPT-6 · Extra");
        // Not offered here, or none of its own: the levels every model is asked for by, with the one kept.
        for named in ["gone/model", "claude-code/opus"] {
            assert_eq!(levels(&row(&page(&json!({ "model": named }), Some(&offered()), Some("max")), "thinking").unwrap()), ["automatic", "low", "medium", "high", "highest", "max"]);
        }
        assert_eq!([thinking_title("xhigh"), thinking_title("highest"), thinking_title("minimal")], ["Extra", "The Most It Offers", "Minimal"]);
    }

    #[test]
    fn branches_start_with_what_git_takes_and_with_nothing_where_thats_chosen() {
        let shown = |config: Value| row(&page(&config, None, None), "branch-prefix").unwrap();
        assert_eq!(shown(json!({}))["value"], DEFAULT_PREFIX);
        assert_eq!(shown(json!({ "branch_prefix": "" }))["value"], "");
        assert_eq!(shown(json!({ "branch_prefix": " -/. feature / " }))["value"], "feature/");
        assert!(shown(json!({ "branch_prefix": 3 }))["can"]["why"].is_string());
    }
}
