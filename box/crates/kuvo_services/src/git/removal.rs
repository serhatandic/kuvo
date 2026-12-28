//! Box-authored Remove Project confirmation and the explicitly selected source folder.
use std::{
    fs,
    path::{Path, PathBuf},
};

use http::StatusCode;
use http_body_util::BodyExt;
use kuvo_peers::{
    memory_read::{Answer, Error as PeerError, Handle, Kind, Read},
    setup_lists::Reader,
};
use kuvo_protocol::routes::{delete_kuvo_projects, get_kuvo_projects_remove};
use kuvo_server::{Access, Refusal, Registry, RouteReply};
use kuvo_wire::keys::decode_exact;
use tokio_util::sync::CancellationToken;

use serde_json::{Map, Value, json};

use super::{projects, trees::LinkedTrees, unsupported};

pub const FEATURE: &str = kuvo_peers::memory_read::PROJECT_REMOVAL_FEATURE;

/// Read the named directory from the route; names are exactly as the project list keeps them.
fn query(path: &str, name: &str) -> Option<String> {
    form_urlencoded::parse(path.split_once('?').map_or("", |(_, q)| q).as_bytes())
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.into_owned())
}

fn directory(value: Option<String>) -> Result<String, Refusal> {
    value
        .filter(|folder| projects::absolute(folder))
        .ok_or_else(no_folder)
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
            "That folder contains or belongs to Kuvo or your home folder, so it can’t be deleted.",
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

fn question(name: Option<&str>, folder: &str, computer: &str, where_to: &str) -> Value {
    let name = kuvo_store::projects::project_name(name, folder).unwrap_or(folder);
    let choice = json!({
        "directory": folder,
        "label": "Also delete the source folder",
        "button": "Remove and Delete Folder",
        "body": format!("Its sessions are archived. The source folder {folder} on {computer} and its files are moved to {where_to}."),
        "can": true,
    });
    let body = format!(
        "Its sessions are archived. The folder {folder} on {computer} and its files stay on disk."
    );
    json!({
        "confirm": {
            "title": format!("Remove {name} on {computer}?"),
            "body": body,
            "button": "Remove",
        },
        "deleteFolder": choice,
        "computer": computer,
    })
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
        .and_then(Value::as_str);
    let mut answer = question(name, folder, computer, trash_name());
    let choice = &mut answer["deleteFolder"];
    let can = if authorized {
        match source(home, account, &projects, folder) {
            Ok(path) => idle(engine, &path).await,
            Err(message) => Err(message),
        }
    } else {
        Err("Only the app can confirm deleting the source folder.")
    };
    if can.is_ok() {
        // (A put-away worktree's changes are in the project's Git data, so they go with it.)
        let inside = Path::new(folder).canonicalize().unwrap_or_else(|_| folder.into());
        let of = |project: &Path| project.canonicalize().is_ok_and(|project| project.starts_with(&inside));
        let kept = super::worktrees::look::unsaved(home, of).await?.len();
        if kept > 0 {
            let whose = if kept == 1 { "a worktree".to_owned() } else { format!("{kept} worktrees") };
            let body = choice["body"].as_str().unwrap_or_default();
            choice["body"] = json!(format!("{body} So are changes kept for {whose} that Kuvo put away."));
        }
    }
    if let Err(message) = can {
        choice["can"] = json!(false);
        choice["message"] = json!(message);
        answer["confirm"]["body"] = json!(format!("Its sessions are archived. {message}"));
    }
    Ok(answer)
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
    trash_on(cfg!(target_os = "macos"))
}

fn trash_on(mac: bool) -> &'static str {
    if mac {
        "the Trash"
    } else {
        "Kuvo’s trash folder"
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

/// One computer's project service. Local routes and the authenticated peer call
/// share the very same preview, archive and trash implementation.
#[derive(Clone)]
pub struct Removal {
    home: PathBuf,
    account: PathBuf,
    engine: kuvo_engine::Engine,
    linked: LinkedTrees,
    peers: Reader,
    calls: Handle,
}

impl Removal {
    pub(super) fn new(
        home: PathBuf,
        account: PathBuf,
        engine: kuvo_engine::Engine,
        linked: LinkedTrees,
        peers: Reader,
        calls: Handle,
    ) -> Self {
        Self {
            home,
            account,
            engine,
            linked,
            peers,
            calls,
        }
    }

    fn computer(&self) -> String {
        self.peers.view().roster.local().name
    }

    async fn remove(
        &self,
        folder: String,
        body: Value,
        cancel: CancellationToken,
    ) -> Result<Value, Refusal> {
        let (home, account, engine, linked) = (
            self.home.clone(),
            self.account.clone(),
            self.engine.clone(),
            self.linked.clone(),
        );
        let saved = projects::read_projects_for_edit(&home).map_err(unsupported)?;
        let mut also: Vec<_> = body["folders"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .filter(|s| projects::absolute(s))
            .map(str::to_owned)
            .collect();
        let delete = deletion(&home, &account, &saved, &folder, &body, &engine).await?;
        let listed = projects::listed(&home, &linked).map_err(unsupported)?;
        let filed = listed["worktrees"].as_object().cloned().unwrap_or_default();
        if also.is_empty() {
            also = other_folders(&saved, &folder, &filed);
        }
        let (sessions, kept) = engine
            .archive_project_sessions(&folder, &filed, &also, &cancel)
            .await?;
        let archived = sessions.len();
        if kept > 0 {
            let which = if kept == 1 {
                "One of its sessions".to_owned()
            } else {
                format!("{kept} of its sessions")
            };
            return Err(Refusal::json(
                StatusCode::CONFLICT,
                json!({"message":format!("{which} couldn’t be archived, so it stays with them. Try again in a moment."),"archived":archived,"kept":kept,"sessions":sessions}),
            ));
        }
        if let Some(path) = delete {
            // No Rust project mutation can slip between the last check and moving the folder.
            // The guard is non-stale and taken without waiting; other writers get a refusal,
            // not a queued re-add after the move.
            let edit = projects::ProjectEdit::acquire(&home).map_err(change_error)?;
            let current = projects::read_projects_for_edit(&home).map_err(unsupported)?;
            if selected(&saved, &folder) != selected(&current, &folder)
                || deletion(&home, &account, &current, &folder, &body, &engine).await?
                    != Some(path.clone())
            {
                return Err(changed());
            }
            let prior = selected(&current, &folder).cloned().ok_or_else(changed)?;
            let cancel = cancel.clone();
            tokio::task::spawn_blocking(move || {
                trash(edit, home, account, folder, path, prior, cancel)
            })
            .await
            .map_err(|error| {
                Refusal::new(StatusCode::INTERNAL_SERVER_ERROR, error.to_string())
            })??;
        } else {
            projects::change_projects(&home, |projects| {
                if let Some(project) = projects.iter_mut().find(|p| p["directory"] == folder) {
                    project.insert("removed".into(), json!(true));
                }
            })
            .map_err(change_error)?;
        }
        Ok(json!({"archived":archived,"sessions":sessions}))
    }

    /// Only a member's immediate call reaches this entry. The owning computer
    /// validates the path in its own filesystem and decides every dialog word.
    pub async fn answer(&self, read: Read) -> Answer {
        let result = async {
            let body = Value::Object(read.body.unwrap_or_default());
            let folder = directory(body["directory"].as_str().map(str::to_owned))?;
            let computer = self.computer();
            match (read.item.as_str(), read.kind) {
                ("remove", Kind::Record) => {
                    preview(
                        &self.home,
                        &self.account,
                        &folder,
                        &computer,
                        &self.engine,
                        true,
                    )
                    .await
                }
                ("remove", Kind::ProjectRemoval) => {
                    let options = body.get("options").cloned().unwrap_or(Value::Null);
                    check_options(&options)?;
                    // Only the owner's list decides which other folders belong to it.
                    let options = options
                        .get("deleteFolder")
                        .map_or_else(|| json!({}), |folder| json!({"deleteFolder":folder}));
                    let cancel = CancellationToken::new();
                    let _guard = cancel.clone().drop_guard();
                    let mut answer = self.remove(folder, options, cancel).await?;
                    answer["computer"] = json!(computer);
                    Ok(answer)
                }
                _ => Err(Refusal::new(
                    StatusCode::BAD_REQUEST,
                    "That isn't a project removal request.",
                )),
            }
        }
        .await;
        match result {
            Ok(value) => Answer { status: 200, value },
            Err(error) => {
                let reply = error.reply();
                let status = reply.status.as_u16();
                let value = match reply.body.collect().await {
                    Ok(body) => serde_json::from_slice(&body.to_bytes())
                        .unwrap_or_else(|_| json!({"message":"The project couldn't be removed."})),
                    Err(_) => json!({"message":"The project couldn't be removed."}),
                };
                Answer { status, value }
            }
        }
    }

    fn elsewhere(&self, path: &str) -> Option<String> {
        query(path, "computer")
            .filter(|id| id != "here" && id != &self.peers.view().roster.local().id)
    }

    /// Looking at the question mustn't touch the owner's disk or start it.
    /// A client requesting the live check may never get the provisional one.
    fn standby_question(&self, computer: &str, folder: &str, mode: Option<&str>) -> Result<Option<Value>, Refusal> {
        let Some(key) = decode_exact::<32>(computer) else { return Ok(None) };
        let view = self.peers.view();
        let now = self.peers.now();
        if !view.on_standby(&key, now) && !self.calls.sleeping_rental(&key) { return Ok(None); }
        let Some(member) = view.roster.member(&key) else { return Ok(None) };
        if mode == Some("live") {
            return Err(Refusal::json(StatusCode::SERVICE_UNAVAILABLE, json!({
                "reason":"wakeFailed","message":format!("Couldn’t wake {}.", member.name)
            })));
        }
        let project = view.list_origins(now).find(|(_, origin)| origin.computer.id == computer)
            .and_then(|(lists, _)| lists.projects.iter().find(|p| p.directory == folder));
        let name = project.and_then(|p| p.facts.name.as_deref());
        // Use the owner's destination, even when this computer runs another OS.
        let mac = view.announcement(computer).and_then(|said| said.computer.as_ref())
            .and_then(|row| row.system.as_deref()).is_some_and(|system| system.starts_with("macOS"));
        let mut answer = question(name, folder, &member.name, trash_on(mac));
        if mode != Some("kept") {
            // Older apps do not recheck the owner’s warning before deleting files.
            answer["deleteFolder"]["can"] = json!(false);
        }
        Ok(Some(answer))
    }

    async fn forward(
        &self,
        computer: &str,
        folder: String,
        kind: Kind,
        options: Value,
    ) -> Result<Value, Refusal> {
        let gone = || {
            Refusal::new(
                StatusCode::NOT_FOUND,
                "That computer isn't one of yours any more.",
            )
        };
        let key = decode_exact::<32>(computer).ok_or_else(gone)?;
        let view = self.peers.view();
        let member = view.roster.member(&key).ok_or_else(gone)?;
        let name = member.name.clone();
        let away = || {
            Refusal::new(
                StatusCode::SERVICE_UNAVAILABLE,
                format!("{name} isn't answering; try again when it's back."),
            )
        };
        let sleeping = self.calls.awaiting_work(&key);
        if member.address.is_none() || (!sleeping && (!view.relay_connected
            || view.away(&key) || view.standing(key, self.peers.now()).away()))
        {
            return Err(away());
        }
        if !sleeping && !view.has_announcement(&key) {
            return Err(away());
        }
        if !sleeping && !view.advertises(&key, FEATURE) && view.conversations_starting(&key) {
            return Err(Refusal::new(
                StatusCode::SERVICE_UNAVAILABLE,
                format!("{name} is still starting. Try again in a moment."),
            ));
        }
        if !view.advertises(&key, FEATURE) && (!sleeping || (view.lacks(&key, FEATURE) && !view.conversations_starting(&key))) {
            return Err(Refusal::new(
                StatusCode::NOT_IMPLEMENTED,
                format!("{name} needs a newer version of Kuvo to remove projects from here. Try again after Kuvo updates automatically."),
            ));
        }
        drop(view);
        let body = json!({"directory":folder,"options":options})
            .as_object()
            .cloned();
        let removing = kind == Kind::ProjectRemoval;
        let answer = self
            .calls
            .request(
                key,
                Read {
                    area: Some("projects".into()),
                    item: "remove".into(),
                    kind,
                    body,
                },
            )
            .await
            .map_err(|error| match error {
                PeerError::Wake(failed) => failed.into(),
                PeerError::Relay(kuvo_peers::relay::Error::Offline) => away(),
                PeerError::Timeout | PeerError::SetupChanged | PeerError::Relay(_)
                    if removing => Refusal::new(
                        StatusCode::SERVICE_UNAVAILABLE,
                        format!("{name} didn't confirm whether the project was removed. Refresh its projects before trying again."),
                    ),
                _ => away(),
            })?;
        if answer.status == 200 {
            Ok(answer.value)
        } else {
            Err(Refusal::json(
                StatusCode::from_u16(answer.status).unwrap_or(StatusCode::BAD_GATEWAY),
                answer.value,
            ))
        }
    }

    pub(super) fn register(&self, registry: &mut Registry) {
        let preview_service = self.clone();
        registry.register::<get_kuvo_projects_remove::Spec, _, _>(Access::Any, move |call| {
            let service = preview_service.clone();
            async move {
                let folder = query(&call.request.path, "directory");
                let authorized = Access::DesktopOrPaired.admits(&call.request.caller);
                let mut answer = if let Some(computer) = service.elsewhere(&call.request.path) {
                    require_remote_app(authorized)?;
                    let folder = folder.filter(|name| !name.is_empty()).ok_or_else(no_folder)?;
                    let mode = query(&call.request.path, "confirm");
                    match service.standby_question(&computer, &folder, mode.as_deref())? {
                        Some(cached) => cached,
                        None => service.forward(&computer, folder, Kind::Record, Value::Null).await?,
                    }
                } else {
                    preview(
                        &service.home,
                        &service.account,
                        &directory(folder)?,
                        &service.computer(),
                        &service.engine,
                        authorized,
                    )
                    .await?
                };
                // Clients using the computer selector know this optional shape;
                // older local clients still deserialize the disabled-choice record.
                if query(&call.request.path, "computer").is_some() {
                    hide_unavailable_choice(&mut answer);
                }
                Ok(RouteReply::json_as_kept::<200>(answer))
            }
        });
        let service = self.clone();
        registry.register::<delete_kuvo_projects::Spec, _, _>(Access::Any, move |call| {
            let service = service.clone();
            async move {
                let body: Value = if call.request.body.is_empty() {
                    Value::Null
                } else {
                    serde_json::from_slice(&call.request.body).map_err(|_| invalid_options())?
                };
                check_options(&body)?;
                let folder = query(&call.request.path, "directory");
                let authorized = Access::DesktopOrPaired.admits(&call.request.caller);
                if body.get("deleteFolder").is_some() {
                    require_app(authorized)?;
                }
                let answer = if let Some(computer) = service.elsewhere(&call.request.path) {
                    require_remote_app(authorized)?;
                    service
                        .forward(
                            &computer,
                            folder.ok_or_else(no_folder)?,
                            Kind::ProjectRemoval,
                            body,
                        )
                        .await?
                } else {
                    let mut answer = service
                        .remove(directory(folder)?, body, call.cancel)
                        .await?;
                    // Preserve the older local answer unless a computer was explicitly selected.
                    if query(&call.request.path, "computer").is_some() {
                        answer["computer"] = json!(service.computer());
                    }
                    answer
                };
                Ok(RouteReply::json_as_kept::<200>(answer))
            }
        });
    }
}

fn hide_unavailable_choice(answer: &mut Value) {
    if answer["deleteFolder"]["can"] == false {
        if let Some(answer) = answer.as_object_mut() {
            answer.remove("deleteFolder");
        }
    }
}

fn no_folder() -> Refusal {
    Refusal::new(StatusCode::BAD_REQUEST, "Say which folder (directory).")
}

fn invalid_options() -> Refusal {
    Refusal::new(
        StatusCode::BAD_REQUEST,
        "Send valid project removal options.",
    )
}

fn check_options(body: &Value) -> Result<(), Refusal> {
    if body.is_object() || body.is_null() {
        Ok(())
    } else {
        Err(invalid_options())
    }
}

fn require_app(authorized: bool) -> Result<(), Refusal> {
    if authorized {
        Ok(())
    } else {
        Err(Refusal::new(
            StatusCode::FORBIDDEN,
            "Only the app can confirm deleting the source folder.",
        ))
    }
}

fn require_remote_app(authorized: bool) -> Result<(), Refusal> {
    if authorized {
        Ok(())
    } else {
        Err(Refusal::new(
            StatusCode::FORBIDDEN,
            "Only the app can remove a project on another computer.",
        ))
    }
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
