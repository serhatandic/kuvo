//! The one shape everything that asks has (`shown`): what it asks, who asks and why, whether
//! something stands still for it, and what its buttons say. A client draws every kind from it. Its
//! owner says what only it knows (a title, what it's about); the rest is filled in here.
use serde_json::{Map, Value, json};

use crate::Engine;

/// The longest reason a card's line quotes.
const WHY: usize = 200;

/// Who asks: a bot by its name, else the coding agent.
pub(super) struct Asker {
    name: String,
    provider: Option<String>,
    bot: Option<String>,
    /// The conversation it asks in, where its ask shows in the one that started it.
    place: Option<(String, String)>,
}

impl Asker {
    pub(super) async fn of(engine: &Engine, header: &Map<String, Value>) -> Self {
        let provider = header.get("model").and_then(|model| model["providerID"].as_str()).map(str::to_owned);
        let bot = header.get("metadata").and_then(|metadata| metadata.pointer("/kuvo/bot")).and_then(Value::as_str).map(str::to_owned);
        let name = match &bot {
            Some(id) => crate::queue::limit::bot_name(engine, id).await,
            None => None,
        };
        let name = name
            .or_else(|| provider.as_deref().and_then(crate::conversation::turn_words::agent_title).map(str::to_owned))
            .unwrap_or_else(|| "The agent".into());
        Self { name, provider, bot, place: None }
    }

    /// As it's shown in the conversation that started `session`, called `title`.
    pub(super) fn asking_in(self, session: &str, title: &str) -> Self {
        Self { place: Some((session.to_owned(), title.to_owned())), ..self }
    }

    /// The line under the ask: the agent's own reason, always as its words, else only who asks.
    fn line(&self, why: Option<&str>) -> String {
        let said = match why {
            Some(why) => format!("{} says: “{why}”", self.name),
            None => format!("{} asks", self.name),
        };
        self.placed(&said)
    }

    /// `line` with where it's asked, where that's somewhere else.
    fn placed(&self, line: &str) -> String {
        match &self.place {
            Some((_, title)) => format!("In {title}: {line}"),
            None => line.to_owned(),
        }
    }
}

/// An agent's reason on one line, without quotes of its own around it; none where it only repeats
/// what the card shows anyway.
fn reason(why: &str, card: &Value) -> Option<String> {
    let why = why.split_whitespace().collect::<Vec<_>>().join(" ");
    let why = why.trim_matches(['"', '“', '”']).trim();
    let repeated = card["command"].as_str() == Some(why)
        || card["resources"].as_array().is_some_and(|all| all.iter().any(|each| each.as_str() == Some(why)));
    if why.is_empty() || repeated {
        return None;
    }
    let mut letters = why.chars();
    let short: String = letters.by_ref().take(WHY).collect();
    Some(if letters.next().is_some() { format!("{}…", short.trim_end()) } else { short })
}

/// `card` with its whole `shown`.
pub(super) fn complete(card: &mut Value, at: u64, asker: &Asker) {
    let mut shown = match card.get_mut("shown").map(Value::take) {
        Some(Value::Object(shown)) => shown,
        _ => plain(card),
    };
    let why = shown.get("why").and_then(Value::as_str).and_then(|why| reason(why, card));
    match &why {
        Some(why) => shown.insert("why".into(), json!(why)),
        None => shown.remove("why"),
    };
    if !shown.contains_key("line") {
        shown.insert("line".into(), json!(asker.line(why.as_deref())));
    } else if let Some(line) = shown["line"].as_str().map(|line| asker.placed(line)) {
        shown.insert("line".into(), json!(line));
    }
    if let Some((session, title)) = &asker.place {
        shown.insert("in".into(), json!({ "session": session, "title": title }));
    }
    shown.entry("waits").or_insert_with(|| json!(card["posted"] != true));
    shown.insert("at".into(), json!(at));
    let mut from = json!({ "name": asker.name });
    if let Some(provider) = &asker.provider { from["provider"] = json!(provider); }
    if let Some(bot) = &asker.bot { from["bot"] = json!(bot); }
    shown.insert("from".into(), from);
    card["shown"] = Value::Object(shown);
}

/// What the agents' own asks say, by their kind.
fn plain(card: &Value) -> Map<String, Value> {
    let text = |field: &str| card[field].as_str().unwrap_or_default();
    let shown = match text("kind") {
        "question" => {
            let title = match card["questions"].as_array().map(Vec::as_slice) {
                Some([asked]) => asked["question"].as_str().unwrap_or_default().to_owned(),
                several => format!("{} questions", several.map_or(0, <[Value]>::len)),
            };
            // (One answer to pick is the whole answer: there's no button to look for.)
            let one_press = card["questions"].as_array().is_some_and(|all| all.len() == 1 && all[0]["multiple"] != true
                && all[0]["options"].as_array().is_some_and(|options| !options.is_empty()));
            json!({ "title": title, "about": "question", "yes": "Answer", "no": "Skip", "note": one_press.then_some("Press one to answer.") })
        }
        "elicitation" => {
            let (title, server) = (text("title"), text("server"));
            let name = if title.is_empty() || title == "Question" { server } else { title };
            let link = card["mode"] == "url";
            json!({
                "title": text("message"), "about": "integration",
                "line": format!("{name}, an integration you connected, asks"),
                "note": (!link).then(|| format!("Goes to {name}.")),
                "yes": if link { "Open Link" } else { "Send" }, "no": if link { "Don’t Open" } else { "Don’t Send" },
            })
        }
        "other" => json!({ "title": text("title"), "about": "other", "line": text("message"), "no": "Don’t Answer" }),
        _ => json!({ "title": text("title"), "about": "other", "line": card["message"].as_str() }),
    };
    let Value::Object(mut shown) = shown else { unreachable!("made an object above") };
    shown.retain(|_, value| !value.is_null() && value != "");
    shown
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asker(name: &str) -> Asker {
        Asker { name: name.into(), provider: Some("claude-code".into()), bot: None, place: None }
    }

    #[test]
    fn an_ask_of_a_session_it_started_says_where_it_was_asked() {
        let mut card = json!({ "kind": "permission", "command": "git push", "resources": [],
            "shown": { "title": "Run this command?", "about": "command", "why": "The fix is ready." } });
        complete(&mut card, 7, &asker("Claude Code").asking_in("ses_fix", "Fix the upload tests"));
        assert_eq!(card["shown"]["line"], "In Fix the upload tests: Claude Code says: “The fix is ready.”");
        assert_eq!(card["shown"]["in"], json!({ "session": "ses_fix", "title": "Fix the upload tests" }));
        // Here, nothing says so.
        let mut card = json!({ "kind": "question", "questions": [{ "question": "Ship it?", "options": [] }] });
        complete(&mut card, 7, &asker("Claude Code"));
        assert!(card["shown"].get("in").is_none());
    }

    #[test]
    fn a_reason_is_the_agents_own_words_and_never_made_up() {
        let said = |why: Value| {
            let mut card = json!({ "kind": "permission", "command": "npm test", "resources": [],
                "shown": { "title": "Run this command?", "about": "command", "why": why } });
            complete(&mut card, 7, &asker("Claude Code"));
            card["shown"].clone()
        };
        let shown = said(json!("“Check the\n limits”"));
        assert_eq!(shown["line"], "Claude Code says: “Check the limits”");
        assert_eq!((&shown["waits"], &shown["at"]), (&json!(true), &json!(7)));
        assert_eq!(shown["from"], json!({ "name": "Claude Code", "provider": "claude-code" }));
        // None, or only the command again: who asks, and nothing else.
        for why in [json!(null), json!("  "), json!("npm test")] {
            let shown = said(why);
            assert_eq!(shown["line"], "Claude Code asks");
            assert!(shown.get("why").is_none());
        }
    }

    #[test]
    fn every_kind_an_agent_sends_has_the_whole_shape() {
        let cards = [
            json!({ "kind": "question", "title": "Old posts", "posted": true, "questions": [{ "question": "Keep the old links?" }] }),
            json!({ "kind": "question", "title": "Question", "questions": [{ "question": "Where?", "options": [{ "value": "a" }] }] }),
            json!({ "kind": "question", "title": "Question", "questions": [{ "question": "One?" }, { "question": "Two?" }] }),
            json!({ "kind": "elicitation", "title": "Tickets", "server": "tickets", "mode": "form", "message": "Which project?" }),
            json!({ "kind": "elicitation", "title": "Question", "server": "tickets", "mode": "url", "message": "Sign in to go on." }),
            json!({ "kind": "other", "title": "GitHub", "message": "Needs your answer." }),
        ];
        let shown = cards.map(|mut card| { complete(&mut card, 1, &asker("Codex")); card["shown"].clone() });
        let of = |field: &str| shown.iter().map(|shown| shown[field].clone()).collect::<Vec<_>>();
        assert_eq!(of("title"), ["Keep the old links?", "Where?", "2 questions", "Which project?", "Sign in to go on.", "GitHub"]);
        assert_eq!(of("line"), ["Codex asks", "Codex asks", "Codex asks", "Tickets, an integration you connected, asks",
            "tickets, an integration you connected, asks", "Needs your answer."]);
        assert_eq!(of("note")[..3], [Value::Null, json!("Press one to answer."), Value::Null]);
        assert_eq!(of("waits"), [false, true, true, true, true, true]);
        assert_eq!(of("no"), ["Skip", "Skip", "Skip", "Don’t Send", "Don’t Open", "Don’t Answer"]);
    }
}
