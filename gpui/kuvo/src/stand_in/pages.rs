//! A conversation's page route, as a box answers it: from its newest back, on from a message either
//! way, round one, or only where it says some words.
use super::{decoded, query};
use serde_json::{Value, json};

/// How many messages a box names in one answer.
const PLACES: usize = 500;

/// The answer to `path` of the conversation `all`. `finds`: not a box from before Find, which
/// answers an empty page to that and only what's before a message asked for. `bot`: a bot's chat.
pub(super) fn page(all: &[Value], path: &str, limit: usize, finds: bool, bot: bool) -> Value {
    let asked = |name: &str| query(path, name).map(decoded);
    let id = |at: usize| all[at]["id"].as_str().unwrap_or_default();
    let cursor = asked("cursor").unwrap_or_default();
    if cursor == "find" {
        return if finds { json!({ "data": [], "cursor": {}, "found": found(all, &asked("find").unwrap_or_default(), asked("from").and_then(|from| from.parse().ok()).unwrap_or(0), bot) }) } else { json!({ "data": [], "cursor": {} }) };
    }
    let (order, from) = cursor.split_once(':').unwrap_or(("desc", ""));
    let at = all.iter().position(|message| message["id"] == from);
    if !from.is_empty() && at.is_none() {
        return json!({ "data": [], "cursor": {} });
    }
    let (start, end) = match (at, order) {
        (Some(at), _) if finds && asked("around").is_some() => (at.saturating_sub(limit / 2), (at + limit / 2).min(all.len())),
        (Some(at), "asc") => (at + 1, (at + 1 + limit).min(all.len())),
        (at, _) => {
            let end = at.unwrap_or(all.len());
            (end.saturating_sub(limit), end)
        }
    };
    let mut data = all[start..end].to_vec();
    if order == "asc" {
        let next = (end < all.len()).then(|| json!({ "next": format!("asc:{}", id(end - 1)), "more": true }));
        return json!({ "data": data, "cursor": next.unwrap_or_else(|| json!({})) });
    }
    data.reverse();
    let mut cursor = json!({});
    if start > 0 {
        cursor["next"] = json!(format!("desc:{}", id(start)));
    }
    if asked("around").is_some() && finds && end < all.len() {
        cursor["later"] = json!(format!("asc:{}", id(end - 1)));
    }
    json!({ "data": data, "cursor": cursor })
}

fn found(all: &[Value], words: &str, from: usize, bot: bool) -> Value {
    let Some(words) = kuvo_words::find::Words::new(words) else { return json!({ "matches": 0, "messages": 0, "from": 0, "newer": 0, "places": [] }) };
    let places: Vec<(&Value, usize)> = all.iter().rev().map(|message| (&message["id"], kuvo_words::shown::words(message, bot).iter().map(|text| words.count(text)).sum())).filter(|(_, count)| *count > 0).collect();
    json!({
        "matches": places.iter().map(|(_, count)| count).sum::<usize>(),
        "messages": places.len(),
        "from": from,
        "newer": places.iter().take(from).map(|(_, count)| count).sum::<usize>(),
        "places": places.iter().skip(from).take(PLACES).map(|(id, count)| json!({ "id": id, "count": count })).collect::<Vec<_>>(),
    })
}
