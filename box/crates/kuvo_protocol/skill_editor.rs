//! Skill editor's Rust-only contract.
use super::{Answers, Route};
use serde_json::json;
use std::error::Error;

pub(super) fn extend(answers: &mut Answers) -> Result<(), Box<dyn Error>> {
    let file = json!({"object":{"path":"string","size":"number","text?":"string"}});
    let editor = json!({"object":{
        "name":"string","description":"string","instructions":"string","files":{"list":file},
        "revision?":"string","version":"string","held":"bool","ready":"bool",
        "runId?":"string","model?":{"map":"any"},"draftState":"string","draftAgent?":"string","draftWords?":"string","canUndo":"bool",
        "words":{"map":"string"},"limits":{"object":{"bytes":"number","files":"number"}}
    }});
    let name = json!({"object":{"valid":"bool","available":"bool","words":"string",
        "takenOn":{"list":"string"},"unchecked":{"list":"string"}}});
    let body = json!({"object":{"action":"string","runId?":"string","skill?":"string","version":"string",
        "name?":"string","description?":"string","instructions?":"string","path?":"string",
        "to?":"string","text?":"string","data?":"string","agent?":"string","model?":{"map":"any"},"request?":"string"}});
    for (route, shape, input) in [
        ("GET kuvo/marketplace/skill-editor", editor.clone(), None),
        ("POST kuvo/marketplace/skill-editor", editor, Some(body)),
        ("GET kuvo/marketplace/skill-name", name, None),
    ] {
        let mut contract =
            json!({"route":route,"feature":"marketplace.skills.editor","answers":{"200":shape}});
        if let Some(input) = input {
            contract["body"] = input;
        }
        answers
            .routes
            .push(serde_json::from_value::<Route>(contract)?);
    }
    Ok(())
}
