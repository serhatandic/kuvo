//! Marketplace app connections: Vault credentials, OAuth 2.0 PKCE, loopback MCP HTTP relay
//! (`mcp-relay-v1.json`), and private tool discovery (`mcp-tools-v1.json`).

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs, net::{Ipv6Addr, SocketAddr, UdpSocket}, path::{Path, PathBuf}, sync::{Arc, Mutex, Weak}, time::{Duration, Instant},
};

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use bytes::Bytes;
use hmac::{Hmac, Mac};
use http::{HeaderMap, HeaderValue, Method, Request, Response, StatusCode};
use futures_util::TryStreamExt;
use http_body_util::{BodyExt, Full, Limited, StreamBody, combinators::UnsyncBoxBody};
use hyper::{body::{Frame, Incoming}, service::service_fn};
use hyper_util::{client::proxy::matcher::Matcher, rt::TokioIo};
use kuvo_agents::mcp_oauth::sign_in_json;
use kuvo_setup::marketplace_data::VaultHeader;
use kuvo_store::locks::OwnedLock;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use tokio::{net::TcpListener, sync::oneshot};
use url::Url;

use crate::{
    config::{ConfigPaths, SERVERS, SettingsChanged, SettingsRead, map_value_at},
    skills::{store::sha256_hex, web::{public, public_addresses}},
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

/// An MCP answer to request `id`: a Streamable HTTP answer is JSON or an SSE event; an SSE stream
/// isn't waited on to close once the answer arrives. At most 128 KB is read.
async fn mcp_answer(mut response: reqwest::Response, id: u64) -> Option<Value> {
    let mut bytes = Vec::new();
    while let Ok(Some(chunk)) = response.chunk().await {
        if bytes.len().saturating_add(chunk.len()) > 128 * 1024 { return None; }
        bytes.extend_from_slice(&chunk);
        let from_json = serde_json::from_slice::<Value>(&bytes).ok();
        let from_sse = || std::str::from_utf8(&bytes).ok()?.lines()
            .filter_map(|line| line.strip_prefix("data:"))
            .find_map(|data| serde_json::from_str::<Value>(data.trim()).ok()
                .filter(|value| value["id"] == id && (value.get("result").is_some() || value.get("error").is_some())));
        if let Some(answer) = from_json.or_else(from_sse) { return Some(answer); }
    }
    None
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
use kuvo_store::now_ms_u64 as now_ms;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct RelayRecord { port: u16, key: String }

/// How long until what couldn't be saved is tried again.
const SAVE_AGAIN: Duration = if cfg!(test) { Duration::from_millis(50) } else { Duration::from_secs(30) };

/// Writes over what's in `path`, in its place.
fn write_over(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut file = fs::OpenOptions::new().write(true).open(path)?;
    file.write_all(bytes)?;
    file.set_len(bytes.len() as u64)
}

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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    issuer: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    resource: Option<String>,
    authorization_endpoint: String,
    token_endpoint: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    registration_endpoint: Option<String>,
}

/// Authentication parameters from the MCP endpoint's initialize challenge.
#[derive(Clone)]
pub(super) struct OAuthChallenge {
    public_only: bool,
    resource_metadata: Option<String>,
    scope: Option<String>,
}

pub(super) struct OAuthDiscovery {
    public_only: bool,
    metadata: OAuthMetadata,
    scope: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct OAuthClient {
    client_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    client_secret: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct StoredOAuth {
    #[serde(default, skip_serializing_if = "Option::is_none")] public_only: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")] tokens: Option<OAuthTokens>,
    #[serde(default, skip_serializing_if = "Option::is_none")] expiry: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")] client: Option<OAuthClient>,
    #[serde(default, skip_serializing_if = "Option::is_none")] discovery: Option<OAuthMetadata>,
    #[serde(default, skip_serializing_if = "Option::is_none")] redirect: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")] scope: Option<String>,
}

#[derive(Debug, Clone)]
struct Flow {
    public_only: bool,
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
pub struct ConnectionError { pub status: u16, pub message: String, pub(super) needs_key: bool, pub(super) reason: Option<&'static str> }
impl ConnectionError {
    fn needs_key() -> Self {
        Self { status:409, message:"This service needs a key.".into(), needs_key:true, reason:None }
    }

    pub fn new(status: u16, message: impl Into<String>) -> Self { Self { status, message: message.into(), needs_key:false, reason:None } }
    fn transport(message: impl Into<String>) -> Self { Self { status: 502, message: message.into(), needs_key:false, reason:None } }
    fn header_needed(message: impl Into<String>) -> Self {
        Self { status: 422, message: message.into(), needs_key: false, reason: Some("headerNeeded") }
    }
}

/// Keep the OS's address order when IPv6 has a route. On an IPv4-only
/// computer the DNS response can still list IPv6 first; make IPv4 the
/// preferred family without removing IPv6. Hyper's Happy Eyeballs connector
/// races the alternate family after its short fallback delay, not after the
/// preferred family's connection timeout. UDP connect below only asks the
/// OS for a local route; it sends no data.
struct ReachableFamily { public_only: bool }
impl reqwest::dns::Resolve for ReachableFamily {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let public_only = self.public_only;
        Box::pin(async move {
            let mut addresses = if public_only {
                public_addresses(name.as_str()).await?
            } else {
                tokio::net::lookup_host((name.as_str(), 0)).await?.collect()
            };
            if addresses.iter().any(SocketAddr::is_ipv4)
                && !addresses.iter().filter(|a| a.is_ipv6()).any(|a| {
                    let mut target = *a;
                    target.set_port(443);
                    UdpSocket::bind((Ipv6Addr::UNSPECIFIED, 0)).and_then(|socket| socket.connect(target)).is_ok()
                })
            {
                addresses.sort_by_key(SocketAddr::is_ipv6);
            }
            Ok(Box::new(addresses.into_iter()) as reqwest::dns::Addrs)
        })
    }
}

// Only the configured service decides whether its sign-in can use private addresses.
// A failed or mixed lookup never grants that permission.
async fn private_service(service: &str) -> bool {
    let Ok(url) = Url::parse(service) else { return false };
    match url.host() {
        Some(url::Host::Ipv4(ip)) => !public(ip.into()),
        Some(url::Host::Ipv6(ip)) => !public(ip.into()),
        Some(url::Host::Domain(name)) => {
            let Ok(Ok(mut found)) = tokio::time::timeout(Duration::from_secs(3), tokio::net::lookup_host((name, 0))).await else { return false };
            found.next().is_some_and(|addr| !public(addr.ip())) && found.all(|addr| !public(addr.ip()))
        }
        None => false,
    }
}

fn public_literal(url: &Url) -> bool {
    match url.host() {
        Some(url::Host::Ipv4(ip)) => public(ip.into()),
        Some(url::Host::Ipv6(ip)) => public(ip.into()),
        Some(url::Host::Domain(_)) => true, // The client checks every address on connection.
        None => false,
    }
}

// The browser opens this page itself, including when another computer started sign-in.
async fn sign_in_page(address: &str, public_only: bool) -> Result<Url, ConnectionError> {
    let invalid = || ConnectionError::new(502, "The sign-in page must use HTTPS.");
    let url = Url::parse(address).map_err(|_| invalid())?;
    if url.scheme() != "https" || !url.username().is_empty() || url.password().is_some() {
        return Err(invalid());
    }
    if public_only {
        let refused = || ConnectionError::new(502, "That link leads to an address Kuvo doesn’t open.");
        if !public_literal(&url) { return Err(refused()); }
        if let Some(host) = url.domain() {
            tokio::time::timeout(Duration::from_secs(3), public_addresses(host))
                .await.map_err(|_| refused())?.map_err(|_| refused())?;
        }
    }
    Ok(url)
}

fn tls_failure(error: &reqwest::Error) -> bool {
    let mut cause: &(dyn std::error::Error + 'static) = error;
    loop {
        if cause.downcast_ref::<std::io::Error>().is_some_and(|e| e.kind() == std::io::ErrorKind::InvalidData) {
            return true;
        }
        match cause.source() {
            Some(source) => cause = source,
            None => return false,
        }
    }
}

pub struct Connections {
    installations: Arc<InstallationsStore>,
    pub(super) vault: Arc<VaultResident>,
    config: ConfigPaths,
    computer_name: String,
    endpoint_file: PathBuf,
    app_index: PathBuf,
    projection_lock: PathBuf,
    relay: Mutex<Option<RelayRecord>>,
    flows: Mutex<HashMap<String, Flow>>,
    /// Held while a sign-in's end is decided against what the vault keeps or loses (a disconnect,
    /// a removal, a token kept, a flow's finishing): the vault may take minutes, and `flows` is
    /// never held across that wait, as other requests read it.
    gate: tokio::sync::Mutex<()>,
    remote_flows: Mutex<HashMap<String, RemoteFlow>>,
    refreshes: Mutex<HashMap<String, Weak<tokio::sync::Mutex<()>>>>,
    client: reqwest::Client,
    public_client: reqwest::Client,
    proxies: Matcher,
    relay_client: reqwest::Client,
    /// Tokens the service accepted in the last few minutes, by digest only (#5571): a save just
    /// after its check isn't checked twice.
    checked: Mutex<Vec<([u8; 32], Instant)>>,
}

/// How long a checked token counts as checked for the save that follows.
const CHECKED_FOR: Duration = Duration::from_secs(120);

impl Connections {
    pub fn new(installations: Arc<InstallationsStore>, vault: Arc<VaultResident>, config: ConfigPaths, computer_name: String) -> Self {
        let dir = &installations.marketplace_dir;
        let client = |discovery: bool, public_only: bool| {
            let builder = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).timeout(Duration::from_secs(15));
            let builder = if discovery {
                let builder = if public_only { builder.no_proxy() } else { builder };
                builder.connect_timeout(Duration::from_secs(3))
                    .dns_resolver(Arc::new(ReachableFamily { public_only }))
            } else { builder };
            // The fixture CA is only for an isolated test home. The relay must
            // retain its ordinary connection budget for long-running MCP calls.
            #[cfg(feature = "agent-runtime-fixture")]
            let builder = if std::env::var("KUVO_TEST_MARKETPLACE_TLS").as_deref() == Ok("1")
                && std::env::var("KUVO_TEST_VAULT_STORE").as_deref() == Ok("1")
                && crate::vault::isolated_fixture_home(&config.home.join("box/vault"))
            {
                builder.no_proxy().add_root_certificate(reqwest::Certificate::from_pem(include_bytes!("test-tls/ca.pem")).expect("fixture CA"))
            } else { builder };
            builder.build().expect("HTTPS client with redirects disabled")
        };
        let discovery_client = client(true, false);
        let public_client = client(true, true);
        let relay_client = client(false, false);
        Self {
            endpoint_file: dir.join("mcp-relay-v1.json"),
            app_index: dir.join("mcp-projection-v1.json"),
            projection_lock: dir.join("mcp-projection.lock"),
            installations, vault, config, computer_name,
            relay: Mutex::new(None),
            flows: Mutex::new(HashMap::new()),
            gate: tokio::sync::Mutex::new(()),
            remote_flows: Mutex::new(HashMap::new()),
            refreshes: Mutex::default(),
            client: discovery_client,
            public_client,
            proxies: Matcher::from_system(),
            relay_client,
            checked: Mutex::default(),
        }
    }

    #[cfg(test)]
    pub(super) fn fixture_client(&mut self, client: reqwest::Client) { self.relay_client = client.clone(); self.client = client; }

    fn stored_relay(&self) -> Option<RelayRecord> {
        let rec: RelayRecord = serde_json::from_str(&fs::read_to_string(&self.endpoint_file).ok()?).ok()?;
        let ok = rec.port > 0 && rec.key.len() == 32 && rec.key.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'));
        ok.then_some(rec)
    }

    pub fn relay_port(&self) -> Option<u16> { self.relay.lock().ok().and_then(|g| g.as_ref().map(|r| r.port)) }

    pub async fn connection_state(&self, app: &InstalledApp) -> &'static str {
        if self.installations.removed_here(app) { return "sign-in"; }
        if self.installations.off_here(app) { return "off"; }
        if app.auth == "open" { return "ready"; }
        match self.connection_details(app).await.state {
            ConnectionState::Connected => "ready",
            ConnectionState::Locked => "locked",
            ConnectionState::NotSignedIn | ConnectionState::Refused => "sign-in",
            _ => "unavailable",
        }
    }

    /// How it's signed in to here, whether or not agents here use it now.
    pub(super) async fn connection_details(&self, app: &InstalledApp) -> Connection {
        if self.installations.removed_here(app) {
            return Connection { problem: Some("Removed from this computer.".into()), removed: true, ..Connection::of(ConnectionState::NotSignedIn) };
        }
        let sign_in = if app.auth == "open" { Connection::of(ConnectionState::Connected) } else { self.sign_in_details(app).await };
        Connection { off: self.installations.off_here(app), ..sign_in }
    }

    async fn sign_in_details(&self, app: &InstalledApp) -> Connection {
        let app = app.clone();
        self.vault.with_vault(move |v| {
            let app = &app;
            if !v.made() && app.vault_header.is_none() {
                return Ok(Connection::of(ConnectionState::NotSignedIn));
            }
            if v.locked() { return Ok(Connection::of(ConnectionState::Locked)); }
            if let Some(key) = &app.vault_header {
                let item = if v.made() { v.item(&key.item)? } else { None };
                let ready = item.as_ref().is_some_and(|i| super::routes::keys::approved(i, app))
                    && !v.grants()?.iter().any(|g| g.item == key.item)
                    && v.paused_for(None,None)?.is_none() && v.item_paused(&key.item)?.is_none();
                return Ok(Connection {
                    state: if ready { ConnectionState::Connected } else { ConnectionState::Unavailable },
                    signed_in_at: item.map(|i| i.changed),
                    problem: (!ready).then(|| "Waiting for the current API key on this computer.".into()), removed: false, off: false,
                });
            }
            let Some(item) = v.named(&credentials_name(app))? else {
                return Ok(Connection::of(ConnectionState::NotSignedIn));
            };
            let values = v.values(&item.id)?;
            if !matches_installation(app, &values) {
                return Ok(Connection::of(ConnectionState::NotSignedIn));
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
            Ok(Connection { state, signed_in_at, problem: (state == ConnectionState::Refused).then(|| "The service refused this sign-in.".into()), removed: false, off: false })
        }).await.unwrap_or_else(|error| Connection {
            state: if error.status == 423 { ConnectionState::Locked } else { ConnectionState::Unavailable },
            signed_in_at: None, problem: Some(error.message.into_owned()), removed: false, off: false,
        })
    }

    /// The vault item that keeps `app`'s pasted token on this computer, by its id: what the Vault
    /// shows it by, through its own values route. None for a sign-in, or where there's none to show.
    pub(super) async fn kept_token_item(&self, app: &InstalledApp) -> Option<String> {
        if app.auth != "token" { return None; }
        let app = app.clone();
        self.vault.with_vault(move |v| {
            if !v.made() || v.locked() { return Ok(None); }
            let Some(item) = v.named(&credentials_name(&app))? else { return Ok(None); };
            let values = v.values(&item.id)?;
            let kept = matches_installation(&app, &values) && values.get("token").is_some_and(|token| !token.expose().is_empty());
            Ok(kept.then_some(item.id))
        }).await.ok().flatten()
    }

    pub(super) async fn fleet_connection_details(&self, app: &InstalledApp) -> Connection {
        let mut connection = self.connection_details(app).await;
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

    pub(super) fn record_refusal(&self, app: &InstalledApp, reason: &str) {
        let value = format!("{}\n{}", connection_revision(app), refusal_reason(reason));
        let _ = kuvo_store::files::write_atomic(&self.refusal_path(app), value.as_bytes());
    }

    fn forget_refusal(&self, app: &InstalledApp) -> Result<(), ConnectionError> {
        forget_refusal_at(&self.refusal_path(app))
    }

    // Set up this computer's existing safe-store backed vault, not a shared vault item.
    // Do this before opening OAuth, so a computer that cannot save its grant fails
    // before the user signs in to the provider.
    async fn prepare_sign_in(&self) -> Result<(), ConnectionError> {
        self.vault.with_vault(|v| {
            if v.locked() { return Err(v.locked_error()); }
            if !v.made() { v.make()?; }
            Ok(())
        }).await.map_err(|e| ConnectionError::new(e.status, e.message.into_owned()))
    }

    // A refusal belongs to the credential actually used, not a later sign-in.
    async fn set_refused(&self, app: &InstalledApp, access: &str, refused: bool) {
        let (installations, app_, access) = (self.installations.clone(), app.clone(), access.to_owned());
        let changed = self.vault.with_vault(move |v| {
            let (app, access) = (&app_, access.as_str());
            if !installations.manifest().is_ok_and(|s| s.apps.iter().any(|a| same_installation(a, app))) { return Ok(false); }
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
        }).await.unwrap_or(false);
        if changed { self.vault.note_changed(); let _ = self.project_apps(None).await; }
    }

    async fn keep_credential(&self, app: &InstalledApp, record: BTreeMap<String, String>) -> Result<(), ConnectionError> {
        self.keep_credential_if(app, record, None).await
    }

    async fn keep_credential_if(&self, app: &InstalledApp, record: BTreeMap<String, String>, expected_oauth: Option<&str>) -> Result<(), ConnectionError> {
        let (installations, app, expected_oauth) = (self.installations.clone(), app.clone(), expected_oauth.map(str::to_owned));
        self.vault.with_vault(move |v| keep_in_vault(&installations, v, &app, record, expected_oauth.as_deref()))
            .await.map_err(|e| ConnectionError::new(e.status, e.message.into_owned()))?;
        // (The Vault lists it, #5638.)
        self.vault.note_changed();
        Ok(())
    }

    /// The token tried once against the service before it's kept anywhere (#5571): MCP
    /// `initialize`, then `tools/list`, with it, on the address its agents use (as the relay
    /// forwards it). Refused (401 or 403) answers 422 with the service's refusal; a service that
    /// can't be reached, or answers otherwise, 502: it can't be told, so it isn't kept.
    pub async fn check_token(&self, app: &InstalledApp, token: &str) -> Result<(), ConnectionError> {
        check_token_shape(token)?;
        let digest: [u8; 32] = Sha256::new().chain_update(app.id.as_bytes()).chain_update([0]).chain_update(app.url.as_bytes())
            .chain_update([0]).chain_update(token.as_bytes()).finalize().into();
        if app.vault_header.is_none() && let Ok(mut checked) = self.checked.lock() {
            checked.retain(|(_, at)| at.elapsed() < CHECKED_FOR);
            if checked.iter().any(|(kept, _)| kept == &digest) { return Ok(()); }
        }
        let (header, bearer) = key_header(app);
        self.check_token_with(app, token, header, bearer).await?;
        if app.vault_header.is_none() && let Ok(mut checked) = self.checked.lock() { checked.push((digest, Instant::now())); }
        Ok(())
    }

    /// A Vault key being bound to an integration: try the header on the integration's
    /// `vault_header` first. When that is the default `Authorization: Bearer`, a refusal (401 or
    /// 403 on `initialize` or `tools/list`) retries once with `X-API-Key` and the raw key, to the
    /// same address and without following redirects. A working fallback updates `vault_header`,
    /// so the integration keeps exactly the header that worked. Both refused leaves the
    /// integration untouched and asks for a header name.
    pub async fn check_vault_key(&self, app: &mut InstalledApp, token: &str) -> Result<(), ConnectionError> {
        check_token_shape(token)?;
        let (header, bearer) = key_header(app);
        let fallback = header.eq_ignore_ascii_case(VaultHeader::DEFAULT_HEADER) && bearer;
        let first = self.check_token_with(app, token, header, bearer).await;
        match first {
            Ok(()) => Ok(()),
            Err(error) if error.status == 422 && fallback => {
                match self.check_token_with(app, token, VaultHeader::FALLBACK_HEADER, false).await {
                    Ok(()) => {
                        if let Some(key) = app.vault_header.as_mut() {
                            key.header = VaultHeader::FALLBACK_HEADER.into();
                            key.bearer = false;
                        }
                        Ok(())
                    }
                    Err(second) if second.status == 422 => Err(ConnectionError::header_needed(
                        "The key was refused as Authorization: Bearer and as X-API-Key. Check the key, or enter the name your service’s setup gives.",
                    )),
                    Err(second) => Err(second),
                }
            }
            Err(error) if error.status == 422 => {
                let how = if bearer { format!("{header}: Bearer") } else { header.to_owned() };
                Err(ConnectionError::header_needed(format!(
                    "The key was refused as {how}. Check the key, or enter another header name."
                )))
            }
            Err(error) => Err(error),
        }
    }

    async fn check_token_with(&self, app: &InstalledApp, token: &str, header: &str, bearer: bool) -> Result<(), ConnectionError> {
        let refused = || if app.vault_header.is_some() {
            ConnectionError::new(422, format!("{} refused this key. Check it or choose another.",app.title))
        } else { ConnectionError::new(422, format!("{} refused this token.", app.title)) };
        let unreached = || ConnectionError::new(502, format!("Couldn’t reach {} to check the token. Try again.", app.title));
        let (key_name, bearer) = credential_header_for(header, bearer, token).ok_or_else(refused)?;
        let send = |message: Value, session: Option<&HeaderValue>| -> Result<reqwest::RequestBuilder, ConnectionError> {
            let mut headers = app_headers(app, &self.config.home)?;
            headers.insert(key_name.clone(), bearer.clone());
            if let Some(session) = session { headers.insert("mcp-session-id", session.clone()); }
            Ok(self.relay_client.post(&app.url).headers(headers).header("accept", "application/json, text/event-stream")
                .timeout(Duration::from_secs(10)).json(&message))
        };
        let check = async {
            let init = json!({ "jsonrpc":"2.0", "method":"initialize", "id":1, "params": {
                "protocolVersion":"2025-06-18", "capabilities":{}, "clientInfo":{"name":kuvo_agents::mcp_oauth::CLIENT_NAME,"version":"1"}
            }});
            let answered = send(init, None)?.send().await.map_err(|_| unreached())?;
            match answered.status() {
                StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => return Err(refused()),
                status if !status.is_success() => return Err(unreached()),
                _ => {}
            }
            let session = answered.headers().get("mcp-session-id").cloned();
            mcp_answer(answered, 1).await.filter(|answer| answer.get("result").is_some()).ok_or_else(unreached)?;
            let _ = send(json!({"jsonrpc":"2.0","method":"notifications/initialized"}), session.as_ref())?.send().await;
            let listed = send(json!({"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}), session.as_ref())?.send().await.map_err(|_| unreached())?;
            match listed.status() {
                StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => Err(refused()),
                status if !status.is_success() => Err(unreached()),
                _ => mcp_answer(listed, 2).await.filter(|answer| answer["result"]["tools"].is_array()).map(|_| ()).ok_or_else(unreached),
            }
        };
        // (Within the time another computer waits for this one's answer.)
        tokio::time::timeout(Duration::from_secs(15), check).await.unwrap_or_else(|_| Err(unreached()))?;
        Ok(())
    }

    pub async fn connect_token(&self, app: &InstalledApp, token: &str) -> Result<(), ConnectionError> {
        if !(4..=8192).contains(&token.len()) || token.bytes().any(|b| !(0x21..=0x7e).contains(&b)) {
            return Err(ConnectionError::new(400, "Enter the personal access token issued by the service."));
        }
        self.prepare_sign_in().await?;
        let _gate = self.gate.lock().await;
        if self.flows.lock().is_err() { return Err(ConnectionError::new(500, "The sign-in state couldn’t be read.")); }
        self.forget_refusal(app)?;
        self.keep_credential(app, BTreeMap::from([("token".into(), token.into()), ("signed_in_at".into(), now_ms().to_string())])).await
    }

    pub async fn disconnect(&self, app: &InstalledApp) -> Result<(), ConnectionError> {
        if app.auth == "open" || app.vault_header.is_some() { return Ok(()); }
        let _gate = self.gate.lock().await;
        {
            let flows = self.flows.lock().map_err(|_| ConnectionError::new(500, "The sign-in state couldn’t be read."))?;
            if flows.values().any(|f| same_installation(&f.app, app) && f.finishing) {
                return Err(ConnectionError::new(409, "This sign-in is finishing. Try again in a moment."));
            }
        }
        let (installations, app_) = (self.installations.clone(), app.clone());
        self.vault.with_vault(move |v| {
            let app = &app_;
            let name = credentials_name(app);
            if v.locked() { return Err(crate::vault::Error::refused(423, "Unlock this computer’s vault to disconnect the app.")); }
            if !installations.manifest().is_ok_and(|s| s.apps.iter().any(|a| same_installation(a, app))) {
                return Err(crate::vault::Error::refused(409, "The integration changed. Read it again."));
            }
            if let Some(item) = v.named(&name)? { v.remove(&item.id)?; }
            Ok(())
        }).await.map_err(|e| ConnectionError::new(e.status, e.message.into_owned()))?;
        self.vault.note_changed();
        self.flows.lock().map_err(|_| ConnectionError::new(500, "The sign-in state couldn’t be read."))?
            .retain(|_, f| !same_installation(&f.app, app));
        self.forget_refusal(app)?;
        Ok(())
    }

    pub async fn enable_here(&self, app: &InstalledApp) -> Result<Vec<String>, ConnectionError> {
        if !self.installations.manifest().is_ok_and(|s| s.apps.iter().any(|a| same_installation(a, app))) {
            return Err(ConnectionError::new(409, "The integration changed. Read it again."));
        }
        self.installations.use_here(app).map_err(|e| ConnectionError::new(503, e))?;
        Ok(self.project_apps(None).await)
    }

    /// No agent on this computer uses it from here on. Its sign-in stays, so turning it on again
    /// asks for nothing; what's under way with it finishes.
    pub async fn turn_off_here(&self, app: &InstalledApp) -> Result<Vec<String>, ConnectionError> {
        {
            let _gate = self.gate.lock().await;
            if !self.installations.manifest().is_ok_and(|s| s.apps.iter().any(|a| same_installation(a, app))) {
                return Err(ConnectionError::new(409, "The integration changed. Read it again."));
            }
            // (A sign-in turns it on: one still open in a browser doesn't undo this.)
            let mut flows = self.flows.lock().map_err(|_| ConnectionError::new(500, "The sign-in state couldn’t be read."))?;
            if flows.values().any(|f| same_installation(&f.app, app) && f.finishing) {
                return Err(ConnectionError::new(409, "This sign-in is finishing. Try again in a moment."));
            }
            self.installations.set_off_here(app, true).map_err(|e| ConnectionError::new(503, e))?;
            flows.retain(|_, f| !same_installation(&f.app, app));
        }
        Ok(self.project_apps(None).await)
    }

    pub async fn remove_here(&self, app: &InstalledApp) -> Result<Vec<String>, ConnectionError> {
        // Make a local withdrawal durable, and never let a pending OAuth
        // callback or credential refresh put a withdrawn integration back.
        {
            let _gate = self.gate.lock().await;
            {
                let flows = self.flows.lock().map_err(|_| ConnectionError::new(500, "The sign-in state couldn’t be read."))?;
                if flows.values().any(|f| same_installation(&f.app, app) && f.finishing) {
                    return Err(ConnectionError::new(409, "This sign-in is finishing. Try removing it in a moment."));
                }
            }
            let (installations, app_) = (self.installations.clone(), app.clone());
            self.vault.with_vault(move |v| {
                let app = &app_;
                if !installations.manifest().is_ok_and(|s| s.apps.iter().any(|a| same_installation(a, app))) {
                    return Err(crate::vault::Error::refused(409, "The integration changed. Read it again."));
                }
                // Refuse first if a grant can't be removed safely. This ensures a
                // later Add cannot accidentally revive the removed grant.
                if app.auth != "open" && app.vault_header.is_none() && v.made() {
                    if v.locked() { return Err(crate::vault::Error::refused(423, "Unlock this computer’s vault to remove the integration.")); }
                    if let Some(item) = v.named(&credentials_name(app))? { v.remove(&item.id)?; }
                }
                installations.set_removed_here(app, true).and_then(|()| installations.set_off_here(app, false))
                    .map_err(|e| crate::vault::Error::refused(503, e))?;
                Ok(())
            }).await.map_err(|e| ConnectionError::new(e.status, e.message.into_owned()))?;
            self.vault.note_changed();
            self.flows.lock().map_err(|_| ConnectionError::new(500, "The sign-in state couldn’t be read."))?
                .retain(|_, f| !same_installation(&f.app, app));
        }
        Ok(self.project_apps(None).await)
    }

    pub async fn clean_removed_connections(&self) {
        let installations = self.installations.clone();
        let cleaned = self.vault.with_vault(move |v| {
            if !v.made() || v.locked() { return Ok(false); }
            // Read the accepted state while holding the vault lock, so a concurrent
            // sign-in cannot be deleted by a cleaner using an older keep-set.
            let Ok(state) = installations.manifest() else { return Ok(false) };
            let mut cleaned = false;
            let keep: HashMap<_, _> = state.apps.iter().map(|app| (credentials_name(app), app)).collect();
            for item in v.items()? {
                if !is_cred_name(&item.name) || !item.fields.iter().any(|f| f == "token" || f == "oauth") { continue; }
                let stale = match keep.get(&item.name) {
                    None => true,
                    Some(app) => installations.removed_here(app) || app.installation.is_some() && !matches_installation(app, &v.values(&item.id)?),
                };
                if stale { cleaned |= v.remove(&item.id).is_ok(); }
            }
            Ok(cleaned)
        }).await;
        // (The Vault lists them, #5638.)
        if cleaned.unwrap_or(false) { self.vault.note_changed(); }
    }

    // The same system and NO_PROXY rules reqwest reads when it builds its clients.
    fn proxied(&self, url: &Url) -> bool {
        url.as_str().parse().ok().is_some_and(|uri| self.proxies.intercept(&uri).is_some())
    }

    async fn https_fetch(&self, public_only: bool, req: reqwest::RequestBuilder) -> Result<reqwest::Response, ConnectionError> {
        let invalid = || ConnectionError::new(502, "The service must use HTTPS for sign-in.");
        let request = req.build().map_err(|_| invalid())?;
        let u = request.url();
        if u.scheme() != "https" || !u.username().is_empty() || u.password().is_some() {
            return Err(invalid());
        }
        if public_only && !public_literal(u) {
            return Err(ConnectionError::new(502, "That link leads to an address Kuvo doesn’t open."));
        }
        // On direct connections the resolver checks the destination at connect time.
        // With a configured proxy it would see the proxy instead, so check the
        // destination here and leave the tunnel (including credentials) to reqwest.
        let client = if public_only && self.proxied(u) {
            sign_in_page(u.as_str(), true).await?;
            &self.client
        } else if public_only {
            &self.public_client
        } else {
            &self.client
        };
        // A connection error occurs before the HTTP request is sent. A transient
        // connection failure must not hide an OAuth challenge. Never retry an
        // ambiguous response/body error or an HTTP refusal, including registration.
        // Keep the original per-request time budget.
        let host = u.host_str().unwrap_or("the service").to_owned();
        let unavailable = || ConnectionError::transport(format!(
            "Couldn't connect to {host} from {}. Check this computer's internet connection, then try again.", self.computer_name
        ));
        let timed_out = || ConnectionError::transport(format!(
            "The request to {host} from {} didn't finish. Try again.", self.computer_name
        ));
        let deadline = Instant::now() + Duration::from_secs(15);
        let mut request = reqwest::RequestBuilder::from_parts(client.clone(), request);
        for attempt in 0..6 {
            let remaining = deadline.saturating_duration_since(Instant::now());
            // Do not begin another connection if there is not time for its
            // connect budget. We know all preceding attempts failed to connect.
            if attempt > 0 && remaining < Duration::from_secs(3) {
                return Err(unavailable());
            }
            let next = request.try_clone();
            match request.timeout(remaining).send().await {
                Ok(response) => return Ok(response),
                Err(error) if error.is_connect() && !tls_failure(&error) && attempt < 5 && next.is_some() => {
                    eprintln!("Marketplace HTTPS connection retry: {:?}", error.without_url());
                    tokio::time::sleep(Duration::from_millis((250 * (attempt + 1)).min(750))).await;
                    request = next.expect("checked request clone");
                }
                Err(error) => {
                    let problem = if tls_failure(&error) {
                        ConnectionError::transport(format!("Couldn't establish a secure connection to {host} from {}. Try again.", self.computer_name))
                    } else if error.is_connect() { unavailable() }
                    else if error.is_timeout() { timed_out() }
                    else { ConnectionError::transport(format!("Couldn't complete the request to {host} from {}. Try again.", self.computer_name)) };
                    eprintln!("Marketplace HTTPS request failed: {:?}", error.without_url());
                    return Err(problem);
                }
            }
        }
        Err(unavailable())
    }

    /// Retrieve the metadata named by a challenge first, then the RFC 9728
    /// well-known paths. Issuers with a path use RFC 8414's path insertion.
    pub(super) async fn discover_oauth(&self, app: &InstalledApp, challenge: OAuthChallenge) -> Result<OAuthDiscovery, ConnectionError> {
        let mut transport = None;
        match tokio::time::timeout(Duration::from_secs(45), self.discover_metadata(app, challenge, &mut transport)).await {
            Ok(result) => result,
            Err(_) => Err(transport.unwrap_or_else(|| ConnectionError::transport("The sign-in check timed out. Try again."))),
        }
    }

    async fn discover_metadata(&self, app: &InstalledApp, challenge: OAuthChallenge, transport: &mut Option<ConnectionError>) -> Result<OAuthDiscovery, ConnectionError> {
        let endpoint = Url::parse(&app.url).map_err(|_| ConnectionError::new(502, "Invalid MCP server URL."))?;
        let origin = endpoint.origin().ascii_serialization();
        let path = endpoint.path().trim_end_matches('/');
        let mut resources = challenge.resource_metadata.into_iter().collect::<Vec<_>>();
        if !path.is_empty() {
            resources.push(format!("{origin}/.well-known/oauth-protected-resource{path}"));
        }
        resources.push(format!("{origin}/.well-known/oauth-protected-resource"));
        let mut seen = HashSet::new();
        let mut issuer = None;
        let mut protected_resource = None;
        for url in resources.into_iter().filter(|url| seen.insert(url.clone())) {
            let response = self.https_fetch(challenge.public_only, self.client.get(&url).header("accept", "application/json")).await;
            match &response {
                Err(e) => *transport = Some(e.clone()),
                Ok(r) if r.status().is_server_error() || r.status() == StatusCode::TOO_MANY_REQUESTS => {
                    *transport = Some(ConnectionError::transport("Couldn’t check for a sign-in page. Try again."));
                }
                _ => {}
            }
            if let Ok(r) = response
                && r.status().is_success()
                && let Ok(v) = sign_in_json::<Value>(r).await
                && let Some(server) = v["authorization_servers"].as_array().and_then(|a| a.first()?.as_str())
            {
                if let Some(resource) = v["resource"].as_str() {
                    let resource = Url::parse(resource).map_err(|_| ConnectionError::new(502, "Its sign-in names another server."))?;
                    let path = resource.path().trim_end_matches('/');
                    if resource.origin() != endpoint.origin()
                        || !(endpoint.path().trim_end_matches('/') == path || endpoint.path().starts_with(&format!("{path}/")))
                    {
                        return Err(ConnectionError::new(502, "Its sign-in names another server."));
                    }
                    protected_resource = v["resource"].as_str().map(str::to_owned);
                }
                issuer = Some(server.to_owned());
                *transport = None;
                break;
            }
        }
        let issuer = issuer.unwrap_or(origin);
        let issuer_url = Url::parse(&issuer).map_err(|_| ConnectionError::new(502, "Invalid sign-in address."))?;
        if issuer_url.scheme() != "https" || !issuer_url.username().is_empty() || issuer_url.password().is_some()
            || issuer_url.query().is_some() || issuer_url.fragment().is_some()
        {
            return Err(ConnectionError::new(502, "Invalid sign-in address."));
        }
        let as_origin = issuer_url.origin().ascii_serialization();
        let path = issuer_url.path().trim_end_matches('/');
        let mut addresses = Vec::new();
        if !path.is_empty() {
            addresses.push(format!("{as_origin}/.well-known/oauth-authorization-server{path}"));
            addresses.push(format!("{}/.well-known/oauth-authorization-server", issuer.trim_end_matches('/')));
            addresses.push(format!("{}/.well-known/openid-configuration", issuer.trim_end_matches('/')));
            addresses.push(format!("{as_origin}/.well-known/openid-configuration{path}"));
        }
        addresses.push(format!("{as_origin}/.well-known/oauth-authorization-server"));
        addresses.push(format!("{as_origin}/.well-known/openid-configuration"));
        for url in addresses {
            let response = self.https_fetch(challenge.public_only, self.client.get(&url).header("accept", "application/json")).await;
            match &response {
                Err(e) => *transport = Some(e.clone()),
                Ok(r) if r.status().is_server_error() || r.status() == StatusCode::TOO_MANY_REQUESTS => {
                    *transport = Some(ConnectionError::transport("Couldn’t check for a sign-in page. Try again."));
                }
                _ => {}
            }
            if let Ok(r) = response
                && r.status().is_success()
                && let Ok(mut m) = sign_in_json::<OAuthMetadata>(r).await
                && !m.authorization_endpoint.is_empty() && !m.token_endpoint.is_empty()
                && m.issuer.as_deref().is_none_or(|said| said.trim_end_matches('/') == issuer.trim_end_matches('/'))
            {
                if m.registration_endpoint.as_deref().is_none_or(str::is_empty) {
                    return Err(ConnectionError::needs_key());
                }
                m.resource = protected_resource;
                let scope = if app.origin == "catalog" && app.id == "notion" { Some("default".into()) } else { challenge.scope };
                return Ok(OAuthDiscovery { public_only: challenge.public_only, metadata: m, scope });
            }
        }
        Err(transport.take().unwrap_or_else(ConnectionError::needs_key))
    }

    async fn oauth_challenge(&self, response: &reqwest::Response) -> OAuthChallenge {
        let (resource_metadata, scope) = parse_www_auth(response.headers().get("www-authenticate").and_then(|v| v.to_str().ok()).unwrap_or(""));
        // A local proxy tells us nothing about the service behind it.
        let public_only = if self.proxied(response.url()) {
            !private_service(response.url().as_str()).await
        } else {
            response.remote_addr().is_none_or(|address| public(address.ip()))
        };
        OAuthChallenge { public_only, resource_metadata, scope }
    }

    fn initialize(&self, app: &InstalledApp) -> Result<reqwest::RequestBuilder, ConnectionError> {
        let init = json!({ "jsonrpc":"2.0", "method":"initialize", "id":1, "params": {
            "protocolVersion":"2025-06-18", "capabilities":{}, "clientInfo":{"name":kuvo_agents::mcp_oauth::CLIENT_NAME,"version":"1"}
        }});
        Ok(self.client.post(&app.url).headers(app_headers(app, &self.config.home)?)
            .header("accept", "application/json, text/event-stream").json(&init))
    }

    /// Probe only MCP initialize. The preview caller skips probes with configured headers;
    /// on explicit add, those headers can be used against the entered endpoint.
    /// A protected endpoint may not reveal metadata until it's signed in.
    pub(super) async fn probe_app(&self, app: &InstalledApp) -> Result<(Option<OAuthChallenge>, Option<String>, Option<String>), ConnectionError> {
        if has_authorization(app) { return Ok((None, None, None)); }
        let response = self.https_fetch(false, self.initialize(app)?).await?;
        match response.status() {
            StatusCode::UNAUTHORIZED => Ok((Some(self.oauth_challenge(&response).await), None, None)),
            StatusCode::FORBIDDEN =>
                Ok((Some(self.oauth_challenge(&response).await), None, None)),
            status if status.is_success() => {
                let metadata = mcp_answer(response, 1).await.and_then(|answer| answer["result"].get("serverInfo").cloned());
                let info = metadata.unwrap_or_default();
                let name = info["name"].as_str().map(str::trim).filter(|s|
                    !s.is_empty() && s.len() <= 100 && !s.chars().any(char::is_control)).map(str::to_owned);
                let logo = info["icons"].as_array().into_iter().flatten()
                    .filter_map(|icon| icon["src"].as_str())
                    .find(|src| kuvo_setup::marketplace_data::valid_custom_logo(&app.url, src))
                    .map(str::to_owned);
                Ok((None, name, logo))
            },
            _ => Err(ConnectionError::new(502, "The integration couldn't be checked. Try again.")),
        }
    }

    /// Whether an address answers the way a service agents can use does, and not as any site
    /// would: it names itself, or says how to sign in to it.
    pub(super) async fn is_service(&self, url: &Url) -> bool {
        let app = InstalledApp {
            id: "look".into(), title: "look".into(), category: String::new(), summary: String::new(), url: url.to_string(), auth: "open".into(), origin: "custom".into(),
            logo: None, headers: Default::default(), codemode: None, vault_header: None, installation: None,
        };
        match self.probe_app(&app).await {
            Ok((Some(challenge), ..)) => challenge.resource_metadata.is_some() || url.path().trim_end_matches('/').ends_with("/mcp") || url.path().trim_end_matches('/').ends_with("/sse"),
            Ok((None, name, _)) => name.is_some(),
            Err(_) => false,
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
            let mut response = self.https_fetch(!private_service(&app.url).await, self.client.get(src).header("accept", "image/png")).await?;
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
        self.prepare_sign_in().await?;
        let response = self.https_fetch(false, self.initialize(app)?).await?;
        let challenge = self.oauth_challenge(&response).await;
        drop(response);
        let discovery = self.discover_oauth(app, challenge).await?;
        self.start_discovered_at(app, port, discovery).await
    }

    pub(super) async fn start_discovered(&self, app: &InstalledApp, discovery: OAuthDiscovery) -> Result<Value, ConnectionError> {
        let port = self.relay_port().ok_or_else(|| ConnectionError::new(503, "The Marketplace connection service is starting. Try again in a moment."))?;
        self.start_discovered_at(app, port, discovery).await
    }

    async fn start_discovered_at(&self, app: &InstalledApp, port: u16, discovery: OAuthDiscovery) -> Result<Value, ConnectionError> {
        if port == 0 { return Err(ConnectionError::new(400, "Choose a browser on a computer in your setup.")); }
        self.prepare_sign_in().await?;
        let now = now_ms();
        let (state, verifier) = (new_key(), format!("{}{}", new_key(), new_key()));
        let redirect = format!("http://127.0.0.1:{port}{CALLBACK_PATH}");
        let gate = self.gate.lock().await;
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
                public_only: discovery.public_only,
                app: app.clone(), redirect: redirect.clone(), state: state.clone(), expires: now + 10 * 60_000,
                scope: None, done: false, finishing: false, problem: None, client: None, discovery: None,
                verifier: verifier.clone(), tokens: None, expiry: None,
            });
        }
        drop(gate);
        let mut preparing = Preparing { flows: &self.flows, attempt: &state, ready: false };
        let OAuthDiscovery { public_only, metadata: meta, scope } = discovery;
        let mut auth_url = sign_in_page(&meta.authorization_endpoint, public_only).await?;
        let reg = meta.registration_endpoint.as_deref().expect("discovered registration endpoint");
        let mut registration = kuvo_agents::mcp_oauth::registration_body(&redirect);
        if let Some(scope) = &scope { registration["scope"] = json!(scope); }
        let r = self.https_fetch(public_only, self.client.post(reg).json(&registration)).await?;
        if !r.status().is_success() {
            return Err(ConnectionError::new(502, format!("The service did not accept Kuvo as a sign-in client ({}).", r.status().as_u16())));
        }
        let ci = sign_in_json::<OAuthClient>(r).await.ok().filter(|c| !c.client_id.is_empty())
            .ok_or_else(|| ConnectionError::new(502, "The service did not provide a sign-in client."))?;
        {
            let mut p = auth_url.query_pairs_mut();
            p.append_pair("response_type", "code").append_pair("client_id", &ci.client_id).append_pair("redirect_uri", &redirect)
                .append_pair("state", &state).append_pair("code_challenge", &URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))).append_pair("code_challenge_method", "S256");
            if let Some(sc) = &scope { p.append_pair("scope", sc); }
            if let Some(resource) = &meta.resource { p.append_pair("resource", resource); }
        }
        {
            let mut map = self.flows.lock().map_err(|_| ConnectionError::new(500, "The sign-in state couldn’t be read."))?;
            if !self.installations.manifest().is_ok_and(|s| s.apps.iter().any(|a| connection_revision(a) == connection_revision(app))) {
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

    pub async fn sign_in_status(&self, app: &InstalledApp, attempt: &str) -> Result<Value, ConnectionError> {
        let flow = self.active_flow(app, attempt)?;
        if flow.done {
            if self.connection_state(app).await != "ready" {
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

    pub async fn finish_sign_in(self: &Arc<Self>, app: &InstalledApp, attempt: &str, address: &str) -> Result<Vec<String>, ConnectionError> {
        let flow = self.active_flow(app, attempt)?;
        let url = Url::parse(address).map_err(|_| ConnectionError::new(400, "Paste the full address from the sign-in page."))?;
        let cb = Url::parse(&flow.redirect).map_err(|_| ConnectionError::new(400, "That address doesn’t match this sign-in."))?;
        let returned = browser_return(&url, &cb, &flow.state)?;
        self.finish_return(app, attempt, returned).await
    }

    pub(super) async fn finish_remote_sign_in(self: &Arc<Self>, app: &InstalledApp, attempt: &str, body: &Value) -> Result<Vec<String>, ConnectionError> {
        let returned = if let Some(code) = body["code"].as_str().filter(|c| !c.is_empty() && c.len() <= 8192) {
            BrowserReturn::Code(code.to_owned())
        } else if let Some(error) = body["error"].as_str() {
            BrowserReturn::Refusal(refusal_reason(error))
        } else { return Err(ConnectionError::new(400, "That address doesn’t match this sign-in.")); };
        self.finish_return(app, attempt, returned).await
    }

    async fn finish_return(self: &Arc<Self>, app: &InstalledApp, attempt: &str, returned: BrowserReturn) -> Result<Vec<String>, ConnectionError> {
        let flow = self.active_flow(app, attempt)?;
        if let Some(problem) = flow.problem { return Err(ConnectionError::new(409, problem)); }
        if flow.done {
            self.sign_in_status(app, attempt).await?;
            return Ok(self.project_apps(None).await);
        }
        let gate = self.gate.lock().await;
        let done = {
            let mut g = self.flows.lock().map_err(|_| ConnectionError::new(500, "lock poisoned"))?;
            let f = g.get_mut(attempt).ok_or_else(|| ConnectionError::new(404, "That sign-in has ended. Start again."))?;
            if f.done {
                true
            } else {
                if let Some(problem) = &f.problem { return Err(ConnectionError::new(409, problem.clone())); }
                if f.finishing { return Err(ConnectionError::new(409, "This sign-in is finishing.")); }
                if let BrowserReturn::Refusal(reason) = &returned {
                    f.problem = Some(reason.clone());
                    self.record_refusal(app, reason);
                    return Err(ConnectionError::new(409, reason.clone()));
                }
                f.finishing = true;
                false
            }
        };
        drop(gate);
        if done {
            self.sign_in_status(app, attempt).await?;
            return Ok(self.project_apps(None).await);
        }
        let BrowserReturn::Code(code) = returned else { unreachable!() };
        // The exchange, the saved credential and the flow's end go on though the browser's
        // request is dropped (a credential kept on the vault's thread isn't taken back): a
        // sign-in's one-time code is used once.
        let (this, app, attempt) = (self.clone(), app.clone(), attempt.to_owned());
        tokio::spawn(async move { this.finish_exchange(&app, &attempt, flow, code).await })
            .await
            .unwrap_or_else(|_| Err(ConnectionError::new(500, "The sign-in stopped. Try again.")))
    }

    async fn finish_exchange(&self, app: &InstalledApp, attempt: &str, mut flow: Flow, code: String) -> Result<Vec<String>, ConnectionError> {
        let mut finishing = Finishing { flows:&self.flows, attempt, complete:false };
        let result: Result<(), ConnectionError> = async {
        let (meta, ci) = (flow.discovery.as_ref().ok_or_else(|| ConnectionError::new(502, "Start sign-in again."))?, flow.client.as_ref().ok_or_else(|| ConnectionError::new(502, "Start sign-in again."))?);
        let mut form = vec![("grant_type", "authorization_code".into()), ("code", code.clone()), ("redirect_uri", flow.redirect.clone()), ("client_id", ci.client_id.clone()), ("code_verifier", flow.verifier.clone())];
        if let Some(sec) = &ci.client_secret { form.push(("client_secret", sec.clone())); }
        if let Some(resource) = &meta.resource { form.push(("resource", resource.clone())); }
        let tok: Option<OAuthTokens> = match self.https_fetch(flow.public_only, self.client.post(&meta.token_endpoint).form(&form)).await {
            Ok(r) if r.status().is_success() => sign_in_json(r).await.ok(),
            _ => None,
        };
        let Some(tokens) = tok.filter(|t| !t.access_token.is_empty()) else {
            return Err(ConnectionError::new(502, "The service didn’t return a token."));
        };
        if !self.installations.manifest().ok().is_some_and(|st| st.apps.iter().any(|a| same_installation(a, app))) {
            return Err(ConnectionError::new(409, "Add the app again before connecting it."));
        }
        flow.expiry = tokens.expires_in.map(|s| now_ms() + s * 1000);
        flow.tokens = Some(tokens);
        let stored = StoredOAuth { public_only: Some(flow.public_only), tokens: flow.tokens.clone(), expiry: flow.expiry, client: flow.client.clone(), discovery: flow.discovery.clone(), redirect: Some(flow.redirect.clone()), scope: flow.scope.clone() };
        self.keep_credential(app, BTreeMap::from([("oauth".into(), serde_json::to_string(&stored).unwrap_or_default()), ("signed_in_at".into(), now_ms().to_string())])).await?;
        Ok(())
        }.await;
        if let Err(error) = result {
            let _gate = self.gate.lock().await;
            if let Ok(mut flows) = self.flows.lock() && let Some(f) = flows.get_mut(attempt) {
                f.problem = Some(refusal_reason(&error.message));
                self.record_refusal(app, &error.message);
            }
            return Err(error);
        }
        let problems = self.project_apps(None).await;
        finishing.complete = true;
        Ok(problems)
    }


    pub(super) async fn keep_remote_flow(&self, app: &InstalledApp, computer: String, peers: Arc<dyn MarketplacePeers>, answer: &Value) -> Result<(), ConnectionError> {
        let port = self.relay_port().ok_or_else(|| ConnectionError::new(503, "The sign-in return service is starting."))?;
        let attempt = answer["attempt"].as_str().ok_or_else(|| ConnectionError::new(502, "The computer didn’t return a sign-in attempt."))?;
        sign_in_page(answer["opens"].as_str().unwrap_or_default(), !private_service(&app.url).await).await?;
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
        let (installations, app_, name_) = (self.installations.clone(), app.clone(), name.clone());
        let vals = self.vault.with_vault(move |v| {
            let (app, name) = (&app_, &name_);
            if installations.unused_here(app) || v.paused_for(None, None)?.is_some() || !installations.manifest().is_ok_and(|s| s.apps.iter().any(|a| same_installation(a, app))) { return Err(crate::vault::Error::refused(403, "Connect this app in Marketplace.")); }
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
        }).await.map_err(|e| ConnectionError::new(e.status, e.message.into_owned()))?;
        if app.auth == "token" && let Some(tok) = vals.get("token").filter(|s| !s.is_empty()) { return Ok(tok.clone()); }
        let mut st: StoredOAuth = serde_json::from_str(vals.get("oauth").map(String::as_str).unwrap_or("{}")).unwrap_or_default();
        if let Some(t) = st.tokens.as_ref().filter(|t| !t.access_token.is_empty()) && st.expiry.is_none_or(|e| e > now_ms() + 30_000) {
            return Ok(t.access_token.clone());
        }
        let err = || ConnectionError::new(403, "Sign in to this app again.");
        let (refresh, meta, ci) = (st.tokens.as_ref().and_then(|t| t.refresh_token.clone()).ok_or_else(err)?, st.discovery.as_ref().ok_or_else(err)?, st.client.as_ref().ok_or_else(err)?);
        let mut form = vec![("grant_type", "refresh_token".into()), ("refresh_token", refresh), ("client_id", ci.client_id.clone())];
        if let Some(sec) = &ci.client_secret { form.push(("client_secret", sec.clone())); }
        if let Some(resource) = &meta.resource { form.push(("resource", resource.clone())); }
        let public_only = match st.public_only {
            Some(public_only) => public_only,
            None => !private_service(&app.url).await,
        };
        let r = self.https_fetch(public_only, self.client.post(&meta.token_endpoint).form(&form)).await?;
        if !r.status().is_success() {
            if matches!(r.status(), StatusCode::BAD_REQUEST | StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN)
                && let Some(t) = &st.tokens { self.set_refused(app, &t.access_token, true).await; }
            return Err(err());
        }
        let mut tokens: OAuthTokens = sign_in_json(r).await.map_err(|_| err())?;
        if tokens.access_token.is_empty() { return Err(err()); }
        // OAuth refresh replies may omit a replacement refresh token.
        if tokens.refresh_token.is_none() {
            tokens.refresh_token = st.tokens.as_ref().and_then(|t| t.refresh_token.clone());
        }
        let tok = tokens.access_token.clone();
        st.expiry = tokens.expires_in.map(|s| now_ms() + s * 1000);
        st.tokens = Some(tokens);
        let signed_in_at = signed_in_at.unwrap_or_else(now_ms);
        self.keep_credential_if(app, BTreeMap::from([("oauth".into(), serde_json::to_string(&st).unwrap_or_default()), ("signed_in_at".into(), signed_in_at.to_string())]), vals.get("oauth").map(String::as_str)).await?;
        Ok(tok)
    }

    pub async fn project_apps(&self, apps: Option<&[InstalledApp]>) -> Vec<String> {
        let _ = kuvo_store::files::create_private_dirs(&self.installations.marketplace_dir);
        // (Others wait for this lock as long as its holder waits on the vault: not on a worker.)
        let lock = self.projection_lock.clone();
        let Ok(Ok(_g)) = kuvo_os::threads::own_thread("kuvo-projection-lock", move || OwnedLock::acquire(&lock, Duration::from_secs(15))).await else { return vec!["Couldn’t lock Marketplace app projection.".into()]; };
        // Read the installation list under the lock, after any earlier projection or change has
        // written its revision: a list read before waiting would write an older set of tools.
        let owned;
        let apps = match apps { Some(a) => a, None => match self.installations.manifest() { Ok(s) => { owned = s.apps; &owned } Err(e) => return vec![e] } };

        // A private directory of connected apps for Kuvo's tool server. Even open apps go
        // through Connections, so configured headers and resolved environment values stay here.
        let mut wanted = Map::new();
        if let Some(rel) = self.relay.lock().ok().and_then(|g| g.clone()) {
            for app in apps {
                if self.installations.removed_here(app) { continue; }
                if self.installations.off_here(app) {
                    // (No agent is given it; one that still asks for it is told why.)
                    wanted.insert(server_name(&app.id), json!({ "disabled": true, "off": turned_off(app) }));
                    continue;
                }
                let connection = if app.auth != "open" { Some(self.connection_details(app).await) } else { None };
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

        // COMPAT(2027-03-11): Retire old settings projections once, deleting only entries we previously wrote
        // (including an interrupted write). A separate old settings OAuth entry with the
        // same endpoint also becomes redundant once the shared OAuth sign-in is usable here.
        // Leave separate credentials, custom headers, configured OAuth clients, disabled
        // servers and managed entries alone.
        // Goes when supported upgrades and rollbacks cannot leave those settings entries.
        let (before, pending) = fs::read_to_string(&self.app_index).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok())
            .map(|v| (v.get("before").and_then(Value::as_object).cloned().unwrap_or_default(), v.get("pending").and_then(Value::as_object).cloned().unwrap_or_default()))
            .unwrap_or_default();
        // Do not retire a legacy entry based on an earlier accepted setup snapshot.
        let current = self.installations.manifest().ok();
        let mut connected_oauth: Vec<_> = Vec::new();
        for app in apps {
            if app.auth == "oauth" && app.headers.is_empty() && wanted.get(&server_name(&app.id)).is_some_and(|given| given["disabled"] != true)
                && current.as_ref().is_some_and(|s| s.apps.iter().any(|a| a == app))
                && self.connection_details(app).await.state == ConnectionState::Connected
            { connected_oauth.push(app); }
        }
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
        let mut still_connected = false;
        if !retired.is_empty() && let Ok(now) = self.installations.manifest() {
            still_connected = true;
            for app in &connected_oauth {
                if !now.apps.iter().any(|a| a == *app)
                    || self.connection_details(app).await.state != ConnectionState::Connected
                { still_connected = false; break; }
            }
        }
        if still_connected {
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

    /// The tools kept from the last run, at this run's `port`. Whether they're there now.
    fn move_tools_to(&self, port: u16) -> bool {
        let index = self.installations.marketplace_dir.join("mcp-tools-v1.json");
        let kept = match kuvo_store::files::read(&index) {
            Ok(Some(kept)) => kept,
            Ok(None) => return true,
            Err(_) => Vec::new(),
        };
        let moved = serde_json::from_slice::<Map<String, Value>>(&kept).ok().and_then(|before| {
            let mut tools = before.clone();
            for tool in tools.values_mut().filter(|tool| !tool["url"].is_null()) {
                let mut address = Url::parse(tool["url"].as_str()?).ok()?;
                address.set_port(Some(port)).ok()?;
                tool["url"] = json!(address.as_str());
            }
            Some((tools != before).then(|| serde_json::to_vec(&tools)))
        });
        match moved {
            Some(None) => return true,
            // (With no room for another file, it's written over: it's as long.)
            Some(Some(Ok(moved))) if kuvo_store::files::write_atomic(&index, &moved).is_ok()
                || write_over(&index, &moved).is_ok() => return true,
            _ => {}
        }
        // (Made again from what's installed: better none until then than an old address.)
        if let Err(error) = fs::remove_file(&index) {
            eprintln!("The Marketplace tools' old addresses couldn't be removed: {error}");
        }
        false
    }

    fn keep_relay(&self, rec: &RelayRecord) -> bool {
        let kept = serde_json::to_vec(rec).map_err(std::io::Error::other)
            .and_then(|rec| kuvo_store::files::write_atomic(&self.endpoint_file, &rec));
        if let Err(error) = &kept { eprintln!("Marketplace's key couldn't be saved yet: {error}"); }
        kept.is_ok()
    }

    /// Listens whether or not this can be saved: what couldn't be is saved later.
    pub async fn start_relay(self: &Arc<Self>) -> Result<RelayServer, std::io::Error> {
        // An address of this run's own: the last one may be another account's by now, and nothing
        // is ever sent there. What Kuvo calls is moved to the new one before anything reads it.
        let listener = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0))).await?;
        let port = listener.local_addr()?.port();
        // (Only the key is kept from one run to the next: the port there is what an older version tries first.)
        let stored = self.stored_relay();
        let new = stored.is_none();
        let rec = RelayRecord { port, key: stored.map_or_else(new_key, |kept| kept.key) };
        let mut moved = self.move_tools_to(port);
        let mut kept = !new || self.keep_relay(&rec);
        if let Ok(mut g) = self.relay.lock() { *g = Some(rec.clone()); }
        let (stop_tx, mut stop_rx) = oneshot::channel::<()>();
        let me = self.clone();
        let task = tokio::spawn(async move {
            let mut saved = false;
            let saving = async {
                while !kept || !moved {
                    tokio::time::sleep(SAVE_AGAIN).await;
                    kept = kept || me.keep_relay(&rec);
                    if !moved {
                        me.project_apps(None).await;
                        moved = me.installations.marketplace_dir.join("mcp-tools-v1.json").exists();
                    }
                }
            };
            tokio::pin!(saving);
            loop {
                tokio::select! {
                    _ = &mut stop_rx => break,
                    () = &mut saving, if !saved => saved = true,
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

    async fn handle_relay_request(self: &Arc<Self>, req: Request<Incoming>) -> Response<RelayBody> {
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
                Some(true) => plain(StatusCode::OK, "Connected. Return to Kuvo."),
                Some(false) => plain(StatusCode::OK, "Connected, but the tools couldn’t be prepared. Return to Kuvo."),
                None => plain(StatusCode::BAD_REQUEST, "The sign-in did not finish. Return to Kuvo."),
            };
            r.headers_mut().insert("cache-control", HeaderValue::from_static("no-store"));
            r.headers_mut().insert("referrer-policy", HeaderValue::from_static("no-referrer"));
            return r;
        }
        let Some(id) = path.strip_prefix("/marketplace/mcp/").filter(|s| !s.is_empty() && !s.contains('/')) else { return empty_status(StatusCode::NOT_FOUND); };
        let Some(app) = self.installations.manifest().ok().and_then(|st| st.apps.into_iter().find(|a| a.id == id)) else { return empty_status(StatusCode::NOT_FOUND); };
        if self.installations.removed_here(&app) { return empty_status(StatusCode::NOT_FOUND); }
        let connection = if app.auth != "open" { Some(self.connection_details(&app).await) } else { None };
        let signed_in_at = connection.as_ref().and_then(|c| c.signed_in_at);
        let expected = format!("Bearer {}", app_key(&rec.key, &app, signed_in_at));
        let given = req.headers().get("authorization").and_then(|v| v.to_str().ok()).unwrap_or("");
        let legacy = format!("Bearer {}", legacy_app_key(&rec.key, &app));
        let matches = |key: &str| given.len() == key.len() && given.as_bytes().ct_eq(key.as_bytes()).unwrap_u8() == 1;
        if !host_ok || query.is_some() || (!matches(&expected) && (app.vault_header.is_some() || !matches(&legacy))) {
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
        let Ok(body) = Limited::new(req.into_body(), MAX_RELAY_BODY).collect().await.map(|c| c.to_bytes()) else { return empty_status(StatusCode::PAYLOAD_TOO_LARGE); };
        // (A session that was given it before, or asks just as it's turned off.)
        if self.installations.off_here(&app) { return off_answer(&app, &method, &body); }
        let off_meanwhile = |otherwise: Response<RelayBody>| if self.installations.off_here(&app) { off_answer(&app, &method, &body) } else { otherwise };
        let mut guard = None;
        let token = if app.vault_header.is_some() {
            let current = app.clone();
            let store = self.installations.clone();
            let secret = self.vault.with_vault(move |v| {
                if store.unused_here(&current) || !store.read().is_ok_and(|s| s.apps.contains(&current)) {
                    return Err(crate::vault::Error::refused(409,"The integration changed."));
                }
                super::routes::keys::read(v,&current,None)
            }).await;
            let Ok((secret,at)) = secret else { return off_meanwhile(empty_status(StatusCode::FORBIDDEN)); };
            if Some(at) != signed_in_at { return empty_status(StatusCode::FORBIDDEN); }
            let Some((name,value)) = credential_header(&app,secret.expose()) else { return empty_status(StatusCode::FORBIDDEN); };
            fwd.insert(name,value);
            fwd.insert("accept-encoding", HeaderValue::from_static("identity"));
            guard = Some(secret);
            None
        } else if app.auth == "open" {
            None
        } else {
            if connection.is_some_and(|c| c.state != ConnectionState::Connected) {
                // A credential may have expired since the last projection.
                let _ = self.project_apps(None).await;
                return plain(StatusCode::FORBIDDEN, "Connect this app in Marketplace.");
            }
            let Ok(token) = self.access(&app, signed_in_at).await else { return off_meanwhile(plain(StatusCode::FORBIDDEN, "Connect this app in Marketplace or unlock this computer’s vault.")); };
            if let Ok(v) = HeaderValue::from_str(&format!("Bearer {token}")) { fwd.insert("authorization", v); }
            Some(token)
        };
        let mut up = self.relay_client.request(method.clone(), &app.url).headers(fwd).timeout(Duration::from_secs(300));
        if method == Method::POST { up = up.body(body); }
        let Ok(upstream) = up.send().await else { return plain(StatusCode::BAD_GATEWAY, "The app could not be reached."); };
        let status = upstream.status();
        if let Some(token) = token {
            if matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN) { self.set_refused(&app, &token,true).await; }
            else if status.is_success() { self.set_refused(&app,&token,false).await; }
        }
        let kept_headers: Vec<_> = ["content-type", "mcp-session-id", "mcp-protocol-version"].into_iter()
            .filter_map(|n| Some((n, upstream.headers().get(n)?.clone()))).collect();
        let body = if let Some(secret) = guard {
            if upstream.headers().contains_key("content-encoding")
                || kept_headers.iter().any(|(_,v)| contains(v.as_bytes(),secret.expose().as_bytes())) {
                return empty_status(StatusCode::BAD_GATEWAY);
            }
            guarded_body(upstream,secret)
        } else {
            StreamBody::new(upstream.bytes_stream().map_ok(Frame::data).map_err(std::io::Error::other)).boxed_unsync()
        };
        let mut resp = Response::new(body);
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
/// What an agent that asks for a service that's off is told.
fn turned_off(app: &InstalledApp) -> String {
    format!("{} is turned off on this computer. The user can turn it on in Marketplace.", app.title)
}

/// The answer to one: it starts and has no tools, and a call says why, so it's never taken for a
/// connection that broke.
fn off_answer(app: &InstalledApp, method: &Method, body: &[u8]) -> Response<RelayBody> {
    if method == Method::DELETE { return empty_status(StatusCode::OK); }
    if method != Method::POST { return empty_status(StatusCode::METHOD_NOT_ALLOWED); }
    let Ok(sent) = serde_json::from_slice::<Value>(body) else { return empty_status(StatusCode::BAD_REQUEST); };
    let mut said: Vec<Value> = kuvo_agents::tool_relay::answers_saying(&sent, &turned_off(app), false).into_iter().flatten().collect();
    if said.is_empty() { return empty_status(StatusCode::ACCEPTED); }
    let answer = if sent.is_array() { Value::Array(said) } else { said.swap_remove(0) };
    let mut reply = Response::new(Full::new(Bytes::from(answer.to_string())).map_err(|never| match never {}).boxed_unsync());
    reply.headers_mut().insert("content-type", HeaderValue::from_static("application/json"));
    reply
}
fn empty_status(status: StatusCode) -> Response<RelayBody> { let mut r = Response::new(Full::new(Bytes::new()).map_err(|never| match never {}).boxed_unsync()); *r.status_mut() = status; r }
fn forget_refusal_at(path: &Path) -> Result<(), ConnectionError> {
    kuvo_store::files::remove_file_synced(path).map(|_| ())
        .map_err(|_| ConnectionError::new(503, "Couldn’t keep the sign-in setting on this computer."))
}

/// Keep `record` as the app's credential, in the vault (so on the vault's thread).
fn keep_in_vault(
    installations: &InstallationsStore,
    v: &mut crate::vault::Vault,
    app: &InstalledApp,
    mut record: BTreeMap<String, String>,
    expected_oauth: Option<&str>,
) -> Result<(), crate::vault::Error> {
    let host = Url::parse(&app.url).ok().and_then(|u| u.host_str().map(str::to_owned)).unwrap_or_default();
    let name = credentials_name(app);
    if let Some(id) = &app.installation {
        record.insert("installation".into(), id.clone());
    }
    let mut given = Map::from_iter([("kind".into(), json!("key")), ("name".into(), json!(name)), ("sites".into(), json!([host])), ("values".into(), json!(record))]);
    let now = now_ms();
    if expected_oauth.is_some() && installations.removed_here(app)
        || !installations.manifest().is_ok_and(|s| s.apps.iter().any(|a| connection_revision(a) == connection_revision(app))) {
        return Err(crate::vault::Error::refused(409, "The integration changed. Sign in again."));
    }
    if v.locked() { return Err(v.locked_error()); }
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
    // (Signed in to, it's wanted here again. A refresh leaves it as it is: turned off meanwhile, it
    // stays off, and the new grant is kept, as the old one is spent.)
    if expected_oauth.is_none() && installations.unused_here(app) {
        installations.use_here(app).map_err(|e| crate::vault::Error::refused(503, e))?;
    }
    Ok(())
}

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

fn key_header(app: &InstalledApp) -> (&str, bool) {
    app.vault_header
        .as_ref()
        .map_or((VaultHeader::DEFAULT_HEADER, true), |h| (h.header.as_str(), h.bearer))
}

fn credential_header_for(name: &str, bearer: bool, key: &str) -> Option<(http::HeaderName, HeaderValue)> {
    let key = if bearer {
        key.strip_prefix("Bearer ").unwrap_or(key)
    } else {
        key
    };
    if !(4..=8192).contains(&key.len()) || key.bytes().any(|b| !(0x21..=0x7e).contains(&b)) {
        return None;
    }
    let mut value = if bearer {
        HeaderValue::from_str(&format!("Bearer {key}"))
    } else {
        HeaderValue::from_str(key)
    }
    .ok()?;
    value.set_sensitive(true);
    Some((http::HeaderName::from_bytes(name.as_bytes()).ok()?, value))
}

fn credential_header(app: &InstalledApp, key: &str) -> Option<(http::HeaderName, HeaderValue)> {
    let (name, bearer) = key_header(app);
    credential_header_for(name, bearer, key)
}

fn check_token_shape(token: &str) -> Result<(), ConnectionError> {
    if !(4..=8192).contains(&token.len()) || token.bytes().any(|b| !(0x21..=0x7e).contains(&b)) {
        return Err(ConnectionError::new(400, "Enter the personal access token issued by the service."));
    }
    Ok(())
}

fn contains(bytes: &[u8], secret: &[u8]) -> bool {
    bytes.windows(secret.len()).any(|part| part == secret)
}

/// Drop reflected credentials even when a response splits one across chunks.
/// Hold only a possible prefix, so an open SSE stream delivers complete events.
fn guarded_body(upstream: reqwest::Response, secret: crate::vault::Secret) -> RelayBody {
    let stream = futures_util::stream::try_unfold(
        (upstream, secret, Vec::new()),
        |(mut response, secret, mut pending)| async move {
            let needle = secret.expose().as_bytes();
            loop {
                let Some(chunk) = response
                    .chunk()
                    .await
                    .map_err(|_| std::io::Error::other("Integration response failed"))?
                else {
                    return Ok::<_, std::io::Error>((!pending.is_empty()).then(|| {
                        (
                            Frame::data(Bytes::from(pending)),
                            (response, secret, Vec::new()),
                        )
                    }));
                };
                pending.extend_from_slice(&chunk);
                if contains(&pending, needle) {
                    return Err(std::io::Error::other("Unsafe integration response"));
                }
                let keep = (1..needle.len().min(pending.len() + 1))
                    .rev()
                    .find(|&n| pending.ends_with(&needle[..n]))
                    .unwrap_or(0);
                if pending.len() > keep {
                    let tail = pending.split_off(pending.len() - keep);
                    return Ok(Some((
                        Frame::data(Bytes::from(pending)),
                        (response, secret, tail),
                    )));
                }
            }
        },
    );
    StreamBody::new(stream).boxed_unsync()
}

#[tokio::test]
async fn marketplace_vault_header_blocks_a_split_echo_without_delaying_safe_events() {
    let chunks = futures_util::stream::iter([
        Ok::<_,std::io::Error>(Bytes::from_static(b"data: safe\n\nfixture-")),
        Ok(Bytes::from_static(b"secret")),
    ]);
    let response = reqwest::Response::from(http::Response::new(reqwest::Body::wrap_stream(chunks)));
    let mut body = guarded_body(response,crate::vault::Secret::new("fixture-secret".into()));
    let first = body.frame().await.unwrap().unwrap().into_data().unwrap();
    assert_eq!(first,Bytes::from_static(b"data: safe\n\n"));
    assert!(body.frame().await.unwrap().is_err());
}

// A subprocess gives these clients their own proxy settings, including exclusions.
#[tokio::test]
async fn sign_in_and_renewal_use_the_computers_proxy() {
    use tokio::io::AsyncBufReadExt;
    let Ok(address) = std::env::var("KUVO_PROXY_FIXTURE") else {
        let local = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = local.local_addr().unwrap().port();
        drop(local);
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", concat!(module_path!(), "::sign_in_and_renewal_use_the_computers_proxy").split_once("::").unwrap().1])
            .env("KUVO_PROXY_FIXTURE", format!("127.0.0.1:{port}"))
            .env("HTTPS_PROXY", format!("http://localhost:{port}")).env_remove("https_proxy")
            .env_remove("ALL_PROXY").env_remove("all_proxy")
            .env("NO_PROXY", "excluded.test").env_remove("no_proxy")
            .status().unwrap();
        assert!(status.success());
        return;
    };

    let tmp = tempfile::tempdir().unwrap();
    let (home, account) = (tmp.path().join("box"), tmp.path().join("home"));
    fs::create_dir_all(home.join("box")).unwrap();
    fs::create_dir_all(&account).unwrap();
    let config = ConfigPaths::for_home(&home, false);
    let skills = Arc::new(super::SkillStore::for_home(&home, &account));
    let vault = VaultResident::new_fixture(&home, account.clone(), &account, None);
    let installs = Arc::new(InstallationsStore::new(&home, &account, None, skills, config.clone()));
    let connections = Connections::new(installs, vault, config, "Fixture".into());
    let proxy = TcpListener::bind(address).await.unwrap();
    assert!(!connections.proxied(&Url::parse("https://excluded.test/").unwrap()));
    for (public_only, host) in [(false, "127.0.0.1"), (true, "[2001:db8::1]")] {
        let request = connections.client.post(format!("https://{host}:9443/"));
        let listen = async {
            let (socket, _) = proxy.accept().await.unwrap();
            let mut line = String::new();
            tokio::io::BufReader::new(socket).read_line(&mut line).await.unwrap();
            assert!(line.starts_with(&format!("CONNECT {host}:9443 ")), "{line}");
        };
        tokio::select! {
            () = listen => {}
            _ = connections.https_fetch(public_only, request) => panic!("did not use the proxy"),
            _ = tokio::time::sleep(Duration::from_secs(2)) => panic!("no proxy connection for {host}"),
        }
    }
    for host in ["localhost", "127.0.0.1"] {
        let request = connections.client.get(format!("https://{host}/"));
        let error = connections.https_fetch(true, request).await.unwrap_err();
        assert!(error.message.contains("doesn’t open"));
    }
}

#[tokio::test]
async fn public_sign_in_resolver_keeps_local_addresses_out() {
    use reqwest::dns::Resolve;
    let public = ReachableFamily { public_only: true };
    let local = ReachableFamily { public_only: false };
    assert!(public.resolve("localhost".parse().unwrap()).await.is_err());
    assert!(local.resolve("localhost".parse().unwrap()).await.is_ok());
    for address in ["https://127.0.0.1", "https://[::1]", "https://192.168.1.10:8443"] {
        assert!(private_service(address).await);
        assert!(sign_in_page(address, true).await.is_err());
        assert!(sign_in_page(address, false).await.is_ok());
        assert!(!public_literal(&Url::parse(address).unwrap()));
    }
    assert!(sign_in_page("https://localhost", true).await.is_err());
    assert!(sign_in_page("https://1.1.1.1", true).await.is_ok());
    assert!(!private_service("https://1.1.1.1").await);
    assert!(public_literal(&Url::parse("https://1.1.1.1").unwrap()));
}
