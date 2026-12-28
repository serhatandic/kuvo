//! Chief on a model that needs no account, not part of the frozen TS export.
use super::{Answers, Route};
use serde_json::json;
use std::error::Error;

/// Asked for and called off here; how it goes is `free` in `primaryGuide` (`kuvo/bots`).
pub(super) fn extend(answers: &mut Answers) -> Result<(), Box<dyn Error>> {
    let state = json!({"object":{"state":"string","words?":"string","label?":"string","now?":"string","note?":"string",
        "model?":{"oneOf":["string",{"object":{"id":"string","providerID":"string"}}]}}});
    let mut choice = state.clone();
    let fields = choice["object"].as_object_mut().unwrap();
    fields.remove("state");
    fields.insert("state?".into(), json!("string"));
    for contract in [
        json!({"route":"GET kuvo/free-model","feature":"free.model",
            "answers":{"200":state,"404":{"object":{"message":"string"}}}}),
        json!({"route":"POST kuvo/free-model","feature":"free.model","body":{"object":{"learns?":"bool","for?":"string"}},
            "answers":{"200":choice,"404":{"object":{"message":"string"}},"409":{"object":{"message":"string"}}}}),
        json!({"route":"DELETE kuvo/free-model","feature":"free.model","answers":{"200":{"object":{}}}}),
    ] {
        answers.routes.push(serde_json::from_value::<Route>(contract)?);
    }
    Ok(())
}
