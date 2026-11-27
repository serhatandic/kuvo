//! Resident-owned actions on engine sessions.

mod confirmation;

use std::collections::BTreeSet;

use http::{Method, StatusCode};
use kuvo_protocol::routes::{
    delete_kuvo_sessions_id as delete, get_kuvo_sessions_id_actions as actions,
    post_kuvo_sessions_deletes as deletes, post_kuvo_sessions_id_archive as archive,
    post_kuvo_sessions_id_pin as pin, post_kuvo_sessions_id_rename as rename,
};
use kuvo_server::{Access, Refusal, Registry, RouteCall, RouteReply};
use percent_encoding::percent_decode_str;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::{Engine, api, lifetime::Lease};

#[derive(Deserialize, PartialEq)]
pub(crate) struct Session {
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(rename = "parentID")]
    pub parent: Option<String>,
    #[serde(default)]
    pub time: Times,
    #[serde(default)]
    pub metadata: Map<String, Value>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[derive(Default, Deserialize, PartialEq)]
pub(crate) struct Times {
    pub created: Option<u64>,
    pub updated: Option<u64>,
    pub activity: Option<u64>,
    pub archived: Option<u64>,
    pub idle: Option<u64>,
    pub viewed: Option<u64>,
}

impl Session {
    pub(crate) fn archived_by_engine(&self) -> bool {
        self.time.archived.is_some_and(|when| when != 0)
    }

    pub(crate) fn archived(&self) -> bool {
        self.archived_by_engine()
            || self.metadata.get("kuvo.archived") == Some(&Value::Bool(true))
            || self.notes().and_then(|notes| notes.get("archived")) == Some(&Value::Bool(true))
    }

    pub(crate) fn pinned(&self) -> bool {
        self.metadata.get("kuvo.pinned") == Some(&Value::Bool(true))
    }

    pub(crate) fn notes(&self) -> Option<&Map<String, Value>> {
        self.metadata.get("kuvo")?.as_object()
    }

    pub(crate) fn directory(&self) -> &str {
        self.extra
            .get("location")
            .and_then(|location| location["directory"].as_str())
            .or_else(|| self.extra.get("directory").and_then(Value::as_str))
            .unwrap_or_default()
    }

    pub(crate) fn check_independent(&self) -> Result<(), Refusal> {
        let marked = |key| {
            self.notes()
                .and_then(|notes| notes.get(key))
                .is_some_and(|value| !value.is_null())
        };
        let why = if self.parent.as_ref().is_some_and(|id| !id.is_empty()) {
            "It’s a subagent’s, part of the conversation that started it: it goes with that one."
        } else if marked("seat") {
            "It’s a bot’s seat in a group chat: change the group chat instead."
        } else if marked("engineFor") || marked("reviewPart") {
            "It’s part of another conversation’s work: it goes with that one."
        } else {
            return Ok(());
        };
        Err(Refusal::new(StatusCode::CONFLICT, why))
    }
}

pub(crate) fn id<T>(call: &RouteCall<T>) -> Result<String, Refusal> {
    let value = percent_decode_str(call.param("id").unwrap_or_default()).decode_utf8();
    match value {
        Ok(value) if valid_id(&value) => Ok(value.into_owned()),
        _ => Err(Refusal::new(
            StatusCode::BAD_REQUEST,
            "That isn't a conversation's id.",
        )),
    }
}

pub(crate) fn valid_id(value: &str) -> bool {
    value.strip_prefix("ses").is_some_and(|suffix| {
        !suffix.is_empty()
            && suffix
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
    })
}

pub(crate) fn path(id: &str) -> String {
    format!("api/session/{}", api::segment(id))
}

pub(crate) fn body<T>(call: &RouteCall<T>) -> Result<Map<String, Value>, Refusal> {
    serde_json::from_slice(&call.request.body)
        .map_err(|_| Refusal::new(StatusCode::BAD_REQUEST, "Send what changes as JSON."))
}

pub(crate) fn typed<T: serde::de::DeserializeOwned>(answer: Value) -> Result<T, Refusal> {
    serde_json::from_value(answer)
        .map_err(|error| Refusal::new(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))
}

pub(crate) async fn read(engine: &Engine, lease: &Lease, path: &str) -> Result<Value, Refusal> {
    engine
        .call(lease, Method::GET, path, None)
        .await
        .map_err(|error| {
            if error.missing() {
                Refusal::new(StatusCode::NOT_FOUND, "That conversation isn't here.")
            } else {
                Refusal::new(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "The engine isn't answering. Try again in a moment.",
                )
            }
        })
}

pub(crate) fn register(engine: &Engine, routes: &mut Registry) {
    let local = engine.clone();
    routes.register::<actions::Spec, _, _>(Access::Any, move |call| {
        let engine = local.clone();
        async move {
            let id = id(&call)?;
            let fence = crate::session_move::action_state(&engine, &id).await?;
            let (session, confirm) = if let Some((_, header)) = engine.agent_session(&id).await? {
                let session: Session = typed(Value::Object(header))?;
                session.check_independent()?;
                let confirm = confirmation::one(&engine, None, &session).await?;
                (session, confirm)
            } else {
                let lease = api::start(&engine).await?;
                let session: Session = match engine
                    .call::<Session>(&lease, Method::GET, &path(&id), None)
                    .await
                {
                    Ok(session) => session,
                    Err(error) if error.missing() => {
                        if let Some((computer, name)) = fence.elsewhere {
                            return Err(crate::session_move::moved_elsewhere(&computer, &name));
                        }
                        return Err(Refusal::new(
                            StatusCode::NOT_FOUND,
                            "That conversation isn't here.",
                        ));
                    }
                    Err(_) => {
                        return Err(Refusal::new(
                            StatusCode::SERVICE_UNAVAILABLE,
                            "The engine isn't answering. Try again in a moment.",
                        ));
                    }
                };
                session.check_independent()?;
                let confirm = confirmation::one(&engine, Some(&lease), &session).await?;
                (session, confirm)
            };
            let mut menu = Vec::new();
            if session.archived() {
                if !session.archived_by_engine() {
                    menu.push(json!({"id":"unarchive","label":"Unarchive"}));
                }
            } else {
                menu.push(if session.pinned() {
                    json!({"id":"unpin","label":"Unpin"})
                } else {
                    json!({"id":"pin","label":"Pin"})
                });
                menu.push(json!({"id":"rename","label":"Rename"}));
                menu.push(json!({"id":"archive","label":"Archive"}));
            }
            menu.push(json!({"id":"delete","label":"Delete","destructive":true,"confirm":confirm}));
            let mut answer = json!({"session":id,"actions":menu});
            if fence.held {
                answer["held"] = json!(crate::session_move::MOVING);
            }
            Ok(RouteReply::json::<200>(typed(answer)?))
        }
    });
    let local = engine.clone();
    routes.register::<deletes::Spec, _, _>(Access::Any, move |call| {
        let engine = local.clone();
        async move {
            let given = body(&call).unwrap_or_default();
            let ids = given
                .get("sessions")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect::<BTreeSet<_>>();
            if ids.is_empty() {
                return Err(Refusal::new(
                    StatusCode::BAD_REQUEST,
                    "Say which sessions (sessions, their ids).",
                ));
            }
            let lease = api::start(&engine).await?;
            let confirm = confirmation::many(&engine, &lease, ids).await?;
            Ok(RouteReply::json::<200>(typed(json!(confirm))?))
        }
    });
    let local = engine.clone();
    routes.register::<rename::Spec, _, _>(Access::Any, move |call| {
        let local = local.clone();
        async move { change(local, call, Change::Rename).await }
    });
    let local = engine.clone();
    routes.register::<archive::Spec, _, _>(Access::Any, move |call| {
        let local = local.clone();
        async move { change(local, call, Change::Archive).await }
    });
    let local = engine.clone();
    routes.register::<pin::Spec, _, _>(Access::Any, move |call| {
        let local = local.clone();
        async move { change(local, call, Change::Pin).await }
    });
    let local = engine.clone();
    routes.register::<delete::Spec, _, _>(Access::Any, move |call| {
        let engine = local.clone();
        async move {
            let id = id(&call)?;
            let given = body(&call).unwrap_or_default();
            crate::session_move::check_action(
                &crate::session_move::action_state(&engine, &id).await?,
            )?;
            let _turn = call
                .cancel
                .run_until_cancelled(engine.note_turn(&id))
                .await
                .ok_or_else(|| cancelled("deleted"))?;
            crate::session_move::check_action(
                &crate::session_move::action_state(&engine, &id).await?,
            )?;
            if let Some((source, header)) = engine.agent_session(&id).await? {
                let session: Session = typed(Value::Object(header))?;
                session.check_independent()?;
                if given.contains_key("was") {
                    let confirm = confirmation::one(&engine, None, &session).await?;
                    check_was(&given, &session, Some(confirm))?;
                }
                let deleted = source.delete(&id).await.map_err(|error| {
                    Refusal::new(
                        StatusCode::BAD_GATEWAY,
                        format!("It couldn't be deleted: {error}"),
                    )
                })?;
                if !deleted && given.contains_key("was") {
                    return Err(stale());
                }
                forget(&engine, &id).await;
                return Ok(RouteReply::json::<200>(typed(json!({ "session": id }))?));
            }
            let lease = api::start(&engine).await?;
            let path = path(&id);
            match engine
                .call::<Session>(&lease, Method::GET, &path, None)
                .await
            {
                Ok(session) => {
                    session.check_independent()?;
                    if given.contains_key("was") {
                        let confirm = confirmation::one(&engine, Some(&lease), &session).await?;
                        check_was(&given, &session, Some(confirm))?;
                    }
                    match engine
                        .call::<Value>(&lease, Method::DELETE, &path, None)
                        .await
                    {
                        Ok(_) => {}
                        Err(error) if error.missing() && given.contains_key("was") => {
                            return Err(stale());
                        }
                        Err(error) if error.missing() => {}
                        Err(error) => {
                            return Err(Refusal::new(
                                StatusCode::BAD_GATEWAY,
                                format!("It couldn't be deleted: {error}"),
                            ));
                        }
                    }
                    if let Some(folder) = wakes(&engine, &id) {
                        let _ = tokio::fs::remove_dir_all(folder).await;
                    }
                }
                Err(error) if error.missing() && !given.contains_key("was") => {}
                Err(error) if error.missing() => return Err(stale()),
                Err(_) => {
                    return Err(Refusal::new(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "The engine isn't answering. Try again in a moment.",
                    ));
                }
            }
            if let Err(error) = engine.queues.discard(&id).await {
                eprintln!("Removing the deleted conversation's saved queue: {error}");
            }
            Ok(RouteReply::json::<200>(typed(json!({ "session": id }))?))
        }
    });
}

fn stale() -> Refusal {
    Refusal::new(StatusCode::CONFLICT, "It changed since you read it.")
}

fn cancelled(action: &str) -> Refusal {
    Refusal::new(
        StatusCode::BAD_GATEWAY,
        format!("It couldn't be {action}: The operation was aborted."),
    )
}

fn check_was(
    given: &Map<String, Value>,
    session: &Session,
    confirm: Option<confirmation::Confirmation>,
) -> Result<(), Refusal> {
    let Some(was) = given.get("was") else {
        return Ok(());
    };
    let mut expected = json!({ "archived": session.archived() });
    if let Some(updated) = session.time.updated {
        expected["updated"] = json!(updated);
    }
    if let Some(confirm) = confirm {
        expected["confirm"] = json!(confirm);
        if *was == expected {
            return Ok(());
        }
    } else if was.get("updated") == expected.get("updated")
        && was.get("archived") == expected.get("archived")
    {
        return Ok(());
    }
    Err(stale())
}

#[derive(Clone, Copy)]
enum Change {
    Rename,
    Archive,
    Pin,
}

async fn change<R: kuvo_protocol::JsonStatus<200>>(
    engine: Engine,
    call: RouteCall<<R as kuvo_protocol::RouteSpec>::Body>,
    change: Change,
) -> Result<RouteReply<R>, Refusal>
where
    <R as kuvo_protocol::JsonStatus<200>>::Body: serde::de::DeserializeOwned,
{
    let id = id(&call)?;
    let given = body(&call)?;
    Ok(RouteReply::json::<200>(typed(
        change_info(&engine, id, given, change, &call.cancel).await?,
    )?))
}

async fn change_info(
    engine: &Engine,
    id: String,
    given: Map<String, Value>,
    change: Change,
    cancel: &tokio_util::sync::CancellationToken,
) -> Result<Value, Refusal> {
    let field = match change {
        Change::Rename => "title",
        Change::Archive => "archived",
        Change::Pin => "pinned",
    };
    let value = given
        .get(field)
        .and_then(|value| match change {
            Change::Rename => value
                .as_str()
                .map(str::trim)
                .filter(|title| !title.is_empty())
                .map(|title| json!(title)),
            Change::Archive | Change::Pin => value.as_bool().map(|flag| json!(flag)),
        })
        .ok_or_else(|| {
            Refusal::new(
                StatusCode::BAD_REQUEST,
                match change {
                    Change::Rename => "Give it a name.",
                    Change::Archive => "Say whether it's archived: {\"archived\": true} or false.",
                    Change::Pin => "Say whether it's pinned: {\"pinned\": true} or false.",
                },
            )
        })?;

    let path = path(&id);
    let action = if matches!(change, Change::Rename) {
        "renamed"
    } else {
        "changed"
    };
    crate::session_move::check_action(&crate::session_move::action_state(engine, &id).await?)?;
    let prepare = async {
        let turn = engine.note_turn(&id).await;
        crate::session_move::check_action(&crate::session_move::action_state(engine, &id).await?)?;
        if let Some((source, header)) = engine.agent_session(&id).await? {
            return Ok((turn, Keeper::Agents(source), Value::Object(header)));
        }
        let lease = api::start(engine).await?;
        let info = read(engine, &lease, &path).await?;
        Ok::<_, Refusal>((turn, Keeper::Engine(lease), info))
    };
    let (_turn, keeper, mut info) = cancel
        .run_until_cancelled(prepare)
        .await
        .ok_or_else(|| cancelled(action))??;
    let mut session: Session = typed(info.clone())?;
    session.check_independent()?;

    let patch = match change {
        Change::Rename => (session.title != value).then(|| json!({ "title": value })),
        Change::Archive | Change::Pin => {
            let archive = matches!(change, Change::Archive);
            if archive && value == false && session.archived_by_engine() {
                return Err(Refusal::new(
                    StatusCode::CONFLICT,
                    "It was archived by the engine, which keeps it so. Start a new session to carry on.",
                ));
            }
            check_was(&given, &session, None)?;
            let previous = if archive {
                session.archived()
            } else {
                session.pinned()
            };
            if previous == value {
                None
            } else {
                let mut edit = crate::NoteEdits::default();
                if archive && value == false && session.notes().is_some() {
                    edit.kuvo.insert("archived".to_owned(), None);
                }
                edit.top
                    .insert(format!("kuvo.{field}"), Some(value.clone()));
                edit.change(&mut session.metadata)
            }
        }
    };
    if let Some(patch) = patch {
        let failed = |error: &dyn std::fmt::Display| {
            Refusal::new(
                StatusCode::BAD_GATEWAY,
                format!("It couldn't be {action}: {error}"),
            )
        };
        let updated = match &keeper {
            Keeper::Engine(lease) => engine
                .call::<Value>(lease, Method::PATCH, &path, Some(&patch))
                .await
                .map_err(|error| failed(&error))?,
            Keeper::Agents(source) => {
                let header = source
                    .update(&id, agent_patch(patch.clone()))
                    .await
                    .map_err(|error| failed(&error))?
                    .ok_or_else(|| {
                        Refusal::new(StatusCode::NOT_FOUND, "That conversation isn't here.")
                    })?;
                // The bridge answers a rename with the saved header; notes
                // are written onto the conversation as it was read.
                if matches!(change, Change::Rename) {
                    Value::Object(header)
                } else {
                    Value::Null
                }
            }
        };
        if updated.is_object() {
            info = updated;
        } else if let Some(patch) = patch.as_object() {
            for (key, value) in patch {
                info[key] = value.clone();
            }
        }
        if matches!(change, Change::Archive) {
            match &keeper {
                Keeper::Engine(lease) => after_archive(engine, lease, &id, value == true).await,
                Keeper::Agents(source) => {
                    hold_wakes(engine, &id, value == true).await;
                    if value == true {
                        let _ = source.stop_if_waiting(&id).await;
                    }
                }
            }
        }
    }
    Ok(json!({ "session": id, "info": info }))
}

impl Engine {
    /// Archive the project's conversations, including those filed under it from another folder.
    /// No engine is started solely to remove a project.
    pub async fn archive_project_sessions(
        &self,
        project: &str,
        filed: &Map<String, Value>,
        also: &[String],
        cancel: &tokio_util::sync::CancellationToken,
    ) -> Result<(Vec<String>, usize), Refusal> {
        let unavailable = || {
            Refusal::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "Its sessions can’t be archived now: the engine isn’t running. Try again in a moment.",
            )
        };
        let lease = self
            .acquire(crate::lifetime::Demand::Existing)
            .await
            .ok_or_else(unavailable)?;
        let mut rows = crate::session_list::read_inventory(self, &lease)
            .await
            .map_err(|_| unavailable())?;
        if self.agent_sessions.get().is_some() {
            rows.extend(
                crate::session_list::agent_rows(self)
                    .await
                    .ok_or_else(unavailable)?,
            );
        }
        let mut ids = BTreeSet::new();
        for row in rows {
            let session = row.session;
            if session.check_independent().is_err() || session.archived() {
                continue;
            }
            let folder = session.directory();
            let here = folder == project
                || also.iter().any(|s| s == folder)
                || filed.get(folder).and_then(Value::as_str) == Some(project)
                || (!filed.contains_key(folder)
                    && session
                        .notes()
                        .and_then(|n| n.get("filed"))
                        .is_some_and(|mark| {
                            mark["project"] == project && mark["folder"] == folder
                        }));
            if !here {
                continue;
            }
            ids.insert(session.id);
        }
        // Bound the number of independent engine writes just as the reference does;
        // each individual write still goes through the conversation's own turn.
        use futures_util::StreamExt;
        let mut results = futures_util::stream::iter(ids.into_iter().map(|id| async move {
            let result = change_info(
                self,
                id.clone(),
                Map::from_iter([("archived".into(), json!(true))]),
                Change::Archive,
                cancel,
            )
            .await;
            (id, result.is_ok())
        }))
        .buffer_unordered(8);
        let mut archived = Vec::new();
        let mut kept = 0;
        while let Some((id, ok)) = results.next().await {
            if ok {
                archived.push(id);
            } else {
                kept += 1;
            }
        }
        Ok((archived, kept))
    }
}

/// Where a conversation is kept: the engine, or the coding agents.
enum Keeper {
    Engine(Lease),
    Agents(std::sync::Arc<dyn crate::AgentSessionSource>),
}

fn agent_patch(patch: Value) -> crate::AgentSessionPatch {
    let Value::Object(mut patch) = patch else {
        return crate::AgentSessionPatch::default();
    };
    crate::AgentSessionPatch {
        title: patch
            .remove("title")
            .and_then(|title| title.as_str().map(str::to_owned)),
        permissions: patch.remove("permissions"),
        metadata: patch.remove("metadata").and_then(|notes| match notes {
            Value::Object(notes) => Some(notes),
            _ => None,
        }),
    }
}

/// A deleted conversation's wake-ups and saved queue go with it.
async fn forget(engine: &Engine, id: &str) {
    if let Some(folder) = wakes(engine, id) {
        let _ = tokio::fs::remove_dir_all(folder).await;
    }
    if let Err(error) = engine.queues.discard(id).await {
        eprintln!("Removing the deleted conversation's saved queue: {error}");
    }
}

fn wakes(engine: &Engine, id: &str) -> Option<std::path::PathBuf> {
    id.strip_prefix("ses_")
        .filter(|suffix| !suffix.is_empty() && suffix.bytes().all(|c| c.is_ascii_alphanumeric()))?;
    Some(engine.home.join("wakes").join(id))
}

pub(crate) async fn after_archive(engine: &Engine, lease: &Lease, id: &str, archived: bool) {
    hold_wakes(engine, id, archived).await;
    if archived {
        crate::asks::stop_waiting(engine, lease, id).await;
    }
}

async fn hold_wakes(engine: &Engine, id: &str, archived: bool) {
    if let Some(folder) = wakes(engine, id) {
        let marker = folder.join("paused");
        let held = tokio::fs::read_to_string(&marker).await;
        if archived {
            if matches!(held.as_deref(), Ok("moving"))
                || held.is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
            {
                let _ = tokio::fs::write(marker, "archived").await;
            }
        } else if matches!(held.as_deref(), Ok("archived" | "")) {
            let _ = tokio::fs::remove_file(marker).await;
        }
    }
}
