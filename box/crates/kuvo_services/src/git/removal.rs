//! Box-authored Remove Project confirmation and the explicitly selected source folder.
use std::{
    fs,
    path::{Path, PathBuf},
};

use http::StatusCode;
use kuvo_protocol::routes::{delete_kuvo_projects, get_kuvo_projects_remove};
use kuvo_server::{Access, Refusal, Registry, RouteReply};
use serde_json::{Map, Value, json};

use super::{projects, trees::LinkedTrees, unsupported};

/// Read the named directory from the route; names are exactly as the project list keeps them.
pub(super) fn directory(path: &str) -> Result<String, Refusal> {
    form_urlencoded::parse(path.split_once('?').map_or("", |(_, q)| q).as_bytes())
        .find(|(key, _)| key == "directory")
        .map(|(_, value)| value.into_owned())
        .filter(|folder| projects::absolute(folder))
        .ok_or_else(|| Refusal::new(StatusCode::BAD_REQUEST, "Say which folder (directory)."))
}

pub(super) fn selected<'a>(
    projects: &'a [Map<String, Value>],
    folder: &str,
) -> Option<&'a Map<String, Value>> {
    projects
        .iter()
        .find(|project| project["directory"] == folder)
}

fn other_folders(
    projects: &[Map<String, Value>],
    folder: &str,
    filed: &Map<String, Value>,
) -> Vec<String> {
    let belongs_here = |candidate: &str| {
        !projects.iter().any(|project| {
            project["directory"] == candidate
                && candidate != folder
                && project.get("removed") != Some(&Value::Bool(true))
        }) && filed.get(candidate).is_none_or(|owner| owner == folder)
    };
    let project = selected(projects, folder);
    project
        .and_then(|project| project.get("folders"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|folder| projects::absolute(folder) && belongs_here(folder))
        .map(str::to_owned)
        .collect()
}

/// The folder must be the active project as kept, a real directory (not a symlink),
/// not the user's or Kuvo's home or an ancestor, and not enclosing another active project.
fn source(
    home: &Path,
    account: &Path,
    projects: &[Map<String, Value>],
    folder: &str,
) -> Result<PathBuf, &'static str> {
    if !selected(projects, folder)
        .is_some_and(|project| project.get("removed") != Some(&Value::Bool(true)))
    {
        return Err("That project isn’t on this computer’s list.");
    }
    let path = Path::new(folder);
    if !fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir() && !meta.file_type().is_symlink())
    {
        return Err("Its source folder isn’t available as a directory on this computer.");
    }
    let resolved = path
        .canonicalize()
        .map_err(|_| "Its source folder can’t be opened.")?;
    let protected = [home, account]
        .into_iter()
        .map(|path| path.canonicalize().unwrap_or_else(|_| path.to_owned()));
    if resolved.parent().is_none()
        || protected
            .into_iter()
            .any(|path| path.starts_with(&resolved))
        || resolved.starts_with(home.canonicalize().unwrap_or_else(|_| home.to_owned()))
    {
        return Err(
            "That folder contains or belongs to Kuvo Code or your home folder, so it can’t be deleted.",
        );
    }
    for project in projects {
        if project["directory"] == folder || project.get("removed") == Some(&Value::Bool(true)) {
            continue;
        }
        let paths = project
            .get("directory")
            .and_then(Value::as_str)
            .into_iter()
            .chain(
                project
                    .get("folders")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str),
            );
        for other in paths {
            let other = Path::new(other);
            let other = other.canonicalize().unwrap_or_else(|_| other.to_owned());
            if other.starts_with(&resolved) || resolved.starts_with(&other) {
                return Err("Another project also uses that folder, so it can’t be deleted.");
            }
        }
    }
    super::trees::check_source_worktrees(&resolved)?;
    Ok(resolved)
}

pub(super) async fn preview(
    home: &Path,
    account: &Path,
    folder: &str,
    computer: &str,
    engine: &kuvo_engine::Engine,
    authorized: bool,
) -> Result<Value, Refusal> {
    let projects = projects::read_projects_for_edit(home).map_err(unsupported)?;
    // A project inferred from sessions can also be removed, even if it has no saved record.
    // Deleting files still requires an active saved project.
    let name = selected(&projects, folder)
        .and_then(|project| project.get("name"))
        .and_then(Value::as_str)
        .or_else(|| Path::new(folder).file_name().and_then(|name| name.to_str()))
        .unwrap_or(folder);
    let where_to = trash_name();
    let mut choice = json!({
        "directory": folder,
        "label": "Also delete the source folder",
        "button": "Remove and Delete Folder",
        "body": format!("Its sessions are archived. The source folder {folder} on {computer} and its files are moved to {where_to}."),
        "can": true,
    });
    let can = if authorized {
        match source(home, account, &projects, folder) {
            Ok(path) => idle(engine, &path).await,
            Err(message) => Err(message),
        }
    } else {
        Err("Only the app can confirm deleting the source folder.")
    };
    if let Err(message) = can {
        choice["can"] = json!(false);
        choice["message"] = json!(message);
    }
    Ok(json!({
        "confirm": {
            "title": format!("Remove {name}?"),
            "body": format!("Its sessions are archived. The folder {folder} on {computer} and its files stay on disk."),
            "button": "Remove",
        },
        "deleteFolder": choice,
    }))
}

/// Validate the explicit selection before archiving, and again before removing the folder.
pub(super) async fn deletion(
    home: &Path,
    account: &Path,
    projects: &[Map<String, Value>],
    folder: &str,
    body: &Value,
    engine: &kuvo_engine::Engine,
) -> Result<Option<PathBuf>, Refusal> {
    let Some(choice) = body.get("deleteFolder") else {
        return Ok(None);
    };
    if choice.as_str() != Some(folder) {
        return Err(Refusal::new(
            StatusCode::BAD_REQUEST,
            "Confirm the project’s exact source folder before deleting it.",
        ));
    }
    let path = source(home, account, projects, folder)
        .map_err(|message| Refusal::new(StatusCode::BAD_REQUEST, message))?;
    idle(engine, &path)
        .await
        .map_err(|message| Refusal::new(StatusCode::BAD_REQUEST, message))?;
    Ok(Some(path))
}

/// A still-running agent (including an archived conversation or a subagent) can use the source
/// folder even after its conversation disappears from the sidebar. Keep the folder in that case.
async fn idle(engine: &kuvo_engine::Engine, path: &Path) -> Result<(), &'static str> {
    let rows = engine.worktree_sessions().await
        .map_err(|_| "It couldn’t be told whether an agent is working in the source folder. Try again in a moment.")?;
    if rows.iter().any(|row| {
        row.running
            && row
                .folder
                .canonicalize()
                .unwrap_or_else(|_| row.folder.clone())
                .starts_with(path)
    }) {
        return Err(
            "An agent is still working in the source folder. Stop it first, then remove the project.",
        );
    }
    Ok(())
}

fn trash_name() -> &'static str {
    if cfg!(target_os = "macos") {
        "the Trash"
    } else {
        "Kuvo Code’s trash folder"
    }
}

/// Move the source while holding the same Rust writer guard as PUT, project creation and
/// every other project-list change. Publish the removal before touching files; a failed save
/// never leaves an active project with no folder. A failed move restores its previous record
/// if the source still exists. The brief legacy stale lock is never held during the move.
fn trash(
    edit: projects::ProjectEdit,
    home: PathBuf,
    account: PathBuf,
    folder: String,
    path: PathBuf,
    prior: Map<String, Value>,
    cancel: tokio_util::sync::CancellationToken,
) -> Result<(), Refusal> {
    if cancel.is_cancelled() {
        return Err(cancelled());
    }
    let latest = projects::read_projects_for_edit(&home).map_err(unsupported)?;
    if selected(&latest, &folder) != Some(&prior)
        || source(&home, &account, &latest, &folder).ok().as_ref() != Some(&path)
    {
        return Err(changed());
    }
    let removed_record = edit
        .change(|projects| {
            if selected(projects, &folder) != Some(&prior) {
                return Err(changed());
            }
            let project = projects
                .iter_mut()
                .find(|p| p["directory"] == folder)
                .expect("selected project");
            project.insert("removed".into(), json!(true));
            Ok(project.clone())
        })
        .map_err(change_error)??;
    let result = if cancel.is_cancelled() {
        Err(cancelled())
    } else {
        kuvo_os::trash::move_entry(&home, &path).map_err(|_| Refusal::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("The sessions were archived, but {folder} couldn’t be moved to {}. Try again in a moment.", trash_name()),
        ))
    };
    if let Err(error) = result {
        if path.is_dir() {
            edit.change(|projects| {
                if let Some(project) = projects.iter_mut().find(|p| **p == removed_record) {
                    *project = prior;
                }
            })
            .map_err(change_error)?;
        }
        return Err(error);
    }
    Ok(())
}

pub(super) fn register(
    registry: &mut Registry,
    home: PathBuf,
    account: PathBuf,
    engine: kuvo_engine::Engine,
    linked: LinkedTrees,
    computer: impl Fn() -> String + Send + Sync + 'static,
) {
    let preview_home = home.clone();
    let preview_account = account.clone();
    let preview_engine = engine.clone();
    registry.register::<get_kuvo_projects_remove::Spec, _, _>(Access::Any, move |call| {
        let (home, account, engine, computer) = (
            preview_home.clone(),
            preview_account.clone(),
            preview_engine.clone(),
            computer(),
        );
        async move {
            let folder = directory(&call.request.path)?;
            let authorized = Access::DesktopOrPaired.admits(&call.request.caller);
            let answer = preview(&home, &account, &folder, &computer, &engine, authorized).await?;
            Ok(RouteReply::json::<200>(
                serde_json::from_value(answer).expect("project removal preview"),
            ))
        }
    });
    registry.register::<delete_kuvo_projects::Spec, _, _>(Access::Any, move |call| {
        let (home, account, engine, linked) = (
            home.clone(), account.clone(), engine.clone(), linked.clone()
        );
        async move {
            let folder = directory(&call.request.path)?;
            let body: Value = if call.request.body.is_empty() {
                Value::Null
            } else {
                serde_json::from_slice(&call.request.body)
                    .map_err(|_| Refusal::new(StatusCode::BAD_REQUEST, "Send valid project removal options."))?
            };
            if !body.is_object() && !body.is_null() {
                return Err(Refusal::new(StatusCode::BAD_REQUEST, "Send valid project removal options."));
            }
            if body.get("deleteFolder").is_some() && !Access::DesktopOrPaired.admits(&call.request.caller) {
                return Err(Refusal::new(StatusCode::FORBIDDEN, "Only the app can confirm deleting the source folder."));
            }
            let saved = projects::read_projects_for_edit(&home).map_err(unsupported)?;
            let mut also: Vec<_> = body["folders"].as_array().into_iter().flatten().filter_map(Value::as_str)
                .filter(|s| projects::absolute(s)).map(str::to_owned).collect();
            let delete = deletion(&home, &account, &saved, &folder, &body, &engine).await?;
            let listed = projects::listed(&home, &linked).map_err(unsupported)?;
            let filed = listed["worktrees"].as_object().cloned().unwrap_or_default();
            if also.is_empty() {
                also = other_folders(&saved, &folder, &filed);
            }
            let (sessions, kept) = engine.archive_project_sessions(&folder, &filed, &also, &call.cancel).await?;
            let archived = sessions.len();
            if kept > 0 {
                let which = if kept == 1 { "One of its sessions".to_owned() } else { format!("{kept} of its sessions") };
                return Err(Refusal::json(StatusCode::CONFLICT, json!({"message":format!("{which} couldn’t be archived, so it stays with them. Try again in a moment."),"archived":archived,"kept":kept,"sessions":sessions})));
            }
            if let Some(path) = delete {
                // No Rust project mutation can slip between the last check and moving the folder.
                // The guard is non-stale and taken without waiting; other writers get a refusal,
                // not a queued re-add after the move.
                let edit = projects::ProjectEdit::acquire(&home).map_err(change_error)?;
                let current = projects::read_projects_for_edit(&home).map_err(unsupported)?;
                if selected(&saved, &folder) != selected(&current, &folder)
                    || deletion(&home, &account, &current, &folder, &body, &engine).await? != Some(path.clone())
                {
                    return Err(changed());
                }
                let prior = selected(&current, &folder).cloned().ok_or_else(changed)?;
                let cancel = call.cancel.clone();
                tokio::task::spawn_blocking(move || trash(edit, home, account, folder, path, prior, cancel))
                    .await.map_err(|error| Refusal::new(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))??;
            } else {
                projects::change_projects(&home, |projects| {
                    if let Some(project) = projects.iter_mut().find(|p| p["directory"] == folder) {
                        project.insert("removed".into(), json!(true));
                    }
                }).map_err(change_error)?;
            }
            Ok(RouteReply::json_as_kept::<200>(json!({"archived":archived,"sessions":sessions})))
        }
    });
}

fn changed() -> Refusal {
    Refusal::new(
        StatusCode::BAD_REQUEST,
        "The project changed while its sessions were archived. Read the confirmation again before removing the folder.",
    )
}

fn cancelled() -> Refusal {
    Refusal::new(
        StatusCode::BAD_REQUEST,
        "Its sessions were archived. The source folder was not deleted.",
    )
}

fn change_error(error: projects::ChangeFailed) -> Refusal {
    match error {
        projects::ChangeFailed::Unsupported(error) => unsupported(error),
        projects::ChangeFailed::Busy => Refusal::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "The project list is being changed. Try again in a moment.",
        ),
        other => Refusal::new(StatusCode::INTERNAL_SERVER_ERROR, other.to_string()),
    }
}
