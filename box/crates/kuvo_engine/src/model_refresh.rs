//! Reopen the engine's account-backed catalogs without interrupting its work.

use std::{collections::HashSet, time::Duration};

use http::{Method, StatusCode};
use kuvo_protocol::routes::{
    get_kuvo_accounts_refreshable as refreshable, post_kuvo_accounts_provider_refresh as refresh,
};
use kuvo_server::{Access, Refusal, Registry, RouteReply};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::time::Instant;

use crate::{
    Engine, api, disk,
    lifetime::{Demand, Lease},
    sessions,
};

const PROVIDERS: &[&str] = &[
    "digitalocean",
    "github-copilot",
    "gitlab",
    "modal",
    "opencode",
];
const DUE: &str = "run/models-due.json";
/// How long a refresh closes projects that keep opening again, and its pauses between sweeps.
const REOPEN_FOR: Duration = Duration::from_secs(10);
const FIRST_LOOK: Duration = Duration::from_millis(100);
const LAST_LOOK: Duration = Duration::from_secs(2);

#[derive(Deserialize, Serialize)]
struct Due {
    engine: String,
    folders: Vec<String>,
}

fn identity(lease: &Lease) -> String {
    format!("{}:{}", lease.run.pid, lease.run.port)
}

fn unavailable() -> Refusal {
    Refusal::new(
        StatusCode::SERVICE_UNAVAILABLE,
        "The engine isn't answering. Try again in a moment.",
    )
}

fn restart_required() -> Refusal {
    Refusal::new(
        StatusCode::SERVICE_UNAVAILABLE,
        "OpenCode needs to restart before it can refresh its models.",
    )
}

fn shared_refresh(provider: &str) -> Option<&'static str> {
    match provider {
        "opencode" => Some("two minutes"),
        "digitalocean" | "github-copilot" | "modal" => Some("twenty minutes"),
        _ => None,
    }
}

async fn open(engine: &Engine, lease: &Lease) -> Result<Vec<String>, Refusal> {
    let locations = engine
        .call_raw(lease, Method::GET, "api/debug/location", None, api::WAIT)
        .await
        .map_err(|_| unavailable())?;
    let mut seen = HashSet::new();
    Ok(array(&locations)
        .into_iter()
        .flatten()
        .filter_map(|location| location["directory"].as_str())
        .filter(|folder| !folder.is_empty() && seen.insert(*folder))
        .map(str::to_owned)
        .collect())
}

fn array(value: &Value) -> Option<&Vec<Value>> {
    value.as_array().or_else(|| value["data"].as_array())
}

async fn session_locations(engine: &Engine, lease: &Lease) -> Option<HashSet<String>> {
    let active = engine
        .call_raw(lease, Method::GET, "api/session/active", None, api::WAIT)
        .await
        .ok()?;
    let sessions = api::active_ids(active.get("data")?)?;
    let mut locations = HashSet::new();
    for id in sessions {
        let session = engine
            .call::<Value>(lease, Method::GET, &sessions::path(id), None)
            .await
            .ok()?;
        locations.insert(session.pointer("/location/directory")?.as_str()?.to_owned());
    }
    Some(locations)
}

async fn close_quiet(
    engine: &Engine,
    lease: &Lease,
    folders: Vec<String>,
) -> Result<Vec<String>, Refusal> {
    let mut waiting = Vec::new();
    for folder in folders {
        if session_locations(engine, lease)
            .await
            .is_none_or(|active| active.contains(&folder))
            || crate::proxy::folder_busy(&lease, &folder).await
        {
            waiting.push(folder);
            continue;
        }
        let query = url_for_close(&folder);
        let closed = lease.request(Method::DELETE, &query)
            .timeout(Duration::from_secs(30))
            .send()
            .await;
        match closed.map(|reply| reply.status()) {
            Ok(status) if status.is_success() => {}
            Ok(StatusCode::NOT_FOUND | StatusCode::METHOD_NOT_ALLOWED) => {
                return Err(restart_required());
            }
            _ => waiting.push(folder),
        }
    }
    Ok(waiting)
}

fn url_for_close(folder: &str) -> String {
    format!(
        "api/debug/location?location%5Bdirectory%5D={}",
        api::segment(folder)
    )
}

async fn reopen_all(
    engine: &Engine,
    lease: &Lease,
    mut folders: Vec<String>,
    within: &str,
) -> Result<(), Refusal> {
    let end = Instant::now() + REOPEN_FOR;
    let mut pause = FIRST_LOOK;
    let later = || {
        Refusal::new(
            StatusCode::CONFLICT,
            format!(
                "Something's going on in a project on this computer (a run, a terminal, a command or a question waiting on you), and its engine asks for these models again only once every project is closed: they show by themselves within {within}."
            ),
        )
    };
    while !folders.is_empty() {
        let active = session_locations(engine, lease).await.ok_or_else(later)?;
        for folder in &folders {
            if active.contains(folder)
                || crate::proxy::folder_busy(&lease, folder).await
            {
                return Err(later());
            }
        }
        if !close_quiet(engine, lease, folders).await?.is_empty() {
            return Err(later());
        }
        folders = open(engine, lease).await?;
        if !folders.is_empty() {
            if Instant::now() >= end {
                return Err(Refusal::new(
                    StatusCode::CONFLICT,
                    format!(
                        "A project on this computer kept opening again as its engine closed them, so it couldn't ask for these models again now: try again in a moment, or they show by themselves within {within}."
                    ),
                ));
            }
            // OpenCode tells nothing as a client opens a location again (it has no event for it),
            // so the sweep looks again, each pause longer than the last, until the deadline.
            tokio::time::sleep(pause.min(end.saturating_duration_since(Instant::now()))).await;
            pause = (pause * 2).min(LAST_LOOK);
        }
    }
    // Reopen the default location after the engine has let the shared catalog go.
    let _ = engine
        .call_raw(lease, Method::GET, "api/model", None, api::WAIT)
        .await;
    Ok(())
}

async fn defer(engine: &Engine, lease: &Lease, waiting: &[String]) -> Result<(), Refusal> {
    let path = engine.home.join(DUE);
    let identity = identity(lease);
    let mut due = disk::read::<Due>(&path)
        .await
        .ok()
        .flatten()
        .filter(|due| due.engine == identity)
        .unwrap_or(Due {
            engine: identity,
            folders: Vec::new(),
        });
    for folder in waiting {
        if !due.folders.contains(folder) {
            due.folders.push(folder.clone());
        }
    }
    if !due.folders.is_empty() {
        disk::durable(path, due).await.map_err(|_| unavailable())?;
    }
    Ok(())
}

pub(crate) fn work_ended(kind: &str) -> bool {
    matches!(
        kind,
        "session.execution.succeeded"
            | "session.execution.failed"
            | "session.execution.interrupted"
            | "pty.exited"
            | "pty.deleted"
            | "shell.exited"
            | "shell.deleted"
            | "permission.replied"
            | "permission.rejected"
            | "form.replied"
            | "form.cancelled"
    )
}

pub(crate) fn watch(
    engine: Engine,
) -> (tokio::sync::mpsc::Sender<()>, tokio::task::JoinHandle<()>) {
    let (nudge, mut pending) = tokio::sync::mpsc::channel(1);
    let task = tokio::spawn(async move {
        let path = engine.home.join(DUE);
        while pending.recv().await.is_some() {
            if !tokio::fs::try_exists(&path).await.unwrap_or(false) {
                continue;
            }
            let _turn = engine.turn("model-refresh").await;
            if let Some(lease) = engine.opencode(Demand::Existing).await {
                settle_in_turn(&engine, &lease).await;
            }
        }
    });
    (nudge, task)
}

async fn settle_in_turn(engine: &Engine, lease: &Lease) {
    let path = engine.home.join(DUE);
    let Ok(Some(mut due)) = disk::read::<Due>(&path).await else {
        return;
    };
    if due.engine != identity(lease) {
        let _ = tokio::fs::remove_file(path).await;
        return;
    }
    let Ok(open) = open(engine, lease).await else {
        return;
    };
    due.folders.retain(|folder| open.contains(folder));
    let read = due.folders.len();
    if let Ok(waiting) = close_quiet(engine, lease, due.folders).await {
        if waiting.len() < read {
            let _ = engine
                .call_raw(lease, Method::GET, "api/model", None, api::WAIT)
                .await;
        }
        if !waiting.is_empty() {
            due.folders = waiting;
            let _ = disk::durable(path, due).await;
            return;
        }
    }
    let _ = tokio::fs::remove_file(path).await;
}

/// Whether each catalog that can be asked for again was: not one a project in use holds.
pub(crate) async fn revalidate_picker(engine: &Engine, lease: &Lease, directory: &str) -> bool {
    let _turn = engine.turn("model-refresh").await;
    let Ok(providers) = lease.get_data::<Vec<Value>>("api/provider",
            &api::folder_header(directory),
            api::WAIT,
        )
        .await
    else {
        return false;
    };
    let listed = providers
        .iter()
        .filter_map(|value| value["id"].as_str())
        .filter(|id| PROVIDERS.contains(id))
        .collect::<Vec<_>>();
    if listed.is_empty() {
        return true;
    }
    let Ok(folders) = open(engine, lease).await else {
        return false;
    };
    let shared = listed.iter().find_map(|provider| shared_refresh(provider));
    if let Some(within) = shared
        && reopen_all(engine, lease, folders.clone(), within)
            .await
            .is_ok()
    {
        return true;
    }
    if listed.contains(&"gitlab") {
        let folders = folders
            .into_iter()
            .filter(|folder| {
                directory.is_empty()
                    || std::path::Path::new(directory) == std::path::Path::new(folder)
            })
            .collect();
        if let Ok(waiting) = close_quiet(engine, lease, folders).await
            && !waiting.is_empty()
            && defer(engine, lease, &waiting).await.is_ok()
        {
            settle_in_turn(engine, lease).await;
            return false;
        }
    }
    shared.is_none()
}

async fn refresh(engine: &Engine, provider: &str) -> Result<Vec<String>, Refusal> {
    if !PROVIDERS.contains(&provider) {
        return Err(Refusal::new(
            StatusCode::CONFLICT,
            "Its models come from a catalog the engine reads again by itself: they show within a few minutes.",
        ));
    }
    let lease = engine.opencode(Demand::Existing).await.ok_or_else(|| {
        Refusal::new(StatusCode::SERVICE_UNAVAILABLE, "OpenCode isn't running.")
    })?;
    let _turn = engine.turn("model-refresh").await;
    engine
        .call_raw(&lease, Method::GET, "api/provider", None, api::WAIT)
        .await
        .map_err(|_| unavailable())?;
    let route = format!("api/integration/{}", api::segment(provider));
    engine
        .call_raw(&lease, Method::GET, &route, None, api::WAIT)
        .await
        .map_err(|error| {
            if error.missing() {
                Refusal::new(
                    StatusCode::NOT_FOUND,
                    "That provider isn't on this computer's engine any more.",
                )
            } else {
                unavailable()
            }
        })?;
    let folders = open(engine, &lease).await?;
    if let Some(within) = shared_refresh(provider) {
        reopen_all(engine, &lease, folders, within).await?;
        return Ok(Vec::new());
    }
    let waiting = close_quiet(engine, &lease, folders).await?;
    defer(engine, &lease, &waiting).await?;
    let _ = engine
        .call_raw(&lease, Method::GET, "api/model", None, api::WAIT)
        .await;
    settle_in_turn(engine, &lease).await;
    Ok(waiting)
}

pub(crate) fn register(engine: &Engine, routes: &mut Registry) {
    routes.register::<refreshable::Spec, _, _>(Access::Any, |_| async {
        Ok(RouteReply::json::<200>(sessions::typed(
            json!({ "providers": PROVIDERS }),
        )?))
    });
    let here = engine.clone();
    routes.register::<refresh::Spec, _, _>(Access::Any, move |call| {
        let here = here.clone();
        async move {
            let provider =
                percent_encoding::percent_decode_str(call.param("provider").unwrap_or_default())
                    .decode_utf8()
                    .ok()
                    .filter(|id| !id.is_empty() && !id.contains('/'))
                    .ok_or_else(|| Refusal::json(StatusCode::NOT_FOUND, json!({})))?;
            let waiting = refresh(&here, &provider).await?;
            Ok(RouteReply::json::<200>(sessions::typed(
                json!({ "waiting": waiting }),
            )?))
        }
    });
}

#[cfg(test)]
mod tests {
    //! Refresh Models on an engine-wide catalog while another client keeps opening a project
    //! again: the real route and engine, with a stand-in OpenCode server over HTTP (the outside
    //! program) whose project opens again as soon as it's closed. The clock is real.

    use std::{
        sync::{Arc, Mutex},
        time::{Duration, Instant},
    };

    use futures_util::future::BoxFuture;
    use http::{HeaderMap, Method, StatusCode};
    use kuvo_server::{Caller, DispatchRequest, LineTiming, LocalOrigin, Registry, Transport};
    use serde_json::{Value, json};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio_util::sync::CancellationToken;

    use crate::{Engine, OpenCodeServer, ServerUse};

    const PROJECT: &str = "/projects/notes";

    /// OpenCode, with one project another client opens again at once each time it's closed.
    struct Reopening {
        port: u16,
        closed: Arc<Mutex<Vec<Instant>>>,
        models: Arc<Mutex<Value>>,
        events: Mutex<Option<tokio::sync::mpsc::UnboundedSender<(String, Value)>>>,
    }

    impl Reopening {
        async fn start() -> Self {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let closed = Arc::new(Mutex::new(Vec::new()));
            let closing = closed.clone();
            let models = Arc::new(Mutex::new(json!([])));
            let listed = models.clone();
            tokio::spawn(async move {
                while let Ok((mut stream, _)) = listener.accept().await {
                    let closing = closing.clone();
                    let listed = listed.clone();
                    tokio::spawn(async move {
                        let mut asked = Vec::new();
                        let mut chunk = [0; 4096];
                        while !asked.windows(4).any(|end| end == b"\r\n\r\n") {
                            match stream.read(&mut chunk).await {
                                Ok(0) | Err(_) => return,
                                Ok(read) => asked.extend_from_slice(&chunk[..read]),
                            }
                        }
                        let line = String::from_utf8_lossy(&asked).lines().next().unwrap_or_default().to_owned();
                        let answer = if line.starts_with("DELETE /api/debug/location") {
                            closing.lock().unwrap().push(Instant::now());
                            json!(true)
                        } else if line.starts_with("GET /api/debug/location ") {
                            json!([{ "directory": PROJECT }])
                        } else if line.starts_with("GET /api/model ") {
                            json!({"data": *listed.lock().unwrap()})
                        } else if line.starts_with("GET /api/model/default ") {
                            json!({"data": null})
                        } else if matches!(line.split_whitespace().nth(1),
                            Some("/api/plugin" | "/api/provider" | "/api/integration")) {
                            json!({"data":[{"id":"opencode-go"}]})
                        } else {
                            json!({ "data": [] })
                        };
                        let body = answer.to_string();
                        let reply = format!(
                            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        let _ = stream.write_all(reply.as_bytes()).await;
                    });
                }
            });
            Self { port, closed, models, events: Mutex::default() }
        }
    }

    impl OpenCodeServer for Reopening {
        fn running(&self) -> BoxFuture<'_, Option<ServerUse>> {
            Box::pin(async {
                let (client, port) = (reqwest::Client::new(), self.port);
                Some(ServerUse {
                    pid: std::process::id(),
                    port,
                    version: "1.0.0".into(),
                    requests: Arc::new(move |method, path| {
                        client.request(method, format!("http://127.0.0.1:{port}/{path}"))
                    }),
                    opens: Arc::new(|_, _| Box::pin(async { true })),
                    held: Box::new(()),
                })
            })
        }
        fn observe(&self) -> BoxFuture<'_, Option<ServerUse>> {
            self.running()
        }
        fn start(&self) -> BoxFuture<'_, std::io::Result<ServerUse>> {
            Box::pin(async { Ok(self.running().await.expect("running")) })
        }
        fn events(&self) -> tokio::sync::mpsc::UnboundedReceiver<(String, Value)> {
            let (send, events) = tokio::sync::mpsc::unbounded_channel();
            *self.events.lock().unwrap() = Some(send);
            events
        }
    }

    #[tokio::test]
    async fn models_dev_refresh_replaces_the_live_and_offline_picker_without_a_picker_open() {
        let home = tempfile::tempdir().unwrap();
        let server = Arc::new(Reopening::start().await);
        let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap()
            .with_opencode_server(server.clone());
        let list = crate::LocalSessions::start(engine.clone());
        let flash = |name: &str| json!({"providerID":"opencode-go","id":"flash","name":name});
        *server.models.lock().unwrap() = json!([flash("1017")]);
        let before = engine.offered_here(&list, None, false).await.unwrap();
        assert_eq!(before["models"][0]["name"], "1017");

        let next = json!([flash("1214"), {"providerID":"opencode-go","id":"new"}]);
        *server.models.lock().unwrap() = next.clone();
        server.events.lock().unwrap().as_ref().unwrap()
            .send(("models-dev.refreshed".into(), json!({}))).unwrap();
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                let raw = engine.catalogs.kept(&engine).await.unwrap();
                if json!(raw.models) == next { break; }
                tokio::task::yield_now().await;
            }
        }).await.expect("updated inventory on disk");
        let live = engine.offered_here(&list, None, false).await.unwrap();
        assert_eq!(live["models"].as_array().unwrap().len(), 2);
        let restarted = Engine::new(home.path().to_owned(), Default::default()).unwrap();
        let list = crate::LocalSessions::start(restarted.clone());
        let offline = restarted.offered_here(&list, None, false).await.unwrap();
        assert_eq!(offline["models"], live["models"]);
    }

    /// A person's look asks OpenCode itself, whatever was read a moment ago. One it can't answer
    /// leaves the kept list, and the time it's from, as they were.
    #[tokio::test]
    async fn a_look_for_new_models_is_never_answered_from_a_moment_ago() {
        let home = tempfile::tempdir().unwrap();
        let server = Arc::new(Reopening::start().await);
        let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap()
            .with_opencode_server(server.clone());
        let list = crate::LocalSessions::start(engine.clone());
        let model = |id: &str| json!({"providerID":"opencode-go","id":id,"name":id});
        let ids = |listed: &crate::EngineModels| listed.models.iter().map(|(_, id, _)| id.clone()).collect::<Vec<_>>();
        *server.models.lock().unwrap() = json!([model("flash")]);
        engine.offered_here(&list, None, false).await.unwrap();
        *server.models.lock().unwrap() = json!([model("flash"), model("new")]);
        let asked = engine.ask_models().await.expect("OpenCode answered");
        assert_eq!(ids(&asked), ["flash", "new"]);
        assert!(asked.listed_at.is_some());

        *server.models.lock().unwrap() = json!("not a list");
        assert!(engine.ask_models().await.is_none());
        let kept = engine.kept_models().await.expect("the kept list");
        assert_eq!((ids(&kept), kept.listed_at), (ids(&asked), asked.listed_at));
    }

    /// OpenCode says nothing as a project opens again, so the refresh looks again: soon at first
    /// (a reopening that's quick to settle is caught quickly), then less often, and gives up at
    /// its ten seconds with its reason rather than closing the project for good.
    #[tokio::test]
    async fn a_refresh_looks_again_less_often_and_stops_at_its_deadline_as_a_project_keeps_opening() {
        let home = tempfile::tempdir().unwrap();
        let opencode = Reopening::start().await;
        let closed = opencode.closed.clone();
        let engine = Engine::new(home.path().to_owned(), Default::default())
            .unwrap()
            .with_opencode_server(Arc::new(opencode));
        let mut routes = Registry::new();
        engine.register(&mut routes);
        let routes = routes.build(LineTiming::default());
        let began = Instant::now();
        let answer = routes
            .dispatch(
                DispatchRequest {
                    method: Method::POST,
                    path: "kuvo/accounts/github-copilot/refresh".into(),
                    headers: HeaderMap::new(),
                    body: "{}".into(),
                    caller: Caller::Local(Transport::Http { origin: LocalOrigin::App, internal: false }),
                },
                CancellationToken::new(),
            )
            .await;
        let took = began.elapsed();
        assert_eq!(answer.status, StatusCode::CONFLICT);
        let said: Value = serde_json::from_slice(&answer.checked_body("POST", "kuvo/accounts/github-copilot/refresh").await).unwrap();
        assert_eq!(
            said["message"],
            "A project on this computer kept opening again as its engine closed them, so it couldn't ask for these models again now: try again in a moment, or they show by themselves within twenty minutes."
        );
        assert!(took >= super::REOPEN_FOR, "gave up after {took:?}");
        let closed = closed.lock().unwrap().clone();
        let gaps: Vec<_> = closed.windows(2).map(|pair| pair[1] - pair[0]).collect();
        // (Once at 500 ms each time: 20 closes, the first again only after 500 ms.)
        assert!(gaps[0] < Duration::from_millis(400), "looked again after {:?}", gaps[0]);
        assert!(closed.len() <= 12, "closed it {} times: {gaps:?}", closed.len());
    }
}
