//! A server's sign-in that Your Servers leads (PROTOCOL.md, "A box's settings", `flow`): OpenCode's
//! own (`api/integration/<id>/connect/oauth`), whose tokens it keeps and renews and the tools relay
//! reads. Started as a server that asks for one is added, or from its row's Sign In; its page is
//! opened by the client that started it, on its own computer. That page returns to OpenCode on
//! this computer: from another computer, the address it ended on is pasted back and loaded here.
//! Followed here until it ends; a flow is the box's while it runs (OpenCode's attempt doesn't
//! outlive it either), shown for a while once it ended.

use std::{
    collections::HashSet,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use http::{Method, StatusCode};
use kuvo_agents::tool_relay::sign_ins;
use kuvo_server::Refusal;
use serde_json::{Value, json};

use super::{Context, Settings, refused};
use crate::sign_in_return::{callback_of, failure_words, is_return, loopback};

/// How long a flow that ended is still shown, so you see it went through (or why not).
const ENDED_SHOWN: Duration = Duration::from_secs(120);
/// How often a sign-in under way is asked about.
const FOLLOW_EVERY: Duration = Duration::from_secs(1);
/// The longest it's followed: OpenCode's attempt ends well before.
const FOLLOWED_AT_MOST: Duration = Duration::from_secs(15 * 60);
/// How many times running OpenCode may not answer about it before it's taken as gone.
const UNANSWERED_AT_MOST: u32 = 5;
/// OpenCode's answers that start or read a sign-in.
const START: Duration = Duration::from_secs(30);
const READ: Duration = Duration::from_secs(5);
/// How long OpenCode may take to read a server just added and ask it, and how often it's asked.
const SETTLING: Duration = Duration::from_secs(15);
const SETTLE_EVERY: Duration = Duration::from_millis(500);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum State {
    Waiting,
    Done,
    Failed,
}

/// A row's sign-in: its server, OpenCode's attempt (its `id`, none for one that never started),
/// the page it opens, how it stands and, once it ended, why.
#[derive(Clone, Debug)]
pub(super) struct Flow {
    pub row: String,
    pub id: String,
    pub server: String,
    integration: String,
    attempt: Option<String>,
    pub url: Option<String>,
    pub state: State,
    pub line: Option<String>,
    ended: Option<Instant>,
}

/// The sign-ins this box leads, one a row, and those being followed.
#[derive(Default)]
pub(super) struct SignIns {
    flows: Mutex<Vec<Flow>>,
    followed: Mutex<HashSet<String>>,
}

impl SignIns {
    fn flows(&self) -> std::sync::MutexGuard<'_, Vec<Flow>> {
        self.flows.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// The flows now: one that ended a while ago is gone.
    pub(super) fn now(&self) -> Vec<Flow> {
        let mut flows = self.flows();
        flows.retain(|flow| flow.ended.is_none_or(|ended| ended.elapsed() < ENDED_SHOWN));
        flows.clone()
    }

    fn keep(&self, flow: Flow) {
        let mut flows = self.flows();
        flows.retain(|each| each.row != flow.row);
        flows.push(flow);
    }

    /// A waiting flow ended: true where it was waiting (what follows its end is done once).
    fn end(&self, id: &str, state: State, line: Option<String>) -> bool {
        let mut flows = self.flows();
        let Some(flow) = flows.iter_mut().find(|flow| flow.id == id && flow.state == State::Waiting) else { return false };
        flow.state = state;
        flow.line = line;
        flow.ended = Some(Instant::now());
        true
    }

    /// A row's flow put away (cancelled, seen once it ended, or its server removed).
    pub(super) fn drop_row(&self, row: &str) -> Option<Flow> {
        let mut flows = self.flows();
        let at = flows.iter().position(|flow| flow.row == row)?;
        Some(flows.remove(at))
    }

    fn waiting(&self, id: &str) -> Option<Flow> {
        self.flows().iter().find(|flow| flow.id == id && flow.state == State::Waiting).cloned()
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

/// A server's own sign-in through OpenCode: it signs in when it asks (`oauth` isn't false) and
/// its settings give no `Authorization` of their own. Its sign-in's name, where it is one.
pub(super) fn signs_in(name: &str, entry: &Value) -> Option<String> {
    let url = entry["url"].as_str().filter(|_| entry["type"] == "remote" && entry["oauth"] != false)?;
    let own = entry["headers"].as_object().is_some_and(|headers| headers.keys().any(|key| key.eq_ignore_ascii_case("authorization")));
    (!own).then(|| sign_ins::integration_id(name, url))
}

/// Why a sign-in couldn't start, as a flow that ended so (one started as its server was added).
/// Whether it asks isn't known: its row offers Sign In once the flow is put away.
pub(super) fn failed(settings: &Arc<Settings>, row: &str, name: &str, integration: &str, why: &str) {
    sign_ins::mark_turned_down(&settings.home, integration);
    settings.mcp_sign_ins.keep(Flow {
        row: row.into(),
        id: format!("start-{}", kuvo_store::now_ms()),
        server: name.into(),
        integration: integration.into(),
        attempt: None,
        url: None,
        state: State::Failed,
        line: Some(why.into()),
        ended: Some(Instant::now()),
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

fn segment(id: &str) -> String {
    percent_encoding::utf8_percent_encode(id, percent_encoding::NON_ALPHANUMERIC).to_string()
}

/// Whether a sign-in started: one that doesn't ask for one now isn't.
pub(super) enum Started {
    Yes,
    NotAsked,
}

/// Why a sign-in couldn't start: its status, and why in words.
pub(super) type NotStarted = (StatusCode, String);

/// `name`'s sign-in started with OpenCode (started for it where it isn't running), connected first
/// so OpenCode knows it asks for one; kept as its row's flow and followed until it ends.
pub(super) async fn start(ctx: &Context, row: &str, name: &str, integration: &str, where_: &str) -> Result<Started, NotStarted> {
    let engine = &ctx.settings.engine;
    let not_started = || (StatusCode::BAD_GATEWAY, "The sign-in couldn't be started.".to_owned());
    let quiet = |_: Refusal| not_started();
    if !engine.opencode_installed() {
        return Err((StatusCode::SERVICE_UNAVAILABLE, format!("OpenCode isn’t set up on {where_} yet.")));
    }
    let server = segment(name);
    // (Connected now: one just added, or set up again, is asked afresh. OpenCode reads its settings
    // again on its own, a moment after they change: until it lists the server and has asked it,
    // it's asked again.)
    let until = Instant::now() + SETTLING;
    let integration = loop {
        if let Err(refusal) = engine.call_started(Method::POST, &format!("api/experimental/mcp/{server}/connect"), Some(&json!({})), START).await
            && refusal.status() == StatusCode::SERVICE_UNAVAILABLE
        {
            return Err((StatusCode::SERVICE_UNAVAILABLE, "OpenCode didn't start: try again.".into()));
        }
        let listed = engine.call_started(Method::GET, "api/mcp", None, READ).await.map_err(quiet)?;
        let listed = listed["data"].as_array().into_iter().flatten().find(|each| each["name"] == name);
        let status = listed.and_then(|each| each["status"]["status"].as_str());
        match status {
            // (Its sign-in as OpenCode names it, where it says.)
            Some("needs_auth" | "needs_client_registration") => break listed.and_then(|each| each["integrationID"].as_str()).unwrap_or(integration).to_owned(),
            Some("connected" | "failed" | "disabled") => return Ok(Started::NotAsked),
            _ if Instant::now() > until => return Ok(Started::NotAsked),
            _ => tokio::time::sleep(SETTLE_EVERY).await,
        }
    };
    let integration = integration.as_str();
    let home = ctx.settings.home.clone();
    let asked = integration.to_owned();
    let _ = tokio::task::spawn_blocking(move || sign_ins::mark_turned_down(&home, &asked)).await;
    let accounts = engine.call_started(Method::GET, "api/integration", None, START).await.map_err(quiet)?;
    let method = accounts["data"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|each| each["id"] == integration)
        .and_then(|account| account["methods"].as_array()?.iter().find(|method| method["type"] == "oauth")?["id"].as_str().map(str::to_owned))
        .ok_or_else(|| (StatusCode::CONFLICT, format!("{name}'s sign-in can't be started from here.")))?;
    let base = format!("api/integration/{}/connect/oauth", segment(integration));
    let started = engine.call_started(Method::POST, &base, Some(&json!({"methodID":method})), START).await.map_err(quiet)?;
    let (Some(attempt), url) = (started["data"]["attemptID"].as_str(), started["data"]["url"].as_str()) else {
        return Err(not_started());
    };
    // (Its page on this computer itself opens only here.)
    if !from_app_here(ctx) && url.and_then(loopback).is_some() {
        let _ = engine.call_running(Method::DELETE, &format!("{base}/{}", segment(attempt)), None, READ).await;
        return Err((StatusCode::CONFLICT, format!("Open Kuvo Code on {where_} and start the sign-in there. The sign-in page only opens on that computer.")));
    }
    // (Its page is the server's to name: only a web page is kept to open.)
    let page = url.filter(|url| url.starts_with("https://") || url.starts_with("http://")).map(str::to_owned);
    ctx.settings.mcp_sign_ins.keep(Flow {
        row: row.into(),
        id: attempt.into(),
        server: name.into(),
        integration: integration.into(),
        attempt: Some(attempt.into()),
        url: page,
        state: State::Waiting,
        line: None,
        ended: None,
    });
    follow(ctx.settings.clone(), attempt.to_owned());
    Ok(Started::Yes)
}

/// How a waiting flow's attempt stands, asked of OpenCode once, and its end kept: signed in, it's
/// connected again everywhere OpenCode runs it. Whether it ended; none where OpenCode couldn't say.
async fn settle(settings: &Arc<Settings>, id: &str) -> Option<bool> {
    let Some(flow) = settings.mcp_sign_ins.waiting(id) else { return Some(true) };
    let Some(attempt) = &flow.attempt else { return Some(true) };
    let route = format!("api/integration/{}/connect/oauth/{}", segment(&flow.integration), segment(attempt));
    let said = match settings.engine.call_running(Method::GET, &route, None, READ).await {
        Ok(said) => said,
        // (OpenCode gone, or its attempt with it: it can't finish.)
        Err(_) if !settings.engine.opencode_running().await => Value::Null,
        Err(_) => return None,
    };
    let ended = match said["data"]["status"].as_str() {
        Some("complete") => {
            let engine = crate::integrations::routes::EngineClient::new(Some(settings.engine.clone()));
            if let Some(running) = engine.target().await {
                engine.reconnect_everywhere(&running, &flow.server).await;
            }
            settings.mcp_sign_ins.end(id, State::Done, None)
        }
        Some("pending") => return Some(false),
        Some(status @ ("failed" | "expired")) => settings.mcp_sign_ins.end(id, State::Failed, Some(failure_words(status == "expired", said["data"].get("message")))),
        _ => settings.mcp_sign_ins.end(id, State::Failed, Some(failure_words(true, None))),
    };
    if ended {
        self::ended(settings);
    }
    Some(true)
}

/// A flow followed until it ends (each second; OpenCode used meanwhile, so it keeps running).
fn follow(settings: Arc<Settings>, id: String) {
    if !settings.mcp_sign_ins.followed.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).insert(id.clone()) {
        return;
    }
    tokio::spawn(async move {
        let until = Instant::now() + FOLLOWED_AT_MOST;
        // (OpenCode answering, but not about this attempt, a few times running: it's gone, as an
        // attempt it no longer knows is.)
        let mut unanswered = 0;
        loop {
            tokio::time::sleep(FOLLOW_EVERY).await;
            match settle(&settings, &id).await {
                Some(true) => break,
                Some(false) => unanswered = 0,
                None => unanswered += 1,
            }
            if Instant::now() > until || unanswered >= UNANSWERED_AT_MOST {
                if settings.mcp_sign_ins.end(&id, State::Failed, Some(failure_words(true, None))) {
                    ended(&settings);
                }
                break;
            }
        }
        settings.mcp_sign_ins.followed.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).remove(&id);
    });
}

/// The address a sign-in's page ended on, pasted from another computer: loaded here where it's
/// this flow's own return, and the flow asked about at once.
pub(super) async fn finish(ctx: &Context, row: &str, flow_id: &str, pasted: &str) -> Result<(), Refusal> {
    if pasted.is_empty() {
        return Err(refused(StatusCode::BAD_REQUEST, "Paste the address the sign-in page ended on."));
    }
    let flow = ctx.settings.mcp_sign_ins.waiting(flow_id).filter(|flow| flow.row == row);
    let expected = flow.as_ref().and_then(|flow| flow.url.as_deref()).and_then(callback_of);
    if !expected.is_some_and(|(callback, state)| is_return(pasted, &callback, &state)) {
        return Err(refused(StatusCode::BAD_REQUEST, "Paste the address from this sign-in, or start again."));
    }
    let loaded = crate::sign_in_return::load(pasted, false).await?;
    // (Loaded, but the page it returns to turned it down: an old address, another sign-in's.)
    let answered = loaded["status"].as_u64().unwrap_or_default();
    if !(200..400).contains(&answered) {
        return Err(refused(StatusCode::BAD_REQUEST, "The sign-in didn't take that address. Paste the one its page ended on for this sign-in, or start it again."));
    }
    settle(&ctx.settings, flow_id).await;
    Ok(())
}

/// A row's sign-in cancelled: OpenCode's attempt ended too.
pub(super) async fn cancel(ctx: &Context, row: &str) {
    let Some(flow) = ctx.settings.mcp_sign_ins.drop_row(row) else { return };
    if let (State::Waiting, Some(attempt)) = (flow.state, &flow.attempt) {
        let route = format!("api/integration/{}/connect/oauth/{}", segment(&flow.integration), segment(attempt));
        let _ = ctx.settings.engine.call_running(Method::DELETE, &route, None, READ).await;
    }
}
