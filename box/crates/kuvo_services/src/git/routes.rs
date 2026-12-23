//! The Changes route boundary. Parse request fields here; repository operations use their own types.
use super::{
    actions::{self, Action},
    branches, changes, list, pulls,
};
use http::StatusCode;
use kuvo_protocol::routes::*;
use kuvo_store::folders::{Folders, Inside};
use kuvo_server::{Access, JsonLine, Refusal, Registry, RouteReply};
use serde_json::{Value, json};
use std::path::PathBuf;

/// The folder a request is about, there for as long as this is kept: its worktree came back where
/// it was put away, and isn't put away meanwhile.
struct Here {
    folder: PathBuf,
    _inside: Inside,
}
impl std::ops::Deref for Here {
    type Target = PathBuf;
    fn deref(&self) -> &PathBuf {
        &self.folder
    }
}
async fn here(folders: &Folders, given: &str) -> Result<Here, Refusal> {
    if !super::projects::absolute(given) {
        changes::folder(given)?;
    }
    let inside = folders
        .enter(std::path::Path::new(given))
        .await
        .map_err(|error| changes::no(StatusCode::CONFLICT, error.to_string()))?;
    Ok(Here { folder: changes::folder(given)?, _inside: inside })
}

async fn query_folder(folders: &Folders, path: &str) -> Result<Here, Refusal> {
    let query = path.split_once('?').map_or("", |(_, query)| query);
    let given = form_urlencoded::parse(query.as_bytes())
        .find(|(key, _)| key == "directory")
        .map(|(_, value)| value.into_owned())
        .unwrap_or_default();
    here(folders, &given).await
}
fn body(raw: &[u8]) -> Value {
    serde_json::from_slice(raw).unwrap_or_default()
}
async fn directory(folders: &Folders, body: &Value) -> Result<Here, Refusal> {
    changes::scope(body)?;
    here(folders, body["directory"].as_str().unwrap_or("")).await
}

pub(super) fn register(registry: &mut Registry, home: PathBuf, is_mac: bool, folders: &Folders) {
    let gate = folders.clone();
    registry.register::<get_kuvo_git_files::Spec, _, _>(Access::Any, move |call| {
        let folders = gate.clone();
        async move {
            let folder = query_folder(&folders, &call.request.path).await?;
            Ok(RouteReply::json_as_kept::<200>(list::files(&folder).await?))
        }
    });
    let followers = super::follow::Followers::default();
    let gate = folders.clone();
    registry.register::<get_kuvo_git_files_events::Spec, _, _>(Access::Any, move |call| {
        let (followers, folders) = (followers.clone(), gate.clone());
        async move {
            let folder = query_folder(&folders, &call.request.path).await?;
            let requested=tokio::time::Instant::now();
            let mut rx = followers.subscribe(folder.folder.clone());
            let stream = async_stream::try_stream! {
                // (Its changes are on screen: it stays.)
                let _inside=folder;
                let mut last=None;
                loop {
                    let read=rx.borrow_and_update().clone();
                    if let Some(read)=read && read.started>=requested && last.as_ref()!=Some(&read.value) {
                        last=Some(read.value.clone());
                        let body=serde_json::from_value(read.value).map_err(std::io::Error::other)?;
                        yield JsonLine::<get_kuvo_git_files_events::Spec,200>::new(body)?;
                    }
                    tokio::select! {
                        _=call.cancel.cancelled()=>break,
                        changed=rx.changed()=>if changed.is_err(){break},
                    }
                }
            };
            Ok(RouteReply::ndjson::<200>(stream))
        }
    });
    let gate = folders.clone();
    registry.register::<post_kuvo_git_changes::Spec, _, _>(Access::Any, move |call| {
        let folders = gate.clone();
        async move {
            let body = body(&call.request.body);
            let folder = directory(&folders, &body).await?;
            let invalid = || changes::no(StatusCode::BAD_REQUEST, "Name a file in the repository.");
            let only = if body.get("path").is_none() {
                None
            } else {
                Some(
                    body["path"]
                        .as_str()
                        .filter(|s| changes::name(s).is_some())
                        .ok_or_else(invalid)?,
                )
            };
            let old = if body["oldPath"].is_null() {
                None
            } else {
                Some(
                    body["oldPath"]
                        .as_str()
                        .and_then(changes::name)
                        .ok_or_else(invalid)?,
                )
            };
            Ok(RouteReply::json_as_kept::<200>(
                changes::diff(
                    &folder,
                    changes::scope(&body)?,
                    body["base"].as_str(),
                    only,
                    old,
                )
                .await?,
            ))
        }
    });
    macro_rules! file_action {
        ($route:ident,$action:expr) => {{
            let (home, gate) = (home.clone(), folders.clone());
            registry.register::<$route::Spec, _, _>(Access::Any, move |call| {
                let (home, folders) = (home.clone(), gate.clone());
                async move {
                    let body = body(&call.request.body);
                    let root = body["root"].as_str().filter(|root| super::projects::absolute(root));
                    let _inside = match root {
                        Some(root) => Some(here(&folders, root).await?),
                        None => None,
                    };
                    Ok(RouteReply::json_as_kept::<200>(actions::file_action($action, &home, &body).await?))
                }
            });
        }};
    }
    file_action!(post_kuvo_git_stage, Action::Stage);
    file_action!(post_kuvo_git_unstage, Action::Unstage);
    file_action!(post_kuvo_git_discard, Action::Discard);
    let gate = folders.clone();
    registry.register::<post_kuvo_git_commit::Spec, _, _>(Access::Any, move |call| {
        let folders = gate.clone();
        async move {
            let body = body(&call.request.body);
            Ok(RouteReply::json_as_kept::<200>(
                changes::commit(&directory(&folders, &body).await?, &body).await?,
            ))
        }
    });
    let gate = folders.clone();
    registry.register::<post_kuvo_git_push::Spec, _, _>(Access::Any, move |call| {
        let folders = gate.clone();
        async move {
            let body = body(&call.request.body);
            let root = changes::root_of(&directory(&folders, &body).await?).await.ok_or_else(|| {
                changes::no(StatusCode::UNPROCESSABLE_ENTITY, "Not a git repository.")
            })?;
            changes::push(&root, &[])
                .await
                .map_err(|why| changes::no(StatusCode::UNPROCESSABLE_ENTITY, why))?;
            Ok(RouteReply::json_as_kept::<200>(json!({})))
        }
    });
    let gate = folders.clone();
    registry.register::<post_kuvo_git_status::Spec, _, _>(Access::Any, move |call| {
        let folders = gate.clone();
        async move {
            Ok(RouteReply::json::<200>(branches::status(&directory(&folders, &body(&call.request.body)).await?).await?))
        }
    });
    let gate = folders.clone();
    registry.register::<post_kuvo_git_switch::Spec, _, _>(Access::Any, move |call| {
        let folders = gate.clone();
        async move {
            let body = body(&call.request.body);
            Ok(RouteReply::json_as_kept::<200>(
                branches::switch(&directory(&folders, &body).await?, &body).await?,
            ))
        }
    });
    let (box_home, gate) = (home.clone(), folders.clone());
    registry.register::<post_kuvo_git_branches::Spec, _, _>(Access::Any, move |call| {
        let (box_home, folders) = (box_home.clone(), gate.clone());
        async move {
            Ok(RouteReply::json_as_kept::<200>(
                branches::branches(&box_home, &directory(&folders, &body(&call.request.body)).await?).await?,
            ))
        }
    });
    macro_rules! with_home {
        ($route:ident,$handler:path) => {{
            let (home, gate) = (home.clone(), folders.clone());
            registry.register::<$route::Spec, _, _>(Access::Any, move |call| {
                let (home, folders) = (home.clone(), gate.clone());
                async move {
                    let body = body(&call.request.body);
                    Ok(RouteReply::json_as_kept::<200>(
                        $handler(&home, &directory(&folders, &body).await?, &body).await?,
                    ))
                }
            });
        }};
    }
    with_home!(post_kuvo_git_merge, branches::merge);
    let (draft_home, gate) = (home.clone(), folders.clone());
    registry.register::<post_kuvo_git_pull_request_draft::Spec, _, _>(Access::Any, move |call| {
        let (home, folders) = (draft_home.clone(), gate.clone());
        async move {
            let body = body(&call.request.body);
            Ok(RouteReply::json_as_kept::<200>(
                pulls::draft(&home, &directory(&folders, &body).await?, &body, is_mac).await?,
            ))
        }
    });
    with_home!(post_kuvo_git_pull_request, pulls::create);
}
