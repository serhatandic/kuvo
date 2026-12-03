//! Rust-only bot import routes. See docs/architecture/bot-import.md.
use super::{Answers, Route};
use serde_json::json;
use std::error::Error;
pub(super) fn extend(answers: &mut Answers) -> Result<(), Box<dyn Error>> {
    for route in [
        json!({"route":"GET kuvo/bot-import/sources","feature":"bots.import","answers":{"200":{"object":{"sources":{"list":{"object":{"source":"string","name":"string","path":"string"}}}}}}}),
        json!({"route":"POST kuvo/bot-import/preview","feature":"bots.import","body":{"object":{"source":"string","path?":"string"}},"answers":{"200":{"object":{"token":"string","source":"string","bots":{"list":{"object":{"key":"string","name":"string","existingBot?":"string","items":{"list":{"object":{"id":"string","kind":"string","name":"string","state":"string","reason":"string"}}}}}}}}}}),
        json!({"route":"POST kuvo/bot-import/apply","feature":"bots.import","body":{"object":{"token":"string","bots":{"list":{"object":{"key":"string","decision":"string","allow?":{"list":"string"}}}}}},"answers":{"200":{"object":{"bots":{"list":{"object":{"key":"string","name":"string","state":"string","botId?":"string","reason?":"string"}}}}}}}),
    ] {
        answers.routes.push(serde_json::from_value::<Route>(route)?);
    }
    Ok(())
}
