//! The Rust box's Remove Project preview, not part of the frozen TS export.

use super::{Answers, Route};
use std::error::Error;

/// GET kuvo/projects/remove?directory=<project>: read-only, names the computer and full folder.
/// The default confirmation keeps all files; the optional explicit deleteFolder value is the
/// checked source directory. A refused choice is omitted with the computer selector; legacy
/// local clients receive can=false. The confirm body explains why. Both routes accept
/// computer=<member key> (or "here") to ask the owning computer immediately.
/// Clients must first check projects.remove.remote on the receiving computer; older
/// computers ignore the selector, so never send them a remote project removal.
/// No removal is queued. The owner names itself in the answer.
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
                    "computer?": "string",
                    "confirm": {"object": {
                        "title": "string", "body": "string", "button": "string"
                    }},
                    "deleteFolder?": {"object": {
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
    let route = answers
        .routes
        .iter_mut()
        .find(|route| route.route == "DELETE kuvo/projects")
        .ok_or("Missing project removal route")?;
    route.answers.insert(
        200,
        serde_json::from_value(serde_json::json!({"object":{
            "archived":"number","sessions":{"list":"string"},"computer?":"string"
        }}))?,
    );
    Ok(())
}
