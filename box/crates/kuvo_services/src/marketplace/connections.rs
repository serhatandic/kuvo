//! Marketplace app connections: Vault credentials, OAuth 2.0 PKCE, loopback MCP HTTP relay
//! (`mcp-relay-v1.json`), and private tool discovery (`mcp-tools-v1.json`).

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs, net::SocketAddr, path::PathBuf, sync::{Arc, Mutex, Weak}, time::Duration,
};

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use bytes::Bytes;
use hmac::{Hmac, Mac};
use http::{HeaderMap, HeaderValue, Method, Request, Response, StatusCode};
use futures_util::TryStreamExt;
use http_body_util::{BodyExt, Full, Limited, StreamBody, combinators::UnsyncBoxBody};
use hyper::{body::{Frame, Incoming}, service::service_fn};
use hyper_util::rt::TokioIo;
use kuvo_store::locks::OwnedLock;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use tokio::{net::TcpListener, sync::oneshot};
use url::Url;

use crate::{
    config::{ConfigPaths, SERVERS, SettingsChanged, SettingsRead, map_value_at},
    skills::store::sha256_hex,
    vault::Resident as VaultResident,
};

use super::{installations::{InstallationsStore, InstalledApp}, routes::{MarketplacePeers, PeerAct, fleet::{Connection, ConnectionState, connection_revision}}};

type HmacSha256 = Hmac<Sha256>;
type RelayBody = UnsyncBoxBody<Bytes, std::io::Error>;
pub const MARKETPLACE_SERVER_PREFIX: &str = "marketplace-";
const CALLBACK_PATH: &str = "/marketplace/oauth/callback";
const MAX_RELAY_BODY: usize = 4 * 1024 * 1024;

pub fn has_authorization(app: &InstalledApp) -> bool {
    app.headers.keys().any(|name| name.eq_ignore_ascii_case("authorization"))
}

fn resolve_env(value: &str, home: &std::path::Path) -> String {
    let mut result = String::new();
    let mut rest = value;
    while let Some((before, after)) = rest.split_once("{env:") {
        result.push_str(before);
        let Some((name, tail)) = after.split_once('}') else {
            result.push_str("{env:");
            result.push_str(after);
            return result;
        };
        result.push_str(&crate::config::box_env(home, name).unwrap_or_default());
        rest = tail;
    }
    result.push_str(rest);
    result
}

fn app_headers(app: &InstalledApp, home: &std::path::Path) -> Result<HeaderMap, ConnectionError> {
    let mut headers = HeaderMap::new();
    for (name, value) in &app.headers {
        let name = http::HeaderName::from_bytes(name.as_bytes()).map_err(|_| ConnectionError::new(400, "Invalid HTTP header."))?;
        let value = HeaderValue::from_str(&resolve_env(value, home)).map_err(|_| ConnectionError::new(400, "Invalid HTTP header value."))?;
        headers.insert(name, value);
    }
    Ok(headers)
}

pub fn server_name(id: &str) -> String { format!("{MARKETPLACE_SERVER_PREFIX}{id}") }
// Keep the credential name and relay key compatible with beta.57. Only re-added
// installations have a marker; an older main dropping that field must not erase sign-ins.
fn matches_installation(app: &InstalledApp, values: &crate::vault::Values) -> bool {
    app.installation.as_deref().is_none_or(|id|
        values.get("installation").is_some_and(|marker| marker.expose() == id))
}
fn same_installation(a: &InstalledApp, b: &InstalledApp) -> bool {
    a.id == b.id && a.url == b.url && a.installation == b.installation
}
pub fn credentials_name(app: &InstalledApp) -> String {
    format!("Marketplace · {} · {}", app.id, &sha256_hex(app.url.as_bytes())[..16])
}
fn new_key() -> String {
    let mut b = [0u8; 24];
    let _ = getrandom::fill(&mut b);
    URL_SAFE_NO_PAD.encode(b)
}
fn app_key(key: &str, app: &InstalledApp, signed_in_at: Option<u64>) -> String {
    let mut mac = HmacSha256::new_from_slice(key.as_bytes()).expect("hmac key");
    mac.update(crate::config::sorted_json(&json!(app)).as_bytes());
    mac.update(&signed_in_at.unwrap_or_default().to_be_bytes());
    URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes())
}
// Holders from the previous release may still have the old local proxy
// address. They never get a provider credential; keep those calls working
// until their adapter next loads its server list.
fn legacy_app_key(key: &str, app: &InstalledApp) -> String {
    let mut mac = HmacSha256::new_from_slice(key.as_bytes()).expect("hmac key");
    mac.update(format!("{}\0{}", app.id, app.url).as_bytes());
    URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes())
}
enum BrowserReturn { Code(String), Refusal(String) }

fn refusal_reason(code: &str) -> String {
    match code {
        "access_denied" | "The service denied access." => "The service denied access.",
        "temporarily_unavailable" | "The service is temporarily unavailable." => "The service is temporarily unavailable.",
        _ => "The service refused this sign-in.",
    }.into()
}

fn browser_return(url: &Url, cb: &Url, state: &str) -> Result<BrowserReturn, ConnectionError> {
    let invalid = || ConnectionError::new(400, "That address doesn’t match this sign-in.");
    if url.origin() != cb.origin() || url.path() != cb.path() || !url.username().is_empty() || url.password().is_some() {
        return Err(invalid());
    }
    let mut q = HashMap::new();
    for (k, v) in url.query_pairs() {
        if matches!(k.as_ref(), "code" | "error" | "state") && q.insert(k, v).is_some() {
            return Err(invalid());
        }
    }
    if q.get("state").map(|s| s.as_ref()) != Some(state) { return Err(invalid()); }
    match (q.get("code"), q.get("error")) {
        (Some(code), None) if !code.is_empty() && code.len() <= 8192 => Ok(BrowserReturn::Code(code.to_string())),
        (None, Some(error)) => Ok(BrowserReturn::Refusal(refusal_reason(error))),
        _ => Err(invalid()),
    }
}
fn now_ms() -> u64 { kuvo_store::now_ms() as u64 }

#[derive(Debug, Clone, Serialize, Deserialize)]
struct RelayRecord { port: u16, key: String }

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct OAuthTokens {
    access_token: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    refresh_token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    expires_in: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct OAuthMetadata {
    authorization_endpoint: String,
    token_endpoint: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    registration_endpoint: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct OAuthClient {
    client_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    client_secret: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct StoredOAuth {
    #[serde(default, skip_serializing_if = "Option::is_none")] tokens: Option<OAuthTokens>,
    #[serde(default, skip_serializing_if = "Option::is_none")] expiry: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")] client: Option<OAuthClient>,
    #[serde(default, skip_serializing_if = "Option::is_none")] discovery: Option<OAuthMetadata>,
    #[serde(default, skip_serializing_if = "Option::is_none")] redirect: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")] scope: Option<String>,
}

#[derive(Debug, Clone)]
struct Flow {
    app: InstalledApp, redirect: String, expires: u64, state: String, scope: Option<String>,
    done: bool, finishing: bool, problem: Option<String>, client: Option<OAuthClient>, discovery: Option<OAuthMetadata>,
    verifier: String, tokens: Option<OAuthTokens>, expiry: Option<u64>,
}

// This computer receives the browser return, not the provider grant. All
// authorization material other than the public URL/state and one-time code stays on the target.
#[derive(Clone)]
struct RemoteFlow {
    app: InstalledApp,
    computer: String,
    peers: Arc<dyn MarketplacePeers>,
    expires: u64,
    redirect: String,
}

struct Preparing<'a> {
    flows: &'a Mutex<HashMap<String, Flow>>,
    attempt: &'a str,
    ready: bool,
}
impl Drop for Preparing<'_> {
    fn drop(&mut self) {
        if !self.ready && let Ok(mut flows) = self.flows.lock() {
            flows.remove(self.attempt);
        }
    }
}

// Clear the in-flight claim even if the browser's request disappears while
// the provider is answering. Only a completed credential write marks it done.
struct Finishing<'a> {
    flows: &'a Mutex<HashMap<String, Flow>>,
    attempt: &'a str,
    complete: bool,
}
impl Drop for Finishing<'_> {
    fn drop(&mut self) {
        if let Ok(mut flows) = self.flows.lock() && let Some(flow) = flows.get_mut(self.attempt) {
            flow.finishing = false;
            flow.done = self.complete;
        }
    }
}

#[derive(Debug, Clone, thiserror::Error)]
#[error("{message}")]
pub struct ConnectionError { pub status: u16, pub message: String }
impl ConnectionError {
    pub fn new(status: u16, message: impl Into<String>) -> Self { Self { status, message: message.into() } }
}

pub struct Connections {
    installations: Arc<InstallationsStore>,
    vault: Arc<VaultResident>,
    config: ConfigPaths,
    endpoint_file: PathBuf,
    app_index: PathBuf,
    projection_lock: PathBuf,
    relay: Mutex<Option<RelayRecord>>,
    flows: Mutex<HashMap<String, Flow>>,
    remote_flows: Mutex<HashMap<String, RemoteFlow>>,
    refreshes: Mutex<HashMap<String, Weak<tokio::sync::Mutex<()>>>>,
    client: reqwest::Client,
}

impl Connections {
    pub fn new(installations: Arc<InstallationsStore>, vault: Arc<VaultResident>, config: ConfigPaths) -> Self {
        let dir = &installations.marketplace_dir;
        let builder = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).timeout(Duration::from_secs(15));
        // A feature build used by disposable process conformance tests can trust
        // the public localhost fixture CA; normal release builds never load it.
        #[cfg(feature = "agent-runtime-fixture")]
        let builder = if std::env::var("KUVO_TEST_MARKETPLACE_TLS").as_deref() == Ok("1")
            && std::env::var("KUVO_TEST_VAULT_STORE").as_deref() == Ok("1")
            && crate::vault::isolated_fixture_home(&config.home.join("box/vault"))
        {
            builder.no_proxy().add_root_certificate(reqwest::Certificate::from_pem(include_bytes!("test-tls/ca.pem")).expect("fixture CA"))
        } else { builder };
        Self {
            endpoint_file: dir.join("mcp-relay-v1.json"),
            app_index: dir.join("mcp-projection-v1.json"),
            projection_lock: dir.join("mcp-projection.lock"),
            installations, vault, config,
            relay: Mutex::new(None),
            flows: Mutex::new(HashMap::new()),
            remote_flows: Mutex::new(HashMap::new()),
            refreshes: Mutex::default(),
            client: builder.build().unwrap_or_default(),
        }
    }

    #[cfg(test)]
    pub(super) fn fixture_client(&mut self, client: reqwest::Client) { self.client = client; }

    fn stored_relay(&self) -> Option<RelayRecord> {
        let rec: RelayRecord = serde_json::from_str(&fs::read_to_string(&self.endpoint_file).ok()?).ok()?;
        let ok = rec.port > 0 && rec.key.len() == 32 && rec.key.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'));
        ok.then_some(rec)
    }

    pub fn relay_port(&self) -> Option<u16> { self.relay.lock().ok().and_then(|g| g.as_ref().map(|r| r.port)) }

    pub fn connection_state(&self, app: &InstalledApp) -> &'static str {
        if self.installations.removed_here(app) { return "sign-in"; }
        if app.auth == "open" { return "ready"; }
        match self.connection_details(app).state {
            ConnectionState::Connected => "ready",
            ConnectionState::Locked => "locked",
            ConnectionState::NotSignedIn | ConnectionState::Refused => "sign-in",
            _ => "unavailable",
        }
    }

    pub(super) fn connection_details(&self, app: &InstalledApp) -> Connection {
        if self.installations.removed_here(app) {
            return Connection { state: ConnectionState::NotSignedIn, signed_in_at: None, problem: Some("Removed from this computer.".into()), removed: true };
        }
        self.vault.with_vault(|v| {
            if !v.made() { return Ok(Connection { state: ConnectionState::NotSignedIn, signed_in_at: None, problem: None, removed: false }); }
            if v.locked() { return Ok(Connection { state: ConnectionState::Locked, signed_in_at: None, problem: None, removed: false }); }
            let Some(item) = v.named(&credentials_name(app))? else {
                return Ok(Connection { state: ConnectionState::NotSignedIn, signed_in_at: None, problem: None, removed: false });
            };
            let values = v.values(&item.id)?;
            if !matches_installation(app, &values) {
                return Ok(Connection { state: ConnectionState::NotSignedIn, signed_in_at: None, problem: None, removed: false });
            }
            let usable = if app.auth == "token" { values.get("token").is_some_and(|t| !t.expose().is_empty()) }
                else {
                    values.get("oauth").and_then(|v| serde_json::from_str::<StoredOAuth>(v.expose()).ok()).is_some_and(|st| {
                        st.tokens.is_some_and(|t| (!t.access_token.is_empty() && st.expiry.is_none_or(|e| e > now_ms()))
                            || (t.refresh_token.is_some_and(|r| !r.is_empty()) && st.client.is_some() && st.discovery.is_some()))
                    })
                };
            let state = if values.contains_key("refused") || !usable { ConnectionState::Refused } else { ConnectionState::Connected };
            let signed_in_at = values.get("signed_in_at").and_then(|s| s.expose().parse().ok()).or(Some(item.created));
            Ok(Connection { state, signed_in_at, problem: (state == ConnectionState::Refused).then(|| "The service refused this sign-in.".into()), removed: false })
        }).unwrap_or_else(|error| Connection {
            state: if error.status == 423 { ConnectionState::Locked } else { ConnectionState::Unavailable },
            signed_in_at: None, problem: Some(error.message.into_owned()), removed: false,
        })
    }

    pub(super) fn fleet_connection_details(&self, app: &InstalledApp) -> Connection {
        let mut connection = self.connection_details(app);
        if matches!(connection.state, ConnectionState::Locked | ConnectionState::Unavailable) { return connection; }
        if !connection.removed && let Some(problem) = self.kept_refusal(app) {
            connection.state = ConnectionState::Refused;
            connection.problem = Some(problem);
        }
        let flows = self.flows.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(flow) = flows.values().find(|f| same_installation(&f.app, app) && !f.done && f.expires > now_ms()) {
            connection.state = if flow.problem.is_some() { ConnectionState::Refused } else { ConnectionState::SigningIn };
            connection.problem = flow.problem.clone();
        }
        connection
    }

    fn refusal_path(&self, app: &InstalledApp) -> PathBuf {
        self.installations.marketplace_dir.join("refusals-v1").join(&app.id)
    }

    fn kept_refusal(&self, app: &InstalledApp) -> Option<String> {
        let path = self.refusal_path(app);
        if fs::metadata(&path).ok()?.len() > 1024 { return None; }
        let text = fs::read_to_string(path).ok()?;
        let (identity, reason) = text.split_once('\n')?;
        (identity == connection_revision(app)).then(|| refusal_reason(reason))
    }

    fn record_refusal(&self, app: &InstalledApp, reason: &str) {
        let value = format!("{}\n{}", connection_revision(app), refusal_reason(reason));
        let _ = kuvo_store::files::write_atomic(&self.refusal_path(app), value.as_bytes());
    }

    fn forget_refusal(&self, app: &InstalledApp) -> Result<(), ConnectionError> {
        kuvo_store::files::remove_file_synced(&self.refusal_path(app)).map(|_| ())
            .map_err(|_| ConnectionError::new(503, "Couldn’t keep the sign-in setting on this computer."))
    }

    // Set up this computer's existing safe-store backed vault, not a shared vault item.
    // Do this before opening OAuth, so a computer that cannot save its grant fails
    // before the user signs in to the provider.
    fn prepare_sign_in(&self) -> Result<(), ConnectionError> {
        self.vault.with_vault(|v| {
            if v.locked() { return Err(crate::vault::Error::refused(423, crate::vault::LOCKED)); }
            if !v.made() { v.make()?; }
            Ok(())
        }).map_err(|e| ConnectionError::new(e.status, e.message.into_owned()))
    }

    // A refusal belongs to the credential actually used, not a later sign-in.
    fn set_refused(&self, app: &InstalledApp, access: &str, refused: bool) {
        let changed = self.vault.with_vault(|v| {
            if !self.installations.read().is_ok_and(|s| s.apps.iter().any(|a| same_installation(a, app))) { return Ok(false); }
            let Some(item) = v.named(&credentials_name(app))? else { return Ok(false); };
            if item.fields.iter().any(|f| f == "refused") == refused { return Ok(false); }
            let values = v.values(&item.id)?;
            if !matches_installation(app, &values) { return Ok(false); }
            let current = if app.auth == "token" { values.get("token").map(|s| s.expose().to_owned()) }
                else { values.get("oauth").and_then(|s| {
                    let st: StoredOAuth = serde_json::from_str(s.expose()).ok()?;
                    Some(st.tokens?.access_token)
                }) };
            if current.as_deref() != Some(access) || values.contains_key("refused") == refused { return Ok(false); }
            let signed_in_at = values.get("signed_in_at").map(|s| s.expose().to_owned()).unwrap_or_else(|| item.created.to_string());
            v.change(&item.id, Map::from_iter([("values".into(),json!({"refused": if refused { json!("true") } else { Value::Null },"signed_in_at":signed_in_at}))]), now_ms())?;
            Ok(true)
        }).unwrap_or(false);
        if changed { let _ = self.project_apps(None); }
    }

    fn keep_credential(&self, app: &InstalledApp, record: BTreeMap<String, String>) -> Result<(), ConnectionError> {
        self.keep_credential_if(app, record, None)
    }

    fn keep_credential_if(&self, app: &InstalledApp, mut record: BTreeMap<String, String>, expected_oauth: Option<&str>) -> Result<(), ConnectionError> {
        let host = Url::parse(&app.url).ok().and_then(|u| u.host_str().map(str::to_owned)).unwrap_or_default();
        let name = credentials_name(app);
        if let Some(id) = &app.installation {
            record.insert("installation".into(), id.clone());
        }
        let mut given = Map::from_iter([("kind".into(), json!("key")), ("name".into(), json!(name)), ("sites".into(), json!([host])), ("values".into(), json!(record))]);
        let now = VaultResident::now_millis();
        self.vault.with_vault(|v| {
            if expected_oauth.is_some() && self.installations.removed_here(app)
                || !self.installations.read().is_ok_and(|s| s.apps.iter().any(|a| connection_revision(a) == connection_revision(app))) {
                return Err(crate::vault::Error::refused(409, "The integration changed. Sign in again."));
            }
            if v.locked() { return Err(crate::vault::Error::refused(423, crate::vault::LOCKED)); }
            if !v.made() && expected_oauth.is_none() { v.make()?; }
            let before = v.named(&name)?;
            if let Some(expected) = expected_oauth {
                // A refresh must never restore a credential the user disconnected,
                // replace a new sign-in, or revive a removed installation.
                let matches = match &before {
                    Some(item) => {
                        let values = v.values(&item.id)?;
                        matches_installation(app, &values) && values.get("oauth").is_some_and(|value| value.expose() == expected)
                    }
                    None => false,
                };
                if !matches { return Err(crate::vault::Error::refused(403, "The app connection changed. Try again.")); }
            }
            if let Some(before) = before { given.get_mut("values").unwrap()["refused"] = Value::Null; v.change(&before.id, given, now)?; } else { v.add(given, now)?; }
            if expected_oauth.is_none() && self.installations.removed_here(app) {
                self.installations.set_removed_here(app, false).map_err(|e| crate::vault::Error::refused(503, e))?;
            }
            Ok(())
        }).map_err(|e| ConnectionError::new(e.status, e.message.into_owned()))
    }

    pub fn connect_token(&self, app: &InstalledApp, token: &str) -> Result<(), ConnectionError> {
        if !(4..=8192).contains(&token.len()) || token.bytes().any(|b| !(0x21..=0x7e).contains(&b)) {
            return Err(ConnectionError::new(400, "Enter the personal access token issued by the service."));
        }
        self.prepare_sign_in()?;
        let _flows = self.flows.lock().map_err(|_| ConnectionError::new(500, "The sign-in state couldn’t be read."))?;
        self.forget_refusal(app)?;
        self.keep_credential(app, BTreeMap::from([("token".into(), token.into()), ("signed_in_at".into(), now_ms().to_string())]))
    }

    pub fn disconnect(&self, app: &InstalledApp) -> Result<(), ConnectionError> {
        if app.auth == "open" { return Ok(()); }
        let mut flows = self.flows.lock().map_err(|_| ConnectionError::new(500, "The sign-in state couldn’t be read."))?;
        if flows.values().any(|f| same_installation(&f.app, app) && f.finishing) {
            return Err(ConnectionError::new(409, "This sign-in is finishing. Try again in a moment."));
        }
        let name = credentials_name(app);
        self.vault.with_vault(|v| {
            if v.locked() { return Err(crate::vault::Error::refused(423, "Unlock this computer’s vault to disconnect the app.")); }
            if !self.installations.read().is_ok_and(|s| s.apps.iter().any(|a| same_installation(a, app))) {
                return Err(crate::vault::Error::refused(409, "The integration changed. Read it again."));
            }
            if let Some(item) = v.named(&name)? { v.remove(&item.id)?; }
            Ok(())
        }).map_err(|e| ConnectionError::new(e.status, e.message.into_owned()))?;
        flows.retain(|_, f| !same_installation(&f.app, app));
        self.forget_refusal(app)?;
        Ok(())
    }

    pub fn enable_here(&self, app: &InstalledApp) -> Result<Vec<String>, ConnectionError> {
        if !self.installations.read().is_ok_and(|s| s.apps.iter().any(|a| same_installation(a, app))) {
            return Err(ConnectionError::new(409, "The integration changed. Read it again."));
        }
        self.installations.set_removed_here(app, false).map_err(|e| ConnectionError::new(503, e))?;
        Ok(self.project_apps(None))
    }

    pub fn remove_here(&self, app: &InstalledApp) -> Result<Vec<String>, ConnectionError> {
        // Make a local withdrawal durable, and never let a pending OAuth
        // callback or credential refresh put a withdrawn integration back.
        {
            let mut flows = self.flows.lock().map_err(|_| ConnectionError::new(500, "The sign-in state couldn’t be read."))?;
            if flows.values().any(|f| same_installation(&f.app, app) && f.finishing) {
                return Err(ConnectionError::new(409, "This sign-in is finishing. Try removing it in a moment."));
            }
            self.vault.with_vault(|v| {
                if !self.installations.read().is_ok_and(|s| s.apps.iter().any(|a| same_installation(a, app))) {
                    return Err(crate::vault::Error::refused(409, "The integration changed. Read it again."));
                }
                // Refuse first if a grant can't be removed safely. This ensures a
                // later Add cannot accidentally revive the removed grant.
                if app.auth != "open" && v.made() {
                    if v.locked() { return Err(crate::vault::Error::refused(423, "Unlock this computer’s vault to remove the integration.")); }
                    if let Some(item) = v.named(&credentials_name(app))? { v.remove(&item.id)?; }
                }
                self.installations.set_removed_here(app, true)
                    .map_err(|e| crate::vault::Error::refused(503, e))?;
                Ok(())
            }).map_err(|e| ConnectionError::new(e.status, e.message.into_owned()))?;
            flows.retain(|_, f| !same_installation(&f.app, app));
        }
        Ok(self.project_apps(None))
    }

    pub fn clean_removed_connections(&self) {
        let _ = self.vault.with_vault(|v| {
            if !v.made() || v.locked() { return Ok(()); }
            // Read the accepted state while holding the vault lock, so a concurrent
            // sign-in cannot be deleted by a cleaner using an older keep-set.
            let Ok(state) = self.installations.read() else { return Ok(()) };
            let keep: HashMap<_, _> = state.apps.iter().map(|app| (credentials_name(app), app)).collect();
            for item in v.items()? {
                if !is_cred_name(&item.name) || !item.fields.iter().any(|f| f == "token" || f == "oauth") { continue; }
                let stale = match keep.get(&item.name) {
                    None => true,
                    Some(app) => self.installations.removed_here(app) || app.installation.is_some() && !matches_installation(app, &v.values(&item.id)?),
                };
                if stale { let _ = v.remove(&item.id); }
            }
            Ok(())
        });
    }

    async fn https_fetch(&self, req: reqwest::RequestBuilder, url: &str) -> Result<reqwest::Response, ConnectionError> {
        let u = Url::parse(url).map_err(|_| ConnectionError::new(502, "The service must use HTTPS for sign-in."))?;
        let blocked_ip = match u.host() {
            Some(url::Host::Ipv4(ip)) => ip.is_private() || ip.is_link_local() || ip.is_broadcast() || ip.is_unspecified(),
            Some(url::Host::Ipv6(ip)) => ip.is_unspecified() || ip.is_multicast() || (ip.segments()[0] & 0xfe00) == 0xfc00
                || ip.to_ipv4_mapped().is_some_and(|v4| v4.is_private() || v4.is_link_local() || v4.is_broadcast() || v4.is_unspecified()),
            _ => false,
        };
        if u.scheme() != "https" || !u.username().is_empty() || u.password().is_some() || blocked_ip {
            return Err(ConnectionError::new(502, "The service must use HTTPS for sign-in."));
        }
        req.send().await.map_err(|_| ConnectionError::new(502, "The service couldn’t be reached. Try again."))
    }

    async fn discover_oauth(&self, app_url: &str, prm: Option<&str>) -> Result<OAuthMetadata, ConnectionError> {
        let origin = Url::parse(app_url).map_err(|_| ConnectionError::new(502, "Invalid MCP server URL."))?.origin().ascii_serialization();
        let prm_url = prm.map(str::to_owned).unwrap_or_else(|| format!("{origin}/.well-known/oauth-protected-resource"));
        let auth_srv = if let Ok(r) = self.https_fetch(self.client.get(&prm_url), &prm_url).await && r.status().is_success()
            && let Ok(v) = r.json::<Value>().await
        {
            v.get("authorization_servers").and_then(Value::as_array).and_then(|a| a.first()?.as_str().map(str::to_owned)).unwrap_or_else(|| origin.clone())
        } else { origin.clone() };
        let as_origin = Url::parse(&auth_srv).map(|u| u.origin().ascii_serialization()).unwrap_or(origin);
        for url in [format!("{}/.well-known/oauth-authorization-server", auth_srv.trim_end_matches('/')), format!("{as_origin}/.well-known/oauth-authorization-server"), format!("{as_origin}/.well-known/openid-configuration")] {
            if let Ok(r) = self.https_fetch(self.client.get(&url), &url).await && r.status().is_success()
                && let Ok(m) = r.json::<OAuthMetadata>().await && !m.authorization_endpoint.is_empty() && !m.token_endpoint.is_empty()
            { return Ok(m); }
        }
        Err(ConnectionError::new(502, "The service didn’t provide a sign-in page."))
    }

    /// Probe only MCP initialize. The preview caller skips probes with configured headers;
    /// on explicit add, those headers can be used against the entered endpoint.
    /// A protected endpoint may not reveal metadata until it's signed in.
    pub async fn probe_app(&self, app: &InstalledApp) -> Result<(bool, Option<String>, Option<String>), ConnectionError> {
        if has_authorization(app) { return Ok((false, None, None)); }
        let init = json!({ "jsonrpc":"2.0", "method":"initialize", "id":1, "params": {
            "protocolVersion":"2025-06-18", "capabilities":{}, "clientInfo":{"name":kuvo_agents::mcp_oauth::CLIENT_NAME,"version":"1"}
        }});
        let response = self.https_fetch(self.client.post(&app.url).headers(app_headers(app, &self.config.home)?).header("accept", "application/json, text/event-stream")
            .json(&init), &app.url).await.map_err(|_| ConnectionError::new(502, "The integration couldn't be reached. Try again."))?;
        match response.status() {
            StatusCode::UNAUTHORIZED => Ok((true, None, None)),
            status if status.is_success() => {
                let mut response = response;
                let mut bytes = Vec::new();
                let mut metadata = None;
                // A Streamable HTTP initialize response can be JSON or an SSE event;
                // don't wait for an SSE stream to close once its initialize result arrives.
                while let Ok(Some(chunk)) = response.chunk().await {
                    if bytes.len().saturating_add(chunk.len()) > 128 * 1024 { break; }
                    bytes.extend_from_slice(&chunk);
                    let from_json = serde_json::from_slice::<Value>(&bytes).ok();
                    let from_sse = || std::str::from_utf8(&bytes).ok()?.lines()
                        .filter_map(|line| line.strip_prefix("data:"))
                        .find_map(|data| serde_json::from_str::<Value>(data.trim()).ok()
                            .filter(|value| value["id"] == 1 && value.get("result").is_some()));
                    if let Some(answer) = from_json.or_else(from_sse) {
                        metadata = answer["result"].get("serverInfo").cloned();
                        break;
                    }
                }
                let info = metadata.unwrap_or_default();
                let name = info["name"].as_str().map(str::trim).filter(|s|
                    !s.is_empty() && s.len() <= 100 && !s.chars().any(char::is_control)).map(str::to_owned);
                let logo = info["icons"].as_array().into_iter().flatten()
                    .filter_map(|icon| icon["src"].as_str())
                    .find(|src| kuvo_setup::marketplace_data::valid_custom_logo(&app.url, src))
                    .map(str::to_owned);
                Ok((false, name, logo))
            },
            _ => Err(ConnectionError::new(502, "The integration couldn't be checked. Try again.")),
        }
    }

    /// Only raster images of bounded size and dimensions are served to clients. An
    /// advertised icon is never sent an app grant, configured header or redirect.
    pub async fn custom_logo(&self, app: &InstalledApp) -> Result<(&'static str, Vec<u8>), ConnectionError> {
        let missing = || ConnectionError::new(404, "This integration has no logo.");
        let src = app.logo.as_deref().filter(|src|
            kuvo_setup::marketplace_data::valid_custom_logo(&app.url, src)).ok_or_else(missing)?;
        let bytes = if let Some(data) = src.strip_prefix("data:image/png;base64,") {
            base64::engine::general_purpose::STANDARD.decode(data).map_err(|_| missing())?
        } else {
            let mut response = self.https_fetch(self.client.get(src).header("accept", "image/png"), src).await?;
            if !response.status().is_success() { return Err(missing()); }
            let mut bytes = Vec::new();
            while let Some(chunk) = response.chunk().await.map_err(|_| missing())? {
                if bytes.len().saturating_add(chunk.len()) > 128 * 1024 { return Err(missing()); }
                bytes.extend_from_slice(&chunk);
            }
            bytes
        };
        if !kuvo_setup::marketplace_data::valid_logo_png(&bytes) { return Err(missing()); }
        Ok(("image/png", bytes))
    }

    pub async fn start_sign_in(&self, app: &InstalledApp) -> Result<Value, ConnectionError> {
        let port = self.relay_port().ok_or_else(|| ConnectionError::new(503, "The Marketplace connection service is starting. Try again in a moment."))?;
        self.start_sign_in_at(app, port).await
    }

    pub(super) async fn start_sign_in_at(&self, app: &InstalledApp, port: u16) -> Result<Value, ConnectionError> {
        if port == 0 { return Err(ConnectionError::new(400, "Choose a browser on a computer in your setup.")); }
        self.prepare_sign_in()?;
        let now = now_ms();
        let (state, verifier) = (new_key(), format!("{}{}", new_key(), new_key()));
        let redirect = format!("http://127.0.0.1:{port}{CALLBACK_PATH}");
        {
            let mut map = self.flows.lock().map_err(|_| ConnectionError::new(500, "The sign-in state couldn’t be read."))?;
            map.retain(|_, f| f.expires > now || f.finishing);
            if map.values().any(|f| same_installation(&f.app, app) && f.finishing) {
                return Err(ConnectionError::new(409, "This sign-in is finishing."));
            }
            map.retain(|_, f| !same_installation(&f.app, app));
            if map.len() >= 20 { return Err(ConnectionError::new(409, "Finish or cancel a sign-in before starting another.")); }
            self.forget_refusal(app)?;
            map.insert(state.clone(), Flow {
                app: app.clone(), redirect: redirect.clone(), state: state.clone(), expires: now + 10 * 60_000,
                scope: None, done: false, finishing: false, problem: None, client: None, discovery: None,
                verifier: verifier.clone(), tokens: None, expiry: None,
            });
        }
        let mut preparing = Preparing { flows: &self.flows, attempt: &state, ready: false };
        let init = json!({ "jsonrpc": "2.0", "method": "initialize", "id": 1, "params": { "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": kuvo_agents::mcp_oauth::CLIENT_NAME, "version": "1" } } });
        let challenge = self.https_fetch(self.client.post(&app.url).headers(app_headers(app, &self.config.home)?).header("accept", "application/json, text/event-stream").header("content-type", "application/json").json(&init), &app.url).await?;
        let (prm, offered) = parse_www_auth(challenge.headers().get("www-authenticate").and_then(|v| v.to_str().ok()).unwrap_or(""));
        let scope = if app.origin == "catalog" && app.id == "notion" { Some("default".into()) } else { offered };
        drop(challenge);

        let meta = self.discover_oauth(&app.url, prm.as_deref()).await?;
        let mut ci = OAuthClient { client_id: "kuvo-code".into(), client_secret: None };
        if let Some(reg) = &meta.registration_endpoint {
            let r = self.https_fetch(self.client.post(reg).json(&kuvo_agents::mcp_oauth::registration_body(&redirect)), reg).await?;
            if r.status().is_success() && let Ok(c) = r.json::<OAuthClient>().await && !c.client_id.is_empty() { ci = c; }
        }
        let mut auth_url = Url::parse(&meta.authorization_endpoint).map_err(|_| ConnectionError::new(502, "The sign-in page must use HTTPS."))?;
        if auth_url.scheme() != "https" || !auth_url.username().is_empty() || auth_url.password().is_some() {
            return Err(ConnectionError::new(502, "The sign-in page must use HTTPS."));
        }
        {
            let mut p = auth_url.query_pairs_mut();
            p.append_pair("response_type", "code").append_pair("client_id", &ci.client_id).append_pair("redirect_uri", &redirect)
                .append_pair("state", &state).append_pair("code_challenge", &URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))).append_pair("code_challenge_method", "S256");
            if let Some(sc) = &scope { p.append_pair("scope", sc); }
        }
        {
            let mut map = self.flows.lock().map_err(|_| ConnectionError::new(500, "The sign-in state couldn’t be read."))?;
            if !self.installations.read().is_ok_and(|s| s.apps.iter().any(|a| connection_revision(a) == connection_revision(app))) {
                return Err(ConnectionError::new(409, "The integration changed. Sign in again."));
            }
            let flow = map.get_mut(&state).ok_or_else(|| ConnectionError::new(409, "That sign-in was stopped. Start again."))?;
            flow.scope = scope;
            flow.client = Some(ci);
            flow.discovery = Some(meta);
            flow.expires = now_ms() + 10 * 60_000;
        }
        preparing.ready = true;
        Ok(json!({ "attempt": state, "opens": auth_url.as_str(), "title": format!("Sign in to {}", app.title), "callbackLabel": "Paste the address the sign-in page ends on", "submit": "Finish Sign-in" }))
    }

    fn active_flow(&self, app: &InstalledApp, attempt: &str) -> Result<Flow, ConnectionError> {
        self.flows.lock().map_err(|_| ConnectionError::new(500, "lock poisoned"))?
            .get(attempt).filter(|f| connection_revision(&f.app) == connection_revision(app) && f.client.is_some() && f.expires > now_ms()).cloned()
            .ok_or_else(|| ConnectionError::new(404, "That sign-in has ended. Start again."))
    }

    pub fn sign_in_status(&self, app: &InstalledApp, attempt: &str) -> Result<Value, ConnectionError> {
        let flow = self.active_flow(app, attempt)?;
        if flow.done {
            if self.connection_state(app) != "ready" {
                return Err(ConnectionError::new(409, "The sign-in is no longer connected on this computer. Start again."));
            }
            return Ok(json!({ "state": "connected" }));
        }
        if let Some(problem) = flow.problem { return Err(ConnectionError::new(409, problem)); }
        Ok(json!({ "state": "waiting" }))
    }

    pub fn cancel_sign_in(&self, app: &InstalledApp, attempt: &str) -> Result<(), ConnectionError> {
        let mut g = self.flows.lock().map_err(|_| ConnectionError::new(500, "lock poisoned"))?;
        let f = g.get(attempt).filter(|f| same_installation(&f.app, app) && f.expires > now_ms())
            .ok_or_else(|| ConnectionError::new(404, "That sign-in has ended. Start again."))?;
        if f.finishing { return Err(ConnectionError::new(409, "This sign-in is finishing.")); }
        g.remove(attempt);
        Ok(())
    }

    pub async fn finish_sign_in(&self, app: &InstalledApp, attempt: &str, address: &str) -> Result<Vec<String>, ConnectionError> {
        let flow = self.active_flow(app, attempt)?;
        let url = Url::parse(address).map_err(|_| ConnectionError::new(400, "Paste the full address from the sign-in page."))?;
        let cb = Url::parse(&flow.redirect).map_err(|_| ConnectionError::new(400, "That address doesn’t match this sign-in."))?;
        let returned = browser_return(&url, &cb, &flow.state)?;
        self.finish_return(app, attempt, returned).await
    }

    pub(super) async fn finish_remote_sign_in(&self, app: &InstalledApp, attempt: &str, body: &Value) -> Result<Vec<String>, ConnectionError> {
        let returned = if let Some(code) = body["code"].as_str().filter(|c| !c.is_empty() && c.len() <= 8192) {
            BrowserReturn::Code(code.to_owned())
        } else if let Some(error) = body["error"].as_str() {
            BrowserReturn::Refusal(refusal_reason(error))
        } else { return Err(ConnectionError::new(400, "That address doesn’t match this sign-in.")); };
        self.finish_return(app, attempt, returned).await
    }

    async fn finish_return(&self, app: &InstalledApp, attempt: &str, returned: BrowserReturn) -> Result<Vec<String>, ConnectionError> {
        let mut flow = self.active_flow(app, attempt)?;
        if let Some(problem) = flow.problem { return Err(ConnectionError::new(409, problem)); }
        if flow.done {
            self.sign_in_status(app, attempt)?;
            return Ok(self.project_apps(None));
        }
        {
            let mut g = self.flows.lock().map_err(|_| ConnectionError::new(500, "lock poisoned"))?;
            let f = g.get_mut(attempt).ok_or_else(|| ConnectionError::new(404, "That sign-in has ended. Start again."))?;
            if f.done {
                drop(g);
                self.sign_in_status(app, attempt)?;
                return Ok(self.project_apps(None));
            }
            if let Some(problem) = &f.problem { return Err(ConnectionError::new(409, problem.clone())); }
            if f.finishing { return Err(ConnectionError::new(409, "This sign-in is finishing.")); }
            if let BrowserReturn::Refusal(reason) = &returned {
                f.problem = Some(reason.clone());
                self.record_refusal(app, reason);
                return Err(ConnectionError::new(409, reason.clone()));
            }
            f.finishing = true;
        }
        let BrowserReturn::Code(code) = returned else { unreachable!() };
        let mut finishing = Finishing { flows:&self.flows, attempt, complete:false };
        let result: Result<(), ConnectionError> = async {
        let (meta, ci) = (flow.discovery.as_ref().ok_or_else(|| ConnectionError::new(502, "Start sign-in again."))?, flow.client.as_ref().ok_or_else(|| ConnectionError::new(502, "Start sign-in again."))?);
        let mut form = vec![("grant_type", "authorization_code".into()), ("code", code.into()), ("redirect_uri", flow.redirect.clone()), ("client_id", ci.client_id.clone()), ("code_verifier", flow.verifier.clone())];
        if let Some(sec) = &ci.client_secret { form.push(("client_secret", sec.clone())); }
        let tok: Option<OAuthTokens> = match self.https_fetch(self.client.post(&meta.token_endpoint).form(&form), &meta.token_endpoint).await {
            Ok(r) if r.status().is_success() => r.json().await.ok(),
            _ => None,
        };
        let Some(tokens) = tok.filter(|t| !t.access_token.is_empty()) else {
            return Err(ConnectionError::new(502, "The service didn’t return a token."));
        };
        if !self.installations.read().ok().is_some_and(|st| st.apps.iter().any(|a| same_installation(a, app))) {
            return Err(ConnectionError::new(409, "Add the app again before connecting it."));
        }
        flow.expiry = tokens.expires_in.map(|s| now_ms() + s * 1000);
        flow.tokens = Some(tokens);
        let stored = StoredOAuth { tokens: flow.tokens.clone(), expiry: flow.expiry, client: flow.client.clone(), discovery: flow.discovery.clone(), redirect: Some(flow.redirect.clone()), scope: flow.scope.clone() };
        self.keep_credential(app, BTreeMap::from([("oauth".into(), serde_json::to_string(&stored).unwrap_or_default()), ("signed_in_at".into(), now_ms().to_string())]))?;
        Ok(())
        }.await;
        if let Err(error) = result {
            if let Ok(mut flows) = self.flows.lock() && let Some(f) = flows.get_mut(attempt) {
                f.problem = Some(refusal_reason(&error.message));
                self.record_refusal(app, &error.message);
            }
            return Err(error);
        }
        let problems = self.project_apps(None);
        finishing.complete = true;
        Ok(problems)
    }


    pub(super) fn keep_remote_flow(&self, app: &InstalledApp, computer: String, peers: Arc<dyn MarketplacePeers>, answer: &Value) -> Result<(), ConnectionError> {
        let port = self.relay_port().ok_or_else(|| ConnectionError::new(503, "The sign-in return service is starting."))?;
        let attempt = answer["attempt"].as_str().ok_or_else(|| ConnectionError::new(502, "The computer didn’t return a sign-in attempt."))?;
        let redirect = format!("http://127.0.0.1:{port}{CALLBACK_PATH}");
        let mut flows = self.remote_flows.lock().unwrap_or_else(|e| e.into_inner());
        flows.retain(|_, f| f.expires > now_ms() && !(f.computer == computer && same_installation(&f.app, app)));
        if flows.len() >= 100 { return Err(ConnectionError::new(409, "Finish or cancel a sign-in before starting another.")); }
        flows.insert(attempt.into(), RemoteFlow { app: app.clone(), computer, peers, expires: now_ms() + 10 * 60_000, redirect });
        Ok(())
    }

    fn remote_flow(&self, attempt: &str) -> Option<RemoteFlow> {
        self.remote_flows.lock().ok()?.get(attempt).filter(|f| f.expires > now_ms()).cloned()
    }

    pub(super) async fn remote_action(&self, app: &InstalledApp, attempt: &str, action: &str, address: Option<&str>) -> Option<(u16, Value)> {
        let flow = self.remote_flow(attempt)?;
        if connection_revision(app) != connection_revision(&flow.app) {
            return Some((404, json!({"message":"That sign-in has ended. Start again."})));
        }
        let mut body = json!({"attempt":attempt, "revision":connection_revision(app)});
        if let Some(address) = address {
            let returned = Url::parse(address).ok().zip(Url::parse(&flow.redirect).ok())
                .ok_or_else(|| ConnectionError::new(400, "Paste the full address from the sign-in page."))
                .and_then(|(url, cb)| browser_return(&url, &cb, attempt));
            match returned {
                Ok(BrowserReturn::Code(code)) => body["code"] = json!(code),
                Ok(BrowserReturn::Refusal(reason)) => body["error"] = json!(reason),
                Err(e) => return Some((e.status, json!({"message":e.message}))),
            }
        }
        let reply = flow.peers.forward(&flow.computer, PeerAct {
            method: "POST".into(), item: format!("app-connection/remote-{action}/{}", app.id), body,
        }).await;
        if reply.0 == 200 && action == "cancel" {
            self.remote_flows.lock().unwrap_or_else(|e| e.into_inner()).remove(attempt);
        }
        Some(reply)
    }

    async fn access(&self, app: &InstalledApp, signed_in_at: Option<u64>) -> Result<String, ConnectionError> {
        let name = credentials_name(app);
        // A provider may rotate its refresh token. Concurrent tool lists/calls must
        // share the refreshed credential instead of rotating the old one twice.
        let lock = {
            let mut refreshes = self.refreshes.lock().unwrap_or_else(|e| e.into_inner());
            refreshes.retain(|_, weak| weak.strong_count() > 0);
            match refreshes.get(&name).and_then(Weak::upgrade) {
                Some(lock) => lock,
                None => {
                    let lock = Arc::new(tokio::sync::Mutex::new(()));
                    refreshes.insert(name.clone(), Arc::downgrade(&lock));
                    lock
                }
            }
        };
        let _refresh = lock.lock().await;
        let vals = self.vault.with_vault(|v| {
            if self.installations.removed_here(app) || v.paused_for(None, None)?.is_some() || !self.installations.read().is_ok_and(|s| s.apps.iter().any(|a| same_installation(a, app))) { return Err(crate::vault::Error::refused(403, "Connect this app in Marketplace.")); }
            let item = v.named(&name)?.ok_or_else(|| crate::vault::Error::refused(403, "Connect this app in Marketplace."))?;
            let values = v.values(&item.id)?;
            if !matches_installation(app, &values) {
                return Err(crate::vault::Error::refused(403, "Connect this app in Marketplace."));
            }
            let generation = values.get("signed_in_at").and_then(|v| v.expose().parse::<u64>().ok()).or(Some(item.created));
            if values.contains_key("refused") || generation != signed_in_at {
                return Err(crate::vault::Error::refused(403, "Sign in to this app again."));
            }
            Ok(values.into_iter().map(|(k, s)| (k, s.expose().to_owned())).collect::<BTreeMap<_, _>>())
        }).map_err(|e| ConnectionError::new(e.status, e.message.into_owned()))?;
        if app.auth == "token" && let Some(tok) = vals.get("token").filter(|s| !s.is_empty()) { return Ok(tok.clone()); }
        let mut st: StoredOAuth = serde_json::from_str(vals.get("oauth").map(String::as_str).unwrap_or("{}")).unwrap_or_default();
        if let Some(t) = st.tokens.as_ref().filter(|t| !t.access_token.is_empty()) && st.expiry.is_none_or(|e| e > now_ms() + 30_000) {
            return Ok(t.access_token.clone());
        }
        let err = || ConnectionError::new(403, "Sign in to this app again.");
        let (refresh, meta, ci) = (st.tokens.as_ref().and_then(|t| t.refresh_token.clone()).ok_or_else(err)?, st.discovery.as_ref().ok_or_else(err)?, st.client.as_ref().ok_or_else(err)?);
        let mut form = vec![("grant_type", "refresh_token".into()), ("refresh_token", refresh), ("client_id", ci.client_id.clone())];
        if let Some(sec) = &ci.client_secret { form.push(("client_secret", sec.clone())); }
        let r = self.https_fetch(self.client.post(&meta.token_endpoint).form(&form), &meta.token_endpoint).await?;
        if !r.status().is_success() {
            if matches!(r.status(), StatusCode::BAD_REQUEST | StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN)
                && let Some(t) = &st.tokens { self.set_refused(app, &t.access_token, true); }
            return Err(err());
        }
        let mut tokens: OAuthTokens = r.json().await.map_err(|_| err())?;
        if tokens.access_token.is_empty() { return Err(err()); }
        // OAuth refresh replies may omit a replacement refresh token.
        if tokens.refresh_token.is_none() {
            tokens.refresh_token = st.tokens.as_ref().and_then(|t| t.refresh_token.clone());
        }
        let tok = tokens.access_token.clone();
        st.expiry = tokens.expires_in.map(|s| now_ms() + s * 1000);
        st.tokens = Some(tokens);
        let signed_in_at = signed_in_at.unwrap_or_else(now_ms);
        self.keep_credential_if(app, BTreeMap::from([("oauth".into(), serde_json::to_string(&st).unwrap_or_default()), ("signed_in_at".into(), signed_in_at.to_string())]), vals.get("oauth").map(String::as_str))?;
        Ok(tok)
    }

    pub fn project_apps(&self, apps: Option<&[InstalledApp]>) -> Vec<String> {
        let owned;
        let apps = match apps { Some(a) => a, None => match self.installations.read() { Ok(s) => { owned = s.apps; &owned } Err(e) => return vec![e] } };
        let _ = kuvo_store::files::create_private_dirs(&self.installations.marketplace_dir);
        let Ok(_g) = OwnedLock::acquire(&self.projection_lock, Duration::from_secs(15)) else { return vec!["Couldn’t lock Marketplace app projection.".into()]; };

        // A private directory of connected apps for Kuvo's tool server. Even open apps go
        // through Connections, so configured headers and resolved environment values stay here.
        let mut wanted = Map::new();
        if let Some(rel) = self.relay.lock().ok().and_then(|g| g.clone()) {
            for app in apps {
                if self.installations.removed_here(app) { continue; }
                let connection = (app.auth != "open").then(|| self.connection_details(app));
                if connection.as_ref().is_none_or(|c| c.state == ConnectionState::Connected) {
                    let signed_in_at = connection.and_then(|c| c.signed_in_at);
                    wanted.insert(server_name(&app.id), json!({
                        "type": "remote", "oauth": false,
                        "url": format!("http://127.0.0.1:{}/marketplace/mcp/{}", rel.port, app.id),
                        "headers": { "Authorization": format!("Bearer {}", app_key(&rel.key, app, signed_in_at)) }
                    }));
                }
            }
        }
        let index = self.installations.marketplace_dir.join("mcp-tools-v1.json");
        let content = serde_json::to_vec(&wanted).unwrap_or_default();
        if fs::read(&index).ok().as_deref() != Some(content.as_slice())
            && let Err(error) = kuvo_store::files::write_atomic(&index, &content)
        {
            return vec![format!("Couldn’t keep Marketplace tools: {error}")];
        }

        // Retire old settings projections once, deleting only entries we previously wrote
        // (including an interrupted write). A separate old settings OAuth entry with the
        // same endpoint also becomes redundant once the shared OAuth sign-in is usable here.
        // Leave separate credentials, custom headers, configured OAuth clients, disabled
        // servers and managed entries alone.
        let (before, pending) = fs::read_to_string(&self.app_index).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok())
            .map(|v| (v.get("before").and_then(Value::as_object).cloned().unwrap_or_default(), v.get("pending").and_then(Value::as_object).cloned().unwrap_or_default()))
            .unwrap_or_default();
        // Do not retire a legacy entry based on an earlier accepted setup snapshot.
        let current = self.installations.read().ok();
        let connected_oauth: Vec<_> = apps.iter().filter(|app|
            app.auth == "oauth" && app.headers.is_empty() && wanted.contains_key(&server_name(&app.id))
                && current.as_ref().is_some_and(|s| s.apps.iter().any(|a| a == *app))
                && self.connection_details(app).state == ConnectionState::Connected
        ).collect();
        if before.is_empty() && pending.is_empty() && connected_oauth.is_empty() {
            return Vec::new();
        }
        let settings = match self.config.read_settings() { SettingsRead::Ok(m) => m, SettingsRead::Problem(p) => return vec![p] };
        let same = |a: Option<&Value>, b: Option<&Value>| a.zip(b).is_some_and(|(actual, recorded)|
            kuvo_store::settings::marketplace_projection_matches(&self.config.home, actual, recorded));
        let names: HashSet<String> = before.keys().chain(pending.keys()).cloned().collect();
        let mut changes = Vec::new();
        for name in names {
            if !name.starts_with(MARKETPLACE_SERVER_PREFIX) { continue; }
            let was = map_value_at(&settings, &[SERVERS[0], SERVERS[1], &name]);
            if was.is_some() && (same(was, before.get(&name)) || same(was, pending.get(&name))) {
                changes.push(json!({ "path": [SERVERS[0], SERVERS[1], name], "value": Value::Null, "was": was }));
            }
        }
        let mut retired = Map::new();
        if !connected_oauth.is_empty() {
            use crate::integrations::upgrade::{integration_catalog, integrations_file_for};
            let managed = integration_catalog(&integrations_file_for(&self.config.home, self.config.is_mac), self.config.is_mac);
            let legacy_sign_ins = kuvo_agents::mcp_oauth::McpSignIns::for_home(&self.config.home);
            for (name, entry) in map_value_at(&settings, SERVERS).and_then(Value::as_object).into_iter().flatten() {
                if super::routes::custom::local_id(&format!("local:here:{name}")).is_none()
                    || managed.iter().any(|i| i.id == *name)
                    || entry["type"] != "remote"
                    || entry["disabled"] == true || entry["enabled"] == false
                    || !entry["headers"].is_null() && !entry["headers"].as_object().is_some_and(Map::is_empty)
                    || !(entry["oauth"].is_null() || entry["oauth"] == true)
                    || !entry["url"].as_str().is_some_and(|url| connected_oauth.iter().any(|app| super::routes::duplicates::same_endpoint(url, &app.url)))
                { continue; }
                let url = entry["url"].as_str().expect("matched endpoint");
                let id = kuvo_agents::tool_relay::sign_ins::integration_id(name, url);
                if legacy_sign_ins.may_have_sign_in(&id) { continue; }
                retired.insert(name.clone(), entry.clone());
            }
        }
        // Recheck before the canonical CAS, including the local credential.
        if !retired.is_empty() && self.installations.read().is_ok_and(|s|
            connected_oauth.iter().all(|app| s.apps.iter().any(|a| a == *app)
                && self.connection_details(app).state == ConnectionState::Connected))
        {
            match kuvo_store::settings::retire_opencode_servers(&self.config.home, &retired) {
                Ok(names) => {
                    let legacy_sign_ins = kuvo_agents::mcp_oauth::McpSignIns::for_home(&self.config.home);
                    for name in names {
                        let entry = &retired[name.as_str()];
                        let id = kuvo_agents::tool_relay::sign_ins::integration_id(&name, entry["url"].as_str().expect("matched endpoint"));
                        if legacy_sign_ins.may_have_sign_in(&id) { continue; }
                        changes.push(json!({ "path": [SERVERS[0], SERVERS[1], name], "value": Value::Null, "was": entry }));
                    }
                },
                Err(error) => return vec![format!("Couldn’t retire the old integration in OpenCode: {error}")],
            }
        }
        if !changes.is_empty()
            && let SettingsChanged::Err { message, .. } = self.config.change_settings(&Value::Array(changes))
        {
            return vec![message];
        }
        if before.is_empty() && pending.is_empty() { return Vec::new(); }
        if let Err(error) = kuvo_store::settings::retire_opencode_marketplace(&self.config.home, &before, &pending) {
            return vec![format!("Couldn’t retire old Marketplace settings in OpenCode: {error}")];
        }
        if let Err(error) = kuvo_store::files::write_atomic(&self.app_index, b"{}") {
            return vec![format!("Couldn’t retire old Marketplace settings: {error}")];
        }
        Vec::new()
    }

    pub async fn start_relay(self: &Arc<Self>) -> Result<RelayServer, std::io::Error> {
        let before = self.stored_relay();
        let key = before.as_ref().map(|r| r.key.clone()).unwrap_or_else(new_key);
        let listener = match before.as_ref().map(|r| r.port) {
            Some(p) => match TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], p))).await {
                Ok(l) => l,
                Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0))).await?,
                Err(e) => return Err(e),
            },
            None => TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0))).await?,
        };
        let port = listener.local_addr()?.port();
        let rec = RelayRecord { port, key };
        kuvo_store::files::write_atomic(&self.endpoint_file, &serde_json::to_vec(&rec).map_err(std::io::Error::other)?)?;
        if let Ok(mut g) = self.relay.lock() { *g = Some(rec); }
        let (stop_tx, mut stop_rx) = oneshot::channel::<()>();
        let me = self.clone();
        let task = tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = &mut stop_rx => break,
                    acc = listener.accept() => {
                        let Ok((stream, _)) = acc else { break };
                        let conn = me.clone();
                        tokio::spawn(async move {
                            let svc = service_fn(move |req| { let c = conn.clone(); async move { Ok::<_, std::convert::Infallible>(c.handle_relay_request(req).await) } });
                            let _ = hyper::server::conn::http1::Builder::new().serve_connection(TokioIo::new(stream), svc).await;
                        });
                    }
                }
            }
            if let Ok(mut g) = me.relay.lock() && g.as_ref().is_some_and(|r| r.port == port) { *g = None; }
        });
        Ok(RelayServer { stop: Some(stop_tx), task })
    }

    async fn handle_relay_request(&self, req: Request<Incoming>) -> Response<RelayBody> {
        let Some(rec) = self.relay.lock().ok().and_then(|g| g.clone()) else {
            return plain(StatusCode::SERVICE_UNAVAILABLE, "This computer couldn’t load its Marketplace connections.");
        };
        let host = format!("127.0.0.1:{}", rec.port);
        let host_ok = req.headers().get("host").and_then(|v| v.to_str().ok()) == Some(host.as_str());
        let (path, query) = (req.uri().path().to_owned(), req.uri().query().map(str::to_owned));
        if path == CALLBACK_PATH && req.method() == Method::GET {
            let state = query.as_deref().and_then(|q| form_urlencoded::parse(q.as_bytes()).find(|(k, _)| k == "state").map(|(_, v)| v.into_owned())).unwrap_or_default();
            let flow = self.flows.lock().ok().and_then(|m| m.get(&state).cloned());
            let full = format!("http://{host}{path}{}", query.as_ref().map(|q| format!("?{q}")).unwrap_or_default());
            let mut result = None;
            if host_ok {
                if let Some(flow) = flow {
                    result = self.finish_sign_in(&flow.app, &flow.state, &full).await.ok().map(|p| p.is_empty());
                } else if let Some(flow) = self.remote_flow(&state) {
                    if let Some((200, reply)) = self.remote_action(&flow.app, &state, "finish", Some(&full)).await {
                        result = Some(reply["problems"].as_array().is_none_or(Vec::is_empty));
                    }
                }
            }
            let mut r = match result {
                Some(true) => plain(StatusCode::OK, "Connected. Return to Kuvo Code."),
                Some(false) => plain(StatusCode::OK, "Connected, but the tools couldn’t be prepared. Return to Kuvo Code."),
                None => plain(StatusCode::BAD_REQUEST, "The sign-in did not finish. Return to Kuvo Code."),
            };
            r.headers_mut().insert("cache-control", HeaderValue::from_static("no-store"));
            r.headers_mut().insert("referrer-policy", HeaderValue::from_static("no-referrer"));
            return r;
        }
        let Some(id) = path.strip_prefix("/marketplace/mcp/").filter(|s| !s.is_empty() && !s.contains('/')) else { return empty_status(StatusCode::NOT_FOUND); };
        let Some(app) = self.installations.read().ok().and_then(|st| st.apps.into_iter().find(|a| a.id == id)) else { return empty_status(StatusCode::NOT_FOUND); };
        if self.installations.removed_here(&app) { return empty_status(StatusCode::NOT_FOUND); }
        let connection = (app.auth != "open").then(|| self.connection_details(&app));
        let signed_in_at = connection.as_ref().and_then(|c| c.signed_in_at);
        let expected = format!("Bearer {}", app_key(&rec.key, &app, signed_in_at));
        let given = req.headers().get("authorization").and_then(|v| v.to_str().ok()).unwrap_or("");
        let legacy = format!("Bearer {}", legacy_app_key(&rec.key, &app));
        let matches = |key: &str| given.len() == key.len() && given.as_bytes().ct_eq(key.as_bytes()).unwrap_u8() == 1;
        if !host_ok || query.is_some() || (!matches(&expected) && !matches(&legacy)) {
            return empty_status(StatusCode::NOT_FOUND);
        }
        let method = req.method().clone();
        if !matches!(method, Method::GET | Method::POST | Method::DELETE) { return empty_status(StatusCode::METHOD_NOT_ALLOWED); }
        let Ok(mut fwd) = app_headers(&app, &self.config.home) else {
            return plain(StatusCode::BAD_REQUEST, "An integration header is invalid.");
        };
        for n in ["accept", "content-type", "mcp-session-id", "mcp-protocol-version", "last-event-id"] {
            if let Some(v) = req.headers().get(n) { fwd.insert(n, v.clone()); }
        }
        let token = if app.auth == "open" {
            None
        } else {
            if connection.is_some_and(|c| c.state != ConnectionState::Connected) {
                // A credential may have expired since the last projection.
                let _ = self.project_apps(None);
                return plain(StatusCode::FORBIDDEN, "Connect this app in Marketplace.");
            }
            let Ok(token) = self.access(&app, signed_in_at).await else { return plain(StatusCode::FORBIDDEN, "Connect this app in Marketplace or unlock this computer’s vault."); };
            if let Ok(v) = HeaderValue::from_str(&format!("Bearer {token}")) { fwd.insert("authorization", v); }
            Some(token)
        };
        let Ok(body) = Limited::new(req.into_body(), MAX_RELAY_BODY).collect().await.map(|c| c.to_bytes()) else { return empty_status(StatusCode::PAYLOAD_TOO_LARGE); };
        let mut up = self.client.request(method.clone(), &app.url).headers(fwd).timeout(Duration::from_secs(300));
        if method == Method::POST { up = up.body(body); }
        let Ok(upstream) = up.send().await else { return plain(StatusCode::BAD_GATEWAY, "The app could not be reached."); };
        let status = upstream.status();
        if let Some(token) = token {
            if matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN) { self.set_refused(&app, &token,true); }
            else if status.is_success() { self.set_refused(&app,&token,false); }
        }
        let kept_headers: Vec<_> = ["content-type", "mcp-session-id", "mcp-protocol-version"].into_iter()
            .filter_map(|n| Some((n, upstream.headers().get(n)?.clone()))).collect();
        let stream = upstream.bytes_stream().map_ok(Frame::data).map_err(std::io::Error::other);
        let mut resp = Response::new(StreamBody::new(stream).boxed_unsync());
        *resp.status_mut() = status;
        for (n, v) in kept_headers { resp.headers_mut().insert(n, v); }
        resp
    }
}

pub struct RelayServer { stop: Option<oneshot::Sender<()>>, task: tokio::task::JoinHandle<()> }
impl RelayServer {
    pub async fn stop(mut self) {
        if let Some(tx) = self.stop.take() { let _ = tx.send(()); }
        let _ = self.task.await;
    }
}

fn plain(status: StatusCode, text: &'static str) -> Response<RelayBody> {
    let mut r = Response::new(Full::new(Bytes::from_static(text.as_bytes())).map_err(|never| match never {}).boxed_unsync());
    *r.status_mut() = status;
    r.headers_mut().insert("content-type", HeaderValue::from_static("text/plain; charset=utf-8"));
    r
}
fn empty_status(status: StatusCode) -> Response<RelayBody> { let mut r = Response::new(Full::new(Bytes::new()).map_err(|never| match never {}).boxed_unsync()); *r.status_mut() = status; r }
pub(crate) fn is_cred_name(name: &str) -> bool {
    name.strip_prefix("Marketplace · ").and_then(|r| r.rsplit_once(" · ")).is_some_and(|(id, h)| {
        !id.is_empty() && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            && h.len() == 16 && h.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    })
}
fn parse_www_auth(h: &str) -> (Option<String>, Option<String>) {
    let get = |k: &str| {
        let p = format!("{k}=\"");
        let s = h.find(&p)? + p.len();
        Some(h[s..s + h[s..].find('"')?].to_owned())
    };
    (get("resource_metadata"), get("scope"))
}
