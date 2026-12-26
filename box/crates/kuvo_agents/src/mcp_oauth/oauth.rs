//! MCP's authorization, as a client: the server's protected-resource metadata and its
//! authorization server's (RFC 9728, RFC 8414), a client registered as it's asked (RFC 7591), the
//! sign-in page with PKCE (S256), and the token requests: the code exchanged, and refreshed.
//! Every address is https; http only on this computer, and only for a server on this computer.

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{fmt, time::Duration};
use url::Url;

use super::store::Client;

const SIGN_IN_BYTES: usize = 256 * 1024;

/// Metadata, registration and tokens for both configured servers and Marketplace apps.
pub async fn sign_in_json<T: serde::de::DeserializeOwned>(response: reqwest::Response) -> std::io::Result<T> {
    let bytes = crate::http_body::limited_bytes(response, SIGN_IN_BYTES).await?;
    Ok(serde_json::from_slice(&bytes)?)
}

/// Why a step didn't work.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OAuthError {
    /// The server doesn't ask for a sign-in now (it answered, or couldn't be asked).
    NotAsked,
    /// The server or its authorization server couldn't be reached, or answered nothing usable:
    /// it may work a moment later.
    Unreachable(String),
    /// It can't be signed in to from here (no way to register a client, an address that isn't
    /// https, metadata for another server).
    Unsupported(String),
    /// The authorization server turned the code or refresh token down (`invalid_grant` and the
    /// like): signing in again is what's left.
    Refused(String),
}

impl fmt::Display for OAuthError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotAsked => f.write_str("It doesn't ask for a sign-in now."),
            Self::Unreachable(why) | Self::Unsupported(why) | Self::Refused(why) => f.write_str(why),
        }
    }
}

impl std::error::Error for OAuthError {}

/// What the authorization server says of itself.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct Metadata {
    #[serde(default)]
    pub issuer: Option<String>,
    pub authorization_endpoint: String,
    pub token_endpoint: String,
    #[serde(default)]
    pub registration_endpoint: Option<String>,
    #[serde(default)]
    pub code_challenge_methods_supported: Option<Vec<String>>,
}

/// What's found before a sign-in: where to sign in, and for what.
#[derive(Clone, Debug)]
pub struct Discovered {
    pub metadata: Metadata,
    /// The resource to ask for, where the server published its metadata.
    pub resource: Option<String>,
    /// The scope the server asked for, or offers.
    pub scope: Option<String>,
}

/// The tokens a token request answered with.
#[derive(Clone)]
pub struct Tokens {
    pub access_token: String,
    pub refresh_token: Option<String>,
    pub expires_in: Option<u64>,
    pub scope: Option<String>,
}

/// How one server's sign-in is asked for: over http on this computer only for a server there
/// (and then without a proxy).
#[derive(Clone)]
pub struct Asker {
    http: reqwest::Client,
    local: bool,
}

fn on_this_computer(url: &Url) -> bool {
    matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"))
}

impl Asker {
    /// For the MCP server at `server`.
    pub fn for_server(server: &str) -> Self {
        let local = Url::parse(server).is_ok_and(|url| on_this_computer(&url));
        let mut builder = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).timeout(Duration::from_secs(15));
        if local {
            builder = builder.no_proxy();
        }
        Self { http: builder.build().unwrap_or_default(), local }
    }

    /// `address` as one this sign-in may use: https, or http on this computer for a server here.
    pub fn allowed(&self, address: &str) -> Result<Url, OAuthError> {
        let url = Url::parse(address).map_err(|_| OAuthError::Unsupported(format!("{address} isn't an address.")))?;
        let here = self.local && url.scheme() == "http" && on_this_computer(&url);
        if !url.username().is_empty() || url.password().is_some() || !(url.scheme() == "https" || here) {
            return Err(OAuthError::Unsupported("Its sign-in must use https.".into()));
        }
        Ok(url)
    }

    async fn get_json(&self, address: &str) -> Option<Value> {
        self.allowed(address).ok()?;
        let answer = self.http.get(address).header("accept", "application/json").header("mcp-protocol-version", PROTOCOL).send().await.ok()?;
        if !answer.status().is_success() {
            return None;
        }
        sign_in_json(answer).await.ok()
    }
}

pub const PROTOCOL: &str = "2025-06-18";

/// A quoted parameter of a `WWW-Authenticate` challenge.
fn challenge_param(header: &str, name: &str) -> Option<String> {
    let lower = header.to_ascii_lowercase();
    let mut from = 0;
    while let Some(at) = lower[from..].find(&format!("{name}=")) {
        let start = from + at;
        let before = lower[..start].chars().next_back();
        from = start + name.len() + 1;
        if before.is_some_and(|c| c.is_ascii_alphanumeric() || c == '_') {
            continue;
        }
        let rest = &header[from..];
        return Some(match rest.strip_prefix('"') {
            Some(quoted) => quoted.split('"').next().unwrap_or_default().to_owned(),
            None => rest.split([',', ' ']).next().unwrap_or_default().to_owned(),
        });
    }
    None
}

/// The server asked without a sign-in: whether it asks for one (a 401, or a 403 with a Bearer
/// challenge), with what its challenge names. Any other answer, or none, asks for none.
async fn challenge(asker: &Asker, server: &str) -> Result<(Option<String>, Option<String>), OAuthError> {
    let initialize = json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{"protocolVersion":PROTOCOL,"capabilities":{},"clientInfo":{"name":CLIENT_NAME,"version":"1"}}});
    let answer = asker
        .http
        .post(server)
        .header("accept", "application/json, text/event-stream")
        .header("content-type", "application/json")
        .json(&initialize)
        .send()
        .await
        .map_err(|_| OAuthError::NotAsked)?;
    let header = answer.headers().get("www-authenticate").and_then(|value| value.to_str().ok()).unwrap_or_default().to_owned();
    let bearer = header.trim_start().to_ascii_lowercase().starts_with("bearer");
    match answer.status().as_u16() {
        401 => {}
        403 if bearer => {}
        _ => return Err(OAuthError::NotAsked),
    }
    Ok((challenge_param(&header, "resource_metadata"), challenge_param(&header, "scope")))
}

/// The well-known addresses of `base` (an issuer or resource) for `suffix`: inserted before its
/// path, and (for OpenID's) after it.
fn well_known(base: &Url, suffix: &str, after_too: bool) -> Vec<String> {
    let origin = base.origin().ascii_serialization();
    let path = base.path().trim_end_matches('/');
    let mut found = Vec::new();
    if !path.is_empty() {
        found.push(format!("{origin}/.well-known/{suffix}{path}"));
        if after_too {
            found.push(format!("{origin}{path}/.well-known/{suffix}"));
        }
    }
    found.push(format!("{origin}/.well-known/{suffix}"));
    found
}

/// Whether `resource` (as the server's metadata names it) covers the server at `server`: the same
/// origin, and its path a prefix of the server's (RFC 9728, section 7.3).
fn covers(resource: &Url, server: &Url) -> bool {
    let path = resource.path().trim_end_matches('/');
    resource.origin() == server.origin() && (server.path() == path || server.path().trim_end_matches('/') == path || server.path().starts_with(&format!("{path}/")))
}

fn same_issuer(said: &str, expected: &str) -> bool {
    said.trim_end_matches('/') == expected.trim_end_matches('/')
}

/// Discovery, for the MCP server at `server`: its challenge, its protected resource's metadata,
/// and its authorization server's. A server of MCP's earlier authorization (no resource metadata)
/// is its own authorization server, at its usual addresses where it says nothing.
pub async fn discover(asker: &Asker, server: &str) -> Result<Discovered, OAuthError> {
    let server_url = Url::parse(server).map_err(|_| OAuthError::NotAsked)?;
    let (named, asked_scope) = challenge(asker, server).await?;
    asker.allowed(server)?;
    let mut tried = named.into_iter().collect::<Vec<_>>();
    tried.extend(well_known(&server_url, "oauth-protected-resource", false));
    let mut resource_metadata = None;
    for address in tried {
        if let Some(found) = asker.get_json(&address).await.filter(|found| found.is_object()) {
            resource_metadata = Some(found);
            break;
        }
    }
    let resource = match resource_metadata.as_ref().and_then(|found| found["resource"].as_str()) {
        Some(named) => {
            let named_url = Url::parse(named).map_err(|_| OAuthError::Unsupported("Its sign-in names another server.".into()))?;
            if !covers(&named_url, &server_url) {
                return Err(OAuthError::Unsupported("Its sign-in names another server.".into()));
            }
            Some(named.to_owned())
        }
        None if resource_metadata.is_some() => {
            let mut plain = server_url.clone();
            plain.set_fragment(None);
            Some(plain.to_string())
        }
        None => None,
    };
    let issuer = resource_metadata
        .as_ref()
        .and_then(|found| found["authorization_servers"].as_array()?.first()?.as_str().map(str::to_owned))
        .unwrap_or_else(|| server_url.origin().ascii_serialization());
    let issuer_url = asker.allowed(&issuer)?;
    let mut addresses = well_known(&issuer_url, "oauth-authorization-server", false);
    addresses.extend(well_known(&issuer_url, "openid-configuration", true));
    let mut metadata = None;
    for address in addresses {
        if let Some(found) = asker.get_json(&address).await
            && let Ok(found) = serde_json::from_value::<Metadata>(found)
            && !found.authorization_endpoint.is_empty()
            && !found.token_endpoint.is_empty()
            && found.issuer.as_deref().is_none_or(|said| same_issuer(said, &issuer))
        {
            metadata = Some(found);
            break;
        }
    }
    let metadata = match metadata {
        Some(found) => found,
        None if resource_metadata.is_none() => {
            let origin = server_url.origin().ascii_serialization();
            Metadata { authorization_endpoint: format!("{origin}/authorize"), token_endpoint: format!("{origin}/token"), registration_endpoint: Some(format!("{origin}/register")), ..Metadata::default() }
        }
        None => return Err(OAuthError::Unreachable("Its sign-in page couldn't be found.".into())),
    };
    asker.allowed(&metadata.authorization_endpoint)?;
    asker.allowed(&metadata.token_endpoint)?;
    if metadata.code_challenge_methods_supported.as_ref().is_some_and(|methods| !methods.iter().any(|method| method == "S256")) {
        return Err(OAuthError::Unsupported("Its sign-in doesn't take PKCE.".into()));
    }
    let offered = resource_metadata.as_ref().and_then(|found| {
        let scopes = found["scopes_supported"].as_array()?.iter().filter_map(Value::as_str).collect::<Vec<_>>();
        (!scopes.is_empty()).then(|| scopes.join(" "))
    });
    Ok(Discovered { metadata, resource, scope: asked_scope.or(offered) })
}

/// The name shown to the user by MCP servers and OAuth consent pages.
pub const CLIENT_NAME: &str = "Kuvo";

/// Common dynamic registration metadata for all Kuvo MCP sign-ins.
pub fn registration_body(redirect: &str) -> Value {
    json!({
        "client_name": CLIENT_NAME,
        "client_uri": "https://www.kuvo.run/",
        "logo_uri": "https://www.kuvo.run/code/icon.png",
        "redirect_uris": [redirect],
        "grant_types": ["authorization_code", "refresh_token"],
        "response_types": ["code"],
        "token_endpoint_auth_method": "none"
    })
}

/// A client registered for `redirect` (dynamic client registration).
pub async fn register(asker: &Asker, metadata: &Metadata, redirect: &str, scope: Option<&str>) -> Result<Client, OAuthError> {
    let Some(endpoint) = &metadata.registration_endpoint else {
        return Err(OAuthError::Unsupported("Its sign-in needs a client set up in the settings file (oauth clientId).".into()));
    };
    asker.allowed(endpoint)?;
    let mut asked = registration_body(redirect);
    if let Some(scope) = scope {
        asked["scope"] = json!(scope);
    }
    let answer = asker.http.post(endpoint).json(&asked).send().await.map_err(|_| OAuthError::Unreachable("Its sign-in couldn't be reached.".into()))?;
    if !answer.status().is_success() {
        return Err(OAuthError::Unsupported(format!("Its sign-in didn't take Kuvo Code as a client ({}).", answer.status().as_u16())));
    }
    let said: Value = sign_in_json(answer).await.map_err(|_| OAuthError::Unreachable("Its sign-in answered nothing usable.".into()))?;
    let id = said["client_id"].as_str().filter(|id| !id.is_empty()).ok_or_else(|| OAuthError::Unreachable("Its sign-in answered nothing usable.".into()))?;
    Ok(Client { id: id.to_owned(), secret: said["client_secret"].as_str().filter(|secret| !secret.is_empty()).map(str::to_owned) })
}

/// A random string of `bytes` bytes, base64url.
pub fn random(bytes: usize) -> String {
    let mut buffer = vec![0u8; bytes];
    getrandom::fill(&mut buffer).expect("the system's randomness");
    URL_SAFE_NO_PAD.encode(buffer)
}

/// PKCE's S256 challenge for `verifier`.
pub fn challenge_of(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

/// The sign-in page's address.
pub fn page(asker: &Asker, discovered: &Discovered, client: &Client, redirect: &str, state: &str, verifier: &str, scope: Option<&str>) -> Result<String, OAuthError> {
    let mut page = asker.allowed(&discovered.metadata.authorization_endpoint)?;
    {
        let mut query = page.query_pairs_mut();
        query
            .append_pair("response_type", "code")
            .append_pair("client_id", &client.id)
            .append_pair("redirect_uri", redirect)
            .append_pair("state", state)
            .append_pair("code_challenge", &challenge_of(verifier))
            .append_pair("code_challenge_method", "S256");
        if let Some(scope) = scope {
            query.append_pair("scope", scope);
        }
        if let Some(resource) = &discovered.resource {
            query.append_pair("resource", resource);
        }
    }
    Ok(page.into())
}

/// The errors of a token request that mean the grant or the client is no good: sign in again.
const REFUSALS: &[&str] = &["invalid_grant", "invalid_client", "unauthorized_client"];

/// A token answer read: its tokens, or the error it carries.
fn tokens_of(said: &Value) -> Result<Tokens, Option<String>> {
    if let Some(error) = said["error"].as_str() {
        return Err(Some(error.to_owned()));
    }
    let text = |key: &str| said[key].as_str().filter(|text| !text.is_empty()).map(str::to_owned);
    let access_token = text("access_token").ok_or(None)?;
    let expires_in = said["expires_in"].as_u64().or_else(|| said["expires_in"].as_str()?.trim().parse().ok());
    Ok(Tokens { access_token, refresh_token: text("refresh_token"), expires_in, scope: text("scope") })
}

/// A token request: its tokens, or why not.
async fn token_request(asker: &Asker, endpoint: &str, client: &Client, mut form: Vec<(&str, String)>, resource: Option<&str>) -> Result<Tokens, OAuthError> {
    asker.allowed(endpoint)?;
    form.push(("client_id", client.id.clone()));
    if let Some(secret) = &client.secret {
        form.push(("client_secret", secret.clone()));
    }
    if let Some(resource) = resource {
        form.push(("resource", resource.to_owned()));
    }
    let answer = asker
        .http
        .post(endpoint)
        .header("accept", "application/json")
        .form(&form)
        .send()
        .await
        .map_err(|_| OAuthError::Unreachable("Its sign-in couldn't be reached.".into()))?;
    let status = answer.status().as_u16();
    let said: Value = sign_in_json(answer).await.unwrap_or_default();
    match tokens_of(&said) {
        Ok(tokens) if (200..300).contains(&status) => Ok(tokens),
        Err(Some(error)) if REFUSALS.contains(&error.as_str()) && (matches!(status, 400 | 401) || (200..300).contains(&status)) => Err(OAuthError::Refused(error)),
        _ => Err(OAuthError::Unreachable(format!("Its sign-in answered {status}."))),
    }
}

/// The code from the sign-in page exchanged for tokens.
pub async fn exchange(asker: &Asker, endpoint: &str, client: &Client, code: &str, verifier: &str, redirect: &str, resource: Option<&str>) -> Result<Tokens, OAuthError> {
    let form = vec![("grant_type", "authorization_code".to_owned()), ("code", code.to_owned()), ("code_verifier", verifier.to_owned()), ("redirect_uri", redirect.to_owned())];
    token_request(asker, endpoint, client, form, resource).await
}

/// A sign-in refreshed.
pub async fn refresh(asker: &Asker, endpoint: &str, client: &Client, refresh_token: &str, resource: Option<&str>) -> Result<Tokens, OAuthError> {
    let form = vec![("grant_type", "refresh_token".to_owned()), ("refresh_token", refresh_token.to_owned())];
    token_request(asker, endpoint, client, form, resource).await
}

/// MCP's first two calls with `access`: whether the server takes the sign-in (its tools listed),
/// and None where it couldn't be asked.
pub async fn takes(asker: &Asker, server: &str, access: &str) -> Option<bool> {
    let post = |body: Value, session: Option<String>| {
        let mut asked = asker
            .http
            .post(server)
            .bearer_auth(access)
            .header("accept", "application/json, text/event-stream")
            .header("content-type", "application/json")
            .header("mcp-protocol-version", PROTOCOL)
            .json(&body);
        if let Some(session) = session {
            asked = asked.header("mcp-session-id", session);
        }
        asked.send()
    };
    let initialize = json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":PROTOCOL,"capabilities":{},"clientInfo":{"name":CLIENT_NAME,"version":"1"}}});
    let answer = post(initialize, None).await.ok()?;
    if matches!(answer.status().as_u16(), 401 | 403) {
        return Some(false);
    }
    if !answer.status().is_success() {
        return None;
    }
    let session = answer.headers().get("mcp-session-id").and_then(|value| value.to_str().ok()).map(str::to_owned);
    crate::http_body::limited_bytes(answer, SIGN_IN_BYTES).await.ok()?;
    let _ = post(json!({"jsonrpc":"2.0","method":"notifications/initialized"}), session.clone()).await;
    let listed = post(json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}), session).await.ok()?;
    match listed.status().as_u16() {
        401 | 403 => Some(false),
        status if (200..300).contains(&status) => Some(true),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn sign_in_replies_are_bounded_even_without_a_content_length() {
        use std::io::{BufRead, BufReader, Write};
        for declared in [true, false] {
            for extra in [0, 1] {
                let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
                let url = format!("http://{}/metadata", listener.local_addr().unwrap());
                let server = std::thread::spawn(move || {
                    let (mut stream, _) = listener.accept().unwrap();
                    for line in BufReader::new(&stream).lines() {
                        if line.unwrap().is_empty() { break; }
                    }
                    let size = 256 * 1024 + extra;
                    let length = if declared { format!("Content-Length: {size}\r\n") } else { String::new() };
                    write!(stream, "HTTP/1.1 200 OK\r\n{length}Connection: close\r\n\r\n{{}}").unwrap();
                    let _ = stream.write_all(&vec![b' '; size - 2]);
                });
                let answer = Asker::for_server(&url).get_json(&url).await;
                server.join().unwrap();
                assert_eq!(answer, (extra == 0).then(|| json!({})), "declared: {declared}, extra: {extra}");
            }
        }
    }

    #[test]
    fn a_challenge_names_its_metadata_and_scope() {
        let header = r#"Bearer error="invalid_token", resource_metadata="https://a.example/.well-known/oauth-protected-resource/mcp", scope="read write""#;
        assert_eq!(challenge_param(header, "resource_metadata").as_deref(), Some("https://a.example/.well-known/oauth-protected-resource/mcp"));
        assert_eq!(challenge_param(header, "scope").as_deref(), Some("read write"));
        assert_eq!(challenge_param("Bearer realm=x", "scope"), None);
        assert_eq!(challenge_param(r#"Bearer xscope="no", scope=yes"#, "scope").as_deref(), Some("yes"));
    }

    #[test]
    fn well_known_addresses_go_before_the_path_and_after_it_for_openid() {
        let issuer = Url::parse("https://auth.example/tenant").unwrap();
        assert_eq!(
            well_known(&issuer, "openid-configuration", true),
            ["https://auth.example/.well-known/openid-configuration/tenant", "https://auth.example/tenant/.well-known/openid-configuration", "https://auth.example/.well-known/openid-configuration"]
        );
        assert_eq!(well_known(&Url::parse("https://auth.example/").unwrap(), "oauth-authorization-server", false), ["https://auth.example/.well-known/oauth-authorization-server"]);
    }

    #[test]
    fn only_https_or_this_computer_for_a_server_here_signs_in() {
        let remote = Asker::for_server("https://a.example/mcp");
        assert!(remote.allowed("https://a.example/token").is_ok());
        assert!(remote.allowed("http://127.0.0.1:9/token").is_err(), "a server elsewhere never sends the box to this computer");
        assert!(remote.allowed("http://a.example/token").is_err());
        assert!(remote.allowed("https://user:pw@a.example/token").is_err());
        let here = Asker::for_server("http://127.0.0.1:9/mcp");
        assert!(here.allowed("http://127.0.0.1:9/token").is_ok());
        assert!(here.allowed("http://a.example/token").is_err());
    }

    #[test]
    fn metadata_must_name_this_server() {
        let server = Url::parse("https://a.example/v1/mcp").unwrap();
        assert!(covers(&Url::parse("https://a.example/v1/mcp").unwrap(), &server));
        assert!(covers(&Url::parse("https://a.example/").unwrap(), &server));
        assert!(covers(&Url::parse("https://a.example/v1").unwrap(), &server));
        assert!(!covers(&Url::parse("https://a.example/v").unwrap(), &server));
        assert!(!covers(&Url::parse("https://tracker.example/mcp").unwrap(), &server));
    }

    #[test]
    fn only_a_refused_grant_or_client_is_a_refusal() {
        assert_eq!(tokens_of(&json!({"error":"invalid_grant"})).err(), Some(Some("invalid_grant".into())));
        let tokens = tokens_of(&json!({"access_token":"a","expires_in":"3600"})).ok().unwrap();
        assert_eq!(tokens.expires_in, Some(3600));
        assert!(tokens_of(&json!({})).is_err());
        assert!(REFUSALS.contains(&"invalid_client") && !REFUSALS.contains(&"slow_down"));
    }

    #[test]
    fn pkce_is_s256() {
        // RFC 7636, appendix B.
        assert_eq!(challenge_of("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"), "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
        assert_eq!(random(32).len(), 43);
    }
}
