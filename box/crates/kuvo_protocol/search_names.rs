//! What the desktop app's one search asks beside conversations, not part of the frozen TS export.

use super::{Answers, Route, reply_fields};
use std::error::Error;

/// A session's row in a search: its title, project, the bot that started it, and its computer.
const SESSION: &str = r#"{"object":{"id":"string","kind":"string","title":"string","project?":"string","bot?":"string","archived?":"bool","updated":"number","computer?":{"object":{"id":"string","name":"string"}}}}"#;

/// GET kuvo/setup/find: Work Queue items and the sessions bots started, from this computer's own
/// copies (`itemsFound` and `sessionsFound` count those left out too). An item found only by what
/// it says has the words around it (`line`). Without words, `places` has what `ids` name. `row` is a found conversation's row in the merged list.
pub(super) fn extend(answers: &mut Answers) -> Result<(), Box<dyn Error>> {
    let session: serde_json::Value = serde_json::from_str(SESSION)?;
    let item = serde_json::json!({"object": {"id": "string", "number?": "number", "title": "string", "line?": "string"}});
    answers.routes.push(serde_json::from_value::<Route>(serde_json::json!({
        "route": "GET kuvo/setup/find", "feature": "search.names",
        "answers": {
            "200": {"object": {
                "sessions": {"list": session}, "sessionsFound": "number",
                "items": {"list": item}, "itemsFound": "number",
                "places?": {"object": {"sessions": {"list": session}, "items": {"list": item}}}
            }},
            "503": {"object": {"message": "string"}}
        }
    }))?);
    for route in &mut answers.routes {
        if route.route == "GET kuvo/setup/search" {
            let answer = route.answers.get_mut(&200).ok_or("GET kuvo/setup/search has no answer")?;
            reply_fields::add(answer, &["results", "*"], "row", SESSION)?;
        }
    }
    Ok(())
}
