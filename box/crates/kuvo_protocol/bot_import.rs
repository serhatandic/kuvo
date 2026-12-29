//! Rust-only bot import routes. See docs/architecture/bot-import.md.
use super::{Answers, Route};
use serde_json::json;
use std::error::Error;
pub(super) fn extend(answers: &mut Answers) -> Result<(), Box<dyn Error>> {
    let look = json!({"object":{"color":"string","shape":"string","face":"string","material?":"string","paint?":"string"}});
    let item = json!({"object":{"id":"string","kind":"string","name":"string","state":"string","reason":"string","detail?":"string","have?":"bool"}});
    let bot = json!({"object":{"key":"string","name":"string","look?":look,"existingBot?":"string","badge?":"string","state?":"string","status?":"string","selected?":"bool","chips?":{"list":"string"},"note?":"string","items":{"list":item}}});
    let group = json!({"object":{"source":{"oneOf":["string","null"]},"name":"string","title":"string","chooseTitle?":"string","history?":"string","chooseHistory?":"string","problem?":"string","bots":{"list":bot}}});
    let folded_bot = json!({"object":{"key":"string","name":"string","look?":look,"sourceName":"string"}});
    let up_to_date = json!({"object":{"count":"number","label":"string","bots":{"list":folded_bot}}});
    let shared_bot = json!({"object":{"id?":"string","name":"string","look?":look}});
    let run_need = json!({"object":{"kind":"string","name":"string","label":"string","bots?":{"list":shared_bot}}});
    let run_bot = json!({"object":{"key":"string","name":"string","look?":look,"source?":"string","sourceName?":"string","decision":"string","state":"string","status?":"string","botId?":"string","session?":"string","reason?":"string","needs":{"list":run_need}}});
    let run_group = json!({"object":{"source?":"string","name":"string","bots":{"list":run_bot}}});
    let run = json!({"object":{"id":"string","state":"string","title":"string","subtitle":"string","firstRunSubtitle?":"string","firstRunNote?":"string","oneBot":"bool","groups":{"list":run_group},"bots":{"list":run_bot}}});
    let need = json!({"object":{"kind":"string","name":"string","title":"string","action":"string","label?":"string","state":"string","bots?":{"list":shared_bot}}});
    for route in [
        json!({"route":"GET kuvo/bot-import/sources","feature":"bots.import","answers":{"200":{"object":{"sources":{"list":{"object":{"source":"string","name":"string","path":"string"}}}}}}}),
        json!({"route":"POST kuvo/bot-import/preview","feature":"bots.import","body":{"object":{"source?":"string","path?":"string","sources?":{"list":{"object":{"source":"string","path?":"string"}}}}},"answers":{"200":{"object":{"token":"string","source?":"string","sourceName?":"string","groups?":{"list":group},"bots":{"list":bot},"upToDate?":up_to_date,"nothingNew?":"string"}}}}),
        json!({"route":"POST kuvo/bot-import/apply","feature":"bots.import","body":{"object":{"token":"string","firstRun?":"bool","bots":{"list":{"object":{"key":"string","decision":"string","allow?":{"list":"string"}}}}}},"answers":{"200":{"object":{"run":run,"bots":{"list":run_bot}}}}}),
        json!({"route":"GET kuvo/bot-import/run","feature":"bots.import","answers":{"200":{"object":{"run":{"oneOf":[run,"null"]}}}}}),
        json!({"route":"GET kuvo/bot-import/run/events","feature":"bots.import","answers":{"200":{"object":{"run":{"oneOf":[run,"null"]}}}}}),
        json!({"route":"POST kuvo/bot-import/run/retry","feature":"bots.import","body":{"object":{"key":"string"}},"answers":{"200":{"object":{"run":run}}}}),
        json!({"route":"POST kuvo/bot-import/run/done","feature":"bots.import","body":{"object":{}},"answers":{"200":{"object":{"ok":"bool"}}}}),
        json!({"route":"GET kuvo/bot-import/reminders","feature":"bots.import.reminders","answers":{"200":{"object":{"reminders":{"list":{"object":{"bot":"string","name?":"string","look?":look,"title":"string","items":{"list":need}}}}}}}}),
        json!({"route":"POST kuvo/bot-import/reminders/dismiss","feature":"bots.import.reminders","body":{"object":{"bot":"string"}},"answers":{"200":{"object":{"ok":"bool"}}}}),
    ] {
        answers.routes.push(serde_json::from_value::<Route>(route)?);
    }
    Ok(())
}
