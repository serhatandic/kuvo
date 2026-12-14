//! Where another computer clones a project from, beside it in the box's project list.

use super::Answers;
use std::error::Error;

/// GET kuvo/projects: each project may carry `remote`, the address its `origin` fetches from, so
/// that another computer clones it there (`POST kuvo/projects/new` with `clone`). Only an https or
/// ssh address git clones without asking anything, and an https one never carries a user name or
/// token. Missing for a folder that isn't a repository of its own, has no origin, or whose origin
/// is a path on this computer.
pub(super) fn extend(answers: &mut Answers) -> Result<(), Box<dyn Error>> {
    let route = answers
        .routes
        .iter_mut()
        .find(|route| route.route == "GET kuvo/projects")
        .ok_or("Missing the projects route")?;
    let mut shape = serde_json::to_value(&route.answers[&200])?;
    let project = shape
        .pointer_mut("/object/projects/list/object")
        .and_then(serde_json::Value::as_object_mut)
        .ok_or("Missing the listed project's shape")?;
    project.insert("remote?".into(), "string".into());
    route.answers.insert(200, serde_json::from_value(shape)?);
    Ok(())
}
