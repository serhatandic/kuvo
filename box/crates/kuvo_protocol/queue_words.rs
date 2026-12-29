//! The Work Queue's words and count from the box (#5622), so a client draws them as given: an
//! item's history in words with its comments (`activity`) and its page's main button (`finish`),
//! the words a list says when it lists nothing (`empty`), who its Owner filter lists
//! (`ownerFilters`), and its count of what's new (`counts.badge`),
//! cleared by `POST kuvo/work-queue/seen` when the Work Queue is opened. Older clients ignore them.

use super::{Answers, Route, shape};
use shape::{Compound, Shape};
use std::error::Error;

fn object(shape: &mut Shape) -> Option<&mut Vec<shape::Field>> {
    match shape {
        Shape::Compound(Compound::Object(fields)) => Some(fields.0.to_mut()),
        _ => None,
    }
}

fn field(name: &'static str, shape: &str) -> Result<shape::Field, Box<dyn Error>> {
    Ok(shape::Field { name: name.into(), optional: true, shape: serde_json::from_str(shape)? })
}

pub(super) fn extend(answers: &mut Answers) -> Result<(), Box<dyn Error>> {
    let changed = |name: &str| format!("The {name} answer's shape has changed");
    // An item whole: its history in words, and the status its main button closes it in.
    let name = "GET kuvo/work-queue/items/:item";
    let answer = answers.routes.iter_mut().find(|route| route.route == name).and_then(|route| route.answers.get_mut(&200)).ok_or_else(|| changed(name))?;
    let item = object(answer).and_then(|fields| fields.iter_mut().find(|field| field.name == "item")).ok_or_else(|| changed(name))?;
    let fields = item.shape.owned_mut().and_then(object).ok_or_else(|| changed(name))?;
    fields.push(field("activity", r#"{"list":{"object":{"at":"number","words?":"string","note?":"string","replies?":{"list":"string"}}}}"#)?);
    fields.push(field("finish", r#"{"object":{"status":"string","title":"string"}}"#)?);
    // A view, read or followed: its empty words, and what's new with its counts.
    for name in ["GET kuvo/work-queue", "GET kuvo/work-queue/events"] {
        let answer = answers.routes.iter_mut().find(|route| route.route == name).and_then(|route| route.answers.get_mut(&200)).ok_or_else(|| changed(name))?;
        let fields = object(answer).ok_or_else(|| changed(name))?;
        fields.push(field("empty", r#""string""#)?);
        // Who the Owner filter lists, each once (never a session): `owners=` takes their ids.
        fields.push(field("ownerFilters", r#"{"list":{"object":{"kind":{"oneOf":[{"literal":"you"},{"literal":"bot"},{"literal":"agent"}]},"id":"string","name":"string"}}}"#)?);
        let counts = fields.iter_mut().find(|field| field.name == "counts").ok_or_else(|| changed(name))?;
        counts.shape.owned_mut().and_then(object).ok_or_else(|| changed(name))?.push(field("badge", r#""number""#)?);
    }
    answers.routes.push(serde_json::from_value::<Route>(serde_json::json!({
        "route": "POST kuvo/work-queue/start-empty",
        "feature": "work-queue.start-empty",
        "body": {"object":{"confirm":"bool"}},
        "answers": {
            "200": {"object":{"started":"bool"}},
            "403": {"object":{"message":"string"}},
            "409": {"object":{"message":"string"}},
            "500": {"object":{"message":"string"}},
            "503": {"object":{"message":"string"}}
        }
    }))?);
    answers.routes.push(serde_json::from_value::<Route>(serde_json::json!({
        "route": "POST kuvo/work-queue/seen",
        "feature": "work-queue.badge",
        "answers": {
            "200": {"object": {"badge": "number"}},
            "403": {"object": {"message": "string"}},
            "503": {"object": {"message": "string"}}
        }
    }))?);
    Ok(())
}
