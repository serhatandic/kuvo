//! The files a message carries, as its box says them (#5557), not part of the frozen TS export.
//!
//! Every message waiting in a conversation's line (`items[]` of its queue and delivery routes,
//! here and through another computer) says `attachments`: each file it carries, in the order its
//! name stands in its words, with its `name` (never the folder it's kept in), `kind` and the words
//! under its name (`kindLabel`, told by its name and the type it was sent with, as a tile says them
//! before `kuvo/file/info?preview=1` answers), its `size` where it can be told, where it is (`file`:
//! which of the message's files; `path`: on the message's computer) and where its `[name]` stands
//! (`written`, UTF-8 byte offsets, brackets included) in the message's parts' `words`: those it
//! keeps, else those read from its text (`kuvo/messages/parts`). For a waiting message these are
//! the message's words, not the item's shown `words`.
//! Each says `uri` (#5597): the address a client opens it by, on a computer's disk (`file://`), by
//! the same rule as a waiting message's `attached`: its own `file://` address as it was sent (not
//! looked at), or its path's where that's in the box's attachments folder and there (never one a
//! `..` takes out of it). Null for one carried inline (its `file` is the message's file whose own
//! bytes it is: a `data:` address, or `data` with its `mime`), and for a path the box doesn't keep
//! (gone, or never its own): a client says it can't bring that one back. A row whose files say no
//! `uri` is from an older box, read as before.
//! A user row of `GET kuvo/agents/api/session/:id/message` (the box's place and the engine's, and
//! its `session.inbox.delivered` event's `message`) says the same `attachments`. The box decides
//! which `[name]` is a file; a client draws what it says, and reads a message without
//! `attachments` (from an older box) as it did before.

use super::shape::{Child, Compound, Field, Shape};
use super::Answers;
use std::error::Error;

pub(super) fn extend(answers: &mut Answers) -> Result<(), Box<dyn Error>> {
    let kinds: Vec<serde_json::Value> = ["picture", "pdf", "text", "code", "markdown", "sheet", "archive", "other"]
        .iter()
        .map(|kind| serde_json::json!({ "literal": kind }))
        .collect();
    let attachments: Shape = serde_json::from_value(serde_json::json!({"list": {"object": {
        "name": "string",
        "kind": { "oneOf": kinds },
        "kindLabel": "string",
        "size?": "number",
        "file?": "number",
        "path?": "string",
        "uri?": {"oneOf": ["string", "null"]},
        "written?": {"object": {"start": "number", "end": "number"}}
    }}}))?;
    let mut added = 0;
    for route in &mut answers.routes {
        for answer in route.answers.values_mut() {
            added += add(answer, &attachments);
        }
    }
    if added == 0 {
        return Err("The exported queue item shape has changed".into());
    }
    Ok(())
}

/// Adds `attachments?` to each waiting message's shape under `shape` (an object with `attached?`,
/// `on` and `delivery`): how many it added.
fn add(shape: &mut Shape, attachments: &Shape) -> usize {
    let Shape::Compound(compound) = shape else { return 0 };
    match compound {
        Compound::Object(fields) => {
            let fields = fields.0.to_mut();
            let mut added: usize = fields.iter_mut().filter_map(|field| field.shape.owned_mut()).map(|child| add(child, attachments)).sum();
            let has = |name: &str| fields.iter().any(|field| field.name == name);
            if has("attached") && has("on") && has("delivery") && !has("attachments") {
                fields.push(Field { name: "attachments".into(), optional: true, shape: Child::Owned(Box::new(attachments.clone())) });
                added += 1;
            }
            added
        }
        Compound::List(child) | Compound::Map(child) => child.owned_mut().map_or(0, |child| add(child, attachments)),
        Compound::OneOf(children) => children.to_mut().iter_mut().filter_map(Child::owned_mut).map(|child| add(child, attachments)).sum(),
        Compound::Literal(_) => 0,
    }
}
