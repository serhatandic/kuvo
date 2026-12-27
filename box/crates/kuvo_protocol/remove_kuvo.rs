//! Remove Kuvo from a computer (#5111): its sheet, described by the box being removed, and the
//! removal it carries out. Not part of the frozen TS export.

use super::{Answers, Route, shape::{Child, Compound, Field, Fields, Shape}};
use std::error::Error;

/// An optional field, as the schema writes it.
pub(super) fn field(name: &str, shape: serde_json::Value) -> Result<Field, Box<dyn Error>> {
    let fields: Fields = serde_json::from_value(serde_json::json!({ format!("{name}?"): shape }))?;
    Ok(fields.0[0].clone())
}

/// Adds `extra` to every object in `shape` that has an optional field `beside`; how many.
pub(super) fn add_beside(shape: &mut Shape, beside: &str, extra: &Field) -> usize {
    let Shape::Compound(compound) = shape else { return 0 };
    let mut found = 0;
    let deeper = |child: &mut Child| child.owned_mut().map_or(0, |shape| add_beside(shape, beside, extra));
    match compound {
        Compound::Object(Fields(fields)) => {
            let fields = fields.to_mut();
            if fields.iter().any(|field| field.name == beside) && !fields.iter().any(|field| field.name == extra.name) {
                fields.push(extra.clone());
                found += 1;
            }
            for field in fields.iter_mut() {
                found += deeper(&mut field.shape);
            }
        }
        Compound::List(child) | Compound::Map(child) => found += deeper(child),
        Compound::OneOf(children) => {
            for child in children.to_mut().iter_mut() {
                found += deeper(child);
            }
        }
        Compound::Literal(_) => {}
    }
    found
}

/// GET kuvo/removal: what removing Kuvo from this computer does, for its sheet. `computer` names
/// it; `line` is the sheet's one calming line, `mainMoves` (the main computer) who takes its role
/// first. `choices` are Keep Data (`keep`) and All Data (`all`), the first one picked; a choice
/// with `why` can't be done here. All Data says its `size`; neither touches the coding agents'
/// programs or their own sign-ins. `uncommitted` lists Kuvo's worktrees here with
/// work that isn't committed (each `line` as drawn, `path` to open or copy), and `discard` is the
/// box's words for the box a client asks to have ticked before All Data. `done` says what's left
/// once each choice is done. `trash` (asked on that Mac itself, where its app goes to the Trash as the
/// last step): what's said instead once `kuvo-box removal-ended` says that it has.
/// `why`: Kuvo can't be removed from here at all. `state`: a removal is under way; `problem`: why the last
/// one stopped.
///
/// POST kuvo/removal {"choice","discard?"}: All Data with uncommitted work needs `discard`, the
/// number of those worktrees. The box leaves your setup first (the main computer hands its role
/// over), then a worker outside it stops Kuvo here, removes its startup entries and the sign-ins
/// it keeps for itself, and keeps or erases its folder. The answer comes before that, `removing`; the
/// computer then stops answering.
pub(super) fn extend(answers: &mut Answers) -> Result<(), Box<dyn Error>> {
    // A settings row's action may open a sheet of the client's (`sheet`: `remove-kuvo`, on a
    // computer's Advanced tab), wherever an action may copy text; and a computer that's away is
    // offered only Unlink Now, in its lister's words (`removal.away`, beside `handOver`; `files`: how many files they say
    // would be lost, sent back with the removal so the person isn't asked twice). Changed
    // in place, so the schema's union labels stay.
    let sheet: Field = field("sheet", serde_json::json!("string"))?;
    let away: Field = field("away", serde_json::json!({"object": {
        "title": "string", "line": "string", "note": "string", "button": "string",
        "files?": "number"
    }}))?;
    let (mut sheets, mut aways) = (0, 0);
    for route in &mut answers.routes {
        for shape in route.answers.values_mut() {
            if route.route.contains("kuvo/settings") {
                sheets += add_beside(shape, "copies", &sheet);
            }
            if route.route.contains("kuvo/computers") {
                aways += add_beside(shape, "handOver", &away);
            }
        }
    }
    if sheets == 0 || aways == 0 {
        return Err("The settings action or computer removal shape has changed".into());
    }
    let choice = serde_json::json!({"oneOf": [{"literal": "keep"}, {"literal": "all"}]});
    let words = serde_json::json!({"object": {"title": "string", "line": "string"}});
    answers.routes.push(serde_json::from_value::<Route>(serde_json::json!({
        "route": "GET kuvo/removal",
        "feature": "remove-kuvo",
        "answers": {
            "200": {"object": {
                "computer": "string",
                "title": "string",
                "line": "string",
                "mainMoves?": "string",
                "choices": {"list": {"object": {
                    "id": choice, "title": "string", "line": "string",
                    "size?": "string", "why?": "string"
                }}},
                "uncommitted": {"list": {"object": {
                    "project": "string", "worktree": "string", "files": "number",
                    "path": "string", "line": "string"
                }}},
                "discard?": "string",
                "button": "string",
                "done": {"object": {"keep": words, "all": words}},
                "trash?": {"object": {"keep": "string", "all": "string"}},
                "state?": {"literal": "removing"},
                "problem?": "string",
                "why?": "string"
            }}
        }
    }))?);
    answers.routes.push(serde_json::from_value::<Route>(serde_json::json!({
        "route": "POST kuvo/removal",
        "feature": "remove-kuvo",
        "body": {"object": {"choice": choice, "discard?": "number"}},
        "answers": {
            "202": {"object": {"state": {"literal": "removing"}, "title": "string", "line": "string"}},
            "400": {"object": {"message": "string"}},
            "409": {"object": {"message": "string"}}
        }
    }))?);
    Ok(())
}
