//! Who a bot described in New Bot goes to, not part of the frozen TS export.

use super::{Answers, Route};
use std::error::Error;

/// GET kuvo/bots/describe: the one sentence in New Bot goes `to` Chief (`bot`, `session`), to a new
/// `session` here (on `model`, where that isn't this computer's own choice), or nowhere before a
/// coding agent is signed in (`accounts`). `words` is the line under the field, `button` its button,
/// and `asks` what the sentence starts with where it's sent. While `looking` it isn't known yet.
pub(super) fn extend(answers: &mut Answers) -> Result<(), Box<dyn Error>> {
    answers.routes.push(serde_json::from_value::<Route>(serde_json::json!({
        "route": "GET kuvo/bots/describe", "feature": "bots.describe",
        "answers": {"200": {"object": {
            "looking?": "bool", "to?": "string", "words": "string", "button?": "string", "asks?": "string",
            "model?": {"object": {"providerID": "string", "id": "string"}},
            "bot?": "string", "session?": "string"
        }}}
    }))?);
    Ok(())
}
