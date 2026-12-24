//! The bots and group chats pinned on top of the sidebar: said with the bots, changed one at a time.
use super::{Answers, Route, reply_fields::add};
use serde_json::json;
use std::error::Error;

pub(super) fn extend(answers: &mut Answers) -> Result<(), Box<dyn Error>> {
    let pins = json!({"object":{"order":{"list":"string"},"most":"number",
        "waiting?":{"object":{"computer":"string","updates":"bool"}}}});
    let message = json!({"object":{"message":"string"}});
    for name in ["GET kuvo/bots", "GET kuvo/bots/events"] {
        let route = answers.routes.iter_mut().find(|route| route.route == name).ok_or("The exported bots route has changed")?;
        let said = route.answers.get_mut(&200).ok_or("The exported bots shape has changed")?;
        add(said, &[], "pins", &pins.to_string())?;
        add(said, &[], "order", r#"{"list":"string"}"#)?;
    }
    for contract in [
        json!({"route":"PUT kuvo/pins/:id","feature":"bots.pins","body":{"object":{"before?":{"oneOf":["string","null"]}}},
            "answers":{"200":pins,"404":message,"409":message,"503":message}}),
        json!({"route":"DELETE kuvo/pins/:id","feature":"bots.pins","answers":{"200":pins,"404":message,"503":message}}),
    ] {
        answers.routes.push(serde_json::from_value::<Route>(contract)?);
    }
    Ok(())
}
