//! Rust-only bot import routes. See docs/architecture/bot-import.md.
use super::{Answers, Route};
use serde_json::json;
use std::error::Error;
pub(super) fn extend(answers: &mut Answers) -> Result<(), Box<dyn Error>> {
    let item = json!({"object":{"id":"string","kind":"string","name":"string","state":"string","reason":"string","detail?":"string","have?":"bool"}});
    let bot = json!({"object":{"key":"string","name":"string","existingBot?":"string","badge?":"string","state?":"string","status?":"string","selected?":"bool","chips?":{"list":"string"},"note?":"string","items":{"list":item}}});
    let group = json!({"object":{"source":{"oneOf":["string","null"]},"name":"string","title":"string","history?":"string","problem?":"string","bots":{"list":bot}}});
    let need = json!({"object":{"kind":"string","name":"string","title":"string","action":"string","state":"string","id?":"string","line?":"string","bots?":{"list":"string"}}});
    for route in [
        json!({"route":"GET kuvo/bot-import/sources","feature":"bots.import","answers":{"200":{"object":{"sources":{"list":{"object":{"source":"string","name":"string","path":"string"}}}}}}}),
        json!({"route":"POST kuvo/bot-import/preview","feature":"bots.import","body":{"object":{"source?":"string","path?":"string","sources?":{"list":{"object":{"source":"string","path?":"string"}}}}},"answers":{"200":{"object":{"token":"string","source?":"string","sourceName?":"string","groups?":{"list":group},"bots":{"list":bot}}}}}),
        json!({"route":"POST kuvo/bot-import/apply","feature":"bots.import","body":{"object":{"token":"string","bots":{"list":{"object":{"key":"string","decision":"string","allow?":{"list":"string"}}}}}},"answers":{"200":{"object":{"bots":{"list":{"object":{"key":"string","name":"string","state":"string","botId?":"string","reason?":"string"}}}}}}}),
        json!({"route":"GET kuvo/bot-import/reminders","feature":"bots.import.reminders","answers":{"200":{"object":{"reminders":{"list":{"object":{"bot":"string","title":"string","items":{"list":need}}}}}}}}),
        json!({"route":"POST kuvo/bot-import/reminders/dismiss","feature":"bots.import.reminders","body":{"object":{"bot":"string"}},"answers":{"200":{"object":{"ok":"bool"}}}}),
        json!({"route":"GET kuvo/bot-import/todo","feature":"bots.import.todo","answers":{"200":{"object":{"items":{"list":need},"said?":"string"}}}}),
    ] {
        answers.routes.push(serde_json::from_value::<Route>(route)?);
    }
    Ok(())
}
