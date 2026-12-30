//! Resident-owned actions on conversations: their menu, rename, archive, pin and delete.

mod confirmation;

use std::{collections::{BTreeMap, BTreeSet}, sync::Arc};

use http::StatusCode;
use kuvo_protocol::session_menu::{Read, Work};
use kuvo_protocol::routes::{
    delete_kuvo_sessions_id as delete, get_kuvo_sessions_id_actions as actions,
    post_kuvo_sessions_deletes as deletes, post_kuvo_sessions_id_archive as archive,
    post_kuvo_sessions_id_move as move_project, post_kuvo_sessions_id_pin as pin,
    post_kuvo_sessions_id_rename as rename,
};
use kuvo_server::{Access, Refusal, Registry, RouteCall, RouteReply};
use kuvo_store::{sqlite, wakes};
use percent_encoding::percent_decode_str;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::{Engine, api};

/// The note naming the conversation a side chat is kept beside (`kuvo.sideOf`): a session of its
/// own, in that conversation's folder, listed only with it.
pub const SIDE_OF: &str = "sideOf";

/// The list and the agent store share one immutable header. Type the small fields
/// used on every pass and read the open-ended metadata from that same revision.
#[derive(Deserialize, PartialEq)]
#[serde(try_from = "Map<String, Value>")]
pub(crate) struct Session {
    pub id: String,
    pub title: String,
    pub parent: Option<String>,
    pub time: Times,
    pub header: Arc<Map<String, Value>>,
}

impl TryFrom<Map<String, Value>> for Session {
    type Error = serde_json::Error;

    fn try_from(header: Map<String, Value>) -> Result<Self, Self::Error> {
        Self::from_header(Arc::new(header))
    }
}

#[derive(Default, Deserialize, PartialEq)]
pub(crate) struct Times {
    pub created: Option<u64>,
    pub updated: Option<u64>,
    pub activity: Option<u64>,
    pub archived: Option<u64>,
    pub idle: Option<u64>,
    /// Where the last turn that answered you ended, in a conversation another agent started.
    pub replied: Option<u64>,
    /// Where the last turn ended that no group chat gave, in a conversation that has those.
    pub news: Option<u64>,
    pub viewed: Option<u64>,
}

impl Session {
    pub(crate) fn from_header(header: Arc<Map<String, Value>>) -> Result<Self, serde_json::Error> {
        if header.get("metadata").is_some_and(|value| !value.is_object()) {
            return Err(serde::de::Error::custom("expected a metadata object"));
        }
        Ok(Self {
            id: String::deserialize(header.get("id").unwrap_or(&Value::Null))?,
            title: header.get("title").map(String::deserialize).transpose()?.unwrap_or_default(),
            parent: Option::deserialize(header.get("parentID").unwrap_or(&Value::Null))?,
            time: header.get("time").map(Times::deserialize).transpose()?.unwrap_or_default(),
            header,
        })
    }

    fn metadata(&self) -> Option<&Map<String, Value>> {
        self.header.get("metadata")?.as_object()
    }

    pub(crate) fn archived_by_engine(&self) -> bool {
        self.time.archived.is_some_and(|when| when != 0)
    }

    pub(crate) fn archived(&self) -> bool {
        self.archived_by_engine()
            || self.metadata().and_then(|metadata| metadata.get("kuvo.archived")) == Some(&Value::Bool(true))
            || self.notes().and_then(|notes| notes.get("archived")) == Some(&Value::Bool(true))
    }

    pub(crate) fn pinned(&self) -> bool {
        self.metadata().and_then(|metadata| metadata.get("kuvo.pinned")) == Some(&Value::Bool(true))
    }

    pub(crate) fn notes(&self) -> Option<&Map<String, Value>> {
        self.metadata()?.get("kuvo")?.as_object()
    }

    /// A bot's own conversation. A delegated session only has `by.bot`.
    pub(crate) fn own_bot<'a>(&'a self, links: &'a BTreeMap<String, String>) -> Option<&'a str> {
        links.get(&self.id).map(String::as_str)
            .or_else(|| self.notes()?.get("bot")?.as_str().filter(|id| !id.is_empty()))
    }

    /// When it was last used, as the session list says: `updated` is also when it was archived,
    /// named or pinned.
    pub(crate) fn used(&self) -> Option<u64> {
        self.time.activity.or(self.time.updated)
    }

    /// The conversation it's a side chat of (`kuvo.sideOf`), for one started on the side.
    pub(crate) fn side_of(&self) -> Option<&str> {
        self.notes()?.get(SIDE_OF)?.as_str().filter(|id| !id.is_empty())
    }

    pub(crate) fn directory(&self) -> &str {
        self.header
            .get("location")
            .and_then(|location| location["directory"].as_str())
            .or_else(|| self.header.get("directory").and_then(Value::as_str))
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
        } else if crate::old_seat::marked(self.notes().and_then(|notes| notes.get(crate::old_seat::NOTE))).is_some() {
            "It’s a bot’s seat in a group chat: change the group chat instead."
        } else if marked("engineFor") || marked("reviewPart") || marked("skillDraft") {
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

pub(crate) type StandbyMenu = Arc<dyn Fn(&str, &str) -> Option<Value> + Send + Sync>;

impl Engine {
    pub fn with_standby_menu(mut self, read: impl Fn(&str, &str) -> Option<Value> + Send + Sync + 'static) -> Self {
        self.standby_menu = Some(Arc::new(read));
        self
    }
}

pub(crate) fn register(engine: &Engine, list: crate::LocalSessions, routes: &mut Registry) {
    let local = engine.clone();
    let menu_list = list.clone();
    routes.register::<actions::Spec, _, _>(Access::Any, move |call| {
        let engine = local.clone();
        let list = menu_list.clone();
        async move {
            let id = id(&call)?;
            if let Some(from) = crate::query(&call.request.path, "from") {
                let menu = engine.standby_menu.as_ref().and_then(|read| read(&from, &id))
                    .ok_or_else(|| Refusal::new(StatusCode::NOT_FOUND, "This conversation’s menu hasn’t arrived here."))?;
                return Ok(RouteReply::json::<200>(typed(menu)?));
            }
            let fence = crate::session_move::action_state(&engine, &id).await?;
            let Some((source, header)) = engine.agent_session(&id).await? else {
                if let Some((computer, name)) = fence.elsewhere {
                    return Err(crate::session_move::moved_elsewhere(&computer, &name));
                }
                return Err(Refusal::new(StatusCode::NOT_FOUND, "That conversation isn't here."));
            };
            let can_move = source.can_move_project(&header);
            let session: Session = typed(Value::Object(header))?;
            session.check_independent()?;
            let confirm = confirmation::one(&engine, &session).await?;
            let can_move = !session.archived() && can_move && !fence.held && fence.elsewhere.is_none()
                && !source.running_changes().is_some_and(|running| running.borrow().contains(&id))
                && crate::start_session::standalone_chat(&engine, &session).await.unwrap_or(false);
            let standing = kuvo_protocol::session_menu::Standing { archived: session.archived(), archived_by_engine: session.archived_by_engine(), pinned: session.pinned(), can_move };
            let menu = kuvo_protocol::session_menu::actions(standing, json!(confirm));
            let sides = list.catalog().sides(&id).into_iter()
                .map(|(id, row)| (id.to_owned(), (row.created(), row.updated(), row.title().unwrap_or_default().to_owned()))).collect();
            let read = MenuRead::new(&engine, source.as_ref(), &session, sides).await?;
            let mut answer = json!({"session":id,"actions":menu,"seen":read.seen(&session.id, &confirm)});
            if fence.held {
                answer["held"] = json!(crate::session_move::MOVING);
            }
            Ok(RouteReply::json::<200>(typed(answer)?))
        }
    });
    let local = engine.clone();
    let listed = list.clone();
    routes.register::<move_project::Spec, _, _>(Access::Any, move |call| {
        let engine = local.clone();
        let list = list.clone();
        async move {
            let id = id(&call)?;
            let given = body(&call)?;
            let directory = given.get("directory").and_then(Value::as_str).unwrap_or("");
            if directory.is_empty() {
                return Err(Refusal::new(StatusCode::BAD_REQUEST, "Say where it goes (directory, a full path)."));
            }
            if !std::path::Path::new(directory).is_absolute()
                || !tokio::fs::metadata(directory).await.is_ok_and(|found| found.is_dir())
            {
                return Err(Refusal::new(StatusCode::BAD_REQUEST, format!("{directory} isn't a folder here.")));
            }
            // Like the other session actions, reject a conversation while its owner is changing.
            crate::session_move::check_action(&crate::session_move::action_state(&engine, &id).await?)?;
            let _admitted = crate::session_move::admit(&engine, &id, None).await?;
            let _turn = call.cancel.run_until_cancelled(engine.note_turn(&id)).await
                .ok_or_else(|| cancelled("moved"))?;
            crate::session_move::check_action(&crate::session_move::action_state(&engine, &id).await?)?;
            let (source, header) = engine.agent_session(&id).await?
                .ok_or_else(|| Refusal::new(StatusCode::NOT_FOUND, "That conversation isn't here."))?;
            let can_move = source.can_move_project(&header);
            let session: Session = typed(Value::Object(header.clone()))?;
            session.check_independent()?;
            let folders = crate::start_session::project_folders(&engine, directory).await?;
            let standalone = crate::start_session::standalone_chat(&engine, &session).await?;
            // A retry after the move was saved must not discard its new thread/snapshots.
            if !standalone && session.directory() == directory {
                return Ok(RouteReply::json::<200>(typed(json!({"session":id,"directory":directory,"info":header}))?));
            }
            if !can_move {
                return Err(Refusal::new(StatusCode::CONFLICT,
                    "Moving a chat into a project isn't available in sessions with this agent."));
            }
            if session.archived() || !standalone {
                return Err(Refusal::new(StatusCode::CONFLICT, "Only an open chat of its own moves into a project."));
            }
            let info = source.move_project(&id, directory, folders).await.map_err(|error| {
                let status = match error.kind() {
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Unsupported => StatusCode::CONFLICT,
                    std::io::ErrorKind::NotFound => StatusCode::NOT_FOUND,
                    _ => StatusCode::BAD_GATEWAY,
                };
                Refusal::new(status, format!("It couldn't be moved: {error}"))
            })?.ok_or_else(|| Refusal::new(StatusCode::NOT_FOUND, "That conversation isn't here."))?;
            list.refresh();
            list.until_in_folder(&id, directory, std::time::Duration::from_secs(10)).await;
            Ok(RouteReply::json::<200>(typed(json!({"session":id,"directory":directory,"info":info}))?))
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
            let each = given.get("each") == Some(&json!(true));
            let confirm = confirmation::many(&engine, ids, each).await?;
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
        let list = listed.clone();
        async move {
            let id = id(&call)?;
            let given = body(&call).unwrap_or_default();
            crate::session_move::check_action(
                &crate::session_move::action_state(&engine, &id).await?,
            )?;
            let turn = call
                .cancel
                .run_until_cancelled(engine.note_turn(&id))
                .await
                .ok_or_else(|| cancelled("deleted"))?;
            // From here it goes on if the caller leaves: cut short between the agents letting
            // their conversations go and getting them back, they'd stay closed until a restart,
            // and the queue would take messages for one that's gone. (A wait for a side chat's
            // turn still ends with the caller, before anything is decided.)
            let cancel = call.cancel.clone();
            tokio::spawn(async move {
                let _turn = turn;
                delete_held(engine, list, id, given, cancel).await
            })
            .await
            .map_err(|_| cancelled("deleted"))?
        }
    });
}

/// Keep the full comparison local. The desktop echoes just the question,
/// last use, side chats and a fingerprint of any active or waiting input.
struct MenuRead {
    sessions: BTreeMap<String, Read>,
    queues: BTreeMap<String, String>,
    waiting: usize,
}

impl MenuRead {
    async fn new(engine: &Engine, source: &dyn crate::AgentSessionSource, main: &Session,
        mut rows: BTreeMap<String, (u64, u64, String)>) -> Result<Self, Refusal> {
        rows.insert(main.id.clone(), (main.time.created.unwrap_or_default(), main.used().unwrap_or_default(), main.title.clone()));
        let mut queues = BTreeMap::new();
        let mut sessions = BTreeMap::new();
        let mut waiting = 0;
        for (id, (created, used, title)) in rows {
            let work = source.menu_work(&id).await.map_err(|error| undeleted(&error))?;
            let queue = engine.queues.get(&id).await.map_err(|error| undeleted(&error))?;
            // A message being handed over can appear in both lines.
            waiting += queue.kept_ids().chain(work.messages()).collect::<BTreeSet<_>>().len();
            if let Some(queue) = queue.menu_messages() {
                queues.insert(id.clone(), queue);
            }
            sessions.insert(id, Read { created, used, title, work });
        }
        Ok(Self { sessions, queues, waiting })
    }

    fn seen(&self, id: &str, confirm: &confirmation::Confirmation) -> Value {
        // Output from the same turn advances activity without changing what was confirmed.
        let used = |row: &Read| row.work.turn.is_none().then_some(row.used);
        let main = &self.sessions[id];
        let mut sides = Map::new();
        let mut work = BTreeMap::new();
        for (key, row) in &self.sessions {
            if key != id {
                sides.insert(key.clone(), json!([row.created, used(row), row.title]));
            }
            if row.work != Work::default() {
                work.insert(key, &row.work);
            }
        }
        let mut seen = json!({"confirm":confirm, "created":main.created, "used":used(main), "sides":sides});
        if self.waiting > 0 {
            seen["waiting"] = json!(self.waiting);
        }
        if !work.is_empty() || !self.queues.is_empty() {
            seen["work"] = json!(kuvo_wire::keys::encode(&kuvo_wire::json::digest(&json!([work, self.queues]))));
        }
        seen
    }
}

/// The rest of a delete, with the conversation's turn held.
async fn delete_held(
    engine: Engine,
    list: crate::LocalSessions,
    id: String,
    given: Map<String, Value>,
    cancel: tokio_util::sync::CancellationToken,
) -> Result<RouteReply<delete::Spec>, Refusal> {
    crate::session_move::check_action(
        &crate::session_move::action_state(&engine, &id).await?,
    )?;
    // (As it was read with its side chats and whether any is at work, as Storage does.)
    let whole = given.contains_key("seen") || given.get("was").is_some_and(|was| was.get("running").is_some());
    // (What the answered question named of its worktree.)
    let named = given.get("named").or_else(|| given.get("was")?.get("confirm")?.get("named")).and_then(Value::as_str);
    if whole && let Some(source) = engine.agent_sessions.get() {
        // (One of OpenCode's older ones is taken in before it's compared, and deleted.)
        source.prepare_archive(&id).await.map_err(|error| undeleted(&error))?;
    }
    if let Some((source, header)) = engine.agent_session(&id).await? {
        let session: Session = typed(Value::Object(header))?;
        session.check_independent()?;
        if given.contains_key("was") || given.contains_key("seen") {
            let confirm = confirmation::one(&engine, &session).await?;
            let mut beside = confirmation::Beside::default();
            let mut menu = None;
            if whole {
                let rows = crate::session_list::agent_rows(&engine).await.ok_or_else(|| {
                    Refusal::new(StatusCode::SERVICE_UNAVAILABLE, "The coding agents aren't answering.")
                })?;
                beside = confirmation::Beside::of(&rows, &id);
                if let Some(previous) = given.get("seen") {
                    let sides = rows.iter().map(|row| &row.session).filter(|s| beside.changed.contains_key(&s.id))
                        .map(|s| (s.id.clone(), (s.time.created.unwrap_or_default(), s.used().unwrap_or_default(), s.title.clone()))).collect();
                    let read = MenuRead::new(&engine, source.as_ref(), &session, sides).await?;
                    if *previous != read.seen(&id, &confirm) { return Err(stale()); }
                    menu = Some(read);
                }
            }
            let running = source.running_changes().is_some_and(|running| running.borrow().contains(&id));
            check_was(&given, &session, Some(confirmation::as_read(&session, &confirm, running, &beside)))?;
            if whole {
                // Storage only removes idle sessions. The menu also accepts confirmed work.
                if menu.is_none() && (running || beside.running) {
                    return Err(stale());
                }
                delete_as_read(&engine, source.as_ref(), &cancel, &session, beside.changed, named, menu).await?;
                return Ok(RouteReply::json::<200>(typed(json!({ "session": id }))?));
            }
        }
        // (Its side chats first: stopped partway, it's still there to delete again, and
        // none is left without it.)
        delete_sides(&engine, Some(&list), &id).await;
        engine.lets_go(&[&session.id], session.directory(), named).await;
        // (Whatever went of it before it failed is taken out of the search too.)
        let deleted = source.delete(&id).await.map_err(|error| {
            engine.search_words.wake();
            undeleted(&error)
        })?;
        if !deleted && given.contains_key("was") {
            return Err(stale());
        }
        forget(&engine, &id, Some(session.directory())).await;
        return Ok(RouteReply::json::<200>(typed(json!({ "session": id }))?));
    }
    // (One that isn't here is gone already, unless the client read it as it was: side
    // chats it left are taken now.)
    if given.contains_key("was") || given.contains_key("seen") {
        return Err(stale());
    }
    delete_sides(&engine, Some(&list), &id).await;
    if let Err(error) = engine.queues.discard(&id).await {
        eprintln!("Removing the deleted conversation's saved queue: {error}");
    }
    engine.forget_words(&id);
    engine.deleted_attachments(&id);
    Ok(RouteReply::json::<200>(typed(json!({ "session": id }))?))
}

/// Check all side chats and both queues before any stop. Storage requires
/// idle conversations. A menu delete may stop exactly the work it showed.
async fn delete_as_read(
    engine: &Engine,
    source: &dyn crate::AgentSessionSource,
    cancel: &tokio_util::sync::CancellationToken,
    session: &Session,
    sides: BTreeMap<String, Option<u64>>,
    named: Option<&str>,
    menu: Option<MenuRead>,
) -> Result<(), Refusal> {
    // Each side chat's turn after its conversation's, as a start of one takes them, and before the
    // queue's: a send has its own turn, then the queue's.
    let mut turns = Vec::new();
    for side in sides.keys() {
        turns.push(cancel.run_until_cancelled(engine.turn(side)).await.ok_or_else(|| cancelled("deleted"))?);
        source.prepare_archive(side).await.map_err(|error| undeleted(&error))?;
    }
    let all = sides.keys().cloned().chain([session.id.clone()]).collect();
    let leaving = match &menu {
        Some(read) => engine.queues.leave_if(all, |id, queue| queue.menu_messages().as_ref() == read.queues.get(id)).await,
        None => engine.queues.leave(all).await,
    };
    let (_leaving, decided) = leaving.map_err(|error| undeleted(&error))?.ok_or_else(stale)?;
    let going: Vec<&str> = sides.keys().map(String::as_str).chain([session.id.as_str()]).collect();
    engine.lets_go(&going, session.directory(), named).await;
    let gone = match menu {
        Some(read) => source.delete_menu(&session.id, read.sessions, decided).await,
        None => source.delete_idle(&session.id, session.time.updated, sides, decided).await,
    }
        .map_err(|error| {
            engine.search_words.wake();
            undeleted(&error)
        })?
        .ok_or_else(stale)?;
    for one in &gone {
        forget(engine, one, Some(session.directory())).await;
    }
    if !gone.contains(&session.id) {
        return Err(stale());
    }
    Ok(())
}

fn undeleted(error: &std::io::Error) -> Refusal {
    Refusal::new(StatusCode::BAD_GATEWAY, format!("It couldn't be deleted: {error}"))
}

/// A conversation's side chats: those listed, and (read from the agents' own records) one started
/// a moment ago that the list doesn't have yet.
async fn sides_of(engine: &Engine, list: Option<&crate::LocalSessions>, main: &str) -> BTreeSet<String> {
    let mut sides = list.map(|list| list.catalog().sides(main).into_iter().map(|(id, _)| id.to_owned()).collect::<BTreeSet<_>>()).unwrap_or_default();
    if let Some(source) = engine.agent_sessions.get() {
        match source.inventory().await {
            Ok(rows) => sides.extend(rows.into_iter().filter_map(|row| {
                let session: Session = serde_json::from_value(Value::Object(row.header)).ok()?;
                (session.parent.is_none() && session.side_of() == Some(main)).then_some(session.id)
            })),
            Err(error) => eprintln!("Kuvo could not read the side chats of deleted conversation {main}: {error}"),
        }
    }
    sides
}

/// A deleted conversation's side chats go with it.
pub(crate) async fn delete_sides(engine: &Engine, list: Option<&crate::LocalSessions>, main: &str) {
    for side in sides_of(engine, list, main).await {
        let Ok(Some((source, _))) = engine.agent_session(&side).await else { continue };
        match source.delete(&side).await {
            Ok(_) => forget(engine, &side,None).await,
            Err(error) => eprintln!("Kuvo could not delete side chat {side} with its conversation: {error}"),
        }
    }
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
    read: Option<Value>,
) -> Result<(), Refusal> {
    let Some(was) = given.get("was") else {
        return Ok(());
    };
    let same = match read {
        Some(mut now) => {
            // (Its side chats, and whether any is at work, only where the client read them.)
            if was.get("running").is_none()
                && let Some(now) = now.as_object_mut()
            {
                now.remove("running");
                now.remove("sides");
            }
            // (A client that didn't read what its worktree is like exactly.)
            if was["confirm"].get("named").is_none()
                && let Some(confirm) = now.get_mut("confirm").and_then(Value::as_object_mut)
            {
                confirm.remove("named");
            }
            // (A queue state some unreleased builds put in `was` says nothing: a waiting
            // message refuses a delete on its own.)
            let mut was = was.clone();
            if let Some(was) = was.as_object_mut() {
                was.remove("queue");
            }
            was == now
        }
        None => {
            was.get("updated") == session.time.updated.map(|at| json!(at)).as_ref()
                && was.get("archived") == Some(&json!(session.archived()))
        }
    };
    if same { Ok(()) } else { Err(stale()) }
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
        change_info(&engine, id, given, change, &call.cancel, None).await?,
    )?))
}

/// Other computers' live (or last known active) helper work for a local conversation.
type PeerWork = Arc<dyn Fn(&str) -> bool + Send + Sync>;

async fn change_info(
    engine: &Engine,
    id: String,
    given: Map<String, Value>,
    change: Change,
    cancel: &tokio_util::sync::CancellationToken,
    automatic: Option<(&crate::LocalSessions, Option<u64>, bool, &BTreeMap<String, Vec<String>>, &PeerWork)>,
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

    let action = if matches!(change, Change::Rename) {
        "renamed"
    } else {
        "changed"
    };
    crate::session_move::check_action(&crate::session_move::action_state(engine, &id).await?)?;
    let prepare = async {
        let turn = engine.note_turn(&id).await;
        crate::session_move::check_action(&crate::session_move::action_state(engine, &id).await?)?;
        let (source, header) = engine
            .agent_session(&id)
            .await?
            .ok_or_else(|| Refusal::new(StatusCode::NOT_FOUND, "That conversation isn't here."))?;
        Ok::<_, Refusal>((turn, source, Value::Object(header)))
    };
    let (_turn, source, mut info) = cancel
        .run_until_cancelled(prepare)
        .await
        .ok_or_else(|| cancelled(action))??;
    let session: Session = typed(info.clone())?;
    session.check_independent()?;

    let automatic_check = if let Some((list, days, merged, children, peer_work)) = automatic {
        let Some(mark) = auto_archive_mark(engine, list, &session, days, merged, children).await else {
            return Ok(json!({ "session": id, "info": info }));
        };
        if peer_work(&id) { return Ok(json!({ "session": id, "info": info })); }
        Some(mark)
    } else {
        None
    };

    let patch = match change {
        Change::Rename => (session.title != value).then(|| json!({ "title": value })),
        Change::Archive | Change::Pin => {
            let archive = matches!(change, Change::Archive);
            // (An older OpenCode conversation it archived itself stays so.)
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
                if let Some((mark, _)) = &automatic_check {
                    edit.kuvo.insert("autoArchive".into(), Some(mark.clone()));
                }
                edit.top
                    .insert(format!("kuvo.{field}"), Some(value.clone()));
                edit.change(&mut session.metadata().cloned().unwrap_or_default())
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
        let header = if let Some((mark, descendants)) = automatic_check {
            source.prepare_archive(&id).await.map_err(|error| failed(&error))?;
            let Some(_queue) = engine.queues.archive_guard(&id).await.map_err(|error| failed(&error))?
            else { return Ok(json!({"session": id, "info": info})); };
            let asks = engine.external_asks.clone();
            let related = descendants.clone();
            let peer_work = Arc::clone(automatic.expect("automatic archive").4);
            let root = id.clone();
            let external_waiting = Arc::new(move || peer_work(&root) || asks.as_ref().is_some_and(|source|
                source.waiting().borrow().iter().any(|ask| related.contains(&ask.session))));
            let Some(header) = source.archive_idle(&id, mark["activity"].as_u64().unwrap_or(0),
                descendants, agent_patch(patch.clone()), external_waiting).await.map_err(|error| failed(&error))?
            else { return Ok(json!({"session": id, "info": info})); };
            header
        } else {
            source.update(&id, agent_patch(patch.clone())).await.map_err(|error| failed(&error))?
                .ok_or_else(|| Refusal::new(StatusCode::NOT_FOUND, "That conversation isn't here."))?
        };
        // (A rename is answered with the saved header; notes are written onto the conversation as
        // it was read.)
        // (A bot's work session archived or back: its work changed, for its clients to read again.)
        let by = header.get("metadata").and_then(|metadata| metadata.pointer("/kuvo/by"));
        let bot = by
            .filter(|by| by["name"].is_string())
            .and_then(|by| by["bot"].as_str())
            .map(str::to_owned);
        let updated = match change {
            Change::Rename => Value::Object(header),
            Change::Archive | Change::Pin => Value::Null,
        };
        if updated.is_object() {
            info = updated;
        } else if let Some(patch) = patch.as_object() {
            for (key, value) in patch {
                info[key] = value.clone();
            }
        }
        if matches!(change, Change::Archive) {
            let archived = value == true;
            if archived {
                engine.withdraw_mac_request(&id).await;
            }
            if let Err(error) = change_wakes(engine, &id, move |home, id| wakes::hold_archived(home, id, archived)).await {
                eprintln!("Holding the archived conversation's wake-ups: {error}");
            }
            if archived && automatic.is_none() {
                let _ = source.stop_if_waiting(&id).await;
            }
            if let (Some(bot), Some(work)) = (&bot, engine.work_stops.get()) {
                work.note_changed(bot);
            }
        }
    }
    Ok(json!({ "session": id, "info": info }))
}

/// Recheck the owning session under the same turn lock used by manual archive.
async fn auto_archive_mark(
    engine: &Engine,
    list: &crate::LocalSessions,
    session: &Session,
    days: Option<u64>,
    merged: bool,
    children: &BTreeMap<String, Vec<String>>,
) -> Option<(Value, BTreeSet<String>)> {
    let catalog = list.catalog();
    let row = catalog.row(&session.id)?;
    if session.archived() || session.pinned() || row.flag("away") || row.flag("running")
        || row.fact("asked").is_some() || engine.session_running(&session.id)
    {
        return None;
    }
    let activity = session.time.activity.or(session.time.idle).or(session.time.created).unwrap_or(0);
    let last = activity.max(row.updated());
    let pulls = list.pull_updates();
    let pull = pulls.borrow().rows.get(&session.id)
        .filter(|(folder, _, _)| folder == session.directory())
        .and_then(|(_, _, pull)| pull.as_ref())
        .filter(|pull| pull["state"] == "merged")
        .and_then(|pull| pull["url"].as_str())
        .map(str::to_owned);
    let prior = session.notes().and_then(|notes| notes.get("autoArchive"));
    let age = days.is_some_and(|days| last > 0 && crate::disk::now().saturating_sub(last) >= days * 86_400_000)
        && prior.is_none_or(|mark| activity > mark["activity"].as_u64().unwrap_or(0));
    let pr = merged && pull.as_ref().is_some_and(|url| prior.is_none_or(|mark| mark["pull"].as_str() != Some(url)));
    if !age && !pr { return None; }
    // The kept list provides the known lineage; the native admission actor also
    // checks live descendants against their saved headers before committing.
    let mut descendants = BTreeSet::from([session.id.clone()]);
    let mut pending = vec![session.id.clone()];
    while let Some(id) = pending.pop() {
        for child in children.get(&id).into_iter().flatten() {
            if descendants.insert(child.clone()) { pending.push(child.clone()); }
        }
    }
    if engine.queues.get(&session.id).await.ok()?.pending_archive() {
        return None;
    }
    // The queue read can yield; use the live waiting and running signals afterwards.
    if descendants.iter().any(|id| engine.session_running(id))
        || engine.agent_source().and_then(|source| source.waiting())
            .is_some_and(|waiting| waiting.borrow().iter().any(|ask| descendants.contains(&ask.session)))
        || engine.external_asks.as_ref().is_some_and(|source| source.waiting().borrow().iter().any(|ask| descendants.contains(&ask.session)))
    {
        return None;
    }
    Some((json!({"activity":activity, "pull":pull.or_else(|| prior.and_then(|mark| mark["pull"].as_str()).map(str::to_owned))}), descendants))
}

impl Engine {
    /// Brings `session` back to the lists where it's archived, as Unarchive does: the person wrote
    /// in it. What they wrote is taken already, so a failure here is only noted, and their next
    /// message tries again.
    pub async fn bring_back(&self, session: &str) {
        let Ok(Some((_, header))) = self.agent_session(session).await else { return };
        let Ok(read) = typed::<Session>(Value::Object(header)) else { return };
        // (One an older OpenCode archived itself stays so.)
        if !read.archived() || read.archived_by_engine() {
            return;
        }
        let change = Map::from_iter([("archived".into(), json!(false))]);
        let cancel = tokio_util::sync::CancellationToken::new();
        if change_info(self, session.to_owned(), change, Change::Archive, &cancel, None).await.is_err() {
            eprintln!("Bringing {session} back from the archive after a message: it stays archived.");
        }
    }

    /// One owner sweep, using the kept inventory to avoid opening every conversation.
    pub async fn auto_archive_sessions(&self, list: &crate::LocalSessions, days: Option<u64>, merged: bool, peer_work: PeerWork) {
        if days.is_none() && !merged { return; }
        let catalog = list.catalog();
        let pulls = list.pull_updates();
        let snapshot = pulls.borrow().clone();
        let now = crate::disk::now();
        let cancel = tokio_util::sync::CancellationToken::new();
        let mut children = BTreeMap::<String, Vec<String>>::new();
        for (id, row) in catalog.rows() {
            for parent in row.text("parent").into_iter().chain(catalog.line(id)) {
                children.entry(parent.to_owned()).or_default().push(id.to_owned());
            }
        }
        for (id, row) in catalog.rows() {
            if !matches!(row.kind(), "project" | "chat" | "bot")
                || row.flag("away") || row.flag("archived") || row.flag("pinned")
                || row.flag("running") || row.fact("asked").is_some() {
                continue;
            }
            let age = days.is_some_and(|days| row.updated() > 0 && now.saturating_sub(row.updated()) >= days * 86_400_000);
            let pr = merged && snapshot.rows.get(id).and_then(|(_, _, pull)| pull.as_ref()).is_some_and(|pull| pull["state"] == "merged");
            if age || pr {
                let _ = change_info(self, id.to_owned(), Map::from_iter([("archived".into(), json!(true))]),
                    Change::Archive, &cancel, Some((list, days, merged, &children, &peer_work))).await;
            }
        }
    }

    /// Archive the project's conversations, including those filed under it from another folder.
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
                "Its sessions can’t be archived now: the coding agents aren’t answering. Try again in a moment.",
            )
        };
        let rows = match self.agent_sessions.get() {
            Some(_) => crate::session_list::agent_rows(self).await.ok_or_else(unavailable)?,
            None => Vec::new(),
        };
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
                None,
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
async fn forget(engine: &Engine, id: &str, folder:Option<&str>) {
    if let (Some(places),Some(folder))=(engine.project_places(),folder) && places.trips().deleted(id,std::path::Path::new(folder)).await.is_err() {
        eprintln!("Keeping the session’s project copy until it can go to the trash.");
    }
    if let Err(error) = change_wakes(engine, id, |home, id| wakes::Database::of(home).write(|tables| tables.remove_place(id))).await {
        eprintln!("Removing the deleted conversation's wake-ups: {error}");
    }
    if let Err(error) = engine.queues.discard(id).await {
        eprintln!("Removing the deleted conversation's saved queue: {error}");
    }
    engine.forget_words(id);
    engine.deleted_attachments(id);
}

async fn change_wakes(
    engine: &Engine,
    id: &str,
    change: impl FnOnce(&std::path::Path, &str) -> Result<(), sqlite::Error> + Send + 'static,
) -> std::io::Result<()> {
    let (home, id) = (engine.home.clone(), id.to_owned());
    tokio::task::spawn_blocking(move || change(&home, &id)).await?.map_err(std::io::Error::other)
}
