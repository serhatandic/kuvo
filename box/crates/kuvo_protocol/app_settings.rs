//! The settings of this computer's app, which it keeps itself, not part of the frozen TS export.

use super::{Answers, Route};
use std::error::Error;

/// GET kuvo/app-settings/events (`?app=`, an id the app made for this opening): followed for as long
/// as the app is open. A line with `say` asks the app to say its settings; one with `wish`, to make
/// its `changes` in their order, as its own controls would.
/// POST kuvo/app-settings: `page` is its settings now (groups of rows, each a switch or a choice, as
/// on a settings page), said as it's asked and as they change. After a wish, `did` is its id, and
/// `refused` why it wasn't made.
pub(super) fn extend(answers: &mut Answers) -> Result<(), Box<dyn Error>> {
    let refusal = serde_json::json!({"object": {"message": "string"}});
    let row = serde_json::json!({"object": {
        "id": "string", "title": "string", "kind": "string", "value": "any",
        "choices?": {"list": {"object": {"id": "string", "title": "string"}}}
    }});
    for route in [
        serde_json::json!({
            "route": "GET kuvo/app-settings/events", "feature": "settings.app",
            "answers": {"200": {"object": {
                "say?": "bool",
                "wish?": {"object": {"id": "string", "changes": {"list": {"object": {"row": "string", "value": "any"}}}}}
            }}}
        }),
        serde_json::json!({
            "route": "POST kuvo/app-settings", "feature": "settings.app",
            "body": {"object": {
                "app": "string", "did?": "string", "refused?": "string",
                "page": {"object": {"groups": {"list": {"object": {"title": "string", "rows": {"list": row}}}}}}
            }},
            "answers": {"200": {"object": {"taken": "bool"}}, "400": refusal, "404": refusal}
        }),
    ] {
        answers.routes.push(serde_json::from_value::<Route>(route)?);
    }
    Ok(())
}
