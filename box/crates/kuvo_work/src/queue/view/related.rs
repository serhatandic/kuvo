//! An item page's related items, each once (#5247).

use serde_json::Value;

fn mention(link: &Value) -> bool {
    matches!(link["kind"].as_str(), Some("mentions" | "mentioned-in"))
}

/// Its links as a page lists them: every link (a sub-item, its parent, a block…) stays, each with
/// the × that takes it off; a mention says only that the words name an item, so one of an item
/// that's linked too, or mentioned already, is left out.
pub(super) fn once(links: Vec<Value>) -> Vec<Value> {
    let linked: Vec<Value> = links
        .iter()
        .filter(|link| !mention(link))
        .map(|link| link["id"].clone())
        .collect();
    let mut mentioned = Vec::new();
    links
        .into_iter()
        .filter(|link| {
            !mention(link) || (!linked.contains(&link["id"]) && !mentioned.contains(&link["id"]) && {
                mentioned.push(link["id"].clone());
                true
            })
        })
        .collect()
}
