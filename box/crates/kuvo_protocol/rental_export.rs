//! Download a plan-ended rental's snapshot on the buying computer. Only archive data stays local.
use super::{Answers, Route};
use std::error::Error;

pub(super) fn extend(answers: &mut Answers) -> Result<(), Box<dyn Error>> {
    answers.routes.push(serde_json::from_value::<Route>(serde_json::json!({
        "route":"POST kuvo/account/rentals/:id/export",
        "feature":"rental.export",
        "body":{"object":{}},
        "answers":{"200":{"object":{"path":"string","generations":"number"}},
            "400":{"object":{"message":"string"}},"403":{"object":{"message":"string"}},
            "409":{"object":{"message":"string"}},"503":{"object":{"message":"string"}}}
    }))?);
    Ok(())
}
