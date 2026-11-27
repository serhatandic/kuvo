//! A sign-in's page coming back from a client on another computer (PROTOCOL.md, "Signing in"):
//! its page returns to an address on this computer, which that client's browser can't load. The
//! box keeps which client started each such sign-in (`run/sign-in-returns`, one file each, since a
//! request over SSH may come in a new process), tells the client to paste the address the last
//! page couldn't load (`pasteAddress`) or that its browser comes back to the box (`returnToBox`,
//! a coding agent's), and loads a pasted address here (`kuvo/sign-in/return`) only where it is the
//! return the one sign-in under way named.

use http::{Method, StatusCode};
use kuvo_server::Refusal;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::{
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use super::providers::{Asker, Side};

/// How long a started sign-in's return is kept.
const KEPT: Duration = Duration::from_secs(30 * 60);
/// The names a sign-in page gives the address it returns to.
const RETURN_NAMES: &[&str] = &["redirect_uri", "redirect_url", "redirect", "callback", "return_to"];
const PASTE: &str = "Finish signing in in your browser. If the last page can’t load, copy its address and paste it here.";

pub(super) struct Returns {
    folder: PathBuf,
}

/// A sign-in a client elsewhere started, and the return its page named once it said.
#[derive(Clone, Deserialize, Serialize)]
struct Pending {
    owner: String,
    integration: String,
    attempt: String,
    agents: bool,
    #[serde(default, rename = "browserReturn")]
    browser_return: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    callback: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    state: Option<String>,
    until: u64,
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |at| at.as_millis() as u64)
}

impl Returns {
    pub(super) fn new(run: &Path) -> Self {
        Self { folder: run.join("sign-in-returns") }
    }

    fn file(&self, agents: bool, integration: &str, attempt: &str) -> PathBuf {
        let named = json!([agents, integration, attempt]).to_string();
        self.folder.join(hex::encode(Sha256::digest(named.as_bytes())))
    }

    fn read(file: &Path) -> Option<Pending> {
        let pending: Pending = serde_json::from_slice(&std::fs::read(file).ok()?).ok()?;
        (pending.until > now()).then_some(pending)
    }

    fn keep(&self, file: &Path, pending: &Pending) {
        let Ok(bytes) = serde_json::to_vec(pending) else { return };
        if kuvo_store::files::create_private_dirs(&self.folder).is_ok() {
            let _ = kuvo_store::files::write_atomic(file, &bytes);
        }
    }

    /// A client elsewhere (`owner`) started a sign-in: kept, once, with those past their time
    /// cleared away.
    pub(super) fn started(&self, owner: &str, integration: &str, attempt: &str, agents: bool, browser_return: bool) {
        let now = now();
        for entry in std::fs::read_dir(&self.folder).into_iter().flatten().flatten() {
            let name = entry.file_name();
            let written = entry.metadata().ok().and_then(|meta| meta.modified().ok()).and_then(|at| at.duration_since(UNIX_EPOCH).ok());
            let kept_until = written.map(|at| (at + KEPT).as_millis() as u64);
            if is_return_name(&name.to_string_lossy()) && kept_until.is_some_and(|until| until < now) {
                let _ = std::fs::remove_file(entry.path());
            }
        }
        let file = self.file(agents, integration, attempt);
        if Self::read(&file).is_none() {
            let pending = Pending {
                owner: owner.into(),
                integration: integration.into(),
                attempt: attempt.into(),
                agents,
                browser_return,
                callback: None,
                state: None,
                until: now + KEPT.as_millis() as u64,
            };
            self.keep(&file, &pending);
        }
    }

    /// The sign-in ended: its return isn't waited for.
    pub(super) fn ended(&self, owner: &str, integration: &str, attempt: &str, agents: bool) {
        let file = self.file(agents, integration, attempt);
        if Self::read(&file).is_some_and(|pending| pending.owner == owner) {
            let _ = std::fs::remove_file(file);
        }
    }

    /// How the page of a sign-in under way, started by `asker` elsewhere, comes back: pasted, or to
    /// the box. Nothing for one whose page doesn't return to this computer.
    pub(super) fn coming_back(&self, attempt: &Map<String, Value>, asker: &Asker, integration: &str, id: &str, agents: bool) -> Map<String, Value> {
        let mut back = Map::new();
        let (Some(owner), false, Some(url)) = (&asker.owner, asker.local, attempt.get("url").and_then(Value::as_str)) else {
            return back;
        };
        let file = self.file(agents, integration, id);
        let Some(started) = Self::read(&file).filter(|started| &started.owner == owner) else {
            return back;
        };
        let by_code = attempt.get("acceptsCode") == Some(&Value::Bool(true)) || attempt.get("mode").and_then(Value::as_str) == Some("code");
        if !started.browser_return && by_code {
            return back;
        }
        let Some((callback, state)) = callback_of(url) else {
            return back;
        };
        let href = callback.as_str().to_owned();
        let changed = started.browser_return && (started.callback.as_deref() != Some(&href) || started.state.as_deref() != Some(&state));
        if started.callback.is_none() || changed {
            self.keep(&file, &Pending { callback: Some(href.clone()), state: Some(state.clone()), ..started.clone() });
            let saved = Self::read(&file);
            if saved.as_ref().and_then(|saved| saved.callback.as_deref()) != Some(&href) || saved.and_then(|saved| saved.state) != Some(state) {
                return back;
            }
        }
        if started.browser_return {
            let mut to = callback.clone();
            to.set_query(None);
            to.set_fragment(None);
            back.insert("returnToBox".into(), to.as_str().into());
        } else {
            back.insert("pasteAddress".into(), true.into());
            back.insert("instructions".into(), PASTE.into());
        }
        back
    }

    /// `POST kuvo/sign-in/return` `{url, integration, attempt, agents}`: the address a client
    /// pasted, loaded here only where it's the return the one sign-in it started, still under way,
    /// named. Answers with the status it got.
    pub(super) async fn take(&self, given: &Value, owner: Option<&str>, opencode: &Side<'_>, agents_side: &Side<'_>) -> Result<Value, Refusal> {
        let refused = || Refusal::new(StatusCode::BAD_REQUEST, "Paste the address from this sign-in, or start again.");
        let (Some(owner), Some(url)) = (owner, given["url"].as_str()) else {
            return Err(refused());
        };
        let (Some(integration), Some(attempt)) = (given["integration"].as_str(), given["attempt"].as_str()) else {
            return Err(refused());
        };
        let agents = given["agents"] == true;
        let file = self.file(agents, integration, attempt);
        let Some(expected) = Self::read(&file) else {
            return Err(refused());
        };
        let (Some(callback), Some(state)) = (expected.callback.as_deref().and_then(loopback), expected.state.as_deref()) else {
            return Err(refused());
        };
        if expected.owner != owner || loopback(url).is_none() || !is_return(url, &callback, state) {
            return Err(refused());
        }
        let route = format!(
            "api/integration/{}/connect/oauth/{}",
            super::providers::segment(&expected.integration),
            super::providers::segment(&expected.attempt)
        );
        let side = if expected.agents { agents_side } else { opencode };
        let current = side.call(Method::GET, &route, None, Duration::from_secs(5)).await.ok();
        let latest = Self::read(&file);
        let going = current.as_ref().is_some_and(|current| current["data"]["status"] == "pending");
        if !going || latest.is_none_or(|latest| latest.owner != owner || latest.state.as_deref() != Some(state)) {
            return Err(refused());
        }
        load(url, true).await
    }
}

fn is_return_name(name: &str) -> bool {
    name.len() == 64 && name.bytes().all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// `value` as an address on this computer itself.
fn loopback(value: &str) -> Option<url::Url> {
    let url = url::Url::parse(value).ok()?;
    matches!(url.host_str()?, "localhost" | "127.0.0.1" | "[::1]").then_some(url)
}

/// Where a sign-in's page returns to on this computer, over http at a port, and the `state` it
/// carries: once each.
fn callback_of(page: &str) -> Option<(url::Url, String)> {
    let page = url::Url::parse(page).ok()?;
    let states: Vec<String> = page.query_pairs().filter(|(name, _)| name == "state").map(|(_, value)| value.into_owned()).collect();
    let [state] = states.as_slice() else { return None };
    if state.is_empty() {
        return None;
    }
    RETURN_NAMES.iter().find_map(|name| {
        let target = page.query_pairs().find(|(key, _)| key == name)?.1.into_owned();
        let callback = loopback(&target)?;
        (callback.scheme() == "http" && callback.port().is_some()).then(|| (callback, state.clone()))
    })
}

/// Whether `value` is the return to `callback` with `state`: the same place, its state once, and
/// what the callback's address carried kept.
fn is_return(value: &str, callback: &url::Url, state: &str) -> bool {
    let Some(actual) = loopback(value) else { return false };
    let states: Vec<String> = actual.query_pairs().filter(|(name, _)| name == "state").map(|(_, value)| value.into_owned()).collect();
    actual.origin() == callback.origin()
        && actual.path() == callback.path()
        && states.as_slice() == [state.to_owned()]
        && callback.query_pairs().all(|(name, value)| actual.query_pairs().find(|(key, _)| *key == name).is_some_and(|(_, given)| given == value))
}

/// An address a sign-in returns to on this computer, as its page sent the browser there: over
/// http, at a port, with what the page sent back (a query), written in the characters an address
/// holds as it is, so it's loaded exactly as written. Without its fragment, which a browser
/// doesn't send.
fn sign_in_return(url: &str) -> Option<String> {
    static RETURN: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(concat!(
            r"^(http://(?:127\.0\.0\.1|localhost|\[::1\]):([1-9][0-9]{0,4})",
            r"(?:/(?:[A-Za-z0-9\-._~!$&'()*+,;=:@/]|%[0-9A-Fa-f]{2})*)?",
            r"\?(?:[A-Za-z0-9\-._~!$&'()*+,;=:@/?]|%[0-9A-Fa-f]{2})+)(?:#.*)?$",
        ))
        .expect("the return's shape")
    });
    if url.len() > 8192 || !url.bytes().all(|byte| (b'!'..=b'~').contains(&byte)) || url.contains('\\') {
        return None;
    }
    let found = RETURN.captures(url)?;
    let port: u32 = found[2].parse().ok()?;
    (port <= 65535).then(|| found[1].to_owned())
}

/// Load a sign-in's return here, as the browser would have, no further than it answers (a
/// redirect isn't followed). `accepted`: it must have taken it (2xx or 3xx).
pub(super) async fn load(url: &str, accepted: bool) -> Result<Value, Refusal> {
    let Some(url) = sign_in_return(url) else {
        return Err(Refusal::new(StatusCode::BAD_REQUEST, "That isn't an address a sign-in returns to on this computer."));
    };
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .timeout(Duration::from_secs(15))
        .build()
        .map_err(|_| Refusal::new(StatusCode::BAD_GATEWAY, "Nothing on this computer took it. Start the sign-in again."))?;
    let response = client
        .get(&url)
        .send()
        .await
        .map_err(|_| Refusal::new(StatusCode::BAD_GATEWAY, "Nothing on this computer took it. Start the sign-in again."))?;
    let status = response.status();
    let _ = response.bytes().await;
    if accepted && !(status.is_success() || status.is_redirection()) {
        return Err(Refusal::new(
            StatusCode::BAD_REQUEST,
            "That address didn’t finish signing in. Paste the address from this sign-in or start again.",
        ));
    }
    Ok(json!({ "status": status.as_u16() }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_this_computers_own_return_is_loaded() {
        assert_eq!(
            sign_in_return("http://127.0.0.1:1455/auth/callback?code=x&state=y#frag").as_deref(),
            Some("http://127.0.0.1:1455/auth/callback?code=x&state=y")
        );
        for refused in [
            "https://127.0.0.1:1455/cb?code=x",
            "http://example.com:1455/cb?code=x",
            "http://127.0.0.1/cb?code=x",
            "http://127.0.0.1:70000/cb?code=x",
            "http://127.0.0.1:1455/cb",
            "http://127.0.0.1:1455/c b?code=x",
        ] {
            assert_eq!(sign_in_return(refused), None, "{refused}");
        }
    }

    #[test]
    fn a_page_names_its_return_and_a_pasted_address_must_be_it() {
        let page = "https://auth.example.test/authorize?client_id=c&redirect_uri=http%3A%2F%2Flocalhost%3A1455%2Fauth%2Fcallback%3Fkeep%3D1&state=abc";
        let (callback, state) = callback_of(page).unwrap();
        assert_eq!((callback.as_str(), state.as_str()), ("http://localhost:1455/auth/callback?keep=1", "abc"));
        assert!(is_return("http://localhost:1455/auth/callback?keep=1&code=z&state=abc", &callback, &state));
        assert!(!is_return("http://localhost:1455/auth/callback?code=z&state=abc", &callback, &state), "what it carried is kept");
        assert!(!is_return("http://localhost:1455/auth/callback?keep=1&code=z&state=other", &callback, &state));
        assert!(!is_return("http://localhost:1456/auth/callback?keep=1&state=abc", &callback, &state));
        assert_eq!(callback_of("https://auth.example.test/authorize?redirect_uri=http%3A%2F%2Flocalhost%3A1455%2Fcb&state=a&state=b"), None);
    }

    #[test]
    fn a_client_elsewhere_is_told_to_paste_the_address_its_sign_in_returns_to() {
        let folder = tempfile::tempdir().unwrap();
        let returns = Returns::new(folder.path());
        let asker = Asker { local: false, owner: Some("client:ab".into()), computer: "Studio".into() };
        returns.started("client:ab", "anthropic", "att_1", false, false);
        let attempt = json!({ "url": "https://claude.example.test/oauth?redirect_uri=http%3A%2F%2Flocalhost%3A54545%2Fcallback&state=s1" });
        let back = returns.coming_back(attempt.as_object().unwrap(), &asker, "anthropic", "att_1", false);
        assert_eq!(back["pasteAddress"], true);
        let other = Asker { owner: Some("client:cd".into()), ..asker };
        assert!(returns.coming_back(attempt.as_object().unwrap(), &other, "anthropic", "att_1", false).is_empty(), "only its own client");
        returns.ended("client:ab", "anthropic", "att_1", false);
        assert!(Returns::read(&returns.file(false, "anthropic", "att_1")).is_none());
    }
}
