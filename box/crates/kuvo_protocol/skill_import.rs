//! Importing skills from another coding agent's own folders: scan this computer's installed agents,
//! then copy the chosen ones into Kuvo's skills.

use super::{Answers, Route};
use serde_json::json;
use std::error::Error;

pub(super) fn extend(answers: &mut Answers) -> Result<(), Box<dyn Error>> {
    let state = json!({"oneOf":[
        {"literal":"linked"},{"literal":"tooLarge"},{"literal":"containsLink"},{"literal":"unreadable"}
    ]});
    let skill = json!({"object":{
        "id":"string","name":"string","description":"string","synced":"bool",
        "clash":"bool","alternative?":"string","title?":"string","alternativeTitle?":"string"
    }});
    let blocked = json!({"object":{"name":"string","state":state,"reason?":"string","title?":"string"}});
    let agent = json!({"object":{
        "id":"string","title":"string","skills":{"list":skill},"blocked?":{"list":blocked}
    }});
    let scan = json!({"object":{"agents":{"list":agent}}});
    let pick = json!({"object":{"agent":"string","skill":"string","choice?":"string"}});
    let copied = json!({"object":{"agent":"string","source":"string","name":"string","from":"string","title?":"string"}});
    let skipped = json!({"object":{"agent":"string","source":"string","name":"string"}});
    let failed = json!({"object":{"agent":"string","source":"string","name":"string","reason":"string","title?":"string"}});
    let result = json!({"object":{
        "copied":{"list":copied},"skipped":{"list":skipped},"failed":{"list":failed},"notTried?":{"list":skipped},"problems":{"list":"string"}
    }});
    answers.routes.push(serde_json::from_value::<Route>(json!({
        "route":"GET kuvo/marketplace/skill-import",
        "feature":"marketplace.skills.import",
        "answers":{"200":scan}
    }))?);
    answers.routes.push(serde_json::from_value::<Route>(json!({
        "route":"POST kuvo/marketplace/skill-import",
        "feature":"marketplace.skills.import",
        "body":{"object":{"picks":{"list":pick}}},
        "answers":{"200":result}
    }))?);
    Ok(())
}
