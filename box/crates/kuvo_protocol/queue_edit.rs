//! Editing a waiting message (`queue.edit`): opened for editing, held until it's saved or let
//! go, so what waits doesn't go at a turn's end or by the next step meanwhile.

use super::{Answers, Route};
use std::error::Error;

pub(super) fn extend(answers: &mut Answers) -> Result<(), Box<dyn Error>> {
    answers.routes.push(serde_json::from_value::<Route>(serde_json::json!({
        "route": "POST kuvo/sessions/:id/queue/:item/edit/cancel",
        "feature": "queue.edit",
        "answers": {
            "200": {"object": {
                "paused": "bool",
                "held": {"list": "string"},
                "waiting?": {"list": {"object": {
                    "id": "string", "from?": "string", "text": "string",
                    "files?": {"list": "string"}, "at": "number", "revision?": "number"
                }}},
                "line?": "string"
            }},
            "404": {"object": {"message": "string"}},
            "502": {"object": {"message": "string"}},
            "503": {"object": {"message": "string"}}
        }
    }))?);
    answers.routes.push(serde_json::from_value::<Route>(serde_json::json!({
        "route": "POST kuvo/sessions/:id/queue/:item/edit/renew",
        "feature": "queue.edit",
        "answers": {
            "200": {"object": {"held": "bool"}},
            "404": {"object": {"message": "string"}},
            "502": {"object": {"message": "string"}},
            "503": {"object": {"message": "string"}}
        }
    }))?);
    Ok(())
}
