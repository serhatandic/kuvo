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

/// The longest a status ask waits for a change (`wait`).
const MOST_WAIT: Duration = Duration::from_secs(25);
const READ: Duration = Duration::from_secs(15);
/// (A coding agent's sign-in may download its program first: longer than a read.)
const START: Duration = Duration::from_secs(120);
const KEY_LABEL: &str = "Use an API key";
const SIGN_IN_LABEL: &str = "Sign in";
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
        match self {
            Self::OpenCode(engine) => engine.call_started(method, path, body, wait).await,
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

/// `GET kuvo/sign-in/methods?integration=<id>[&agents=1]`.
pub(super) async fn methods(side: &Side<'_>, integration: &str) -> Result<Value, Refusal> {
    let listed = side.call(Method::GET, "api/integration", None, READ).await.map_err(|refusal| match refusal.status() {
        StatusCode::GATEWAY_TIMEOUT => refusal,
        status => refused(status, "The accounts couldn’t be read. Try again."),
    })?;
    let account = listed["data"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|account| account["id"] == integration)
        .ok_or_else(|| Refusal::new(StatusCode::NOT_FOUND, format!("There's no {integration} to sign in to here.")))?;
    Ok(offered(account))
}

/// `POST kuvo/sign-in/start?integration=<id>[&agents=1]` `{methodID, answer?, browserReturn?}`:
/// as its own `connect/oauth` answers, with the code its page asks for apart (`userCode`), and,
/// for a client elsewhere, how its page comes back.
pub(super) async fn start(side: &Side<'_>, integration: &str, body: &Value, asker: &Asker, returns: &Returns) -> Result<Value, Refusal> {
    let Some(method) = body["methodID"].as_str().filter(|id| !id.is_empty()) else {
        return Err(Refusal::new(StatusCode::BAD_REQUEST, "Say which account (integration) and which way in (methodID)."));
    };
    let browser_return = side.agents() && !asker.local && asker.owner.is_some() && body["browserReturn"] == true;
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
    let base = format!("api/integration/{}/connect/oauth", segment(integration));
    // (A coding agent's refusal is ours, in plain words, and says what to do, such as installing
    // its program first: it's kept. OpenCode's own words aren't for you.)
    let started = side.call(Method::POST, &base, Some(&asked), START).await.map_err(|refusal| match refusal.status() {
        StatusCode::GATEWAY_TIMEOUT => refusal,
        status if side.agents() && status.is_client_error() => refusal,
        status => refused(status, "The sign-in couldn’t be started. Try again."),
    })?;
    let Some(mut started) = started.get("data").and_then(Value::as_object).cloned() else {
        return Err(Refusal::new(StatusCode::BAD_GATEWAY, "The sign-in couldn't be started."));
    };
    let url = started.get("url").filter(|url| url.is_string())
        .ok_or_else(|| Refusal::new(StatusCode::BAD_GATEWAY, "The sign-in couldn't be started."))?;
    if !asker.local && page_is_here(url) {
        if let Some(attempt) = started.get("attemptID").and_then(Value::as_str) {
            let _ = side.call(Method::DELETE, &format!("{base}/{}", segment(attempt)), None, Duration::from_secs(3)).await;
        }
        return Err(Refusal::new(StatusCode::CONFLICT, host_browser(&asker.computer)));
    }
    if let (false, Some(owner), Some(attempt)) = (asker.local, &asker.owner, started.get("attemptID").and_then(Value::as_str)) {
        returns.started(owner, integration, attempt, side.agents(), browser_return);
        started.extend(returns.coming_back(&started, asker, integration, attempt, side.agents()));
    }
    with_code(&mut started);
    Ok(Value::Object(started))
}

/// `GET kuvo/sign-in/status?integration=<id>&attempt=<id>[&agents=1][&wait=<seconds>]`: with
/// `wait`, a sign-in still going is asked again each second, answered as soon as what it says
/// changes or it ends, else once that long has passed.
pub(super) async fn status(
    side: &Side<'_>,
    integration: &str,
    attempt: &str,
    wait: Duration,
    asker: &Asker,
    returns: &Returns,
    cancel: &CancellationToken,
) -> Result<Value, Refusal> {
    let route = format!("api/integration/{}/connect/oauth/{}", segment(integration), segment(attempt));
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
    let first = said.clone();
    let until = Instant::now() + wait.min(MOST_WAIT);
    while said["status"] == "pending" && said == first && Instant::now() < until {
        tokio::select! {
            () = cancel.cancelled() => break,
            () = tokio::time::sleep(Duration::from_secs(1)) => {}
        }
        said = read().await?.get_mut("data").map(Value::take).unwrap_or_default();
    }
    let Some(mut said) = said.as_object().cloned() else {
        return Err(Refusal::new(StatusCode::BAD_GATEWAY, "The sign-in's status couldn't be read."));
    };
    let state = said.get("status").and_then(Value::as_str).map(str::to_owned);
    if state.as_deref().is_some_and(|state| state != "pending") && let Some(owner) = &asker.owner {
        returns.ended(owner, integration, attempt, side.agents());
    }
    match state.as_deref() {
        Some("pending") if !said.get("url").is_some_and(Value::is_string) =>
            Err(Refusal::new(StatusCode::BAD_GATEWAY, "The sign-in's status couldn't be read.")),
        Some("pending") if !asker.local && said.get("url").is_some_and(page_is_here) => {
            let _ = side.call(Method::DELETE, &route, None, Duration::from_secs(3)).await;
            Ok(json!({ "status": "failed", "failure": host_browser(&asker.computer) }))
        }
        Some(ended @ ("failed" | "expired")) => {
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

/// A sign-in whose page comes back to `computer` itself, asked about from elsewhere.
fn host_browser(computer: &str) -> String {
    format!("Open Kuvo Code on {computer} and start the sign-in there. Your browser needs to finish on that computer.")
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

/// Whether OpenCode's sign-in `method` for `provider` is a plan's that Kuvo Code signs in to
/// through a coding agent instead (ChatGPT's through Codex, SuperGrok's through Grok): Accounts
/// offers only its key, so a sign-in with the plan never makes OpenCode's models run.
fn plan_hides(provider: &str, method: &str) -> bool {
    match provider {
        "openai" => method.starts_with("chatgpt"),
        "xai" => method == "device",
        _ => false,
    }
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

/// What a client says of a sign-in that ended without signing in: timed out, or failed with
/// OpenCode's `message` (a page that sends back an error hands OpenCode its OAuth code, as
/// `access_denied` when you turn it down there, which it passes on as it is).
fn failure_words(expired: bool, message: Option<&Value>) -> String {
    if expired {
        return "The sign-in timed out. Try again.".into();
    }
    let said = message.and_then(Value::as_str).map(str::trim).unwrap_or("");
    let lower = said.to_lowercase();
    let words = if said.is_empty() {
        "Signing in didn’t work."
    } else if lower.contains("access_denied") {
        "The sign-in was turned down on its page. Try again to sign in."
    } else if lower.contains("server_error") || lower.contains("temporarily_unavailable") {
        "The service couldn’t sign you in just now. Try again in a moment."
    } else if lower.contains("state mismatch") || lower.contains("state_mismatch") {
        // (The page's answer was for another try: an address pasted from an earlier sign-in.)
        "That page was from an earlier sign-in. Try again to sign in."
    } else if lower == "invalid_grant" {
        "Signing in didn’t work (invalid grant)."
    } else if KNOWN.contains(&said) {
        said
    } else {
        "Signing in didn’t work."
    };
    words.into()
}

/// Words already a client's, passed on as they are.
const KNOWN: &[&str] = &[
    "The sign-in was turned down on its page. Try again to sign in.",
    "The service couldn’t sign you in just now. Try again in a moment.",
    "That page was from an earlier sign-in. Try again to sign in.",
    "Signing in didn’t work (invalid grant).",
    "Claude Code's sign-in ended before it finished.",
    "The sign-in ended before it finished. Try again.",
    "That code didn't work. Start again, and paste the code from the page this sign-in opens.",
    "Claude didn't take that code. Start again for a new one.",
    "GitHub didn’t finish signing in. Start again for a new code.",
];

/// A refusal in a client's words, keeping its status where it's one.
fn refused(status: StatusCode, words: &str) -> Refusal {
    Refusal::new(if status.is_client_error() || status.is_server_error() { status } else { StatusCode::BAD_GATEWAY }, words)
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

    /// The cases every client and both boxes are held to.
    fn vectors() -> Value {
        serde_json::from_str(include_str!("../../../../../../protocol/vectors/sign-in.json")).unwrap()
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
