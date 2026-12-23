//! What this computer's app says of the person being at it, not part of the frozen TS export.

use super::{Answers, Route};
use std::error::Error;

/// GET kuvo/at-computer/app/events (`?app=`, an id the app made for this opening): followed for as
/// long as the app is open. What the app says counts only while it is. Its one line has how long
/// after the last input (ms) nobody counts as being there, and asks the app to say how it stands.
/// POST kuvo/at-computer/app: how it stands now, said only when it changes. `state` is here, away
/// (with `since`, Unix ms, and `left` as the session or the computer ends) or unknown (this system
/// doesn't say). `offset` is the clock's seconds east of UTC.
/// An "away" is answered once the other computers were sent it, or after a moment.
pub(super) fn extend(answers: &mut Answers) -> Result<(), Box<dyn Error>> {
    for route in [
        serde_json::json!({
            "route": "GET kuvo/at-computer/app/events", "feature": "person.at-computer",
            "answers": {"200": {"object": {"idleAfter": "number"}}}
        }),
        serde_json::json!({
            "route": "POST kuvo/at-computer/app", "feature": "person.at-computer",
            "body": {"object": {
                "app": "string", "state": "string", "since?": "number", "left?": "bool", "offset?": "number"
            }},
            "answers": {
                "200": {"object": {"told": "bool"}},
                "400": {"object": {"message": "string"}},
                "404": {"object": {"message": "string"}}
            }
        }),
    ] {
        answers.routes.push(serde_json::from_value::<Route>(route)?);
    }
    Ok(())
}
