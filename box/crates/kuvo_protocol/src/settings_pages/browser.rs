//! The browser's page: its search engine, its agents' tabs tidied, sign-ins offered to save, and the
//! sites never offered again; from the browser's own settings (`kuvo/browser/settings`).

use serde_json::{Value, json};

use super::{page as made, untitled, titled};

/// The page, from the browser's settings as `kuvo/browser/settings` answers them.
pub fn page(settings: &Value) -> Value {
    let engines: Vec<Value> = settings["searchEngines"].as_array().into_iter().flatten().map(|engine| json!({ "id": engine["id"], "title": engine["title"] })).collect();
    let never: Vec<Value> = settings["never"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(|host| json!({ "id": format!("never-{host}"), "title": host, "kind": "actions", "actions": [{ "id": "offer-again", "title": "Offer Again" }] }))
        .collect();
    made("browser", "Browser", vec![
        titled("browser", "Browsing", vec![
            json!({ "id": "search-engine", "title": "Search engine", "line": "For anything typed in the address field that isn’t an address.", "kind": "choice", "value": settings["searchEngine"], "choices": engines, "can": true }),
            json!({ "id": "tidies", "title": "Close agents’ tabs you haven’t looked at", "line": "An hour after an agent last used one, so tabs don’t pile up.", "kind": "switch", "value": settings["tidiesAgentTabs"] == true, "can": true }),
            json!({ "id": "offers", "title": "Offer to save sign-ins", "line": "When you sign in to a site in the browser.", "kind": "switch", "value": settings["offersToSave"] == true, "can": true }),
        ]),
        untitled("never", vec![json!({ "id": "never", "title": "Never Offered", "line": "Sites you said Never to when it offered to save a sign-in.", "kind": "list", "empty": "None yet.", "items": never })]),
    ])
}

/// What an agent may do here by itself (`marks`). Anything not named asks the person.
pub const MARKS: &[super::marks::Marked] = &[
    super::marks::does("search-engine", None),
    super::marks::does("tidies", None),
    super::marks::does("offers", None),
    super::marks::asks("never-*", Some("offer-again")),
];
