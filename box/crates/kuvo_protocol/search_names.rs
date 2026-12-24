//! What the desktop app's one search asks beside conversations, not part of the frozen TS export.

use super::{Answers, Route};
use std::error::Error;

/// GET kuvo/setup/find: Work Queue items from this computer's own copy (`itemsFound` counts those
/// left out too). One found only by what it says has the words around it (`line`). Without words,
/// `places` has the items `ids` name.
pub(super) fn extend(answers: &mut Answers) -> Result<(), Box<dyn Error>> {
    let item = serde_json::json!({"object": {"id": "string", "number?": "number", "title": "string", "line?": "string"}});
    answers.routes.push(serde_json::from_value::<Route>(serde_json::json!({
        "route": "GET kuvo/setup/find", "feature": "search.names",
        "answers": {
            "200": {"object": {"items": {"list": item}, "itemsFound": "number", "places?": {"list": item}}},
            "503": {"object": {"message": "string"}}
        }
    }))?);
    Ok(())
}
