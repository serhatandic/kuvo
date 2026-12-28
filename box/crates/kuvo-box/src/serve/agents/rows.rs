//! Settings › Accounts' rows, the agents' program updates and update notices, and the agents'
//! events (`kuvo/agents/api/event`).

pub(super) mod output;

use kuvo_os::timer_fires::{self, Timer};
use std::time::Duration;

use bytes::Bytes;
use kuvo_agents::{
    account_rows::{AccountRows, Refused, Versions},
    feed::{Feed, FeedEvent},
    program_updates::Target,
    session_runs::SessionRuns,
    session_store::SessionStore,
};
use kuvo_protocol::routes::{
    delete_kuvo_agents_api_integration_provider_install as cancel_install,
    delete_kuvo_agents_api_kuvo_updates_notices_id as seen_notice,
    delete_kuvo_agents_api_kuvo_updates_provider as forget_update,
    get_kuvo_agents_api_event as events, get_kuvo_agents_api_integration as list,
    get_kuvo_agents_api_integration_provider as one,
    get_kuvo_agents_api_kuvo_updates_notices as notices, get_kuvo_models_look as look,
    post_kuvo_agents_api_integration_provider_install as install,
    post_kuvo_agents_api_kuvo_updates as update_all,
    post_kuvo_agents_api_kuvo_updates_provider as update_one,
    post_kuvo_agents_check_updates as check_updates,
    post_kuvo_agents_early_versions as early_versions, post_kuvo_models_look as look_again,
};
use kuvo_store::message_origin::{groups_word, persons_word};
use kuvo_server::{Access, Refusal, Registry, RouteReply};
use serde_json::{Value, json};

use super::{located, provider};

fn answer<T: serde::de::DeserializeOwned>(value: Value) -> Result<T, Refusal> {
    serde_json::from_value(value).map_err(|error| super::refuse(error.into()))
}

fn refused(refused: Refused) -> Refusal {
    let status =
        http::StatusCode::from_u16(refused.status).unwrap_or(http::StatusCode::SERVICE_UNAVAILABLE);
    Refusal::new(status, refused.message)
}

/// A query parameter's value.
fn query<'a>(path: &'a str, name: &str) -> Option<&'a str> {
    path.split_once('?')?.1.split('&').find_map(|pair| {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        (key == name).then_some(value)
    })
}

/// The conversation's folder, as its events say where they're from.
async fn directory(store: &SessionStore, session: &str) -> Option<String> {
    let header = store.read(session).await.ok()??;
    header.directory().map(str::to_owned)
}

const BACKGROUND_CHANGED: &str = "session.background.updated";

/// What each conversation's agent keeps going changed.
fn follow_background(feed: Feed, store: SessionStore) {
    tokio::spawn(async move {
        let background = store.background().clone();
        let mut changes = background.changes();
        let mut before = background.work(true);
        while changes.changed().await.is_ok() {
            let now = background.work(true);
            let changed: Vec<String> = before
                .keys()
                .chain(now.keys())
                .filter(|session| before.get(*session) != now.get(*session))
                .cloned()
                .collect::<std::collections::BTreeSet<_>>()
                .into_iter()
                .collect();
            for session in changed {
                let directory = directory(&store, &session).await;
                feed.emit_from(
                    BACKGROUND_CHANGED,
                    json!({ "sessionID": session }),
                    directory,
                );
            }
            before = now;
        }
    });
}

/// The agents with a turn under way: an update of theirs shows once it ends.
async fn working(runs: Option<&SessionRuns>, store: &SessionStore) -> Vec<String> {
    let Some(runs) = runs else { return Vec::new() };
    let mut programs = Vec::new();
    for session in runs.running().iter() {
        let Ok(Some(header)) = store.read(session).await else { continue };
        let provider = header.shared_fields().get("model").and_then(|model| model["providerID"].as_str());
        if let Some(program) = provider.and_then(kuvo_agents::accounts::Provider::model_kind)
            && !programs.iter().any(|each| each == program)
        {
            programs.push(program.to_owned());
        }
    }
    programs
}

pub(crate) fn register(
    home: std::path::PathBuf,
    rows: AccountRows,
    runs: Option<SessionRuns>,
    store: SessionStore,
    engine: kuvo_engine::Engine,
    peers: kuvo_peers::setup_lists::Reader,
    routes: &mut Registry,
) {
    follow_background(rows.feed().clone(), store.clone());
    let listing = rows.clone();
    routes.register::<list::Spec, _, _>(Access::Any, move |call| {
        let rows = listing.clone();
        let home = home.clone();
        async move {
            // `fresh`: asked anew (you refreshed, or came back to the app).
            let fresh = query(&call.request.path, "fresh") == Some("1");
            let passive = query(&call.request.path, "passive") == Some("1");
            // On Windows that's one read of the registry, and an installer that ran after Kuvo
            // started has changed only what's there, so every listing takes it.
            if (fresh || cfg!(windows)) && !passive {
                kuvo_agents::login_path::refresh(&home).await;
            }
            let data = if passive {
                rows.list_passive().await
            } else if query(&call.request.path, "deferVersions") == Some("1") {
                // (`versions=known`: for the setup's other computers, which start nothing here.)
                let known = query(&call.request.path, "versions") == Some("known");
                rows.list_deferred(if known { Versions::Known } else { Versions::Later }).await
            } else {
                rows.list(fresh).await
            };
            Ok(RouteReply::json::<200>(answer(located(json!(data)))?))
        }
    });

    let reading = rows.clone();
    routes.register::<one::Spec, _, _>(Access::Any, move |call| {
        let rows = reading.clone();
        async move {
            let provider = provider(call.param("provider"))?;
            let Some(row) = rows.one(&provider).await else {
                return Err(Refusal::new(
                    http::StatusCode::NOT_FOUND,
                    format!("No agent {provider}."),
                ));
            };
            Ok(RouteReply::json::<200>(answer(located(row))?))
        }
    });

    let installing = rows.clone();
    routes.register::<install::Spec, _, _>(Access::Any, move |call| {
        let rows = installing.clone();
        async move {
            let provider = provider(call.param("provider"))?;
            // (`join=1`: only waits for the one under way.)
            let result = if query(&call.request.path, "join") == Some("1") {
                rows.await_install(&provider).await
            } else {
                rows.install(&provider).await
            }
            .map_err(refused)?;
            Ok(RouteReply::json::<200>(answer(json!({ "data": result }))?))
        }
    });

    let cancelling = rows.clone();
    routes.register::<cancel_install::Spec, _, _>(Access::Any, move |call| {
        let rows = cancelling.clone();
        async move {
            let provider = provider(call.param("provider"))?;
            rows.cancel_install(&provider).await.map_err(refused)?;
            Ok(RouteReply::json::<200>(answer(json!({}))?))
        }
    });

    let all = rows.clone();
    routes.register::<update_all::Spec, _, _>(Access::Any, move |_call| {
        let rows = all.clone();
        async move {
            let updating = rows.update_all().await;
            Ok(RouteReply::json::<200>(answer(
                json!({ "data": { "updating": updating } }),
            )?))
        }
    });

    let updating = rows.clone();
    routes.register::<update_one::Spec, _, _>(Access::Any, move |call| {
        let rows = updating.clone();
        async move {
            let provider = provider(call.param("provider"))?;
            let updating = rows.update(&provider).map_err(refused)?;
            Ok(RouteReply::json::<200>(answer(
                json!({ "data": { "updating": updating } }),
            )?))
        }
    });

    let forgetting = rows.clone();
    routes.register::<forget_update::Spec, _, _>(Access::Any, move |call| {
        let rows = forgetting.clone();
        async move {
            let provider = provider(call.param("provider"))?;
            let at = query(&call.request.path, "at").and_then(|at| at.parse().ok());
            rows.forget(&provider, at).map_err(refused)?;
            Ok(RouteReply::json::<200>(answer(json!({}))?))
        }
    });

    let (looking, turns, sessions) = (rows.clone(), runs.clone(), store.clone());
    routes.register::<look::Spec, _, _>(Access::Any, move |_call| {
        let (rows, runs, store) = (looking.clone(), turns.clone(), sessions.clone());
        async move {
            let look = rows.look(&working(runs.as_ref(), &store).await).await;
            Ok(RouteReply::json::<200>(answer(json!(look))?))
        }
    });

    let (asking, turns, sessions) = (rows.clone(), runs.clone(), store.clone());
    routes.register::<look_again::Spec, _, _>(Access::Any, move |call| {
        let (rows, runs, store) = (asking.clone(), turns.clone(), sessions.clone());
        async move {
            rows.look_again(call.body.provider.as_deref()).await;
            let look = rows.look(&working(runs.as_ref(), &store).await).await;
            Ok(RouteReply::json::<200>(answer(json!(look))?))
        }
    });

    let checking = rows.clone();
    routes.register::<check_updates::Spec, _, _>(Access::Any, move |call| {
        let rows = checking.clone();
        async move {
            rows.check_again(call.body.provider.as_deref());
            Ok(RouteReply::json::<200>(answer(json!({}))?))
        }
    });

    let early = rows.clone();
    routes.register::<early_versions::Spec, _, _>(Access::Any, move |call| {
        let rows = early.clone();
        async move {
            let provider = provider(Some(&call.body.provider))?;
            match call.body.field_do.as_str() {
                "get" => rows.move_to(&provider, Target::Early).map(drop),
                "back" => rows.move_to(&provider, Target::Normal).map(drop),
                _ => return Err(Refusal::new(http::StatusCode::BAD_REQUEST, "This version of Kuvo can’t do that.")),
            }
            .map_err(refused)?;
            Ok(RouteReply::json::<200>(answer(json!({}))?))
        }
    });

    let served = rows.clone();
    routes.register::<notices::Spec, _, _>(Access::Any, move |_call| {
        let rows = served.clone();
        let peers = peers.clone();
        async move {
            let view = peers.view();
            let notices: Vec<_> = rows
                .notices()
                .into_iter()
                .filter(|notice| !view.update_acknowledged(&notice.id))
                .collect();
            Ok(RouteReply::json::<200>(answer(
                json!({ "data": { "notices": notices } }),
            )?))
        }
    });

    let seeing = rows.clone();
    routes.register::<seen_notice::Spec, _, _>(Access::Any, move |call| {
        let rows = seeing.clone();
        async move {
            let given = call.param("id").unwrap_or_default();
            let id = percent_encoding::percent_decode_str(given).decode_utf8_lossy();
            rows.seen(&id).map_err(|_| {
                Refusal::new(
                    http::StatusCode::SERVICE_UNAVAILABLE,
                    "Could not save the update as seen.",
                )
            })?;
            Ok(RouteReply::json::<200>(answer(json!({}))?))
        }
    });

    routes.register::<events::Spec, _, _>(Access::Any, move |call| {
        use kuvo_protocol::events::Scope;
        let scope = Scope::requested(&call.request.path);
        let output = output::step(&call.request.path, &scope);
        let mut changes = (matches!(scope, Scope::Conversation(_))
            && query(&call.request.path, "changes") == Some("append")).then(|| Changes { folded: output::requested(&call.request.path), ..Changes::default() });
        let mut feed = rows.feed().subscribe();
        let mut turns = runs.as_ref().filter(|_| !matches!(scope, Scope::Models)).map(SessionRuns::events);
        let mut lines = engine.activity_changes();
        let store = store.clone();
        let engine = engine.clone();
        async move {
            if let Some(step) = output {
                return Ok(RouteReply::stream::<200>("text/event-stream", output::follow(store, engine, step, call.cancel)));
            }
            Ok(RouteReply::stream::<200>(
                "text/event-stream",
                async_stream::stream! {
                    yield Ok(said("server.connected", json!({}), None));
                    // (Each conversation's folder, read once: streamed pieces come many to a turn.)
                    let mut folders = Folders::default();
                    let mut bots = BotTurns::default();
                    let mut beat = timer_fires::interval_at(Timer::WireSse,
                        tokio::time::Instant::now() + HEARTBEAT,
                        HEARTBEAT,
                    );
                    loop {
                        let next = tokio::select! {
                            // (In this order: a turn's start and end are told before what its line says.)
                            biased;
                            () = call.cancel.cancelled() => break,
                            _ = beat.tick() => Some(said("server.heartbeat", json!({}), None)),
                            // One that fell behind ends: its client follows it again and reads what
                            // it missed, rather than showing a run that ended as still running.
                            event = feed.recv() => match event {
                                // The append transcript gets the tool events and the bot's
                                // live line. Activity follows the running commands separately.
                                Ok(event) if !scope.wants(&event.kind, &event.data)
                                    || (changes.is_some() && matches!(event.kind.as_str(), "session.tool.input.ended" | BACKGROUND_CHANGED)) => None,
                                Ok(FeedEvent { kind, mut data, directory }) => match bots.hear(&engine, &kind, &data).await {
                                    Hears::It => {
                                        if let Some(c) = &mut changes && c.repeated(&store, &kind, &mut data).await { continue; }
                                        mark_live(&engine, &kind, &mut data, changes.as_mut()).await;
                                        Some(said(&kind, data, directory))
                                    }
                                    Hears::ToRead(session) => Some(said(READ_AGAIN, session, directory)),
                                    Hears::Nothing => None,
                                },
                                Err(_) => break,
                            },
                            event = async { turns.as_mut()?.recv().await.ok() }, if turns.is_some() => {
                                match event {
                                    Some(event) => {
                                        if let kuvo_agents::inbox::InboxEvent::Told { session, .. } = &event
                                            && let Scope::Conversation(asked) = &scope && asked != session
                                        {
                                            continue;
                                        }
                                        let (session, kind, mut data) = event.engine_words();
                                        // InputEnded repeats the JSON in the immediately following Called.
                                        if !scope.wants(kind, &data) || (changes.is_some() && kind == "session.tool.input.ended") {
                                            continue;
                                        }
                                        let folder = folder_of(&store, &mut folders, session).await;
                                        // (A turn's end is told whatever it held, after what it held.)
                                        let hears = bots.hear(&engine, kind, &data).await;
                                        let ends = kind.starts_with(EXECUTION);
                                        if ends && let Hears::ToRead(session) = &hears {
                                            yield Ok(said(READ_AGAIN, session.clone(), folder.clone()));
                                        }
                                        match hears {
                                            Hears::ToRead(session) if !ends => Some(said(READ_AGAIN, session, folder)),
                                            Hears::Nothing => None,
                                            _ => {
                                                if let Some(c) = &mut changes && c.repeated(&store, kind, &mut data).await { continue; }
                                                mark_live(&engine, kind, &mut data, changes.as_mut()).await;
                                                bots.say_whose(session, kind, &mut data);
                                                Some(said(kind, data, folder))
                                            }
                                        }
                                    }
                                    None => break,
                                }
                            }
                            // What a running turn's line says, as it changes.
                            Some((session, data)) = lines.recv() => {
                                if !scope.wants(kuvo_engine::ACTIVITY_CHANGED, &data) {
                                    continue;
                                }
                                let folder = folder_of(&store, &mut folders, &session).await;
                                Some(said(kuvo_engine::ACTIVITY_CHANGED, data, folder))
                            }
                        };
                        if let Some(next) = next {
                            yield Ok(next);
                        }
                    }
                },
            ))
        }
    });
}

type Folders = std::collections::HashMap<String, Option<String>>;

async fn folder_of(store: &SessionStore, folders: &mut Folders, session: &str) -> Option<String> {
    if let Some(folder) = folders.get(session) {
        return folder.clone();
    }
    let folder = directory(store, session).await;
    folders.insert(session.to_owned(), folder.clone());
    folder
}

/// What has a client read a conversation again.
const READ_AGAIN: &str = "session.message.updated";
const EXECUTION: &str = "session.execution.";

/// What a client hears of an event.
pub(super) enum Hears {
    It,
    Nothing,
    /// That there's more to read: what follows says the session.
    ToRead(Value),
}

/// The bots' turns that a follower of the events hears nothing of while they do what isn't for the
/// person (`Engine::live_turn`), by conversation: once some of it is, or they're over and it is,
/// its page is to be read again.
#[derive(Default)]
pub(super) struct BotTurns(std::collections::HashMap<String, Follows>);

enum Follows {
    /// Not a bot's conversation.
    Whole,
    /// A bot's turn: what was known of it last.
    Turn(kuvo_engine::LiveTurn),
}

impl BotTurns {
    pub(super) async fn hear(&mut self, engine: &kuvo_engine::Engine, kind: &str, data: &Value) -> Hears {
        let Some(session) = data["sessionID"].as_str() else { return Hears::It };
        let begins = matches!(kind, "session.execution.started" | "session.inbox.delivered");
        let told = matches!(kind, "session.step.started" | "session.step.ended" | "session.step.failed" | "session.tool.called" | "session.tool.success" | "session.tool.failed" | READ_AGAIN)
            || kind.starts_with(EXECUTION);
        let streamed = ["session.text.", "session.reasoning.", "session.tool.", "session.compaction."].iter().any(|of| kind.starts_with(of));
        if !(begins || told || streamed) {
            return Hears::It;
        }
        let was = match self.0.get(session) {
            Some(Follows::Whole) => return Hears::It,
            Some(Follows::Turn(turn)) => Some(turn.clone()),
            None => None,
        };
        // (Nothing of a turn that's theirs is held back, up to the next one.)
        let now = match &was {
            Some(turn) if turn.theirs && !begins => turn.clone(),
            Some(turn) if !begins && !told => turn.clone(),
            _ => match engine.live_turn(session).await {
                Ok(None) => {
                    self.0.insert(session.to_owned(), Follows::Whole);
                    return Hears::It;
                }
                Ok(Some(turn)) => turn,
                Err(()) => return Hears::It,
            },
        };
        let theirs = now.theirs;
        let over = kind.starts_with(EXECUTION) && kind != "session.execution.started";
        // (What came to the bot in it isn't theirs to read; a group chat's turn is named by it.)
        let others = kind == "session.inbox.delivered" && !persons_word(&data["message"]) && !groups_word(&data["message"]);
        // (Where what a client has read isn't known, what's shown by now may be news to it.)
        let more = was.map_or(0, |was| was.shown) != now.shown;
        match over {
            true => self.0.remove(session),
            false => self.0.insert(session.to_owned(), Follows::Turn(now)),
        };
        match theirs {
            true if others => Hears::Nothing,
            true => Hears::It,
            false if more => Hears::ToRead(json!({ "sessionID": session })),
            // (That one may be about a message of an earlier turn.)
            false if kind.starts_with(EXECUTION) || kind == READ_AGAIN => Hears::It,
            false => Hears::Nothing,
        }
    }
}

impl BotTurns {
    /// Whether a bot's turn is one it's at by itself (`unasked`), said as it starts and as a message
    /// comes to it: known before anything is drawn of it. And why it is (`why`), once, as it starts.
    pub(super) fn say_whose(&self, session: &str, kind: &str, data: &mut Value) {
        if matches!(kind, "session.execution.started" | "session.inbox.delivered")
            && let Some(Follows::Turn(turn)) = self.0.get(session)
        {
            data["unasked"] = json!(!turn.theirs);
            if let Some(why) = turn.why.as_ref().filter(|_| kind == "session.execution.started") {
                data["why"] = json!(why);
            }
        }
    }
}

/// Per subscription, only marks for calls still running. Keep no output or
/// transcript in the feed. An append refers to an exact, checked prefix.
#[derive(Default)]
struct Changes {
    folded: bool,
    calls: std::collections::HashMap<(String, String), Call>,
}

#[derive(Default)]
struct Call {
    progress: Option<String>,
    name: Option<String>,
    streamed: Option<sha2::Sha256>,
    input: Option<String>,
    output: Option<(usize, String)>,
}

fn check(value: &Value) -> String {
    kuvo_wire::keys::encode(&kuvo_wire::json::digest(value))
}

impl Call {
    fn append(&self, words: &str) -> Option<Value> {
        let (at, before) = self.output.as_ref()?;
        let prefix = words.get(..*at)?;
        (check(&json!(prefix)) == *before).then(|| json!({"at":at, "check":before, "delta":&words[*at..]}))
    }

    fn output(&mut self, state: &mut Value, data: &mut Value) {
        let Some(output) = state.pointer("/metadata/output").filter(|value| value.is_string()) else {
            // Some commands finish with the printed words only in content.
            if let Some(parts) = state.get_mut("content").and_then(Value::as_array_mut)
                && let [part] = parts.as_mut_slice()
                && part["type"] == "text"
                && let Some(mut append) = part["text"].as_str().and_then(|text| self.append(text))
            {
                append["result"] = true.into();
                part.as_object_mut().unwrap().remove("text");
                data["output"] = append;
            }
            self.output = None;
            return;
        };
        let words = output.as_str().unwrap();
        let next = (words.len(), check(output));
        // Some adapters return the same output as the tool's text result.
        // Name the places it belongs instead of serializing the result twice.
        let mut copies = Vec::new();
        for (index, part) in state["content"].as_array().into_iter().flatten().enumerate() {
            if part["type"] == "text" && part["text"] == *output {
                copies.push(index);
            }
        }
        let append = self.append(words);
        self.output = Some(next);
        if let Some(append) = append {
            state["metadata"].as_object_mut().unwrap().remove("output");
            data["output"] = append;
        }
        if !copies.is_empty() {
            for &i in &copies {
                state["content"][i].as_object_mut().unwrap().remove("text");
            }
            data["outputParts"] = json!(copies);
        }
    }
}

impl Changes {
    /// The first output makes a running command expandable. Further output
    /// alone leaves the closed row exactly as it was.
    async fn repeated(&mut self, store: &SessionStore, kind: &str, data: &mut Value) -> bool {
        if !self.folded || kind != "session.tool.progress" { return false; }
        let (Some(row), Some(id)) = (data["assistantMessageID"].as_str(), data["id"].as_str()) else { return false };
        let call = self.calls.entry((row.to_owned(), id.to_owned())).or_default();
        // A reader joining mid-command missed its name. Look it up once so
        // a different tool's progress keeps its own metadata.
        if call.name.is_none() && let Some(session) = data["sessionID"].as_str()
            && let Ok(Some(saved)) = store.message(session, row).await
        {
            call.name = saved["content"].as_array().into_iter().flatten()
                .find(|part| part["id"] == id).and_then(|part| part["name"].as_str()).map(str::to_owned);
        }
        if !matches!(call.name.as_deref(), Some("bash" | "shell")) { return false; }
        if let Some(metadata) = data["metadata"].as_object_mut()
            && metadata.remove("output").is_some()
        {
            metadata.insert("outputDeferred".into(), true.into());
        }
        let mark = check(&data["metadata"]);
        let repeated = call.progress.as_ref() == Some(&mark);
        call.progress = Some(mark);
        repeated
    }

    fn mark(&mut self, kind: &str, data: &mut Value, tool: Option<Value>) {
        use sha2::Digest;
        let row = data["assistantMessageID"].as_str().unwrap_or_default();
        match kind {
            "session.text.ended" | "session.reasoning.ended" => {
                if let Some(text) = data.as_object_mut().and_then(|object| object.remove("text")) {
                    data["textCheck"] = check(&text).into();
                }
            }
            "session.step.ended" | "session.step.failed" => {
                self.calls.retain(|(step, _), _| step != row);
                data["marked"] = true.into();
            }
            "session.tool.input.started" => {
                // The call itself carries the input. Its name came with the start.
                if let (Some(id), Some(name)) = (data["id"].as_str(), data["name"].as_str()) {
                    self.calls.entry((row.to_owned(), id.to_owned())).or_default().name = Some(name.to_owned());
                }
            }
            "session.tool.input.delta" => {
                if let (Some(id), Some(delta)) = (data["id"].as_str(), data["delta"].as_str()) {
                    let call = self.calls.entry((row.to_owned(), id.to_owned())).or_default();
                    call.streamed.get_or_insert_default().update(delta.as_bytes());
                }
            }
            "session.tool.called" | "session.tool.success" | "session.tool.failed" | "session.tool.progress" => {
                let Some(id) = data["id"].as_str() else { return };
                let key = (row.to_owned(), id.to_owned());
                if kind == "session.tool.progress" {
                    let mut state = json!({"metadata": data["metadata"].take()});
                    self.calls.entry(key).or_default().output(&mut state, data);
                    data["metadata"] = state["metadata"].take();
                    return;
                }
                let called = kind == "session.tool.called";
                let mut call = self.calls.remove(&key).unwrap_or_default();
                // No saved tool and no name from the writer: a real gap.
                let Some(mut tool) = tool else { return };
                if self.folded {
                    if let Some(name) = tool["name"].as_str() { call.name = Some(name.to_owned()); }
                    output::fold(&mut tool);
                }
                let state = &mut tool["state"];
                if let Some(input) = state.get("input") {
                    let mark = check(input);
                    let streamed = call.streamed.take().is_some_and(|hash| {
                        hash.finalize() == sha2::Sha256::digest(input.to_string().as_bytes())
                    });
                    if (called && streamed) || (!called && call.input.as_ref() == Some(&mark)) {
                        state.as_object_mut().unwrap().remove("input");
                        data["inputCheck"] = mark.clone().into();
                    }
                    call.input = Some(mark);
                }
                call.output(state, data);
                if called {
                    self.calls.insert(key, call);
                }
                for field in ["name", "input", "metadata", "content", "error"] {
                    data.as_object_mut().unwrap().remove(field);
                }
                data["tool"] = tool;
            }
            _ if kind.starts_with(EXECUTION) => self.calls.clear(),
            _ => {}
        }
    }
}

/// Word the event with the same function as a page read, before taking out
/// anything the subscriber already has.
async fn mark_live(engine: &kuvo_engine::Engine, kind: &str, data: &mut Value, changes: Option<&mut Changes>) {
    let mut tool = None;
    let called = kind == "session.tool.called";
    let result = matches!(kind, "session.tool.success" | "session.tool.failed");
    if called || result || matches!(kind, "session.reasoning.started" | "session.tool.input.started") {
        let (Some(session), Some(row)) = (data["sessionID"].as_str(), data["assistantMessageID"].as_str()) else { return };
        let state = changes.as_ref().filter(|_| called || result).map(|_| {
            let mut state = json!({"status": if called { "running" } else if kind == "session.tool.failed" { "error" } else { "completed" }});
            for field in ["input", "metadata", "content", "error"] {
                if let Some(value) = data.get(field) {
                    state[field] = value.clone();
                }
            }
            state
        });
        let (groups, part) = engine.live_step(session, row, data["id"].as_str().zip(state.as_ref())).await;
        tool = part;
        // If the stored marks aren't available, the writer still gave us the
        // tool. Word just that part. The checked final read supplies any later
        // marks, without asking the reader to fetch a page for one label.
        if tool.is_none() && let (Some(id), Some(state), Some(changes)) = (data["id"].as_str(), state, changes.as_ref()) {
            let name = data["name"].as_str().or_else(|| {
                changes.calls.get(&(row.to_owned(), id.to_owned()))?.name.as_deref()
            });
            if let Some(name) = name.filter(|name| !name.is_empty()) {
                let part = json!({"type":"tool","id":id,"name":name,"state":state});
                let one = json!({"type":"assistant","id":row,"content":[part]});
                tool = engine.shown_rows(session, vec![one]).await.pop()
                    .and_then(|mut row| row["content"].as_array_mut()?.pop());
            }
        }
        if let Some(groups) = groups {
            data["stepGroups"] = groups;
        }
    }
    if let Some(changes) = changes {
        changes.mark(kind, data, tool);
    }
}

#[cfg(test)]
#[tokio::test]
async fn a_label_without_its_saved_row_still_travels_as_one_tool() {
    let home = tempfile::tempdir().unwrap();
    let engine = kuvo_engine::Engine::new(home.path().to_owned(), Default::default()).unwrap();
    let mut changes = Changes::default();
    let event = json!({"sessionID":"ses_test","assistantMessageID":"step","id":"call"});
    let mut start = event.clone();
    start["name"] = json!("shell");
    mark_live(&engine, "session.tool.input.started", &mut start, Some(&mut changes)).await;
    let mut call = event.clone();
    call["input"] = json!({"command":"make"});
    let original = call.clone();
    mark_live(&engine, "session.tool.called", &mut call, None).await;
    assert_eq!(call, original);
    mark_live(&engine, "session.tool.called", &mut call, Some(&mut changes)).await;
    assert_eq!(call["tool"]["name"], "shell");
    assert_eq!(call["tool"]["state"]["input"], original["input"]);
    let mut result = start;
    result["input"] = original["input"].clone();
    result["content"] = json!([{"type":"text","text":"done"}]);
    mark_live(&engine, "session.tool.success", &mut result, Some(&mut changes)).await;
    assert_eq!(result["tool"]["state"]["content"][0]["text"], "done");
    assert_eq!(result["inputCheck"], check(&original["input"]));
    assert!(changes.calls.is_empty());
    // A call with no start and no source has no name. Leave the ordinary
    // event intact so a reader with a real gap can recover.
    let mut missed = original.clone();
    mark_live(&engine, "session.tool.called", &mut missed, Some(&mut changes)).await;
    assert_eq!(missed, original);
}

/// How often a feed with nothing to say says it's there.
const HEARTBEAT: Duration = Duration::from_secs(15);

/// An event as the feed says it: `data: {id, type, created, data, location?}`.
fn said(kind: &str, data: Value, directory: Option<String>) -> Bytes {
    let mut event = json!({
        "id": format!("evt_{}", uuid_like()),
        "type": kind,
        "created": kuvo_store::now_ms(),
        "data": data,
    });
    if let Some(directory) = directory {
        event["location"] = json!({ "directory": directory });
    }
    Bytes::from(format!("data: {event}\n\n"))
}

/// A unique enough id for one event.
fn uuid_like() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let now = kuvo_store::since_epoch().as_nanos() as i128;
    format!("{now:x}{:06x}", NEXT.fetch_add(1, Ordering::Relaxed))
}
