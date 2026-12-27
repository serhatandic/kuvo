//! Chief on a model that needs no account, not part of the frozen TS export.
use super::{Answers, Route};
use serde_json::json;
use std::error::Error;

/// Asked for and called off here; how it goes is `free` in `primaryGuide` (`kuvo/bots`).
pub(super) fn extend(answers: &mut Answers) -> Result<(), Box<dyn Error>> {
    for contract in [
        json!({"route":"POST kuvo/free-model","feature":"free.model","body":{"object":{"learns?":"bool"}},
            "answers":{"200":{"object":{}},"409":{"object":{"message":"string"}}}}),
        json!({"route":"DELETE kuvo/free-model","feature":"free.model","answers":{"200":{"object":{}}}}),
    ] {
        answers.routes.push(serde_json::from_value::<Route>(contract)?);
    }
    Ok(())
}
