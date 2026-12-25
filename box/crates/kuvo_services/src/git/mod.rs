//! Git, Changes, worktrees and projects.

mod actions;
mod branches;
mod changes;
pub(crate) use changes::root_commit;
mod follow;
mod list;
pub(crate) mod projects;
mod pulls;
mod put_away;
mod session_branch;
pub use session_branch::{SessionBranch, SessionGit, session_branch};
mod removal;
pub use removal::Removal;
pub mod remote;
mod routes;
pub mod safe;
mod trees;
mod where_trees;
pub(crate) mod worktrees;
pub(crate) use worktrees::auto::{Stands, almost_full};
pub use worktrees::{Git as WorktreeGit, Owner as Worktrees, first_commit};

use std::path::PathBuf;

use http::StatusCode;
use kuvo_protocol::routes::{get_kuvo_projects, put_kuvo_projects};
use kuvo_protocol::version::{FormatRefusalCode, UnsupportedFormatVersion};
use kuvo_server::{Access, Refusal, Registry, RouteReply};
use serde_json::{Value, json};

pub use projects::{
    ChangeFailed, ProjectNames, Tidied, Unsupported, change_projects, give_ids, id_of, move_to, read_projects_for_edit, read_projects, tidy_once,
};
use trees::LinkedTrees;

/// The features these routes answer whole (`projects` waits on its changes and events).
pub const FEATURES: &[&str] = &[
    "git.branches",
    "git.branches.pullRequest",
    "git.branches.worktree",
    "git.changes.binary",
    "git.changes.path",
    "git.files",
    "git.files.does",
    "git.merge",
    "git.pull-request",
    "git.pull-request.draft",
    "git.push",
    "git.status",
    "projects.remote",
    "projects.remove",
    removal::FEATURE,
    "worktrees",
    "worktrees.events",
    "worktrees.where",
];

pub fn register(
    registry: &mut Registry,
    box_home: PathBuf,
    engine: kuvo_engine::Engine,
    account: PathBuf,
    peers: kuvo_peers::setup_lists::Reader,
    calls: kuvo_peers::memory_read::Handle,
    worktrees: Worktrees,
) -> Removal {
    worktrees::register(registry, worktrees, &account);
    let preview_home = box_home.clone();
    let preview_engine = engine.clone();
    let previews = where_trees::Cache::default();
    let preview_account = account.clone();
    registry.register::<kuvo_protocol::routes::get_kuvo_worktrees_where::Spec, _, _>(
        Access::Any,
        move |call| {
            let (engine, home, account) = (
                preview_engine.clone(),
                preview_home.clone(),
                preview_account.clone(),
            );
            let previews = previews.clone();
            async move {
                let query = call
                    .request
                    .path
                    .split_once('?')
                    .map_or("", |(_, query)| query);
                let directory = form_urlencoded::parse(query.as_bytes())
                    .find(|(key, _)| key == "directory")
                    .map(|(_, value)| value.into_owned())
                    .filter(|s| !s.is_empty());
                let preview = previews
                    .preview(&engine, &home, &account, directory)
                    .await?;
                Ok(RouteReply::json_as_kept::<200>(
                    serde_json::to_value(preview).expect("serializable preview"),
                ))
            }
        },
    );
    let home = box_home.clone();
    registry.register::<put_kuvo_projects::Spec, _, _>(Access::Any, move |call| {
        let home = home.clone();
        async move {
            let folder = form_urlencoded::parse(
                call.request
                    .path
                    .split_once('?')
                    .map_or("", |(_, query)| query)
                    .as_bytes(),
            )
            .find(|(key, _)| key == "directory")
            .map(|(_, value)| value.into_owned())
            .filter(|folder| projects::absolute(folder))
            .ok_or_else(|| {
                Refusal::new(StatusCode::BAD_REQUEST, "Say which folder (directory).")
            })?;
            let body = serde_json::from_slice::<Value>(&call.request.body).unwrap_or_default();
            let body = if body.is_null() { json!({}) } else { body };
            let given = body
                .as_object()
                .ok_or_else(|| Refusal::new(StatusCode::BAD_REQUEST, "That isn’t a project."))?;
            let project = projects::put(&home, &folder, given).map_err(|error| match error {
                ChangeFailed::Unsupported(error) => unsupported(error),
                ChangeFailed::Busy => Refusal::new(StatusCode::SERVICE_UNAVAILABLE, "The project list is being changed. Try again in a moment."),
                other => Refusal::new(StatusCode::INTERNAL_SERVER_ERROR, other.to_string()),
            })?;
            Ok(RouteReply::json_as_kept::<200>(json!({"project": project})))
        }
    });
    routes::register(registry, box_home.clone(), engine.folders());
    let linked = LinkedTrees::default();
    let removal = Removal::new(box_home.clone(), account, engine, linked.clone(), peers, calls);
    removal.register(registry);
    registry.register::<get_kuvo_projects::Spec, _, _>(Access::Any, move |_| {
        let (box_home, linked) = (box_home.clone(), linked.clone());
        async move {
            let listed = projects::listed(&box_home, &linked).map_err(unsupported)?;
            // (Each project as it's kept: fields the route doesn't name are answered too, as TS does.)
            Ok(RouteReply::<get_kuvo_projects::Spec>::json_as_kept::<200>(
                listed,
            ))
        }
    });
    removal
}

/// A record we cannot read: preserve the newer-format refusal, and report a damaged file as a read error.
fn unsupported(error: projects::Unsupported) -> Refusal {
    if !matches!(error, kuvo_store::format::Error::Unsupported { .. }) {
        return Refusal::new(StatusCode::INTERNAL_SERVER_ERROR, error.to_string());
    }
    Refusal::unsupported_record(UnsupportedFormatVersion {
        code: FormatRefusalCode::UnsupportedFormatVersion,
        message: error.to_string(),
    })
}
