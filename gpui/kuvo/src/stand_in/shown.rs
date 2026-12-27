//! What every ask says in the same way (`shown`), as the box makes it (`kuvo_engine::asks::shape`,
//! and each owner's own words): filled in for an ask that doesn't bring its own.

use serde_json::{Value, json};

/// Who asks in `session`: a bot, or its coding agent.
fn from(session: &str) -> Value {
    match session {
        "ses_mira" => json!({ "name": "Mira", "provider": "claude-code", "bot": "bot_mira" }),
        "ses_release" => json!({ "name": "Release Captain", "provider": "codex-cli", "bot": "bot_release" }),
        _ => json!({ "name": "Claude Code", "provider": "claude-code" }),
    }
}

pub(super) fn complete(session: &str, at: usize, mut ask: Value) -> Value {
    let mut shown = ask["shown"].take();
    if !shown.is_object() { shown = json!({}); }
    let mut fill = |field: &str, value: Value| if shown[field].is_null() { shown[field] = value; };
    let kind = ask["kind"].as_str().unwrap_or_default().to_owned();
    let proposal = &ask["proposal"];
    match kind.as_str() {
        "permission" => {
            if ask["posted"] == true { fill("line", ask["message"].clone()); }
            fill("about", json!(if ask["command"].is_string() { "command" } else if ask["files"].as_array().is_some_and(|files| !files.is_empty()) { "files" } else if ask["posted"] == true { "folder" } else { "permission" }));
        }
        "question" => {
            if let Some([asked]) = ask["questions"].as_array().map(Vec::as_slice) {
                fill("title", asked["question"].clone());
                if asked["multiple"] != true && asked["options"].as_array().is_some_and(|options| !options.is_empty()) { fill("note", json!("Press one to answer.")); }
            }
            fill("title", json!(format!("{} questions", ask["questions"].as_array().map_or(0, Vec::len))));
            for (field, words) in [("about", "question"), ("yes", "Answer"), ("no", "Skip")] { fill(field, json!(words)); }
        }
        "browser" => for (field, words) in [("about", "page"), ("yes", "Enter Code"), ("no", "I Can’t Now")] { fill(field, json!(words)); },
        "vault" => {
            fill("title", ask["suggestedTitle"].clone());
            fill("title", ask["addApiKey"]["title"].clone());
            fill("about", json!("vault"));
            fill("why", ask["message"].clone());
            fill("no", json!(if ask["addApiKey"].is_object() { "Don’t Add" } else { "Don’t Allow" }));
        }
        "elicitation" => {
            let (name, link) = (ask["title"].as_str().unwrap_or_default(), ask["mode"] == "url");
            fill("title", ask["message"].clone());
            fill("about", json!("integration"));
            fill("line", json!(format!("{name}, an integration you connected, asks")));
            if !link { fill("note", json!(format!("Goes to {name}."))); }
            fill("yes", json!(if link { "Open Link" } else { "Send" }));
            fill("no", json!(if link { "Don’t Open" } else { "Don’t Send" }));
        }
        _ => {
            fill("about", if proposal["destructive"] == true { json!("delete") } else if proposal.is_object() { proposal["kind"].clone() } else { json!("other") });
            fill("line", if proposal.is_object() { proposal["line"].clone() } else { ask["message"].clone() });
            fill("why", proposal["reason"].clone());
        }
    }
    fill("title", ask["title"].clone());
    fill("waits", json!(ask["posted"] != true));
    fill("at", json!(at));
    fill("from", from(session));
    let name = shown["from"]["name"].as_str().unwrap_or_default().to_owned();
    if shown["line"].is_null() {
        shown["line"] = json!(match shown["why"].as_str() {
            Some(why) => format!("{name} says: “{why}”"),
            None => format!("{name} asks"),
        });
    }
    shown.as_object_mut().expect("made one above").retain(|_, value| !value.is_null());
    ask["shown"] = shown;
    ask
}
