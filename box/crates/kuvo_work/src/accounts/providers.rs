//! Signing in to an account (PROTOCOL.md, "Signing in"): its ways in, in the box's order and words
//! (`kuvo/sign-in/methods`), starting one (`kuvo/sign-in/start`) and how it's going
//! (`kuvo/sign-in/status`), where that account is: one of OpenCode's providers on its server
//! (started for it), or a coding agent's on the agents' own routes. They do the signing in; the box
//! only orders and words what it offers, as every client then offers and says the same.

use http::{Method, StatusCode};
use kuvo_engine::Engine;
use kuvo_server::{DispatchRequest, Dispatcher, Refusal, Reply};
use serde_json::{Map, Value, json};
use std::time::Duration;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use super::returns::Returns;
use kuvo_services::sign_in_return::failure_words;

/// The longest a status ask waits for a change (`wait`).
const MOST_WAIT: Duration = Duration::from_secs(25);
const READ: Duration = Duration::from_secs(15);
/// (OpenCode may have to start first. A coding agent's answers in seconds, whatever it still loads.)
const START: Duration = Duration::from_secs(120);
const KEY_LABEL: &str = "Use an API key";
const SIGN_IN_LABEL: &str = "Sign in";
const UNAVAILABLE: &str = "OpenCode is unavailable. Check OpenCode in Settings › Updates and finish any update before signing in.";
const LATE: &str = "It didn't answer in time. Try again.";

/// Where an account's sign-ins are: OpenCode's server, or the coding agents'.
pub(super) enum Side<'a> {
    OpenCode(&'a Engine),
    Agents { dispatcher: Dispatcher, asked: &'a DispatchRequest },
}

impl Side<'_> {
    pub(super) fn agents(&self) -> bool {
        matches!(self, Self::Agents { .. })
    }

    /// Its sign-in routes' answer (`api/integration/…`), within `wait`. A refusal keeps its status
    /// and words.
    pub(super) async fn call(&self, method: Method, path: &str, body: Option<&Value>, wait: Duration) -> Result<Value, Refusal> {
        self.call_until(method, path, body, wait, &CancellationToken::new()).await
    }

    /// The same, OpenCode asked nothing more once `stop` says so. (The agents' own routes follow their
    /// cancels themselves.)
    pub(super) async fn call_until(&self, method: Method, path: &str, body: Option<&Value>, wait: Duration, stop: &CancellationToken) -> Result<Value, Refusal> {
        match self {
            Self::OpenCode(engine) => engine.call_started(method, path, body, wait, stop).await,
            Self::Agents { dispatcher, asked } => {
                let request = DispatchRequest {
                    method,
                    path: format!("kuvo/agents/{path}"),
                    headers: asked.headers.clone(),
                    body: body.map(|body| body.to_string().into()).unwrap_or_default(),
                    caller: asked.caller.clone(),
                };
                let reply = tokio::time::timeout(wait, dispatcher.dispatch(request, Default::default()))
                    .await
                    .map_err(|_| Refusal::new(StatusCode::GATEWAY_TIMEOUT, LATE))?;
                let (status, value) = said(reply).await;
                if !status.is_success() {
                    let words = value["message"].as_str().map_or_else(|| format!("It said no ({}).", status.as_u16()), str::to_owned);
                    return Err(Refusal::new(status, words));
                }
                Ok(value)
            }
        }
    }
}

/// What a reply said: its status and its JSON.
pub(super) async fn said(reply: Reply) -> (StatusCode, Value) {
    use http_body_util::BodyExt;
    let status = reply.status;
    let bytes = reply.body.collect().await.map(|body| body.to_bytes()).unwrap_or_default();
    (status, serde_json::from_slice::<Value>(&bytes).unwrap_or(Value::Null))
}

/// Who asks: from the app on this computer (`local`), where a page that comes back to it can
/// finish; the client a sign-in is followed by (`owner`); this computer as named to them.
pub(super) struct Asker {
    pub local: bool,
    pub owner: Option<String>,
    pub computer: String,
}

/// A way in a client offers, by what it is: a sign-in page, credentials the computer has, or a key.
/// In this order.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Way {
    OAuth,
    External,
    Key,
}

impl Way {
    fn of(kind: &str) -> Option<Self> {
        Some(match kind {
            "oauth" => Self::OAuth,
            "external" => Self::External,
            "key" => Self::Key,
            _ => return None,
        })
    }

    fn name(self) -> &'static str {
        match self {
            Self::OAuth => "oauth",
            Self::External => "external",
            Self::Key => "key",
        }
    }
}

/// What OpenCode's answers say that a client is told: its start (`Integration.Attempt`) and its
/// status (`Integration.AttemptStatus`, the same whatever the state). Its others aren't passed on:
/// our answers take no field they don't name.
const STARTED: [&str; 5] = ["attemptID", "url", "instructions", "mode", "time"];
const PROGRESS: [&str; 2] = ["status", "message"];

/// `said`, an answer's `data`: OpenCode's with only the fields `known` names, a coding agent's (ours
/// already) as it is.
fn told(side: &Side<'_>, mut said: Map<String, Value>, known: &[&str]) -> Map<String, Value> {
    if !side.agents() {
        said.retain(|name, _| known.contains(&name.as_str()));
    }
    said
}

/// The account `integration` as its side lists it, once `ready`. OpenCode answers before it has
/// loaded its provider plugins, and lists an account before all its ways in: it's read again
/// briefly. None where it isn't ready by then.
async fn listed(side: &Side<'_>, integration: &str, ready: impl Fn(&Value) -> bool) -> Result<Option<Value>, Refusal> {
    let mut until = None;
    loop {
        let listed = side.call(Method::GET, "api/integration", None, READ).await.map_err(|refusal| match refusal.status() {
            StatusCode::GATEWAY_TIMEOUT => refusal,
            StatusCode::SERVICE_UNAVAILABLE if !side.agents() => refused(StatusCode::SERVICE_UNAVAILABLE, UNAVAILABLE),
            status => refused(status, "The accounts couldn’t be read. Try again."),
        })?;
        let accounts = listed["data"].as_array().ok_or_else(|| refused(StatusCode::BAD_GATEWAY, "The accounts couldn’t be read. Try again."))?;
        if let Some(account) = accounts.iter().find(|account| account["id"] == integration && ready(account)) {
            return Ok(Some(account.clone()));
        }
        let until = *until.get_or_insert_with(|| Instant::now() + Duration::from_secs(3));
        if side.agents() || Instant::now() >= until {
            return Ok(None);
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

/// `GET kuvo/sign-in/methods?integration=<id>[&agents=1]`.
pub(super) async fn methods(side: &Side<'_>, integration: &str) -> Result<Value, Refusal> {
    let account = tokio::time::timeout(READ, listed(side, integration, |_| true)).await.map_err(|_| refused(StatusCode::GATEWAY_TIMEOUT, LATE))??;
    account.as_ref().map(offered).ok_or_else(|| Refusal::new(StatusCode::NOT_FOUND, format!("There's no {integration} to sign in to here.")))
}

/// `POST kuvo/sign-in/start?integration=<id>[&agents=1]` `{methodID, answer?, browserReturn?}`:
/// as its own `connect/oauth` answers, with the code its page asks for apart (`userCode`), and,
/// for a client elsewhere, how its page comes back.
pub(super) async fn start(side: &Side<'_>, integration: &str, body: &Value, asker: &Asker, returns: &Returns) -> Result<Value, Refusal> {
    let Some(method) = body["methodID"].as_str().filter(|id| !id.is_empty()) else {
        return Err(Refusal::new(StatusCode::BAD_REQUEST, "Say which account (integration) and which way in (methodID)."));
    };
    let browser_return = !asker.local && asker.owner.is_some() && body["browserReturn"] == true;
    let mut asked = json!({ "methodID": method });
    if body["answer"].is_object() {
        asked["answer"] = body["answer"].clone();
    }
    // (A coding agent's sign-in says where its browser is; OpenCode's takes no more than it names.)
    if side.agents() {
        asked["remote"] = (!asker.local).into();
        if browser_return {
            asked["browserReturn"] = true.into();
        }
    }
    // (One OpenCode hasn't loaded yet can't be started: just launched, it's waited for. One it
    // never lists is still asked for, and refused by it.)
    if !side.agents() {
        listed(side, integration, |account| account["methods"].as_array().is_some_and(|ways| ways.iter().any(|way| way["id"] == method))).await?;
    }
    let base = format!("api/integration/{}/connect/oauth", segment(integration));
    // (A coding agent's refusal is ours, in plain words, and says what to do, such as installing
    // its program first: it's kept. OpenCode's own words aren't for you.)
    let started = side.call(Method::POST, &base, Some(&asked), START).await.map_err(|refusal| match refusal.status() {
        StatusCode::GATEWAY_TIMEOUT => refusal,
        status if side.agents() && status.is_client_error() => refusal,
        StatusCode::SERVICE_UNAVAILABLE if !side.agents() => refused(StatusCode::SERVICE_UNAVAILABLE, UNAVAILABLE),
        status if side.agents() => refused(status, "The coding agent couldn’t open its sign-in page. Check the agent in Settings › Accounts and try again."),
        status => refused(status, "OpenCode couldn’t open the provider’s sign-in page. Check OpenCode in Settings › Accounts and try again."),
    })?;
    let Some(started) = started.get("data").and_then(Value::as_object).cloned() else {
        return Err(Refusal::new(StatusCode::BAD_GATEWAY, "The sign-in couldn't be started."));
    };
    let mut started = told(side, started, &STARTED);
    let url = started.get("url").and_then(Value::as_str).map(str::to_owned)
        .ok_or_else(|| Refusal::new(StatusCode::BAD_GATEWAY, "The sign-in couldn't be started."))?;
    let mut on_the_web = None;
    if !asker.local && page_is_here(&Value::from(url.as_str())) {
        let page = match opened_elsewhere(&url, asker).await {
            Ok(page) => page,
            Err((status, words)) => {
                if let Some(attempt) = started.get("attemptID").and_then(Value::as_str) {
                    let _ = side.call(Method::DELETE, &format!("{base}/{}", segment(attempt)), None, Duration::from_secs(3)).await;
                }
                return Err(Refusal::new(status, words));
            }
        };
        started.insert("url".into(), page.clone().into());
        on_the_web = Some(page);
    }
    if let (false, Some(owner), Some(attempt)) = (asker.local, &asker.owner, started.get("attemptID").and_then(Value::as_str)) {
        returns.started(owner, integration, attempt, side.agents(), browser_return, &started);
        if let Some(page) = &on_the_web {
            returns.on_the_web(owner, integration, attempt, side.agents(), &url, page);
        }
        started.extend(returns.coming_back(&started, asker, integration, attempt, side.agents()));
    }
    with_code(&mut started);
    Ok(Value::Object(started))
}

/// A page on this computer itself can't open in a browser elsewhere: the page on the web it leads
/// to opens instead, and comes back as any other does (#5635). Else why there's none.
async fn opened_elsewhere(url: &str, asker: &Asker) -> Result<String, (StatusCode, String)> {
    use kuvo_services::sign_in_return::Followed;
    // (Followed only for a client this box can hand the return back to.)
    let followed = match &asker.owner {
        Some(_) => kuvo_services::sign_in_return::page_on_the_web(url).await,
        None => Followed::OwnPage,
    };
    Err(match followed {
        Followed::Web(page) => return Ok(page),
        Followed::Unreached => (StatusCode::BAD_GATEWAY, format!("{} couldn’t open this sign-in’s page just now. Try again.", asker.computer)),
        _ if asker.owner.is_some() => (StatusCode::CONFLICT, page_only_there(&asker.computer)),
        _ => (StatusCode::CONFLICT, page_is_there(&asker.computer)),
    })
}

/// `GET kuvo/sign-in/status?integration=<id>&attempt=<id>[&agents=1][&wait=<seconds>]`: with
/// `wait`, a sign-in still going is asked again each second, answered as soon as it says something
/// else than this client heard last or it ends, else once that long has passed.
pub(super) async fn status(
    side: &Side<'_>,
    integration: &str,
    attempt: &str,
    wait: Duration,
    asker: &Asker,
    returns: &Returns,
    cancel: &CancellationToken,
) -> Result<Value, Refusal> {
    let route = attempt_route(integration, attempt);
    let read = || async {
        side.call(Method::GET, &route, None, READ).await.map_err(|refusal| {
            let status = refusal.status();
            let message = match status {
                StatusCode::GATEWAY_TIMEOUT => LATE,
                StatusCode::NOT_FOUND => "That sign-in is over. Start it again.",
                _ => "The sign-in status couldn’t be read. Try again.",
            };
            refused(status, message)
        })
    };
    let mut said = read().await?.get_mut("data").map(Value::take).unwrap_or_default();
    let heard = returns.heard(asker.owner.as_deref(), attempt);
    let until = Instant::now() + wait.min(MOST_WAIT);
    while said["status"] == "pending" && Some(&said) == heard.as_ref() && Instant::now() < until {
        tokio::select! {
            () = cancel.cancelled() => break,
            () = tokio::time::sleep(Duration::from_secs(1)) => {}
        }
        said = read().await?.get_mut("data").map(Value::take).unwrap_or_default();
    }
    returns.hears(asker.owner.as_deref(), attempt, &said);
    let Some(said) = said.as_object().cloned() else {
        return Err(Refusal::new(StatusCode::BAD_GATEWAY, "The sign-in's status couldn't be read."));
    };
    let mut said = told(side, said, &PROGRESS);
    // (OpenCode names its page only as the sign-in starts: said again for a client elsewhere, whose
    // way back is read from it.)
    if !side.agents() && said.get("status").is_some_and(|status| status == "pending") && let Some(owner) = &asker.owner {
        returns.with_page(&mut said, owner, integration, attempt);
    }
    // (A page on this computer itself, as it was opened elsewhere: the one on the web it led to.)
    if !asker.local
        && let Some(url) = said.get("url").filter(|url| page_is_here(url)).and_then(Value::as_str).map(str::to_owned)
    {
        // (One that came after the sign-in started is followed as it comes.)
        let page = match returns.page_on_the_web(integration, attempt, side.agents(), &url) {
            Some(page) => Ok(page),
            None => opened_elsewhere(&url, asker).await.map_err(|(_, words)| words).inspect(|page| {
                if let Some(owner) = &asker.owner {
                    returns.on_the_web(owner, integration, attempt, side.agents(), &url, page);
                }
            }),
        };
        match page {
            Ok(page) => said.insert("url".into(), page.into()),
            Err(words) => {
                let _ = side.call(Method::DELETE, &route, None, Duration::from_secs(3)).await;
                if let Some(owner) = &asker.owner {
                    returns.ended(owner, integration, attempt, side.agents());
                }
                return Ok(json!({ "status": "failed", "failure": words }));
            }
        };
    }
    let state = said.get("status").and_then(Value::as_str).map(str::to_owned);
    if state.as_deref().is_some_and(|state| state != "pending") && let Some(owner) = &asker.owner {
        returns.ended(owner, integration, attempt, side.agents());
    }
    match state.as_deref() {
        // (A coding agent's says its page each time, empty until it has one.)
        Some("pending") if side.agents() && !said.get("url").is_some_and(Value::is_string) =>
            Err(Refusal::new(StatusCode::BAD_GATEWAY, "The sign-in's status couldn't be read.")),
        Some(ended @ ("failed" | "expired")) => {
            // (With its reason, the words are ours already.)
            let (reason, words) = (said.get("reason").filter(|_| side.agents()), said.get("message").and_then(Value::as_str));
            if let (Some(reason), Some(words)) = (reason, words) {
                return Ok(json!({ "status": ended, "message": words, "failure": words, "reason": reason }));
            }
            let message = failure_words(ended == "expired", said.get("message"));
            Ok(json!({ "status": ended, "message": message, "failure": message }))
        }
        Some(going @ ("pending" | "complete")) => {
            if going == "pending" {
                let back = returns.coming_back(&said, asker, integration, attempt, side.agents());
                said.extend(back);
            }
            with_code(&mut said);
            Ok(Value::Object(said))
        }
        _ => Err(Refusal::new(StatusCode::BAD_GATEWAY, "The sign-in's status couldn't be read.")),
    }
}

/// A sign-in whose page is only on `computer` itself and leads to none on the web, asked for from
/// elsewhere. Nothing for you to do there (a server or a sandbox has no app, #5635).
fn page_only_there(computer: &str) -> String {
    format!("This sign-in’s page is only on {computer}, and leads to no page on the web, so it can’t open in your browser here.")
}

/// The same, where it wasn't followed (or what it led to is no longer known): only that it's there.
fn page_is_there(computer: &str) -> String {
    format!("This sign-in’s page is on {computer} itself, so it can’t open in your browser here. Start it again.")
}

/// An account's ways in, as a client offers them: each kind in `Way`'s order (OpenCode's order
/// within one, its makers' legacy ones last), the environment variables that sign in to it too, and
/// `hint`, the way in its card names under its name.
pub(super) fn offered(account: &Value) -> Value {
    let provider = account["id"].as_str().unwrap_or("");
    let listed = account["methods"].as_array().map(Vec::as_slice).unwrap_or_default();
    let with_plan = account["connections"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|connection| connection["method"] == "oauth");
    let mut offered: Vec<(Way, bool, Value)> = Vec::new();
    for method in listed {
        let Some(way) = method["type"].as_str().and_then(Way::of) else {
            continue;
        };
        let id = method["id"].as_str();
        // (OpenCode's oauth and external ways always have an id: one without can't be started.)
        if way != Way::Key && id.is_none() {
            continue;
        }
        if way == Way::OAuth && !with_plan && plan_hides(provider, id.unwrap_or("")) {
            continue;
        }
        let given = method["label"].as_str().map(str::trim).unwrap_or("");
        let label = match given {
            "" if way == Way::Key => KEY_LABEL,
            "" => SIGN_IN_LABEL,
            given => given,
        };
        let legacy = label.to_lowercase().contains("legacy");
        let mut shown = Map::new();
        shown.insert("type".into(), way.name().into());
        if way != Way::Key {
            shown.insert("id".into(), id.into());
        }
        shown.insert("label".into(), label.into());
        if method["form"].is_array() {
            shown.insert("form".into(), method["form"].clone());
        }
        if legacy {
            shown.insert("legacy".into(), true.into());
        }
        offered.push((way, legacy, Value::Object(shown)));
    }
    // (A stable sort: OpenCode's order within each kind.)
    offered.sort_by_key(|(way, legacy, _)| (*legacy, *way));
    let environment: Vec<&str> = listed
        .iter()
        .filter(|method| method["type"] == "env")
        .flat_map(|method| method["names"].as_array().into_iter().flatten())
        .filter_map(Value::as_str)
        .filter(|name| !name.is_empty())
        .collect();
    let name = account["name"].as_str().unwrap_or(provider);
    let hint = hint(&offered, name);
    let methods: Vec<Value> = offered.into_iter().map(|(_, _, shown)| shown).collect();
    json!({ "methods": methods, "environment": environment, "hint": hint })
}

/// The way in a card names: its first sign-in that isn't legacy, in one wording ("Login with" is
/// some providers'), or plain "Sign in" where its words only name the account again; else "API
/// key" for keys alone, else "Connect".
fn hint(offered: &[(Way, bool, Value)], name: &str) -> String {
    if let Some((_, _, signed)) = offered.iter().find(|(way, legacy, _)| *way == Way::OAuth && !legacy) {
        let label = signed["label"].as_str().unwrap_or(SIGN_IN_LABEL);
        return match !name.is_empty() && label.to_lowercase().contains(&name.to_lowercase()) {
            true => "Sign in".into(),
            false => label.replace("Login with", "Sign in with"),
        };
    }
    let has = |kind: Way| offered.iter().any(|(way, _, _)| *way == kind);
    match has(Way::Key) && !has(Way::External) {
        true => "API key".into(),
        false => "Connect".into(),
    }
}

/// Whether OpenCode's sign-in `method` for `provider` is a plan's that Kuvo signs in to
/// through a coding agent instead (ChatGPT's, through Codex): Accounts offers only its key, so a
/// sign-in with the plan never makes OpenCode's models run.
fn plan_hides(provider: &str, method: &str) -> bool {
    provider == "openai" && method.starts_with("chatgpt")
}

/// The code a device sign-in's page asks for, where its attempt has one: as it says it
/// (`userCode`), else from its page's address (`user_code`), else from its instructions (what follows the last "code:", where that's one
/// word, else a code like ABCD-1234 standing by itself).
fn with_code(said: &mut Map<String, Value>) {
    if said.get("userCode").and_then(Value::as_str).is_some_and(|code| !code.is_empty()) {
        return;
    }
    let from_page = said
        .get("url")
        .and_then(Value::as_str)
        .and_then(|url| url::Url::parse(url).ok())
        .and_then(|url| url.query_pairs().find(|(name, _)| name == "user_code").map(|(_, code)| code.into_owned()))
        .filter(|code| !code.is_empty());
    let code = from_page.or_else(|| said.get("instructions").and_then(Value::as_str).and_then(code_in));
    if let Some(code) = code {
        said.insert("userCode".into(), code.into());
    }
}

fn code_in(instructions: &str) -> Option<String> {
    let lower = instructions.to_lowercase();
    if let Some(at) = lower.rfind("code:") {
        let after = instructions[at + "code:".len()..]
            .trim()
            .trim_end_matches(['.', ',', ';', ':', '!']);
        if !after.is_empty() && !after.contains(char::is_whitespace) && after.chars().count() <= 40 {
            return Some(after.to_owned());
        }
    }
    // (By its shape, whole: never part of a longer word, as "GITHUB-COPILOT" isn't one.)
    instructions
        .split(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '-'))
        .find(|word| {
            let Some((head, tail)) = word.split_once('-') else {
                return false;
            };
            let part = |text: &str| text.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit());
            head.len() == 4 && (4..=5).contains(&tail.len()) && part(head) && part(tail)
        })
        .map(str::to_owned)
}

/// Whether a sign-in's page is on this computer itself (a loopback address).
pub(super) fn page_is_here(url: &Value) -> bool {
    url.as_str()
        .and_then(|url| url::Url::parse(url).ok())
        .and_then(|url| url.host_str().map(str::to_owned))
        .is_some_and(|host| matches!(host.as_str(), "localhost" | "127.0.0.1" | "[::1]"))
}

/// A refusal in a client's words, keeping its status where it's one.
fn refused(status: StatusCode, words: &str) -> Refusal {
    Refusal::new(if status.is_client_error() || status.is_server_error() { status } else { StatusCode::BAD_GATEWAY }, words)
}

/// A sign-in under way, on its side's routes.
pub(super) fn attempt_route(integration: &str, attempt: &str) -> String {
    format!("api/integration/{}/connect/oauth/{}", segment(integration), segment(attempt))
}

/// `text` as one path segment, as `encodeURIComponent` writes it: its unreserved characters as
/// they are (an attempt's `att_…` reaches the coding agents' routes, which match it as written).
pub(super) fn segment(text: &str) -> String {
    const SEGMENT: &percent_encoding::AsciiSet = &percent_encoding::NON_ALPHANUMERIC
        .remove(b'-').remove(b'_').remove(b'.').remove(b'!').remove(b'~')
        .remove(b'*').remove(b'\'').remove(b'(').remove(b')');
    percent_encoding::utf8_percent_encode(text, SEGMENT).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    // The real dispatcher with an external provider's response, so a bad
    // envelope is passed to the same sign-in projection used by the routes.
    async fn missing_page_answer(method: Method, answer: Value) -> (StatusCode, Value) {
        use kuvo_protocol::routes::{
            get_kuvo_agents_api_integration_provider_connect_oauth_attempt as get,
            post_kuvo_agents_api_integration_provider_connect_oauth as post,
        };
        use kuvo_server::{Access, Caller, LocalOrigin, Registry, RouteReply, Transport};
        let mut registry = Registry::new();
        let polled = answer.clone();
        registry.register::<get::Spec, _, _>(Access::Any, move |_| {
            let answer = polled.clone();
            async move { Ok(RouteReply::forwarded(Reply::json(StatusCode::OK, answer))) }
        });
        registry.register::<post::Spec, _, _>(Access::Any, move |_| {
            let answer = answer.clone();
            async move { Ok(RouteReply::forwarded(Reply::json(StatusCode::OK, answer))) }
        });
        let asked = DispatchRequest {
            method: method.clone(),
            path: "kuvo/sign-in/status".into(),
            headers: Default::default(),
            body: Default::default(),
            caller: Caller::Local(Transport::Http { origin: LocalOrigin::Direct, internal: false }),
        };
        let side = Side::Agents { dispatcher: registry.build(Default::default()), asked: &asked };
        let scratch = tempfile::tempdir().unwrap();
        let returns = Returns::new(scratch.path());
        let asker = Asker { local: false, owner: None, computer: "Other".into() };
        let answer = if method == Method::GET {
            status(&side, "github-copilot", "att_test", Duration::ZERO, &asker, &returns, &Default::default()).await
        } else {
            start(&side, "github-copilot", &json!({"methodID":"device"}), &asker, &returns).await
        };
        match answer {
            Ok(value) => (StatusCode::OK, value),
            Err(error) => said(error.reply()).await,
        }
    }

    #[tokio::test]
    async fn a_pending_sign_in_without_a_page_is_refused() {
        let answer = missing_page_answer(Method::GET, json!({"data":{"status":"pending"}})).await;
        assert_eq!(answer, (StatusCode::BAD_GATEWAY, json!({"message":"The sign-in's status couldn't be read."})));
    }

    #[tokio::test]
    async fn a_started_sign_in_without_a_page_is_refused() {
        let answer = missing_page_answer(Method::POST, json!({"data":{"attemptID":"att_test"}})).await;
        assert_eq!(answer, (StatusCode::BAD_GATEWAY, json!({"message":"The sign-in couldn't be started."})));
    }

    #[tokio::test]
    async fn a_sign_in_with_a_malformed_envelope_is_refused() {
        let answer = missing_page_answer(Method::GET, json!(["not an OAuth response"])).await;
        assert_eq!(answer, (StatusCode::BAD_GATEWAY, json!({"message":"The sign-in's status couldn't be read."})));
    }

    #[tokio::test]
    async fn a_delayed_sign_in_page_can_still_be_pending() {
        let pending = json!({"status":"pending","url":""});
        let answer = missing_page_answer(Method::GET, json!({"data":pending})).await;
        assert_eq!(answer, (StatusCode::OK, pending));
        let started = json!({"attemptID":"att_test","url":""});
        let answer = missing_page_answer(Method::POST, json!({"data":started})).await;
        assert_eq!(answer, (StatusCode::OK, started));
    }

    /// A program's own sign-in on this computer, as a coding agent's runs one on 127.0.0.1: its
    /// start page sends the browser to the service on the web (where `to_the_web`; else it's a page
    /// of its own), which returns to the program's address here; that return takes the code and
    /// hands on to its done page. What each return carried, kept.
    async fn program_sign_in(to_the_web: bool) -> (u16, std::sync::Arc<std::sync::Mutex<Vec<String>>>, tokio::task::JoinHandle<()>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let taken = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let kept = taken.clone();
        let server = tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let mut asked = Vec::new();
                let mut chunk = [0; 1024];
                while !asked.windows(4).any(|end| end == b"\r\n\r\n") {
                    let Ok(read) = stream.read(&mut chunk).await else { break };
                    if read == 0 { break }
                    asked.extend_from_slice(&chunk[..read]);
                }
                let line = String::from_utf8_lossy(&asked).lines().next().unwrap_or_default().to_owned();
                let path = line.split(' ').nth(1).unwrap_or_default().to_owned();
                let answer = match path.split_once('?').map_or((path.as_str(), ""), |(at, query)| (at, query)) {
                    ("/start", _) if to_the_web => format!("HTTP/1.1 302 Found\r\nLocation: https://auth.example.test/oauth?client_id=k&redirect_uri=http%3A%2F%2F127.0.0.1%3A{port}%2Fcallback&state=s9\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"),
                    ("/callback", query) => {
                        kept.lock().unwrap().push(query.to_owned());
                        "HTTP/1.1 302 Found\r\nLocation: /done\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_owned()
                    }
                    ("/done", _) => {
                        kept.lock().unwrap().push("done".to_owned());
                        "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_owned()
                    }
                    _ => "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_owned(),
                };
                let _ = stream.write_all(answer.as_bytes()).await;
            }
        });
        (port, taken, server)
    }

    /// The coding agents' sign-in routes, as one whose page is `page` answers: started, and pending.
    fn agents_answering(page: &str) -> kuvo_server::Dispatcher {
        agents_going(page, tokio::sync::watch::channel(json!({"status":"pending","url":page})).1)
    }

    /// The same, started with `page`, and then as `going` says.
    fn agents_going(page: &str, going: tokio::sync::watch::Receiver<Value>) -> kuvo_server::Dispatcher {
        use kuvo_protocol::routes::{
            get_kuvo_agents_api_integration_provider_connect_oauth_attempt as get,
            post_kuvo_agents_api_integration_provider_connect_oauth as post,
        };
        use kuvo_server::{Access, Registry, RouteReply};
        let mut registry = Registry::new();
        let started = json!({"data":{"attemptID":"att_9","url":page}});
        registry.register::<post::Spec, _, _>(Access::Any, move |_| {
            let answer = started.clone();
            async move { Ok(RouteReply::forwarded(Reply::json(StatusCode::OK, answer))) }
        });
        registry.register::<get::Spec, _, _>(Access::Any, move |_| {
            let answer = json!({"data":*going.borrow()});
            async move { Ok(RouteReply::forwarded(Reply::json(StatusCode::OK, answer))) }
        });
        registry.build(Default::default())
    }

    /// A sign-in asked for from this app for another computer (a server, a sandbox) whose page is
    /// on that computer itself: no longer refused with "Open Kuvo on …" (#5635). The page on
    /// the web it leads to opens here, and the address the browser ends on, pasted, is loaded there:
    /// the code lands with the program on that computer.
    #[tokio::test]
    async fn a_sign_in_whose_page_is_on_the_other_computer_finishes_from_here_and_lands_there() {
        use kuvo_server::{Caller, LocalOrigin, Transport};
        let (port, taken, server) = program_sign_in(true).await;
        let asked = DispatchRequest { method: Method::POST, path: "kuvo/sign-in/start".into(), headers: Default::default(), body: Default::default(), caller: Caller::Local(Transport::Http { origin: LocalOrigin::Direct, internal: false }) };
        let side = Side::Agents { dispatcher: agents_answering(&format!("http://127.0.0.1:{port}/start")), asked: &asked };
        let scratch = tempfile::tempdir().unwrap();
        let returns = Returns::new(scratch.path());
        let asker = Asker { local: false, owner: Some("client:ab".into()), computer: "hetzner".into() };
        let web = format!("https://auth.example.test/oauth?client_id=k&redirect_uri=http%3A%2F%2F127.0.0.1%3A{port}%2Fcallback&state=s9");
        let started = start(&side, "codex", &json!({"methodID":"browser"}), &asker, &returns).await.ok().expect("started");
        assert_eq!((started["url"].as_str(), &started["pasteAddress"]), (Some(web.as_str()), &json!(true)), "{started}");
        // Followed from here, it's still the page on the web.
        let said = status(&side, "codex", "att_9", Duration::ZERO, &asker, &returns, &Default::default()).await.ok().expect("pending");
        assert_eq!((said["status"].as_str(), said["url"].as_str()), (Some("pending"), Some(web.as_str())), "{said}");
        // The address the browser ended on, pasted here: loaded on that computer, on to its done page.
        // (The answer is the return's own: it took the code and sent the browser on.)
        let pasted = json!({"url":format!("http://127.0.0.1:{port}/callback?code=c9&state=s9"),"integration":"codex","attempt":"att_9","agents":true});
        assert_eq!(returns.take(&pasted, Some("client:ab"), &side, &side).await.ok(), Some(json!({"status":302})));
        assert_eq!(*taken.lock().unwrap(), ["code=c9&state=s9", "done"], "the code reached the program there, once, and its done page loaded");
        // Another client's paste isn't taken.
        assert!(returns.take(&pasted, Some("client:cd"), &side, &side).await.is_err());
        server.abort();
    }

    /// An agent still being loaded there has no page as its sign-in starts. A client that waits for
    /// news hears each change at once, also one that came between two of its asks, and a page that
    /// comes late is followed and comes back as one that was there from the start.
    #[tokio::test]
    async fn a_page_that_comes_late_on_the_other_computer_reaches_a_waiting_client_at_once() {
        use kuvo_server::{Caller, LocalOrigin, Transport};
        let (port, _, server) = program_sign_in(true).await;
        let asked = DispatchRequest { method: Method::POST, path: "kuvo/sign-in/start".into(), headers: Default::default(), body: Default::default(), caller: Caller::Local(Transport::Http { origin: LocalOrigin::Direct, internal: false }) };
        let (say, going) = tokio::sync::watch::channel(json!({"status":"pending","url":"","message":"Downloading…"}));
        let side = Side::Agents { dispatcher: agents_going("", going), asked: &asked };
        let scratch = tempfile::tempdir().unwrap();
        let returns = Returns::new(scratch.path());
        let asker = Asker { local: false, owner: Some("client:ab".into()), computer: "hetzner".into() };
        let started = start(&side, "codex", &json!({"methodID":"browser","browserReturn":true}), &asker, &returns).await.ok().expect("started");
        assert_eq!((started["url"].as_str(), started.get("returnToBox")), (Some(""), None), "{started}");
        let cancel = Default::default();
        let ask = async |wait| {
            let said = status(&side, "codex", "att_9", Duration::from_secs(wait), &asker, &returns, &cancel);
            tokio::time::timeout(Duration::from_secs(8), said).await.expect("answered at once").ok().expect("its status")
        };
        assert_eq!(ask(20).await["message"], "Downloading…");
        let at = Instant::now();
        assert_eq!(ask(2).await["message"], "Downloading…");
        assert!(at.elapsed() >= Duration::from_secs(1), "nothing new: it waited");
        // Between two asks: its page is there.
        say.send_replace(json!({"status":"pending","url":format!("http://127.0.0.1:{port}/start")}));
        let said = ask(20).await;
        assert!(said["url"].as_str().is_some_and(|url| url.starts_with("https://auth.example.test/oauth?")), "{said}");
        assert_eq!(said["returnToBox"], format!("http://127.0.0.1:{port}/callback"), "{said}");
        // It failed for a reason we know: in our words.
        say.send_replace(json!({"status":"failed","reason":"noPage","message":"Codex didn’t open its sign-in page. Try again."}));
        assert_eq!(ask(20).await, json!({"status":"failed","reason":"noPage","message":"Codex didn’t open its sign-in page. Try again.","failure":"Codex didn’t open its sign-in page. Try again."}));
        server.abort();
    }

    /// A page on the other computer that leads to none on the web can't be opened here: said so,
    /// never by telling you to go there (a server or a sandbox has no app).
    #[tokio::test]
    async fn a_sign_in_page_only_on_the_other_computer_says_so_without_sending_you_there() {
        use kuvo_server::{Caller, LocalOrigin, Transport};
        let (port, _, server) = program_sign_in(false).await;
        let asked = DispatchRequest { method: Method::POST, path: "kuvo/sign-in/start".into(), headers: Default::default(), body: Default::default(), caller: Caller::Local(Transport::Http { origin: LocalOrigin::Direct, internal: false }) };
        let side = Side::Agents { dispatcher: agents_answering(&format!("http://127.0.0.1:{port}/start")), asked: &asked };
        let scratch = tempfile::tempdir().unwrap();
        let returns = Returns::new(scratch.path());
        let asker = Asker { local: false, owner: Some("client:ab".into()), computer: "hetzner".into() };
        let refused = start(&side, "codex", &json!({"methodID":"browser"}), &asker, &returns).await.unwrap_err();
        assert_eq!(said(refused.reply()).await, (StatusCode::CONFLICT, json!({"message":"This sign-in’s page is only on hetzner, and leads to no page on the web, so it can’t open in your browser here."})));
        server.abort();
    }

    /// The cases every client and both boxes are held to.
    fn vectors() -> Value {
        serde_json::from_str(include_str!("../../../../../protocol/vectors/sign-in.json")).unwrap()
    }

    #[test]
    fn its_ways_in_are_offered_in_the_box_order_and_words() {
        for case in vectors()["methods"].as_array().unwrap() {
            let account = json!({
                "id": case["provider"], "name": case["name"], "methods": case["methods"],
                "connections": case.get("connections").cloned().unwrap_or(json!([])),
            });
            assert_eq!(offered(&account), case["offered"], "{}", case["provider"]);
        }
    }

    #[test]
    fn the_code_a_page_asks_for_is_read_from_what_it_says() {
        for case in vectors()["codes"].as_array().unwrap() {
            let mut said = case["attempt"].as_object().unwrap().clone();
            with_code(&mut said);
            assert_eq!(said.get("userCode"), case.get("userCode"), "{}", case["about"]);
        }
    }

    #[test]
    fn an_ended_sign_in_is_said_in_a_clients_words() {
        for case in vectors()["failures"].as_array().unwrap() {
            let words = failure_words(case["status"] == "expired", case.get("message"));
            assert_eq!(words, case["failure"].as_str().unwrap(), "{case}");
        }
    }
}
