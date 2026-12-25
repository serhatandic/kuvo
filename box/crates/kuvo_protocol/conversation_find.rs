//! Finding words in a conversation and reading a page round one of its messages, on its page route
//! (`GET kuvo/agents/api/session/:id/message`), not part of the frozen TS export.

use super::Answers;
use serde_json::{Value, json};
use std::error::Error;

/// `?cursor=find&find=<words>` answers no rows but where the words are (`found`): how often
/// (`matches`), in how many messages, and up to 500 of those, newest first, each with its count,
/// from the `from`th on (`newer`: the matches in those before). `by`: who looks, whose next words
/// stop these. A box from before answers an empty page without `found`.
///
/// `?cursor=desc:<id>&around=<id>` answers the page `limit` long with that message in the middle,
/// newest first, `cursor.later` the way on from its newest row, where there's more. A box from
/// before answers the rows before it.
pub(super) fn extend(answers: &mut Answers) -> Result<(), Box<dyn Error>> {
    let route = answers
        .routes
        .iter_mut()
        .find(|route| route.route == "GET kuvo/agents/api/session/:id/message")
        .ok_or("Missing the session page route")?;
    let mut shape = serde_json::to_value(&route.answers[&200])?;
    let place = json!({"object": {"id": "string", "count": "number"}});
    fields(&mut shape, "/object")?.insert("found?".into(), json!({"object": {
        "matches": "number", "messages": "number", "from": "number", "newer": "number", "places": {"list": place}
    }}));
    fields(&mut shape, "/object/cursor/object")?.insert("later?".into(), json!("string"));
    route.answers.insert(200, serde_json::from_value(shape)?);
    Ok(())
}

fn fields<'a>(shape: &'a mut Value, at: &str) -> Result<&'a mut serde_json::Map<String, Value>, &'static str> {
    shape.pointer_mut(at).and_then(Value::as_object_mut).ok_or("Missing the session page's shape")
}
