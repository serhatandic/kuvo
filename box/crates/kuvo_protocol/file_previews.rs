//! The Rust box's previews for a composer's attachment tiles, not part of the frozen TS export.

use super::shape::Shape;
use super::{Answers, Route};
use std::error::Error;

/// GET kuvo/file/info?uri=…&preview=1&taken=<name>…: for a file that's there, today's fields
/// with `kind` also code, markdown, sheet or archive, the words under the tile's name
/// (`kindLabel`), a PDF's `pages`, a `preview` (`picture`: the kuvo/file/preview address where
/// one can be had; `lines`: the first 8 lines of text, each cut at 80 characters; `language`:
/// code's language id; `cells`: a sheet's first 4 rows by 4 columns) and the name the message's
/// words call it by (`reference`: its name, or `stem (2).ext` where `taken` has it). Without
/// preview=1, and for a missing file, the answer is today's.
/// GET kuvo/file/preview?uri=…&w=176&h=120: the tile's picture, on a Mac a PNG of exactly w by h
/// (16 to 1024; scaled to cover, then cropped), elsewhere a common picture as it is;
/// 400 for another size, 404 for a missing file, 415 where there's no picture to be had.
pub(super) fn extend(answers: &mut Answers) -> Result<(), Box<dyn Error>> {
    let mismatch = || "The exported kuvo/file/info shape has changed";
    let missing = serde_json::json!({"object": {
        "exists": {"literal": false}, "name": "string",
        "size": "null", "kind": "null", "mime": "null"
    }});
    let kinds = |names: &[&str]| {
        serde_json::json!({"oneOf": names.iter()
            .map(|name| serde_json::json!({"literal": name})).collect::<Vec<_>>()})
    };
    let today: Shape = serde_json::from_value(serde_json::json!({"oneOf": [
        {"label":"Object", "shape":{"object": {
            "exists": {"literal": true}, "name": "string", "size": "number",
            "kind": kinds(&["picture", "pdf", "text", "other"]), "mime": "string"
        }}},
        {"label":"Object2","shape":missing}
    ]}))?;
    let widened: Shape = serde_json::from_value(serde_json::json!({"oneOf": [
        {"label":"Object", "shape":{"object": {
            "exists": {"literal": true}, "name": "string", "size": "number",
            "kind": kinds(&["picture", "pdf", "text", "code", "markdown", "sheet", "archive", "other"]),
            "mime": "string",
            "sizeWords?": "string",
            "kindLabel?": "string",
            "pages?": "number",
            "preview?": {"object": {
                "picture?": "string",
                "lines?": {"list": "string"},
                "language?": "string",
                "cells?": {"list": {"list": "string"}}
            }},
            "reference?": "string"
        }}},
        {"label":"Object2","shape":missing}
    ]}))?;
    let info = answers
        .routes
        .iter_mut()
        .find(|route| route.route == "GET kuvo/file/info")
        .ok_or_else(mismatch)?;
    if info.answers.get(&200) != Some(&today) {
        return Err(mismatch().into());
    }
    info.answers.insert(200, widened);

    let message = serde_json::json!({"object": {"message": "string"}});
    answers
        .routes
        .push(serde_json::from_value::<Route>(serde_json::json!({
            "route": "GET kuvo/file/preview",
            "feature": "file.preview",
            "answers": {
                "200": "bytes",
                "400": message,
                "403": message,
                "404": {"object": {"message": "string", "reason?": {"literal": "fileNotFound"}}},
                "415": message
            }
        }))?);
    Ok(())
}
