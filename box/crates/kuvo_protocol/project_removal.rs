//! The Rust box's Remove Project preview, not part of the frozen TS export.

use super::{Answers, Route};
use std::error::Error;

/// GET kuvo/projects/remove?directory=<project>: read-only, names the computer and full folder.
/// The default confirmation keeps all files; the optional explicit deleteFolder value is the
/// checked source directory. A refused choice includes the reason the source cannot be trashed.
/// DELETE kuvo/projects?directory=<project>: optional "deleteFolder" must equal that directory
/// exactly; other folders never get deleted. Omit it to keep the files.
pub(super) fn extend(answers: &mut Answers) -> Result<(), Box<dyn Error>> {
    answers
        .routes
        .push(serde_json::from_value::<Route>(serde_json::json!({
            "route": "GET kuvo/projects/remove",
            "feature": "projects.remove",
            "answers": {
                "200": {"object": {
                    "confirm": {"object": {
                        "title": "string", "body": "string", "button": "string"
                    }},
                    "deleteFolder": {"object": {
                        "directory": "string",
                        "label": "string",
                        "body": "string",
                        "button": "string",
                        "can": "bool",
                        "message?": "string"
                    }}
                }}
            }
        }))?);
    Ok(())
}
