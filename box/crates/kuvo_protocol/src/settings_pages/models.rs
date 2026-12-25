//! The models Kuvo uses where nobody picks one: for new sessions, for subagents, and for
//! suggesting what to write next. Each is one of the setup's choices, kept in every computer's
//! settings (`kuvo/config`).

use serde_json::{Value, json};

use super::{model_choices, new_sessions::{model_levels, thinking_title}, page as made, titled};

/// None chosen: what the row's first choice says.
pub const AUTOMATIC: &str = "automatic";
/// Kuvo picks a small model of the session's own agent (`suggestion_model`).
pub const KUVO_PICKS: &str = "auto";

/// One of the choices: its row, where in `kuvo/config` it's kept, and what it's called with none chosen.
#[derive(Clone, Copy, Debug)]
pub struct Setting {
    pub id: &'static str,
    pub key: &'static str,
    pub title: &'static str,
    pub none: &'static str,
}

pub const NEW: Setting = Setting { id: "new-model", key: "model", title: "Model", none: "The one I used last" };
pub const SUBAGENTS: Setting = Setting { id: "subagent-model", key: "subagent_model", title: "Model for subagents", none: "Same as the session" };
pub const SUGGESTIONS: Setting = Setting { id: "suggestion-model", key: "suggestion_model", title: "Suggest what to write next", none: "Off" };

/// The one the row `id` changes.
pub fn setting(id: &str) -> Option<&'static Setting> {
    [&NEW, &SUBAGENTS, &SUGGESTIONS].into_iter().find(|setting| setting.id == id)
}

/// How hard one of those models thinks: its row, only beside a model that has levels, and where in
/// `kuvo/config` it's kept, as "provider/id#level". It counts for that model alone, so another one
/// picked anywhere, by a computer that knows of no level too, starts at its own.
#[derive(Clone, Copy, Debug)]
pub struct Level {
    pub id: &'static str,
    pub key: &'static str,
    pub title: &'static str,
    pub of: &'static Setting,
}

pub const SUBAGENT_LEVEL: Level = Level { id: "subagent-thinking", key: "subagent_thinking", title: "Thinking for subagents", of: &SUBAGENTS };
pub const SUGGESTION_LEVEL: Level = Level { id: "suggestion-thinking", key: "suggestion_thinking", title: "Thinking for suggestions", of: &SUGGESTIONS };

/// The one the row `id` changes.
pub fn level(id: &str) -> Option<&'static Level> {
    [&SUBAGENT_LEVEL, &SUGGESTION_LEVEL].into_iter().find(|level| level.id == id)
}

impl Level {
    /// The level picked for the model the settings have (none: none was).
    pub fn picked<'a>(&self, config: &'a Value) -> Option<&'a str> {
        let (model, level) = config[self.key].as_str()?.rsplit_once('#')?;
        (config[self.of.key] == model && !level.is_empty()).then_some(level)
    }

    /// `picked` as it's kept for the model the settings have ([`AUTOMATIC`]: none; no model: it can't be).
    pub fn kept(&self, config: &Value, picked: &str) -> Option<Value> {
        if picked == AUTOMATIC {
            return Some(Value::Null);
        }
        let model = config[self.of.key].as_str().filter(|model| model.contains('/'))?;
        (!picked.is_empty() && !picked.contains('#')).then(|| json!(format!("{model}#{picked}")))
    }
}

/// The least effort of those a model has: a suggestion is worth no more until somebody picks another.
pub fn least(efforts: &[String]) -> Option<&String> {
    const ORDER: &[&str] = &["none", "off", "minimal", "low", "medium"];
    ORDER.iter()
        .find_map(|least| efforts.iter().find(|effort| effort.eq_ignore_ascii_case(least)))
        .or_else(|| efforts.first())
}

/// What a subagent thinks at on the model `provider` has, with no level picked. None where its agent
/// takes no level for them.
fn subagents_own(provider: &str, offered: &Value) -> Option<&'static str> {
    match provider.split('@').next().unwrap_or_default() {
        "claude-code" => Some("Same as the Session"),
        "codex-cli" => Some("The Model’s Own"),
        _ => offered["models"].as_array()?.iter()
            .any(|model| model["providerID"] == provider && model["side"] == "engine")
            .then_some("The Model’s Own"),
    }
}

/// How hard the model in `row` thinks, said beside it, and the row to change it by.
fn level_row(level: &Level, row: &mut Value, config: &Value, offered: Option<&Value>) -> Option<Value> {
    let offered = offered.filter(|_| row["can"] == true)?;
    let model = &config[level.of.key];
    let levels = model_levels(offered, model)?;
    let picked = level.picked(config).filter(|picked| levels.iter().any(|each| each == picked));
    let mut choices = Vec::new();
    let value = if level.id == SUBAGENT_LEVEL.id {
        let own = subagents_own(model.as_str()?.split_once('/')?.0, offered)?;
        choices.push(json!({ "id": AUTOMATIC, "title": own }));
        picked.unwrap_or(AUTOMATIC)
    } else {
        picked.or_else(|| least(&levels).map(String::as_str))?
    };
    choices.extend(levels.iter().map(|level| json!({ "id": level, "title": thinking_title(level) })));
    if value != AUTOMATIC && let Some(words) = row["words"].as_str() {
        row["words"] = json!(format!("{words} · {}", thinking_title(value)));
    }
    Some(json!({ "id": level.id, "title": level.title, "kind": "choice", "value": value, "choices": choices, "can": true }))
}

/// A setting's value: its model id as text, "automatic" when absent, or the raw setting
/// when the settings file holds something other than text.
pub fn value(raw: &Value) -> String {
    match raw {
        Value::Null => AUTOMATIC.into(),
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

/// A choice's row, from the settings and the models offered (`kuvo/models/offered`; none: they
/// couldn't be read).
pub fn row(setting: &Setting, config: &Value, offered: Option<&Value>) -> Value {
    let raw = &config[setting.key];
    let current = value(raw);
    let from_file = !raw.is_null() && !raw.is_string();
    let known = offered.is_some_and(|answer| answer["known"]["engine"] == true || answer["known"]["agents"] == true);
    let mut choices = vec![json!({ "id": AUTOMATIC, "title": setting.none })];
    if setting.id == SUGGESTIONS.id {
        choices.insert(0, json!({ "id": KUVO_PICKS, "title": "Kuvo picks the model" }));
    }
    choices.extend(offered.map(model_choices).unwrap_or_default());
    if !from_file && !choices.iter().any(|choice| choice["id"] == current.as_str()) {
        choices.push(json!({ "id": current, "title": current }));
    }
    let can = if !known {
        json!({ "why": "The models offered couldn’t be read." })
    } else if from_file {
        json!({ "why": "This model is set in the settings file." })
    } else {
        json!(true)
    };
    let words = if from_file {
        json!("Set in the settings file")
    } else {
        choices.iter().find(|choice| choice["id"] == current.as_str()).map(|choice| choice["title"].clone()).unwrap_or_default()
    };
    json!({ "id": setting.id, "title": setting.title, "kind": "choice", "value": current, "choices": choices, "can": can, "words": words })
}

/// The rows that aren't models.
pub const BOTS: &str = "suggest-bots";
pub const ARCHIVE: &str = "archive";
pub const YOURS: &str = "subagents";

/// When sessions nobody used are archived: after so many days, and sooner once their pull request
/// is merged.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Archive {
    pub days: Option<u64>,
    pub merged: bool,
}

const NEVER: &str = "never";
/// (From when the two were a switch each: it's shown where it's so, and never offered.)
const ONLY_MERGED: &str = "merged";

impl Archive {
    fn id(self) -> String {
        match self {
            Self { days: Some(days), .. } => days.to_string(),
            Self { merged: true, .. } => ONLY_MERGED.into(),
            Self { .. } => NEVER.into(),
        }
    }

    /// What picking `id` comes to: any number of days archives a merged one sooner too.
    pub fn picked(id: &str) -> Option<Self> {
        match id {
            NEVER => Some(Self::default()),
            _ => id.parse().ok().filter(|days| [7, 14, 30, 90].contains(days)).map(|days| Self { days: Some(days), merged: true }),
        }
    }
}

fn archive(kept: Option<Archive>) -> Value {
    let title = "Archive sessions nobody used";
    let Some(kept) = kept else {
        return json!({ "id": ARCHIVE, "title": title, "kind": "status", "line": "This couldn’t be read." });
    };
    let mut choices: Vec<Value> = [7, 14, 30, 90].map(|days| json!({ "id": days.to_string(), "title": format!("After {days} days") })).into();
    choices.push(json!({ "id": NEVER, "title": "Never" }));
    let id = kept.id();
    if id == ONLY_MERGED {
        choices.push(json!({ "id": ONLY_MERGED, "title": "Once merged" }));
    }
    let mut row = json!({ "id": ARCHIVE, "title": title, "kind": "choice", "value": id, "choices": choices, "can": true });
    if kept != Archive::default() {
        row["line"] = json!(match kept {
            Archive { days: Some(_), merged: true } => "Sooner once the pull request is merged. Continue one and it’s back.",
            _ => "Continue one and it’s back.",
        });
    }
    row
}

/// What the page is made from: the settings (`kuvo/config`), the models offered (none: they
/// couldn't be read), whether this computer makes suggestions, whether bots are suggested, when
/// sessions are archived (each none: it couldn't be read), and what your subagents are called.
#[derive(Clone, Debug)]
pub struct Facts<'a> {
    pub config: &'a Value,
    pub offered: Option<&'a Value>,
    pub suggests: bool,
    pub bots: Option<bool>,
    pub archive: Option<Archive>,
    pub subagents: Vec<String>,
}

impl<'a> Facts<'a> {
    /// The settings alone, and nothing else read.
    pub fn of(config: &'a Value) -> Self {
        Self { config, offered: None, suggests: false, bots: None, archive: None, subagents: Vec::new() }
    }
}

pub fn page(facts: &Facts) -> Value {
    let Facts { config, offered, .. } = *facts;
    let mut subagents = row(&SUBAGENTS, config, offered);
    let level = level_row(&SUBAGENT_LEVEL, &mut subagents, config, offered);
    let mut rows = vec![subagents];
    rows.extend(level);
    if facts.suggests {
        let mut row = row(&SUGGESTIONS, config, offered);
        // (What it costs, before it's turned on.)
        if row["value"] == AUTOMATIC {
            row["line"] = json!("Sends recent messages to a model of yours, and uses a little of its plan.");
        }
        let level = level_row(&SUGGESTION_LEVEL, &mut row, config, offered);
        rows.push(row);
        rows.extend(level);
    }
    if let Some(on) = facts.bots {
        rows.push(json!({ "id": BOTS, "title": "Suggest bots", "kind": "switch", "value": on, "can": true, "line": "When you keep asking for the same thing. Once a week at most." }));
    }
    rows.push(archive(facts.archive));
    let line = if facts.subagents.is_empty() { "Helpers with their own instructions, such as a reviewer.".to_owned() } else { facts.subagents.join(", ") };
    rows.push(json!({ "id": YOURS, "title": "Your subagents", "kind": "open", "section": "agents", "line": line }));
    made("models", "While You Work", vec![titled("while-you-work", "While You Work", rows)])
}

/// What an agent may do here by itself (`marks`). Anything not named asks the person.
pub const MARKS: &[super::marks::Marked] = &[super::marks::does(SUBAGENTS.id, None), super::marks::does(SUBAGENT_LEVEL.id, None)];

#[cfg(test)]
mod tests {
    use super::*;

    fn offered() -> Value {
        json!({ "known": { "engine": true }, "models": [{ "providerID": "codex-cli", "id": "astra", "name": "GPT-6 Astra" }], "providers": [] })
    }

    #[test]
    fn a_non_text_model_setting_does_not_read_as_the_default() {
        let config = json!({ "subagent_model": { "providerID": "openai", "id": "second" } });
        let shown = row(&SUBAGENTS, &config, Some(&offered()));
        assert_eq!(shown["words"], "Set in the settings file");
        assert_eq!(shown["can"], json!({ "why": "This model is set in the settings file." }));
        assert_ne!(shown["value"], AUTOMATIC);
        let shown = row(&SUBAGENTS, &config, None);
        assert_eq!(shown["words"], "Set in the settings file");
        assert_eq!(shown["can"], json!({ "why": "The models offered couldn’t be read." }));
        let shown = row(&SUBAGENTS, &json!({}), Some(&offered()));
        assert_eq!((&shown["value"], &shown["words"]), (&json!(AUTOMATIC), &json!("Same as the session")));
    }

    #[test]
    fn suggestions_are_off_until_somebody_turns_them_on_and_kuvo_can_pick_their_model() {
        let suggests = |config: Value| page(&Facts { config: &config, offered: Some(&offered()), suggests: true, ..Facts::of(&Value::Null) })["groups"][0]["rows"][1].clone();
        let off = suggests(json!({}));
        assert_eq!((&off["value"], &off["words"]), (&json!(AUTOMATIC), &json!("Off")));
        assert!(off["line"].as_str().unwrap().contains("recent messages"));
        assert_eq!(off["choices"].as_array().unwrap().iter().map(|choice| choice["id"].as_str().unwrap()).collect::<Vec<_>>(), [KUVO_PICKS, AUTOMATIC, "codex-cli/astra"]);
        let picks = suggests(json!({ "suggestion_model": KUVO_PICKS }));
        assert_eq!(picks["words"], "Kuvo picks the model");
        assert!(picks["line"].is_null());
        assert_eq!(suggests(json!({ "suggestion_model": "codex-cli/astra" }))["words"], "GPT-6 Astra");
        let none = page(&Facts { offered: Some(&offered()), ..Facts::of(&json!({})) });
        assert!(none["groups"][0]["rows"].as_array().unwrap().iter().all(|row| row["id"] != SUGGESTIONS.id), "a computer that makes none");
    }

    #[test]
    fn each_model_says_how_hard_it_thinks_and_a_level_counts_for_its_model_alone() {
        let offered = json!({ "known": { "engine": true, "agents": true }, "providers": [], "models": [
            { "providerID": "codex-cli", "id": "astra", "name": "GPT-6 Astra", "side": "agents", "efforts": ["low", "medium", "xhigh"] },
            { "providerID": "claude-code@work", "id": "opus", "name": "Opus", "side": "agents", "efforts": ["low", "high"] },
            { "providerID": "openai", "id": "gpt-6", "name": "GPT-6", "side": "engine", "efforts": ["high", "none"] },
            { "providerID": "grok-cli", "id": "grok", "name": "Grok", "side": "agents", "efforts": ["low"] },
            { "providerID": "claude-code", "id": "haiku", "name": "Haiku", "side": "agents" },
        ] });
        let read = |config: Value| {
            let page = page(&Facts { config: &config, offered: Some(&offered), suggests: true, ..Facts::of(&Value::Null) });
            move |id: &str| page["groups"][0]["rows"].as_array().unwrap().iter().find(|row| row["id"] == id).cloned().unwrap_or_default()
        };
        let choices = |row: &Value| row["choices"].as_array().unwrap().iter().map(|choice| choice["title"].as_str().unwrap().to_owned()).collect::<Vec<_>>();
        // Nothing picked: a suggestion's least, and a subagent's as its agent has it.
        let shown = read(json!({ "suggestion_model": "codex-cli/astra", "subagent_model": "codex-cli/astra" }));
        assert_eq!((&shown("suggestion-model")["words"], &shown("suggestion-thinking")["value"]), (&json!("GPT-6 Astra · Low"), &json!("low")));
        assert_eq!(choices(&shown("suggestion-thinking")), ["Low", "Medium", "Extra"]);
        assert_eq!((&shown("subagent-model")["words"], &shown("subagent-thinking")["value"]), (&json!("GPT-6 Astra"), &json!(AUTOMATIC)));
        assert_eq!(choices(&shown("subagent-thinking")), ["The Model’s Own", "Low", "Medium", "Extra"]);
        assert_eq!(choices(&read(json!({ "subagent_model": "claude-code@work/opus" }))("subagent-thinking"))[0], "Same as the Session");
        assert_eq!(read(json!({ "suggestion_model": "openai/gpt-6" }))("suggestion-model")["words"], "GPT-6 · Off");
        // One picked, for that model alone.
        let mut config = json!({ "suggestion_model": "codex-cli/astra", "subagent_model": "openai/gpt-6" });
        config["suggestion_thinking"] = SUGGESTION_LEVEL.kept(&config, "medium").unwrap();
        config["subagent_thinking"] = SUBAGENT_LEVEL.kept(&config, "high").unwrap();
        assert_eq!(config["subagent_thinking"], "openai/gpt-6#high");
        let shown = read(config.clone());
        assert_eq!((&shown("suggestion-model")["words"], &shown("subagent-model")["words"]), (&json!("GPT-6 Astra · Medium"), &json!("GPT-6 · High")));
        config["subagent_model"] = json!("claude-code@work/opus");
        assert_eq!(read(config)("subagent-thinking")["value"], AUTOMATIC);
        // No model, one without levels, or an agent that takes none for its subagents.
        for model in [Value::Null, json!("claude-code/haiku"), json!("grok-cli/grok")] {
            assert!(read(json!({ "subagent_model": model }))("subagent-thinking").is_null(), "{model}");
        }
        assert!(read(json!({ "suggestion_model": KUVO_PICKS }))("suggestion-thinking").is_null());
        assert_eq!(SUGGESTION_LEVEL.kept(&json!({ "suggestion_model": KUVO_PICKS }), "low"), None);
    }

    #[test]
    fn sessions_nobody_used_are_archived_after_the_days_picked_and_sooner_once_merged() {
        let shown = |archive| page(&Facts { archive, ..Facts::of(&json!({})) })["groups"][0]["rows"][1].clone();
        let never = shown(Some(Archive::default()));
        assert_eq!((&never["value"], &never["line"], never["choices"].as_array().unwrap().len()), (&json!(NEVER), &Value::Null, 5));
        let picked = Archive::picked("30").unwrap();
        assert_eq!(picked, Archive { days: Some(30), merged: true });
        assert_eq!(shown(Some(picked))["line"], "Sooner once the pull request is merged. Continue one and it’s back.");
        // From when they were a switch each: what's kept is what's said.
        assert_eq!(shown(Some(Archive { days: Some(7), merged: false }))["line"], "Continue one and it’s back.");
        let merged = shown(Some(Archive { days: None, merged: true }));
        assert_eq!((&merged["value"], merged["choices"].as_array().unwrap().len()), (&json!(ONLY_MERGED), 6));
        assert_eq!([Archive::picked(NEVER), Archive::picked(ONLY_MERGED), Archive::picked("8")], [Some(Archive::default()), None, None]);
        assert_eq!(shown(None)["kind"], "status", "one that couldn't be read is never shown as Never");
    }

    #[test]
    fn your_subagents_are_named_on_the_row_that_opens_them() {
        let line = |subagents| page(&Facts { subagents, ..Facts::of(&json!({})) })["groups"][0]["rows"][2]["line"].clone();
        assert_eq!(line(vec!["researcher".into(), "reviewer".into()]), "researcher, reviewer");
        assert_eq!(line(Vec::new()), "Helpers with their own instructions, such as a reviewer.");
    }
}
