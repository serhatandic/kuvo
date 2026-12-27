//! A sign-in's page coming back from a client on another computer (PROTOCOL.md, "Signing in"):
//! its page returns to an address on this computer, which that client's browser can't load. The
//! box keeps which client started each such sign-in (`run/sign-in-returns`, one file each, since a
//! request over SSH may come in a new process), tells the client where its browser comes back to
//! the box (`returnToBox`) and to paste the address if that page can't load (`pasteAddress`),
//! and loads the address here (`kuvo/sign-in/return`) only where it is the return the one sign-in
//! under way named.

use http::{Method, StatusCode};
use kuvo_server::Refusal;
use kuvo_services::sign_in_return::{callback_of, is_return, load, loopback};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    sync::Mutex,
    time::{Duration, UNIX_EPOCH},
};

use super::providers::{Asker, Side};

/// How long a started sign-in's return is kept.
const KEPT: Duration = Duration::from_secs(30 * 60);
/// What OpenCode's sign-ins say only in their start answer, never in a status one. (A coding
/// agent's says them in each.)
const SAID_ONCE: [&str; 3] = ["url", "instructions", "mode"];
const PASTE: &str = "Finish signing in in your browser. If the last page can’t load, copy its address and paste it here.";

pub(super) struct Returns {
    folder: PathBuf,
    /// What each client following a sign-in heard last, the newest at the end.
    heard: Mutex<VecDeque<(String, Value)>>,
}

/// How many sign-ins' last answers are kept.
const HEARD: usize = 32;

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
    /// Its page on this computer itself (`original`), and the page on the web it led to, opened
    /// instead (#5635).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    original: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    page: Option<String>,
    /// What OpenCode says of its page only as it starts (`SAID_ONCE`).
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    said: Map<String, Value>,
    until: u64,
}

use kuvo_store::now_ms_u64 as now;

impl Returns {
    pub(super) fn new(run: &Path) -> Self {
        Self { folder: run.join("sign-in-returns"), heard: Mutex::default() }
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

    /// What `owner` heard last of `attempt`, so what changed since is answered at once.
    pub(super) fn heard(&self, owner: Option<&str>, attempt: &str) -> Option<Value> {
        let key = format!("{attempt} {}", owner.unwrap_or_default());
        self.heard.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).iter().find(|(of, _)| *of == key).map(|(_, said)| said.clone())
    }

    pub(super) fn hears(&self, owner: Option<&str>, attempt: &str, said: &Value) {
        let key = format!("{attempt} {}", owner.unwrap_or_default());
        let mut heard = self.heard.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        heard.retain(|(of, _)| *of != key);
        if said["status"] == "pending" {
            heard.push_back((key, said.clone()));
            if heard.len() > HEARD {
                heard.pop_front();
            }
        }
    }

    /// A client elsewhere (`owner`) started a sign-in, answered with `said`: kept, once, with
    /// those past their time cleared away.
    pub(super) fn started(&self, owner: &str, integration: &str, attempt: &str, agents: bool, browser_return: bool, said: &Map<String, Value>) {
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
                original: None,
                page: None,
                said: if agents { Map::new() } else { SAID_ONCE.iter().filter_map(|name| Some(((*name).to_owned(), said.get(*name)?.clone()))).collect() },
                until: now + KEPT.as_millis() as u64,
            };
            self.keep(&file, &pending);
        }
    }

    /// Its page is on this computer itself (`original`): `page`, the one on the web it led to, is
    /// opened instead, and stands for it from now on (#5635).
    pub(super) fn on_the_web(&self, owner: &str, integration: &str, attempt: &str, agents: bool, original: &str, page: &str) {
        let file = self.file(agents, integration, attempt);
        if let Some(started) = Self::read(&file).filter(|started| started.owner == owner) {
            self.keep(&file, &Pending { original: Some(original.into()), page: Some(page.into()), ..started });
        }
    }

    /// The page on the web a sign-in's page on this computer (`url`) led to, where it was opened so.
    pub(super) fn page_on_the_web(&self, integration: &str, attempt: &str, agents: bool, url: &str) -> Option<String> {
        Self::read(&self.file(agents, integration, attempt)).filter(|started| started.original.as_deref() == Some(url)).and_then(|started| started.page)
    }

    /// Adds to `status`, a pending answer of OpenCode's, what it said of its page as it started.
    pub(super) fn with_page(&self, status: &mut Map<String, Value>, owner: &str, integration: &str, attempt: &str) {
        if let Some(started) = Self::read(&self.file(false, integration, attempt)).filter(|started| started.owner == owner) {
            for (name, value) in started.said {
                status.entry(name).or_insert(value);
            }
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
        }
        // The browser on the client can always fall back to pasting the address, including
        // if another local program already uses the sign-in's return port.
        if !by_code || attempt.get("mode").and_then(Value::as_str) != Some("code") {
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
        let route = super::providers::attempt_route(&expected.integration, &expected.attempt);
        let side = if expected.agents { agents_side } else { opencode };
        let mut current = side.call(Method::GET, &route, None, Duration::from_secs(5)).await.ok();
        if !expected.agents && let Some(data) = current.as_mut().and_then(|current| current["data"].as_object_mut()) {
            self.with_page(data, owner, &expected.integration, &expected.attempt);
        }
        let latest = Self::read(&file);
        let going = current.as_ref().is_some_and(|current| {
            let data = &current["data"];
            let url = data["url"].as_str().map(|url| self.page_on_the_web(&expected.integration, &expected.attempt, expected.agents, url).unwrap_or_else(|| url.to_owned()));
            data["status"] == "pending"
                && url.as_deref().and_then(callback_of).is_some_and(|(current_callback, current_state)| current_callback == callback && current_state == state)
        });
        if !going || latest.is_none_or(|latest| latest.owner != owner || latest.state.as_deref() != Some(state) || latest.callback != expected.callback) {
            return Err(refused());
        }
        load(url, true).await
    }
}

fn is_return_name(name: &str) -> bool {
    name.len() == 64 && name.bytes().all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_client_elsewhere_is_told_to_paste_the_address_its_sign_in_returns_to() {
        let folder = tempfile::tempdir().unwrap();
        let returns = Returns::new(folder.path());
        let asker = Asker { local: false, owner: Some("client:ab".into()), computer: "Studio".into() };
        returns.started("client:ab", "anthropic", "att_1", false, false, &Map::new());
        let attempt = json!({ "url": "https://claude.example.test/oauth?redirect_uri=http%3A%2F%2Flocalhost%3A54545%2Fcallback&state=s1" });
        let back = returns.coming_back(attempt.as_object().unwrap(), &asker, "anthropic", "att_1", false);
        assert_eq!(back["pasteAddress"], true);
        let other = Asker { owner: Some("client:cd".into()), ..asker };
        assert!(returns.coming_back(attempt.as_object().unwrap(), &other, "anthropic", "att_1", false).is_empty(), "only its own client");
        returns.ended("client:ab", "anthropic", "att_1", false);
        assert!(Returns::read(&returns.file(false, "anthropic", "att_1")).is_none());
    }

    #[test]
    fn a_forwarded_browser_return_keeps_the_paste_fallback() {
        let folder = tempfile::tempdir().unwrap();
        let returns = Returns::new(folder.path());
        let asker = Asker { local: false, owner: Some("client:ab".into()), computer: "Studio".into() };
        returns.started("client:ab", "codex", "att_2", true, true, &Map::new());
        let attempt = json!({ "url": "https://auth.example.test/oauth?redirect_uri=http%3A%2F%2F127.0.0.1%3A54545%2Fcallback&state=s2", "mode": "auto" });
        let back = returns.coming_back(attempt.as_object().unwrap(), &asker, "codex", "att_2", true);
        assert_eq!(back["returnToBox"], "http://127.0.0.1:54545/callback");
        assert_eq!(back.get("pasteAddress"), Some(&Value::Bool(true)), "a busy port must leave a way to paste the address");
        assert_eq!(back.get("instructions"), Some(&Value::String(PASTE.into())));

        let mut code_page = attempt.clone();
        code_page["mode"] = "code".into();
        code_page["acceptsCode"] = true.into();
        let back = returns.coming_back(code_page.as_object().unwrap(), &asker, "codex", "att_2", true);
        assert_eq!(back["returnToBox"], "http://127.0.0.1:54545/callback");
        assert!(!back.contains_key("pasteAddress"), "native code entry remains available");
        assert!(!back.contains_key("instructions"), "native code instructions are kept");
    }
}
