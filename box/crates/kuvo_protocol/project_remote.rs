//! Where another computer clones a project from, beside it in the box's project list.

use super::Answers;
use serde_json::json;
use std::error::Error;

/// GET kuvo/projects: each project may carry `remote`, the address its `origin` fetches from, so
/// that another computer clones it there (`POST kuvo/projects/new` with `clone`). Only an https or
/// ssh address git clones without asking anything, and an https one never carries a user name or
/// token. Missing for a folder that isn't a repository of its own, has no origin, or whose origin
/// is a path on this computer.
///
/// Each may carry `copyEnv` (whether its `.env`-style files git ignores go with it to another
/// computer: missing until the person says; set by PUT kuvo/projects) and `placedFrom` (the
/// computer and folder it was put here from, and its `id` there).
///
/// `id` is the project's own, which stays when its folder moves; each computer's copy has its own.
/// Missing for one just made, until the list is next read, and from a computer that doesn't give
/// projects one yet.
pub(super) fn extend(answers: &mut Answers) -> Result<(), Box<dyn Error>> {
    for (name, pointer) in [
        ("GET kuvo/projects", "/object/projects/list/object"),
        ("GET kuvo/projects/events", "/object/projects/list/object"),
        ("PUT kuvo/projects", "/object/project/object"),
    ] {
        let route = answers
            .routes
            .iter_mut()
            .find(|route| route.route == name)
            .ok_or("Missing a projects route")?;
        let mut shape = serde_json::to_value(&route.answers[&200])?;
        let project = shape
            .pointer_mut(pointer)
            .and_then(serde_json::Value::as_object_mut)
            .ok_or("Missing the listed project's shape")?;
        if name == "GET kuvo/projects" {
            project.insert("remote?".into(), "string".into());
        }
        project.insert("copyEnv?".into(), "bool".into());
        project.insert("id?".into(), "string".into());
        project.insert("placedFrom?".into(), json!({"object": {"computer": "string", "directory": "string", "id?": "string"}}));
        route.answers.insert(200, serde_json::from_value(shape)?);
    }
    Ok(())
}
