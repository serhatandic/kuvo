//! Signing in to one of OpenCode's providers (PROTOCOL.md, "Signing in"): its ways in, in the box's
//! order and words (`kuvo/sign-in/methods`), starting one (`kuvo/sign-in/start`) and how it's going
//! (`kuvo/sign-in/status`), on OpenCode's server, started for it. OpenCode does the signing in; the
//! box only orders and words what it offers, as every client then offers and says the same.

use http::{Method, StatusCode};
use kuvo_engine::Engine;
use kuvo_server::Refusal;
use serde_json::{Map, Value, json};
use std::time::Duration;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

/// The longest a status ask waits for a change (`wait`).
const MOST_WAIT: Duration = Duration::from_secs(25);
const READ: Duration = Duration::from_secs(15);
/// (A sign-in may fetch what it needs first: longer than a read.)
const START: Duration = Duration::from_secs(120);
const KEY_LABEL: &str = "Use an API key";
const SIGN_IN_LABEL: &str = "Sign in";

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

/// `GET kuvo/sign-in/methods?integration=<provider>`.
pub(super) async fn methods(engine: &Engine, provider: &str) -> Result<Value, Refusal> {
    let listed = engine.call_started(Method::GET, "api/integration", None, READ).await?;
    let account = listed["data"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|account| account["id"] == provider)
        .ok_or_else(|| Refusal::new(StatusCode::NOT_FOUND, format!("There's no {provider} to sign in to here.")))?;
    Ok(offered(account))
}

/// `POST kuvo/sign-in/start?integration=<provider>` `{methodID, answer?}`: as OpenCode's own
/// `connect/oauth` answers, with the code its page asks for apart (`userCode`). `local`: asked by the
/// app on this computer, where a page that comes back to it can finish.
pub(super) async fn start(engine: &Engine, provider: &str, body: &Value, local: bool) -> Result<Value, Refusal> {
    let Some(method) = body["methodID"].as_str().filter(|id| !id.is_empty()) else {
        return Err(Refusal::new(StatusCode::BAD_REQUEST, "Say which account (integration) and which way in (methodID)."));
    };
    let mut asked = json!({ "methodID": method });
    if body["answer"].is_object() {
        asked["answer"] = body["answer"].clone();
    }
    let base = format!("api/integration/{}/connect/oauth", segment(provider));
    let started = engine
        .call_started(Method::POST, &base, Some(&asked), START)
        .await
        .map_err(|refusal| refused(refusal, "The sign-in couldn’t be started. Try again."))?;
    let Some(mut started) = started.get("data").and_then(Value::as_object).cloned() else {
        return Err(Refusal::new(StatusCode::BAD_GATEWAY, "The sign-in couldn't be started."));
    };
    if !local && page_is_here(&started["url"]) {
        if let Some(attempt) = started.get("attemptID").and_then(Value::as_str) {
            let _ = engine
                .call_started(Method::DELETE, &format!("{base}/{}", segment(attempt)), None, Duration::from_secs(3))
                .await;
        }
        return Err(Refusal::new(StatusCode::CONFLICT, HOST_BROWSER));
    }
    with_code(&mut started);
    Ok(Value::Object(started))
}

/// `GET kuvo/sign-in/status?integration=<provider>&attempt=<id>[&wait=<seconds>]`: with `wait`, a
/// sign-in still going is asked again each second, answered as soon as what it says changes or it
/// ends, else once that long has passed.
pub(super) async fn status(
    engine: &Engine,
    provider: &str,
    attempt: &str,
    wait: Duration,
    local: bool,
    cancel: &CancellationToken,
) -> Result<Value, Refusal> {
    let route = format!("api/integration/{}/connect/oauth/{}", segment(provider), segment(attempt));
    let read = || async {
        engine.call_started(Method::GET, &route, None, READ).await.map_err(|refusal| {
            let status = refusal.status();
            let message = match status {
                StatusCode::NOT_FOUND => "That sign-in is over. Start it again.",
                _ => "The sign-in status couldn’t be read. Try again.",
            };
            Refusal::new(if status.is_client_error() || status.is_server_error() { status } else { StatusCode::BAD_GATEWAY }, message)
        })
    };
    let mut said = read().await?["data"].take();
    let first = said.clone();
    let until = Instant::now() + wait.min(MOST_WAIT);
    while said["status"] == "pending" && said == first && Instant::now() < until {
        tokio::select! {
            () = cancel.cancelled() => break,
            () = tokio::time::sleep(Duration::from_secs(1)) => {}
        }
        said = read().await?["data"].take();
    }
    let Some(mut said) = said.as_object().cloned() else {
        return Err(Refusal::new(StatusCode::BAD_GATEWAY, "The sign-in's status couldn't be read."));
    };
    match said.get("status").and_then(Value::as_str) {
        Some("pending") if !local && page_is_here(&said["url"]) => {
            let _ = engine.call_started(Method::DELETE, &route, None, Duration::from_secs(3)).await;
            Ok(json!({ "status": "failed", "failure": HOST_BROWSER }))
        }
        Some(ended @ ("failed" | "expired")) => {
            let message = failure_words(ended == "expired", said.get("message"));
            Ok(json!({ "status": ended, "message": message, "failure": message }))
        }
        Some("pending" | "complete") => {
            with_code(&mut said);
            Ok(Value::Object(said))
        }
        _ => Err(Refusal::new(StatusCode::BAD_GATEWAY, "The sign-in's status couldn't be read.")),
    }
}

/// (The reference names the computer here; the remote client asking knows which it asked.)
const HOST_BROWSER: &str =
    "Open Kuvo Code on that computer and start the sign-in there. Your browser needs to finish on that computer.";

/// An account's ways in, as a client offers them: each kind in `Way`'s order (OpenCode's order
/// within one, its makers' legacy ones last), the environment variables that sign in to it too, and
/// `hint`, the way in its card names under its name.
fn offered(account: &Value) -> Value {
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
fn page_is_here(url: &Value) -> bool {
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

fn refused(refusal: Refusal, words: &str) -> Refusal {
    let status = refusal.status();
    Refusal::new(if status.is_client_error() || status.is_server_error() { status } else { StatusCode::BAD_GATEWAY }, words)
}

fn segment(text: &str) -> String {
    percent_encoding::utf8_percent_encode(text, percent_encoding::NON_ALPHANUMERIC).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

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
