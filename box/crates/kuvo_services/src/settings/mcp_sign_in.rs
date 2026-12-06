//! A server's sign-in that Your Servers leads (PROTOCOL.md, "A box's settings", `flow`): the box's
//! own (`kuvo_agents::mcp_oauth`), whose tokens it keeps and refreshes and the tools relay hands
//! every agent. OpenCode isn't started for it. Started as a server that asks for one is added, or
//! from its row's Sign In; its page is opened by the client that started it, on its own computer.
//! That page returns to an address the box listens on, on this computer, for as long as the flow
//! waits: from another computer, the address it ended on is forwarded or pasted back and loaded
//! here. A flow is the box's while it runs, shown for a while once it ended.

use std::{
    collections::HashMap,
    convert::Infallible,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use bytes::Bytes;
use http::{Response, StatusCode};
use http_body_util::Full;
use hyper::{body::Incoming, service::service_fn};
use hyper_util::rt::TokioIo;
use kuvo_agents::{
    mcp_oauth::{McpSignIns, OAuthError, Pending, Settings as OAuthSettings},
    tool_relay::sign_ins,
};
use kuvo_server::Refusal;
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

use super::{Context, Settings, refused};
use crate::sign_in_return::{Followed, callback_of, failure_words, is_return, loopback};

/// How long a flow that ended is still shown, so you see it went through (or why not).
const ENDED_SHOWN: Duration = Duration::from_secs(120);
/// How long a sign-in waits for its page to return.
const WAITS_AT_MOST: Duration = Duration::from_secs(15 * 60);
/// Where its page returns to, on an address the box picks.
const RETURN_PATH: &str = "/mcp/oauth/callback";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum State {
    Waiting,
    Done,
    Failed,
}

/// A row's sign-in: its server, the page it opens, how it stands and, once it ended, why.
#[derive(Clone, Debug)]
pub(super) struct Flow {
    pub row: String,
    pub id: String,
    pub server: String,
    pub url: Option<String>,
    pub state: State,
    pub line: Option<String>,
    owner: Option<Owner>,
    ended: Option<Instant>,
    /// Its page returned, and the code is being exchanged: taken once.
    finishing: bool,
}

/// Identity of the client that started a remote flow. Pairings come from the authenticated
/// transport; over SSH the process's sign-in client ID distinguishes otherwise local callers.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Owner {
    Paired([u8; 32]),
    Client(String),
}

fn owner(ctx: &Context) -> Option<Owner> {
    if let Some(pairing) = ctx.request.caller.pairing() {
        return Some(Owner::Paired(pairing.key));
    }
    let client = ctx.request.headers.get("x-kuvo-sign-in-client")?.to_str().ok()?;
    (client.len() == 32 && client.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)))
        .then(|| Owner::Client(client.to_owned()))
}

/// The sign-ins this box leads, one a row, and what stops each one's return address.
#[derive(Default)]
pub(super) struct SignIns {
    flows: Mutex<Vec<Flow>>,
    stops: Mutex<HashMap<String, CancellationToken>>,
}

impl SignIns {
    fn flows(&self) -> std::sync::MutexGuard<'_, Vec<Flow>> {
        self.flows.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn stop(&self, id: &str) {
        if let Some(stop) = self.stops.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).remove(id) {
            stop.cancel();
        }
    }

    /// The flows now: one that ended a while ago is gone.
    pub(super) fn now(&self) -> Vec<Flow> {
        let mut flows = self.flows();
        flows.retain(|flow| flow.ended.is_none_or(|ended| ended.elapsed() < ENDED_SHOWN));
        flows.clone()
    }

    fn keep(&self, flow: Flow) {
        let before = {
            let mut flows = self.flows();
            let before = flows.iter().filter(|each| each.row == flow.row).map(|each| each.id.clone()).collect::<Vec<_>>();
            flows.retain(|each| each.row != flow.row);
            flows.push(flow);
            before
        };
        for id in before {
            self.stop(&id);
        }
    }

    /// A waiting flow ended: true where it was waiting (what follows its end is done once).
    fn end(&self, id: &str, state: State, line: Option<String>) -> bool {
        let ended = {
            let mut flows = self.flows();
            let Some(flow) = flows.iter_mut().find(|flow| flow.id == id && flow.state == State::Waiting) else { return false };
            flow.state = state;
            flow.line = line;
            flow.ended = Some(Instant::now());
            true
        };
        self.stop(id);
        ended
    }

    /// A row's flow put away (cancelled, seen once it ended, or its server removed).
    pub(super) fn drop_row(&self, row: &str) -> Option<Flow> {
        let flow = {
            let mut flows = self.flows();
            let at = flows.iter().position(|flow| flow.row == row)?;
            flows.remove(at)
        };
        self.stop(&flow.id);
        Some(flow)
    }

    /// A waiting flow's return taken, by the first to load it: true for that one.
    fn claim(&self, id: &str) -> bool {
        let mut flows = self.flows();
        let Some(flow) = flows.iter_mut().find(|flow| flow.id == id && flow.state == State::Waiting && !flow.finishing) else { return false };
        flow.finishing = true;
        true
    }

    fn waiting(&self, id: &str) -> Option<Flow> {
        self.flows().iter().find(|flow| flow.id == id && flow.state == State::Waiting).cloned()
    }

    fn state_of(&self, id: &str) -> Option<State> {
        self.flows().iter().find(|flow| flow.id == id).map(|flow| flow.state)
    }
}

/// Whether the one asking is the app beside this box: a page that returns here finishes by itself.
pub(super) fn from_app_here(ctx: &Context) -> bool {
    matches!(
        &ctx.request.caller,
        kuvo_server::Caller::Local(kuvo_server::Transport::Http { origin: kuvo_server::LocalOrigin::App | kuvo_server::LocalOrigin::Mac, .. })
    )
}

/// A flow as the page states it, for the one reading it.
pub(super) fn drawn(flow: &Flow, here: bool) -> Value {
    let title = format!("Signing in to {}", flow.server);
    match flow.state {
        State::Done => json!({"id":flow.id,"state":"done","title":title,"line":"Signed in. The agent can use its tools now.","actions":[{"id":"dismiss","title":"OK"}]}),
        State::Failed => json!({"id":flow.id,"state":"failed","title":title,"line":flow.line.as_deref().unwrap_or("Signing in didn’t work."),"actions":[{"id":"sign-in","title":"Try Again"},{"id":"dismiss","title":"OK"}]}),
        State::Waiting => {
            // (Its page ends at an address on this computer: from elsewhere, pasted back.)
            let callback = flow.url.as_deref().and_then(callback_of);
            let paste = !here && callback.is_some();
            let line = if paste {
                "Finish signing in in your browser. If the last page can’t load, copy its address and paste it here."
            } else {
                "Finish signing in on its page in your browser."
            };
            let mut actions = Vec::new();
            if let Some(opens) = &flow.url {
                actions.push(json!({"id":"open-sign-in","title":"Open Sign-In Page","opens":opens}));
            }
            if paste {
                actions.push(json!({"id":"finish","title":"Finish"}));
            }
            actions.push(json!({"id":"cancel","title":"Cancel"}));
            let mut drawn = json!({"id":flow.id,"state":"waiting","title":title,"line":line,"actions":actions});
            if let Some(opens) = &flow.url {
                drawn["opens"] = json!(opens);
            }
            if let (true, Some((callback, _))) = (paste, callback) {
                let mut example = callback;
                example.set_query(None);
                drawn["code"] = json!({"title":"Or paste the address the page ended on","placeholder":format!("{example}?code=…"),"action":"finish"});
            }
            drawn
        }
    }
}

/// A server's own sign-in: it signs in when it asks (`oauth` isn't false) and its settings give no
/// `Authorization` of their own. Its sign-in's name, where it is one.
pub(super) fn signs_in(name: &str, entry: &Value) -> Option<String> {
    let url = entry["url"].as_str().filter(|_| entry["type"] == "remote" && entry["oauth"] != false)?;
    let own = entry["headers"].as_object().is_some_and(|headers| headers.keys().any(|key| key.eq_ignore_ascii_case("authorization")));
    (!own).then(|| sign_ins::integration_id(name, url))
}

/// A server's sign-in forgotten as it's removed (or set up at another address): its tokens go.
pub(super) async fn forget(settings: &Arc<Settings>, name: &str, entry: &Value) {
    let (Some(integration), Some(url)) = (signs_in(name, entry), entry["url"].as_str()) else { return };
    McpSignIns::for_home(&settings.home).forget(&integration, url).await;
}

/// Why a sign-in couldn't start, as a flow that ended so (one started as its server was added).
/// Whether it asks isn't known: its row offers Sign In once the flow is put away.
pub(super) fn failed(settings: &Arc<Settings>, row: &str, name: &str, integration: &str, why: &str) {
    sign_ins::mark_turned_down(&settings.home, integration);
    settings.mcp_sign_ins.keep(Flow {
        row: row.into(),
        id: format!("start-{}", kuvo_store::now_ms()),
        server: name.into(),
        url: None,
        state: State::Failed,
        line: Some(why.into()),
        owner: None,
        ended: Some(Instant::now()),
        finishing: false,
    });
    ended(settings);
}

/// A flow ended: the page says so now, and again once it's no longer shown.
fn ended(settings: &Arc<Settings>) {
    settings.changed.send_modify(|n| *n = n.wrapping_add(1));
    let settings = settings.clone();
    tokio::spawn(async move {
        tokio::time::sleep(ENDED_SHOWN + Duration::from_secs(1)).await;
        settings.changed.send_modify(|n| *n = n.wrapping_add(1));
    });
}

/// Whether a sign-in started: one that doesn't ask for one now isn't.
pub(super) enum Started {
    Yes,
    NotAsked,
}

/// Why a sign-in couldn't start: its status, and why in words.
pub(super) type NotStarted = (StatusCode, String);

/// Where a sign-in's page returns: the settings' own address (a client set up there was registered
/// with it), else one the box picks. Listened on now.
async fn return_address(settings: &OAuthSettings) -> Result<(TcpListener, String, String), NotStarted> {
    let not_started = || (StatusCode::BAD_GATEWAY, "The sign-in couldn't be started.".to_owned());
    let Some(fixed) = settings.redirect() else {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.map_err(|_| not_started())?;
        let port = listener.local_addr().map_err(|_| not_started())?.port();
        return Ok((listener, format!("http://127.0.0.1:{port}{RETURN_PATH}"), RETURN_PATH.to_owned()));
    };
    let wrong = || (StatusCode::CONFLICT, "Its sign-in returns to an address that isn't on this computer: change its redirectUri in the settings file.".to_owned());
    let url = loopback(&fixed).filter(|url| url.scheme() == "http").ok_or_else(wrong)?;
    let port = url.port().ok_or_else(wrong)?;
    // (Another sign-in of this kind may be letting go of it a moment ago.)
    for _ in 0..20 {
        if let Ok(listener) = TcpListener::bind(("127.0.0.1", port)).await {
            return Ok((listener, fixed.clone(), url.path().to_owned()));
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    Err((StatusCode::CONFLICT, format!("Another sign-in is using {fixed}: finish or cancel it, then try again.")))
}

/// `name`'s sign-in started by the box: an address on this computer for its page to return to,
/// the server's sign-in found, a client registered (or the one in its settings), and its page with
/// PKCE; kept as its row's flow until its page returns (or it's cancelled, or it waited too long).
pub(super) async fn start(ctx: &Context, row: &str, name: &str, entry: &Value, where_: &str) -> Result<Started, NotStarted> {
    let not_started = || (StatusCode::BAD_GATEWAY, "The sign-in couldn't be started.".to_owned());
    let (Some(integration), Some(url)) = (signs_in(name, entry), entry["url"].as_str()) else { return Ok(Started::NotAsked) };
    let folder = ctx.settings.config_file.parent().map(std::path::Path::to_path_buf).unwrap_or_else(|| ctx.settings.home.clone());
    let settings = OAuthSettings::of(entry, &folder);
    // (The row's sign-in before this one lets go of its address.)
    ctx.settings.mcp_sign_ins.drop_row(row);
    let (listener, redirect, path) = return_address(&settings).await?;
    let sign_ins = McpSignIns::for_home(&ctx.settings.home);
    let pending = match sign_ins.begin(url, &redirect, &settings).await {
        Ok(pending) => pending,
        Err(OAuthError::NotAsked) => return Ok(Started::NotAsked),
        Err(OAuthError::Unsupported(why)) => return Err((StatusCode::CONFLICT, format!("{name} can't be signed in to from here. {why}"))),
        Err(_) => return Err(not_started()),
    };
    // A sign-in page on this computer itself can't open elsewhere: the page on the web it leads to
    // opens instead, and comes back as any other does (#5635).
    let page = if !from_app_here(ctx) && loopback(&pending.page).is_some() {
        match crate::sign_in_return::page_on_the_web(&pending.page).await {
            Followed::Web(page) => page,
            Followed::OwnPage => return Err((StatusCode::CONFLICT, elsewhere(name, where_))),
            Followed::Unreached => {
                let mut said = where_.chars();
                let at = said.next().map(|first| first.to_uppercase().chain(said).collect::<String>()).unwrap_or_default();
                return Err((StatusCode::BAD_GATEWAY, format!("{at} couldn’t open {name}’s sign-in page just now. Try again.")));
            }
        }
    } else {
        pending.page.clone()
    };
    let home = ctx.settings.home.clone();
    let asked = integration.clone();
    let _ = tokio::task::spawn_blocking(move || sign_ins::mark_turned_down(&home, &asked)).await;
    let id = kuvo_agents::mcp_oauth::random(12);
    let stop = CancellationToken::new();
    ctx.settings.mcp_sign_ins.stops.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).insert(id.clone(), stop.clone());
    ctx.settings.mcp_sign_ins.keep(Flow {
        row: row.into(),
        id: id.clone(),
        server: name.into(),
        url: Some(page),
        state: State::Waiting,
        line: None,
        owner: owner(ctx),
        ended: None,
        finishing: false,
    });
    *ctx.started_flow.lock().expect("started flow") = Some(id.clone());
    let returns = Returns { settings: ctx.settings.clone(), sign_ins, pending, path, integration, id, server: name.to_owned(), url: url.to_owned() };
    tokio::spawn(returns.listen(listener, stop));
    Ok(Started::Yes)
}

/// Why a server's sign-in can't be done from another computer: its page is only on `where_` and
/// leads to none on the web. Nothing for you to do there (a server or a sandbox has no app).
pub(super) fn elsewhere(name: &str, where_: &str) -> String {
    format!("{name}’s sign-in page is only on {where_}, and leads to no page on the web, so it can’t open in your browser here.")
}

/// A flow's return address: where its page sends the browser back, on this computer.
struct Returns {
    settings: Arc<Settings>,
    sign_ins: Arc<McpSignIns>,
    pending: Pending,
    path: String,
    integration: String,
    id: String,
    server: String,
    url: String,
}

/// How long a connection to it may take to say what it asks.
const ASKING_AT_MOST: Duration = Duration::from_secs(10);
/// How long the server is asked whether it takes a sign-in just made, before the browser is told.
const CHECKED_AT_MOST: Duration = Duration::from_secs(5);

impl Returns {
    async fn listen(self, listener: TcpListener, stop: CancellationToken) {
        let this = Arc::new(self);
        let waited = tokio::time::sleep(WAITS_AT_MOST);
        tokio::pin!(waited);
        loop {
            tokio::select! {
                () = stop.cancelled() => break,
                () = &mut waited => {
                    if this.settings.mcp_sign_ins.end(&this.id, State::Failed, Some(failure_words(true, None))) {
                        ended(&this.settings);
                    }
                    break;
                }
                accepted = listener.accept() => {
                    let Ok((stream, _)) = accepted else {
                        tokio::time::sleep(Duration::from_millis(100)).await;
                        continue;
                    };
                    let this = this.clone();
                    tokio::spawn(async move {
                        let service = service_fn(move |request| {
                            let this = this.clone();
                            async move { Ok::<_, Infallible>(this.answer(request).await) }
                        });
                        let mut builder = hyper::server::conn::http1::Builder::new();
                        builder.timer(hyper_util::rt::TokioTimer::new()).header_read_timeout(ASKING_AT_MOST);
                        let _ = builder.serve_connection(TokioIo::new(stream), service).await;
                    });
                }
            }
        }
    }

    /// The browser back from the sign-in page: the code exchanged, and the flow ended.
    async fn answer(&self, request: http::Request<Incoming>) -> Response<Full<Bytes>> {
        if request.method() != http::Method::GET || request.uri().path() != self.path {
            return page(StatusCode::NOT_FOUND, "Not found.");
        }
        let query = form_urlencoded::parse(request.uri().query().unwrap_or_default().as_bytes());
        let mut states = query.clone().filter(|(key, _)| key == "state");
        if states.next().is_none_or(|(_, state)| state != self.pending.state) || states.next().is_some() {
            return page(StatusCode::BAD_REQUEST, "This page was from another sign-in. Return to Kuvo Code and try again.");
        }
        let query: HashMap<String, String> = query.into_owned().collect();
        let flows = &self.settings.mcp_sign_ins;
        // (Taken once: loaded again, by the browser or pasted, it says how it stands.)
        if !flows.claim(&self.id) {
            return match flows.state_of(&self.id) {
                Some(State::Done) => page(StatusCode::OK, "Signed in. You can close this page and return to Kuvo Code."),
                Some(State::Waiting) => page(StatusCode::CONFLICT, "This sign-in is finishing. Return to Kuvo Code."),
                _ => page(StatusCode::BAD_REQUEST, "This sign-in has ended. Return to Kuvo Code."),
            };
        }
        let said = query.get("error_description").or_else(|| query.get("error")).filter(|said| !said.is_empty());
        let code = query.get("code").filter(|code| !code.is_empty());
        let (state, line) = match (said, code) {
            (Some(said), _) => (State::Failed, Some(failure_words(false, Some(&json!(said))))),
            (None, None) => (State::Failed, Some(failure_words(false, None))),
            (None, Some(code)) => match self.sign_ins.finish(&self.integration, &self.pending, code).await {
                // (Cancelled, or its server removed, meanwhile: not kept.)
                Ok(()) if flows.state_of(&self.id).is_none() => {
                    self.sign_ins.forget(&self.integration, &self.url).await;
                    (State::Failed, None)
                }
                Ok(()) => match tokio::time::timeout(CHECKED_AT_MOST, self.sign_ins.takes(&self.integration, &self.url)).await {
                    Ok(Some(false)) => {
                        self.sign_ins.forget(&self.integration, &self.url).await;
                        let (home, integration) = (self.settings.home.clone(), self.integration.clone());
                        let _ = tokio::task::spawn_blocking(move || sign_ins::mark_turned_down(&home, &integration)).await;
                        (State::Failed, Some("The server turned the sign-in down. Try again.".to_owned()))
                    }
                    _ => (State::Done, None),
                },
                Err(OAuthError::Refused(said)) => (State::Failed, Some(failure_words(false, Some(&json!(said))))),
                Err(_) => (State::Failed, Some(failure_words(false, None))),
            },
        };
        if flows.end(&self.id, state, line) {
            ended(&self.settings);
            if state == State::Done {
                // (OpenCode, where it already runs as an agent, connects it again; it isn't started.)
                let (engine, server) = (crate::integrations::routes::EngineClient::new(Some(self.settings.engine.clone())), self.server.clone());
                tokio::spawn(async move {
                    if let Some(running) = engine.target().await {
                        engine.reconnect_everywhere(&running, &server).await;
                    }
                });
            }
        }
        match state {
            State::Done => page(StatusCode::OK, "Signed in. You can close this page and return to Kuvo Code."),
            _ => page(StatusCode::BAD_REQUEST, "Signing in didn’t work. Return to Kuvo Code to try again."),
        }
    }
}

fn page(status: StatusCode, words: &'static str) -> Response<Full<Bytes>> {
    let mut answer = Response::new(Full::new(Bytes::from_static(words.as_bytes())));
    *answer.status_mut() = status;
    let headers = answer.headers_mut();
    headers.insert("content-type", http::HeaderValue::from_static("text/plain; charset=utf-8"));
    headers.insert("cache-control", http::HeaderValue::from_static("no-store"));
    headers.insert("referrer-policy", http::HeaderValue::from_static("no-referrer"));
    answer
}

/// A forwarded or pasted address from another computer: loaded here where it's this flow's own
/// return. Automatic forwarding additionally names the exact flow and its initiating client.
pub(super) async fn finish(ctx: &Context, row: &str, flow_id: &str, pasted: &str, forwarded_flow: Option<&Value>) -> Result<(), Refusal> {
    if pasted.is_empty() {
        return Err(refused(StatusCode::BAD_REQUEST, "Paste the address the sign-in page ended on."));
    }
    let flow = ctx.settings.mcp_sign_ins.waiting(flow_id).filter(|flow| flow.row == row);
    if let Some(forwarded) = forwarded_flow
        && !flow.as_ref().is_some_and(|flow| {
            forwarded.as_str() == Some(flow.id.as_str()) && flow.owner.is_some() && flow.owner == owner(ctx)
        })
    {
        return Err(refused(StatusCode::BAD_REQUEST, "Paste the address from this sign-in, or start again."));
    }
    let expected = flow.as_ref().and_then(|flow| flow.url.as_deref()).and_then(callback_of);
    if !expected.is_some_and(|(callback, state)| is_return(pasted, &callback, &state)) {
        return Err(refused(StatusCode::BAD_REQUEST, "Paste the address from this sign-in, or start again."));
    }
    let loaded = crate::sign_in_return::load(pasted, false).await?;
    // (Loaded, but the sign-in didn't take it: an old address, one turned down on its page.)
    let answered = loaded["status"].as_u64().unwrap_or_default();
    if !(200..400).contains(&answered) {
        return Err(refused(StatusCode::BAD_REQUEST, "The sign-in didn't take that address. Paste the one its page ended on for this sign-in, or start it again."));
    }
    Ok(())
}

/// A row's sign-in cancelled: its return address closes.
pub(super) async fn cancel(ctx: &Context, row: &str) {
    ctx.settings.mcp_sign_ins.drop_row(row);
}
