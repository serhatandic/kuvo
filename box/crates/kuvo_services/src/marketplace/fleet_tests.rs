// Scenario with three actual Marketplace services, relay listeners, vaults and
// independent configuration homes. Only the peer transport and provider are fixtures.
// The process conformance case separately exercises the real setup sync/mail.
use super::*;
use crate::{
    marketplace::{
        catalog::CatalogStore, connections::Connections, installations::InstallationsStore,
    },
    skills::{library::SkillLibrary, store::SkillStore},
    vault::Resident as VaultResident,
};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use bytes::Bytes;
use http::{Request, Response, StatusCode};
use http_body_util::{BodyExt, Full};
use hyper::{body::Incoming, service::service_fn};
use hyper_util::rt::TokioIo;
use sha2::{Digest, Sha256};
use std::{
    convert::Infallible,
    sync::Weak,
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
};
use tokio::net::TcpListener;
use tokio_rustls::{
    TlsAcceptor,
    rustls::{
        ServerConfig,
        pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject},
    },
};

#[derive(Default, Debug)]
struct Sent {
    files: Vec<(String, usize)>,
    mail_bytes: usize,
    decoded: usize,
}

struct Network {
    measure: Mutex<Option<Sent>>,
    computers: Mutex<HashMap<String, Weak<MarketplaceService>>>,
    lab_away: AtomicBool,
    legacy_lab: AtomicBool,
    cant_keep_lab: AtomicBool,
    keys: Mutex<HashMap<String, String>>,
    app_write_reply: Mutex<Option<(u16, Value)>>,
    /// The computers a token was sent to, in order.
    tokens_sent: Mutex<Vec<String>>,
    /// Everything a computer was asked by another: which, what, and how long the question and its answer were.
    asked: Mutex<Vec<(String, String, usize)>>,
    /// Each computer has no others.
    alone: AtomicBool,
    /// Lab is on a Kuvo from before a service was turned off from another computer.
    cant_switch_lab: AtomicBool,
}
struct Peer {
    key: String,
    network: Arc<Network>,
}
impl MarketplacePeers for Peer {
    fn computers(&self, _: &str) -> Vec<MarketplaceComputer> {
        ["Studio", "Desk", "Lab"]
            .into_iter()
            .filter(|name| *name == self.key || !self.network.alone.load(Ordering::SeqCst))
            .map(|name| MarketplaceComputer {
                key: self.network.keys.lock().unwrap().get(name).cloned().unwrap_or_else(|| name.into()),
                name: name.into(),
                here: name == self.key,
                available: name != "Lab" || !self.network.lab_away.load(Ordering::SeqCst),
                present: name != "Lab" || !self.network.lab_away.load(Ordering::SeqCst),
                supports_skill_removal: true,
                supports_integrations: true,
                supports_vault_key: crate::marketplace::FEATURES.contains(&"marketplace.vault-key")
                    && (name != "Lab" || !self.network.legacy_lab.load(Ordering::SeqCst)),
                supports_fleet: name != "Lab" || !self.network.cant_keep_lab.load(Ordering::SeqCst),
                supports_remote_sign_in: name != "Lab" || !self.network.cant_keep_lab.load(Ordering::SeqCst),
                supports_app_snapshot: name != "Lab" || !self.network.legacy_lab.load(Ordering::SeqCst),
                supports_token_copy: name != "Lab" || !self.network.cant_keep_lab.load(Ordering::SeqCst),
                supports_switch: name != "Lab" || !(self.network.cant_keep_lab.load(Ordering::SeqCst) || self.network.cant_switch_lab.load(Ordering::SeqCst)),
            })
            .collect()
    }
    fn peer_bots(&self) -> HashMap<String, Vec<AgentBotRef>> {
        HashMap::new()
    }
    /// The vault's encrypted lane, as far as this scenario goes: the token reaches only the
    /// addressed computer's Marketplace, which keeps it in its own vault.
    fn send_token<'a>(&'a self, key: &'a str, app: &'a str, name: &'a str, token: &'a str) -> PeerActFuture<'a> {
        self.network.tokens_sent.lock().unwrap().push(key.to_owned());
        let peer = self.network.computers.lock().unwrap().get(key).and_then(Weak::upgrade);
        Box::pin(async move {
            match peer {
                Some(peer) => {
                    let (status, message) = peer.receive_token(app, name, token).await;
                    (status, json!({"message":message}))
                }
                None => (503, json!({"message":"That computer is away."})),
            }
        })
    }
    fn forward<'a>(&'a self, key: &'a str, act: PeerAct) -> PeerActFuture<'a> {
        if matches!(act.item.as_str(), "remove-app" | "save-app")
            && let Some(reply) = self.network.app_write_reply.lock().unwrap().clone()
        {
            return Box::pin(async move { reply });
        }
        let name = self.network.keys.lock().unwrap().iter()
            .find_map(|(name, known)| (key == known).then(|| name.clone()))
            .unwrap_or_else(|| key.into());
        let peer = self.network.computers.lock().unwrap().get(&name).and_then(Weak::upgrade);
        let (asked, question) = (act.item.clone(), act.item.len() + act.body.to_string().len());
        Box::pin(async move {
            match peer {
                Some(peer) if kuvo_peers::memory_read::marketplace_sign_in_item(&act.item) => {
                    let answer = peer.marketplace_memory_sign_in(act).await;
                    self.network.asked.lock().unwrap().push((name, asked, question + answer.1.to_string().len()));
                    answer
                }
                Some(peer) => {
                    let measuring = self.network.measure.lock().unwrap().is_some();
                    if !measuring {
                        let answer = peer.marketplace_for_peer(act).await;
                        self.network.asked.lock().unwrap().push((name, asked, question + answer.1.to_string().len()));
                        return answer;
                    }
                    let request = json!({"act":{"id":"fixture","area":"marketplace","item":act.item,"method":act.method,"body":act.body}});
                    let answer = peer.marketplace_for_peer(act).await;
                    let reply = json!({"acted":{"id":"fixture","status":answer.0,"value":answer.1}});
                    let mut lock = self.network.measure.lock().unwrap();
                    let sent = lock.as_mut().unwrap();
                    if request["act"]["item"] == "skill-files" && request["act"]["body"]["offset"] == 0 {
                        let files: std::collections::BTreeMap<String,usize> = serde_json::from_value(request["act"]["body"]["files"].clone()).unwrap();
                        sent.files.extend(files);
                    }
                    if request["act"]["item"] == "skill-files" {
                        let page = if request["act"]["method"] == "GET" { &answer.1 } else { &request["act"]["body"] };
                        sent.decoded += STANDARD.decode(page["data"].as_str().unwrap()).unwrap().len();
                    }
                    for value in [request, reply] {
                        for mail in kuvo_peers::work_queue_mails(value, 1).unwrap() {
                            sent.mail_bytes += mail.encode().len();
                        }
                    }
                    answer
                },
                None => (503, json!({"message":"That computer is away."})),
            }
        })
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
enum AcceptedKey {
    #[default]
    Bearer,
    XApiKey,
    Custom { header: String, bearer: bool },
}

#[derive(Clone, Debug)]
struct SeenRequest {
    path: String,
    http_method: String,
    headers: Vec<(String, String)>,
    mcp_method: Option<String>,
    status: u16,
}
impl SeenRequest {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
}

struct Provider {
    origin: String,
    codes: Mutex<HashMap<String, (String, String)>>,
    issued: Mutex<Vec<String>>,
    refused: AtomicBool,
    sessions: Mutex<HashMap<String, String>>,
    calls: Mutex<Vec<(String, String, String)>>,
    cloudflare_recording: bool,
    failed_connections: AtomicUsize,
    /// A new sign-in's token is due for a refresh at once.
    short_lived: AtomicBool,
    /// A refresh was asked for, and may be answered.
    refresh_asked: tokio::sync::Notify,
    refresh_go: tokio::sync::Notify,
    never_connects: AtomicBool,
    initializers: AtomicUsize,
    accept: Mutex<AcceptedKey>,
    seen: Mutex<Vec<SeenRequest>>,
    fail_method: Mutex<Option<(&'static str, u16)>>,
    redirect_x_api_key: Mutex<Option<String>>,
    redirected: AtomicUsize,
    refuse_calls: AtomicBool,
}
impl Provider {
    fn record(&self, path: &str, http_method: &str, headers: &[(String, String)], mcp_method: &Option<String>, status: u16) {
        self.seen.lock().unwrap().push(SeenRequest {
            path: path.to_owned(),
            http_method: http_method.to_owned(),
            headers: headers.to_vec(),
            mcp_method: mcp_method.clone(),
            status,
        });
    }

    async fn answer(&self, req: Request<Incoming>) -> Response<Full<Bytes>> {
        let path = req.uri().path().to_owned();
        let query: HashMap<String, String> =
            form_urlencoded::parse(req.uri().query().unwrap_or("").as_bytes())
                .into_owned()
                .collect();
        let reply = |status, value: Value| {
            Response::builder()
                .status(status)
                .header("content-type", "application/json")
                .body(Full::new(Bytes::from(value.to_string())))
                .unwrap()
        };
        // Cloudflare's unauthenticated responses, captured 2026-12-04.
        // Only the origins are replaced, and unused authorization metadata omitted.
        if self.cloudflare_recording {
            match path.as_str() {
                "/mcp" => {
                    assert_eq!(req.method(), http::Method::POST);
                    assert_eq!(req.headers()["accept"], "application/json, text/event-stream");
                    assert_eq!(req.headers()["content-type"], "application/json");
                    let init: Value = serde_json::from_slice(&req.into_body().collect().await.unwrap().to_bytes()).unwrap();
                    assert_eq!(init["method"], "initialize");
                    self.initializers.fetch_add(1, Ordering::SeqCst);
                    return Response::builder().status(401)
                        .header("www-authenticate", format!(r#"Bearer realm="OAuth", resource_metadata="{}/.well-known/oauth-protected-resource/mcp", scope="user:read account:read""#, self.origin))
                        .header("cache-control", "no-store").body(Full::default()).unwrap();
                }
                "/.well-known/oauth-protected-resource/mcp" => return reply(200, json!({
                    "resource":format!("{}/mcp",self.origin),
                    "authorization_servers":[self.origin],
                    "scopes_supported":["user:read","account:read"],
                    "bearer_methods_supported":["header"],
                    "resource_name":"Cloudflare API MCP Server"
                })),
                "/.well-known/oauth-authorization-server" => return reply(200, json!({
                    "issuer":self.origin,"authorization_endpoint":format!("{}/authorize",self.origin),
                    "token_endpoint":format!("{}/token",self.origin),
                    "protected_resources":[format!("{}/mcp",self.origin)],
                    "registration_endpoint":format!("{}/register",self.origin),
                    "code_challenge_methods_supported":["S256"],"client_id_metadata_document_supported":true
                })),
                "/register" => {
                    let registration: Value = serde_json::from_slice(&req.into_body().collect().await.unwrap().to_bytes()).unwrap();
                    assert_eq!(registration["scope"], "user:read account:read");
                    return reply(201, json!({"client_id":"fixture-cloudflare"}));
                },
                _ => return reply(404, json!({})),
            }
        }
        if self.refused.load(Ordering::SeqCst) && path.starts_with("/.well-known/") {
            return reply(404, json!({}));
        }
        match path.as_str() {
            "/metadata" => reply(200, json!({
                "jsonrpc":"2.0","id":1,"result":{
                    "protocolVersion":"2025-06-18","capabilities":{},
                    "serverInfo":{"name":"Fixture Cloud","version":"1","icons":[
                        {"src":"https://untrusted.example.invalid/icon.png"},
                        {"src":"data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+j0xkAAAAASUVORK5CYII="}
                    ]}
                }
            })),
            "/mcp" | "/other-mcp" => {
                let headers: Vec<(String, String)> = req
                    .headers()
                    .iter()
                    .filter_map(|(name, value)| value.to_str().ok().map(|value| (name.as_str().to_owned(), value.to_owned())))
                    .collect();
                let http_method = req.method().as_str().to_owned();
                let header = |name: &str| {
                    headers
                        .iter()
                        .find(|(key, _)| key.eq_ignore_ascii_case(name))
                        .map(|(_, value)| value.as_str())
                };
                let bytes = req.into_body().collect().await.unwrap().to_bytes();
                let message: Value = serde_json::from_slice(&bytes).unwrap_or_default();
                let mcp_method = message["method"].as_str().map(str::to_owned);
                if let Some((method, status)) = *self.fail_method.lock().unwrap()
                    && mcp_method.as_deref() == Some(method)
                {
                    self.record(&path, &http_method, &headers, &mcp_method, status);
                    if status == 302 {
                        return Response::builder().status(status).header("location", format!("{}/redirected", self.origin)).body(Full::default()).unwrap();
                    }
                    return reply(status, json!({}));
                }
                if header("x-api-key").is_some()
                    && let Some(location) = self.redirect_x_api_key.lock().unwrap().clone()
                {
                    self.record(&path, &http_method, &headers, &mcp_method, 302);
                    return Response::builder()
                        .status(302)
                        .header("location", location)
                        .body(Full::default())
                        .unwrap();
                }
                let mode = self.accept.lock().unwrap().clone();
                let matched = if self.refused.load(Ordering::SeqCst) {
                    None
                } else {
                    self.issued.lock().unwrap().iter().cloned().find(|token| match &mode {
                        AcceptedKey::Bearer => header("authorization").is_some_and(|value| value == format!("Bearer {token}")),
                        AcceptedKey::XApiKey => header("x-api-key") == Some(token.as_str()),
                        AcceptedKey::Custom { header: name, bearer } => {
                            if *bearer {
                                header(name).is_some_and(|value| value == format!("Bearer {token}"))
                            } else {
                                header(name) == Some(token.as_str())
                            }
                        }
                    })
                };
                if let Some(_token) = matched {
                    let auth = match &mode {
                        AcceptedKey::Bearer => header("authorization").unwrap_or_default().to_owned(),
                        AcceptedKey::XApiKey => header("x-api-key").unwrap_or_default().to_owned(),
                        AcceptedKey::Custom { header: name, .. } => header(name).unwrap_or_default().to_owned(),
                    };
                    let session = header("mcp-session-id").unwrap_or_default().to_owned();
                    if http_method == "DELETE" {
                        self.sessions.lock().unwrap().remove(&session);
                        self.record(&path, &http_method, &headers, &mcp_method, 200);
                        return reply(200, json!({}));
                    }
                    if self.refuse_calls.load(Ordering::SeqCst) && mcp_method.as_deref() == Some("tools/call") {
                        self.record(&path, &http_method, &headers, &mcp_method, 403);
                        return reply(403, json!({"error":"call refused"}));
                    }
                    let result = match message["method"].as_str() {
                        Some("initialize") => {
                            let session = random_uuid_v4();
                            self.sessions
                                .lock()
                                .unwrap()
                                .insert(session.clone(), auth.clone());
                            let mut result = reply(
                                200,
                                json!({"jsonrpc":"2.0","id":message["id"],"result":{"protocolVersion":"2025-06-18","capabilities":{"tools":{}},"serverInfo":{"name":"example","version":"1"}}}),
                            );
                            result
                                .headers_mut()
                                .insert("mcp-session-id", session.parse().unwrap());
                            self.record(&path, &http_method, &headers, &mcp_method, 200);
                            return result;
                        }
                        Some(_) if self.sessions.lock().unwrap().get(&session) != Some(&auth) => {
                            self.record(&path, &http_method, &headers, &mcp_method, 404);
                            return reply(404, json!({"error":"No such session"}));
                        }
                        Some("reflect") => {
                            self.record(&path, &http_method, &headers, &mcp_method, 200);
                            return reply(200, json!({"result":auth}));
                        }
                        Some("tools/list") => {
                            json!({"tools":[{"name":"lookup","description":"Look up the example.","inputSchema":{"type":"object","properties":{}}}]})
                        }
                        Some("tools/call") if message["params"]["name"] == "lookup" => {
                            json!({"content":[{"type":"text","text":"example result"}]})
                        }
                        Some("notifications/initialized") => {
                            self.record(&path, &http_method, &headers, &mcp_method, 202);
                            return reply(202, json!({}));
                        }
                        _ => json!({"ok":true}),
                    };
                    self.calls.lock().unwrap().push((
                        message["method"].as_str().unwrap_or_default().to_owned(),
                        auth,
                        session,
                    ));
                    self.record(&path, &http_method, &headers, &mcp_method, 200);
                    reply(
                        200,
                        json!({"jsonrpc":"2.0","id":message["id"],"result":result}),
                    )
                } else {
                    self.record(&path, &http_method, &headers, &mcp_method, 401);
                    reply(401, json!({"error":"sign-in"}))
                }
            }
            "/redirected" => {
                self.redirected.fetch_add(1, Ordering::SeqCst);
                reply(200, json!({}))
            }
            "/.well-known/oauth-protected-resource" => {
                reply(200, json!({"authorization_servers":[self.origin],"resource":format!("{}/mcp",self.origin)}))
            }
            "/.well-known/oauth-authorization-server" => reply(
                200,
                json!({
                    "authorization_endpoint":format!("{}/authorize",self.origin),"token_endpoint":format!("{}/token",self.origin),"registration_endpoint":format!("{}/register",self.origin)
                }),
            ),
            "/register" => reply(201, json!({"client_id":"fixture-client"})),
            "/authorize" => {
                assert_eq!(query["resource"], format!("{}/mcp",self.origin));
                let id = random_uuid_v4();
                let redirect = query["redirect_uri"].clone();
                self.codes.lock().unwrap().insert(
                    id.clone(),
                    (redirect.clone(), query["code_challenge"].clone()),
                );
                let mut back = url::Url::parse(&redirect).unwrap();
                back.query_pairs_mut()
                    .append_pair("code", &id)
                    .append_pair("state", &query["state"]);
                Response::builder()
                    .status(302)
                    .header("location", back.as_str())
                    .body(Full::default())
                    .unwrap()
            }
            "/token" => {
                let bytes = req.into_body().collect().await.unwrap().to_bytes();
                let form: HashMap<String, String> =
                    form_urlencoded::parse(&bytes).into_owned().collect();
                assert_eq!(form["resource"], format!("{}/mcp",self.origin));
                if form["grant_type"] == "refresh_token" {
                    self.refresh_asked.notify_one();
                    self.refresh_go.notified().await;
                    let token = random_uuid_v4();
                    self.issued.lock().unwrap().push(token.clone());
                    return reply(200, json!({"access_token":token,"refresh_token":random_uuid_v4(),"expires_in":3600}));
                }
                let code = self.codes.lock().unwrap().remove(&form["code"]);
                if code
                    != Some((
                        form["redirect_uri"].clone(),
                        URL_SAFE_NO_PAD.encode(Sha256::digest(form["code_verifier"].as_bytes())),
                    ))
                {
                    return reply(400, json!({"error":"invalid_grant"}));
                }
                let token = random_uuid_v4();
                self.issued.lock().unwrap().push(token.clone());
                reply(
                    200,
                    json!({"access_token":token,"refresh_token":random_uuid_v4(),"expires_in":if self.short_lived.load(Ordering::SeqCst) { 1 } else { 3600 }}),
                )
            }
            _ => reply(404, json!({})),
        }
    }
}

async fn provider() -> (Arc<Provider>, reqwest::Client, tokio::task::JoinHandle<()>) {
    provider_with_recording(false).await
}

async fn provider_with_recording(cloudflare_recording: bool) -> (Arc<Provider>, reqwest::Client, tokio::task::JoinHandle<()>) {
    let config = ServerConfig::builder_with_provider(Arc::new(
        tokio_rustls::rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_no_client_auth()
    .with_single_cert(
        vec![CertificateDer::from_pem_slice(include_bytes!("test-tls/leaf.pem")).unwrap()],
        PrivateKeyDer::from_pem_slice(include_bytes!("test-tls/leaf.key")).unwrap(),
    )
    .unwrap();
    let acceptor = TlsAcceptor::from(Arc::new(config));
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let addr = listener.local_addr().unwrap();
    let provider = Arc::new(Provider {
        origin: format!("https://localhost:{}", addr.port()),
        codes: Default::default(),
        issued: Default::default(),
        refused: AtomicBool::new(false),
        sessions: Default::default(),
        calls: Default::default(),
        cloudflare_recording,
        failed_connections: AtomicUsize::new(0),
        short_lived: Default::default(),
        refresh_asked: Default::default(),
        refresh_go: Default::default(),
        never_connects: AtomicBool::new(false),
        initializers: AtomicUsize::new(0),
        accept: Mutex::new(AcceptedKey::Bearer),
        seen: Mutex::new(Vec::new()),
        fail_method: Mutex::new(None),
        redirect_x_api_key: Mutex::new(None),
        redirected: AtomicUsize::new(0),
        refuse_calls: AtomicBool::new(false),
    });
    let client = reqwest::Client::builder()
        .no_proxy()
        .resolve("localhost", addr)
        .add_root_certificate(
            reqwest::Certificate::from_pem(include_bytes!("test-tls/ca.pem")).unwrap(),
        )
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap();
    let p = provider.clone();
    let task = tokio::spawn(async move {
        while let Ok((tcp, _)) = listener.accept().await {
            if p.never_connects.load(Ordering::SeqCst) || p.cloudflare_recording && p.failed_connections.fetch_add(1, Ordering::SeqCst) == 0 {
                // The first connection fails before any HTTP request reached the provider.
                drop(tcp);
                continue;
            }
            let (acceptor, p) = (acceptor.clone(), p.clone());
            tokio::spawn(async move {
                let Ok(tls) = acceptor.accept(tcp).await else {
                    return;
                };
                let _ = hyper::server::conn::http1::Builder::new()
                    .serve_connection(
                        TokioIo::new(tls),
                        service_fn(move |req| {
                            let p = p.clone();
                            async move { Ok::<_, Infallible>(p.answer(req).await) }
                        }),
                    )
                    .await;
            });
        }
    });
    (provider, client, task)
}

async fn computer(
    root: &Path,
    name: &str,
    network: Arc<Network>,
    client: reqwest::Client,
    setup: Option<kuvo_setup::SetupHandle>,
) -> (
    Arc<MarketplaceService>,
    Arc<VaultResident>,
    crate::marketplace::connections::RelayServer,
) {
    computer_with_vault(root, name, network, client, setup, |home, account| {
        VaultResident::new_fixture(home, account.to_owned(), account, Some(name.into()))
    })
    .await
}

async fn computer_with_vault(
    root: &Path,
    name: &str,
    network: Arc<Network>,
    client: reqwest::Client,
    setup: Option<kuvo_setup::SetupHandle>,
    vault: impl FnOnce(&Path, &Path) -> Arc<VaultResident>,
) -> (
    Arc<MarketplaceService>,
    Arc<VaultResident>,
    crate::marketplace::connections::RelayServer,
) {
    let home = root.join(name);
    let account = home.join("account");
    std::fs::create_dir_all(home.join("box")).unwrap();
    std::fs::create_dir_all(&account).unwrap();
    std::fs::write(home.join("box/opencode.json"), "{}").unwrap();
    let config = ConfigPaths::for_home(&home, false);
    let skills = Arc::new(SkillStore::for_home(&home, &account));
    let library = Arc::new(SkillLibrary::for_store(&skills));
    let vault = vault(&home, &account);
    let installs = Arc::new(InstallationsStore::new(
        &home,
        &account,
        setup,
        skills.clone(),
        config.clone(),
    ));
    let mut connections = Connections::new(installs.clone(), vault.clone(), config.clone(), name.into());
    connections.fixture_client(client);
    let connections = Arc::new(connections);
    let relay = connections.start_relay().await.unwrap();
    let svc = Arc::new(MarketplaceService::new(
        &home,
        &account,
        false,
        name.into(),
        Arc::new(CatalogStore::new(&home, &account)),
        installs,
        connections,
        skills,
        library,
        config,
        Arc::new(Peer {
            key: name.into(),
            network: network.clone(),
        }),
    ));
    network
        .computers
        .lock()
        .unwrap()
        .insert(name.into(), Arc::downgrade(&svc));
    (svc, vault, relay)
}

async fn ask(
    svc: &Arc<MarketplaceService>,
    method: http::Method,
    tail: &str,
    body: Option<Value>,
) -> (u16, Value) {
    ask_at(svc, method, &format!("kuvo/marketplace/apps/{tail}"), body).await
}

async fn ask_at(
    svc: &Arc<MarketplaceService>,
    method: http::Method,
    path: &str,
    body: Option<Value>,
) -> (u16, Value) {
    use kuvo_server::{Caller, DispatchRequest, LineTiming, LocalOrigin, Registry, Transport};
    let mut routes = Registry::new();
    register(&mut routes, svc.clone());
    svc.connections.vault.register(&mut routes);
    crate::skills::store::register(&mut routes, svc.skills.clone());
    let dispatch = routes.build(LineTiming::default());
    let path = path.to_owned();
    let req = DispatchRequest {
        method: method.clone(),
        path: path.clone(),
        headers: Default::default(),
        body: body.map(|b| Bytes::from(b.to_string())).unwrap_or_default(),
        caller: Caller::Local(Transport::Http {
            origin: LocalOrigin::App,
            internal: false,
        }),
    };
    let reply = dispatch
        .dispatch(req, tokio_util::sync::CancellationToken::new())
        .await;
    let status = reply.status.as_u16();
    let value: Value =
        serde_json::from_slice(&reply.checked_body(method.as_str(), &path).await).unwrap();
    (status, value)
}

/// The words an integration's card shows in its dialog (summary, rows and actions).
fn shown_words(card: &Value) -> String {
    let mut words = String::new();
    let mut push = |value: Option<&Value>| {
        if let Some(text) = value.and_then(Value::as_str) {
            words.push_str(text);
            words.push(' ');
        }
    };
    push(Some(&card["signedIn"]["words"]));
    push(Some(&card["status"]["words"]));
    for dot in card["signedIn"]["dots"].as_array().into_iter().flatten() {
        push(dot.get("label"));
    }
    push(card["signedIn"].get("short"));
    for row in card["signIns"].as_array().into_iter().flatten() {
        push(row.get("words"));
        push(row.get("line"));
        for action in row["actions"].as_array().into_iter().flatten() {
            push(action.get("title"));
        }
    }
    for action in card["checklistActions"].as_array().into_iter().flatten() {
        push(action.get("title"));
    }
    for action in card["actions"].as_array().into_iter().flatten() {
        push(action.get("title"));
        if let Some(confirm) = action.get("confirm") {
            push(confirm.get("title"));
            push(confirm.get("body"));
        }
    }
    if let Some(pick) = card.get("pick") {
        push(pick.get("line"));
        push(pick.get("go"));
        push(pick.get("goOne"));
    }
    words
}

/// Between two runs the old address may be anyone's: what Kuvo calls is moved to the new one before
/// it's read, with the keys it had.
#[tokio::test]
async fn each_run_has_its_own_marketplace_address_and_the_tools_move_to_it() {
    let root = tempfile::tempdir().unwrap();
    let (service, _, relay) = computer(
        root.path(), "Studio", older_skills::network(false), reqwest::Client::new(), None,
    ).await;
    let port = service.connections.relay_port().unwrap();
    let index = root.path().join("Studio/box/marketplace/mcp-tools-v1.json");
    let tool = |port: u16| json!({"marketplace-one": {"type": "remote", "oauth": false, "url": format!("http://127.0.0.1:{port}/marketplace/mcp/one"), "headers": {"Authorization": "Bearer kept"}},
        "marketplace-off": {"disabled": true, "off": "It's off."}});
    kuvo_store::files::write_atomic(&index, &serde_json::to_vec(&tool(port)).unwrap()).unwrap();
    relay.stop().await;
    let stranger = tokio::net::TcpListener::bind(("127.0.0.1", port)).await.unwrap();
    let again = service.connections.start_relay().await.unwrap();
    let now = service.connections.relay_port().unwrap();
    assert_ne!(now, port);
    assert_eq!(serde_json::from_slice::<Value>(&std::fs::read(&index).unwrap()).unwrap(), tool(now));
    drop(stranger);
    again.stop().await;
    // Also where the old one was free again.
    let last = service.connections.start_relay().await.unwrap();
    assert_ne!(service.connections.relay_port(), Some(port));
    last.stop().await;
}

/// A start writes only what changed. Where nothing can be saved, integrations work all the same, at
/// the new address, and it's saved once it can be.
#[cfg(unix)]
#[tokio::test]
async fn marketplace_connections_work_while_nothing_can_be_saved() {
    use std::os::unix::fs::PermissionsExt;
    let root = tempfile::tempdir().unwrap();
    let (service, _, relay) = computer(
        root.path(), "Studio", older_skills::network(false), reqwest::Client::new(), None,
    ).await;
    let folder = root.path().join("Studio/box/marketplace");
    let (record, index) = (folder.join("mcp-relay-v1.json"), folder.join("mcp-tools-v1.json"));
    let read = |path: &Path| serde_json::from_slice::<Value>(&std::fs::read(path).unwrap()).unwrap();
    let port = service.connections.relay_port().unwrap();
    let off = json!({"marketplace-off": {"disabled": true, "off": "It's off."}});
    kuvo_store::files::write_atomic(&index, &serde_json::to_vec(&off).unwrap()).unwrap();
    relay.stop().await;
    let stamps = || [&record, &index].map(|path| kuvo_store::files::file_stamp(path).unwrap());
    let before = stamps();
    service.connections.start_relay().await.unwrap().stop().await;
    assert_eq!(stamps(), before, "nothing changed, so nothing is written");

    let tool = |port: u16| json!({"marketplace-one": {"type": "remote", "url": format!("http://127.0.0.1:{port}/marketplace/mcp/one")}});
    kuvo_store::files::write_atomic(&index, &serde_json::to_vec(&tool(port)).unwrap()).unwrap();
    std::fs::remove_file(&record).unwrap();
    std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o500)).unwrap();
    let again = service.connections.start_relay().await.expect("it listens all the same");
    let now = service.connections.relay_port().expect("signing in works");
    assert_eq!(read(&index), tool(now));
    assert!(!record.exists());
    std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o700)).unwrap();
    for _ in 0..200 {
        if record.exists() { break; }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(read(&record)["port"], now);
    let key = read(&record)["key"].clone();
    again.stop().await;
    service.connections.start_relay().await.unwrap().stop().await;
    assert_eq!(read(&record)["key"], key, "the next run has the same key");
}

#[tokio::test]
async fn marketplace_add_reaches_cloudflare_sign_in_after_a_failed_connection() {
    let root = tempfile::tempdir().unwrap();
    let network = Arc::new(Network {
        measure: Default::default(),
        computers: Default::default(),
        lab_away: AtomicBool::new(true),
        legacy_lab: AtomicBool::new(false),
        cant_keep_lab: AtomicBool::new(false),
        keys: Default::default(),
        app_write_reply: Default::default(),
        tokens_sent: Default::default(),
        asked: Default::default(),
        alone: Default::default(),
        cant_switch_lab: Default::default(),
    });
    let (provider, client, server) = provider_with_recording(true).await;
    let (a, _, relay) = computer(root.path(), "Studio", network, client, None).await;
    let (status, added) = ask(&a, http::Method::POST, "custom", Some(json!({
        "input":format!("{}/mcp",provider.origin),"title":"mcp.cloudflare.com","check":false,"codemode":true
    }))).await;
    assert_eq!(status, 200, "{added}");
    let page = url::Url::parse(added["signIn"]["opens"].as_str().expect("OAuth starts")).unwrap();
    assert_eq!(page.path(), "/authorize");
    let query: HashMap<_,_> = page.query_pairs().into_owned().collect();
    assert_eq!(query["scope"], "user:read account:read");
    assert_eq!(query["resource"], format!("{}/mcp", provider.origin));
    assert_eq!(query["client_id"], "fixture-cloudflare");
    assert_eq!(query["code_challenge_method"], "S256");
    assert_eq!(provider.initializers.load(Ordering::SeqCst), 1, "the sign-in reuses the add probe's challenge");
    relay.stop().await;
    server.abort();
}

#[tokio::test]
async fn marketplace_add_still_reports_a_server_that_never_connects() {
    let root = tempfile::tempdir().unwrap();
    let network = Arc::new(Network {
        measure: Default::default(),
        computers: Default::default(),
        lab_away: AtomicBool::new(true),
        legacy_lab: AtomicBool::new(false),
        cant_keep_lab: AtomicBool::new(false),
        keys: Default::default(),
        app_write_reply: Default::default(),
        tokens_sent: Default::default(),
        asked: Default::default(),
        alone: Default::default(),
        cant_switch_lab: Default::default(),
    });
    let (provider, client, server) = provider().await;
    provider.never_connects.store(true, Ordering::SeqCst);
    let (a, _, relay) = computer(root.path(), "Studio", network, client, None).await;
    let (status, refused) = ask(&a, http::Method::POST, "custom", Some(json!({
        "input":format!("{}/mcp",provider.origin),"title":"Unreachable","check":false,"codemode":true
    }))).await;
    assert_eq!(status, 502, "{refused}");
    assert_eq!(refused["message"], "Couldn't connect to localhost from Studio. Check this computer's internet connection, then try again.");
    assert_eq!(ask(&a, http::Method::GET, "unreachable", None).await.0, 404);
    relay.stop().await;
    server.abort();
}

#[tokio::test]
async fn marketplace_custom_add_does_not_sign_in_on_the_coordinator_when_another_computer_was_selected() {
    let root = tempfile::tempdir().unwrap();
    let network = Arc::new(Network {
        measure: Default::default(),
        computers: Default::default(),
        lab_away: AtomicBool::new(true),
        legacy_lab: AtomicBool::new(false),
        cant_keep_lab: AtomicBool::new(false),
        keys: Default::default(),
        app_write_reply: Default::default(),
        tokens_sent: Default::default(),
        asked: Default::default(),
        alone: Default::default(),
        cant_switch_lab: Default::default(),
    });
    let (provider, client, server) = provider().await;
    let (a, a_vault, a_relay) = computer(root.path(), "Studio", network.clone(), client.clone(), None).await;
    let (b, b_vault, b_relay) = computer(root.path(), "Desk", network, client, None).await;
    let (status, added) = ask(&a, http::Method::POST, "custom", Some(json!({
        "input":format!("{}/mcp",provider.origin),"title":"Example","computer":"Desk"
    }))).await;
    assert_eq!(status, 200, "{added}");
    assert!(added.get("signIn").is_none(), "The coordinator must never start its own sign-in instead.");
    assert!(added["signInError"].as_str().is_some_and(|s| s.contains("Desk")), "{added}");
    let (status, refused) = ask(&a, http::Method::POST, "example/connect", Some(json!({"computer":"Desk"}))).await;
    assert_eq!(status, 409, "{refused}");
    assert!(refused["message"].as_str().is_some_and(|s| s.contains("Desk")));
    assert!(!a_vault.with_vault_now(|v| Ok(v.made())).unwrap());
    assert!(!b_vault.with_vault_now(|v| Ok(v.made())).unwrap());
    let app = a.require_app("example").unwrap();
    assert_eq!(b.shared_mutation("save-app", &json!({"app":app})).await.0, 200);
    // Simulate a damaged, unmade target vault. The addressed request must fail
    // before opening OAuth, not save the sign-in on the coordinator.
    std::fs::create_dir_all(root.path().join("Desk/box/vault/values")).unwrap();
    let (status, reason) = ask(&b, http::Method::POST, "example/connect", Some(json!({"computer":"Desk"}))).await;
    assert_eq!(status, 409, "{reason}");
    assert!(reason["message"].as_str().is_some_and(|s| s.contains("vault")));
    assert!(provider.issued.lock().unwrap().is_empty());
    assert!(!a_vault.with_vault_now(|v| Ok(v.made())).unwrap());
    let (_, flow) = ask(&a, http::Method::POST, "example/sign-in-all", Some(json!({"action":"start"}))).await;
    assert_eq!(flow["current"]["computer"], "Studio");
    let (_, next) = ask(&a, http::Method::POST, "example/sign-in-all", Some(json!({
        "action":"skip","attempt":flow["attempt"],"computer":"Studio"
    }))).await;
    assert_eq!(next["state"], "finished");
    assert_eq!(next["computers"][1]["state"], "unavailable");
    assert!(next["computers"][1]["problem"].as_str().is_some_and(|s| s.contains("vault")));
    assert!(provider.issued.lock().unwrap().is_empty());
    a_relay.stop().await;
    b_relay.stop().await;
    server.abort();
}

#[tokio::test]
async fn sign_in_on_a_computer_whose_box_has_no_safe_store_keeps_the_grant_in_a_vault_it_makes() {
    // #5573: Studio is the MacBook, whose vault works. Desk is lokum, hetzner or
    // the Mini: a box started at boot that can't reach a keyring or the login
    // Keychain. "Sign In on Desk" from Studio's sheet failed there with "The
    // computer's safe store isn't available".
    let root = tempfile::tempdir().unwrap();
    let network = Arc::new(Network {
        measure: Default::default(),
        computers: Default::default(),
        lab_away: AtomicBool::new(true),
        legacy_lab: AtomicBool::new(false),
        cant_keep_lab: AtomicBool::new(false),
        keys: Default::default(),
        app_write_reply: Default::default(),
        tokens_sent: Default::default(),
        asked: Default::default(),
        alone: Default::default(),
        cant_switch_lab: Default::default(),
    });
    let (provider, client, server) = provider().await;
    let (a, _, a_relay) = computer(root.path(), "Studio", network.clone(), client.clone(), None).await;
    let (b, b_vault, b_relay) = computer_with_vault(root.path(), "Desk", network, client.clone(), None, |home, account| {
        VaultResident::new_without_safe_store(home, account.to_owned(), account, Some("Desk".into()))
    })
    .await;
    let (status, added) = ask(&a, http::Method::POST, "custom", Some(json!({
        "input":format!("{}/mcp",provider.origin),"title":"Example","computer":"Studio"
    }))).await;
    assert_eq!(status, 200, "{added}");
    let app = a.require_app("example").unwrap();
    assert_eq!(b.shared_mutation("save-app", &json!({"app":app})).await.0, 200);
    assert!(!b_vault.with_vault_now(|v| Ok(v.made())).unwrap());

    let (status, flow) = ask(&a, http::Method::POST, "example/sign-in", Some(json!({"computer":"Desk"}))).await;
    assert_eq!(status, 200, "{flow}");
    let response = client.get(flow["opens"].as_str().unwrap()).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::FOUND);
    let address = response.headers()["location"].to_str().unwrap();
    let (status, finished) = ask(&a, http::Method::POST, "example/finish", Some(json!({"attempt":flow["attempt"],"address":address}))).await;
    assert_eq!(status, 200, "{finished}");
    assert_eq!(finished["problems"], json!([]));

    let (_, connections) = ask(&a, http::Method::GET, "example/connections", None).await;
    let desk = connections["computers"].as_array().unwrap().iter().find(|row| row["name"] == "Desk").unwrap();
    assert_eq!(desk["state"], "connected", "{connections}");
    assert_eq!(b.connections.connection_state(&app).await, "ready");
    let state = b_vault.with_vault_now(|v| v.state(false)).unwrap();
    assert!(state.made && !state.locked);
    assert_eq!(state.key_kept, "file");
    let key_file = root.path().join("Desk/box/vault/unlock.key");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&key_file).unwrap().permissions().mode() & 0o777, 0o600);
    }
    assert_eq!(std::fs::read(&key_file).unwrap().len(), 32);
    // The grant stays on Desk.
    let studio = connections["computers"].as_array().unwrap().iter().find(|row| row["name"] == "Studio").unwrap();
    assert_ne!(studio["state"], "connected", "{connections}");
    a_relay.stop().await;
    b_relay.stop().await;
    server.abort();
}

#[tokio::test]
async fn marketplace_fleet_walks_three_separate_oauth_sign_ins_and_offers_away_computers() {
    let root = tempfile::tempdir().unwrap();
    let network = Arc::new(Network {
        measure: Default::default(),
        computers: Default::default(),
        lab_away: AtomicBool::new(false),
        legacy_lab: AtomicBool::new(true),
        cant_keep_lab: AtomicBool::new(false),
        keys: Default::default(),
        app_write_reply: Default::default(),
        tokens_sent: Default::default(),
        asked: Default::default(),
        alone: Default::default(),
        cant_switch_lab: Default::default(),
    });
    let (provider, client, server) = provider().await;
    let (a, _, a_relay) = computer(root.path(), "Studio", network.clone(), client.clone(), None).await;
    let (b, b_vault, b_relay) =
        computer(root.path(), "Desk", network.clone(), client.clone(), None).await;
    let (c, c_vault, c_relay) = computer(root.path(), "Lab", network.clone(), client.clone(), None).await;
    let (status, added) = ask(
        &a,
        http::Method::POST,
        "custom",
        Some(json!({"input":format!("{}/mcp",provider.origin),"title":"Example","signInAll":true})),
    )
    .await;
    assert_eq!(status, 200, "{added}");
    let app = a.require_app("example").unwrap();
    assert_eq!(app.auth, "oauth");
    assert!(app.installation.is_none(), "initial app must use beta.57 wire and credential formats");
    async fn finish(svc: &Arc<MarketplaceService>, flow: &Value, client: &reqwest::Client) {
        let response = client
            .get(flow["opens"].as_str().unwrap())
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::FOUND);
        let address = response.headers()["location"].to_str().unwrap();
        let (status, result) = ask(
            svc,
            http::Method::POST,
            "example/finish",
            Some(json!({"attempt":flow["attempt"],"address":address})),
        )
        .await;
        assert_eq!(status, 200, "{result}");
        assert_eq!(result["problems"], json!([]));
    }
    // A stand-in agent is already connected to Kuvo's MCP before this
    // integration is signed in, and keeps that very same connection.
    use kuvo_agents::tool_relay::{AgentTools, EngineApi, SettingsServers, ToolPlaces, ToolRelay};
    struct Engine;
    impl EngineApi for Engine {
        fn call<'a>(
            &'a self,
            _: http::Method,
            _: &'a str,
            _: Option<Value>,
            _: Duration,
        ) -> futures_util::future::BoxFuture<'a, Result<Value, String>> {
            Box::pin(async { Err("No OpenCode in this scenario.".into()) })
        }
    }
    let home = root.path().join("Studio");
    std::fs::create_dir_all(home.join("run/agents")).unwrap();
    std::fs::write(home.join("run/socket.key"), "ab".repeat(32)).unwrap();
    let relay = ToolRelay::with_host(
        Some(home.join("run/agents/relay.json")),
        Arc::new(ToolPlaces::default()),
        Arc::new(SettingsServers::new(home.clone(), Arc::new(Engine))),
    )
    .unwrap();
    relay.set_native(Arc::new(
        crate::browser::tools::ToolServer::new(home.clone(), false).unwrap(),
    ));
    let holder = relay.allocate_holder();
    let session = "ses_live";
    let found = relay.computer_servers(&home).await;
    assert!(
        relay
            .relayed_servers(session, holder, &home, &found, false)
            .await
            .unwrap()
            .is_empty()
    );
    let AgentTools::Http { url, headers, .. } = relay
        .agent_tools(session, holder, false)
        .await
        .unwrap()
        .unwrap()
    else {
        panic!("Expected HTTP tools")
    };
    let key = headers[0].1.clone();
    relay.watch_tool_catalog(home.join("box/marketplace/mcp-tools-v1.json"));
    let opened = client.post(&url).header("Authorization", &key)
        .json(&json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"stand-in","version":"1"}}})).send().await.unwrap();
    assert_eq!(opened.status(), StatusCode::OK);
    let mcp_session = opened.headers()["mcp-session-id"]
        .to_str()
        .unwrap()
        .to_owned();
    assert_eq!(
        opened.json::<Value>().await.unwrap()["result"]["capabilities"]["tools"]["listChanged"],
        true
    );
    let event_client = reqwest::Client::builder().no_proxy().build().unwrap();
    let mut events = event_client
        .get(&url)
        .header("Authorization", &key)
        .header("Mcp-Session-Id", &mcp_session)
        .header("Accept", "text/event-stream")
        .send()
        .await
        .unwrap();
    assert_eq!(events.status(), StatusCode::OK);
    async fn changed(events: &mut reqwest::Response) {
        let bytes = tokio::time::timeout(Duration::from_secs(10), events.chunk())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(
            std::str::from_utf8(&bytes)
                .unwrap()
                .contains("notifications/tools/list_changed")
        );
    }
    changed(&mut events).await;
    let request = |method: &str, params: Value| {
        let (client, url, key, method, mcp_session) = (
            client.clone(),
            url.clone(),
            key.clone(),
            method.to_owned(),
            mcp_session.clone(),
        );
        async move {
            let reply = client
                .post(url)
                .header("Authorization", key)
                .header("Mcp-Session-Id", mcp_session)
                .json(&json!({"jsonrpc":"2.0","id":1,"method":method,"params":params}))
                .send()
                .await
                .unwrap();
            assert_eq!(reply.status(), StatusCode::OK);
            reply.json::<Value>().await.unwrap()["result"].clone()
        }
    };
    let named = |result: &Value, name: &str| {
        result["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| tool["name"] == name)
    };
    let initial = request("tools/list", json!({})).await;
    assert!(!named(&initial, "integration_example__lookup"));
    let local = a.connections.start_sign_in(&app).await.unwrap();
    finish(&a, &local, &client).await;
    changed(&mut events).await;
    let listed = request("tools/list", json!({})).await;
    assert!(named(&listed, "integration_example__lookup"), "{listed}");
    assert!(named(&initial, "integration_list") && named(&initial, "integration_call"));
    assert_eq!(
        request(
            "tools/call",
            json!({"name":"integration_example__lookup","arguments":{}})
        )
        .await["content"][0]["text"],
        "example result"
    );
    assert_eq!(request("tools/call", json!({"name":"integration_call","arguments":{"integration":"example","tool":"lookup","arguments":{}}})).await["content"][0]["text"], "example result");
    let token = provider.issued.lock().unwrap()[0].clone();
    {
        let calls = provider.calls.lock().unwrap();
        let calls = calls
            .iter()
            .filter(|(method, _, _)| method == "tools/call")
            .collect::<Vec<_>>();
        assert_eq!(calls.len(), 2);
        assert!(
            calls
                .iter()
                .all(|(_, auth, _)| auth == &format!("Bearer {token}"))
        );
        assert_eq!(
            calls[0].2, calls[1].2,
            "Calls keep the same upstream MCP session."
        );
    }
    drop(events);
    assert!(!listed.to_string().contains(&token));
    let AgentTools::Stdio { env, .. } = ({
        relay.set_forwarder(Some(std::env::current_exe().unwrap()));
        relay
            .agent_tools(session, holder, false)
            .await
            .unwrap()
            .unwrap()
    }) else {
        panic!("Expected stdio tools")
    };
    assert!(!format!("{env:?}").contains(&token));
    assert!(!format!("{env:?}").contains("marketplace/mcp"));
    assert!(
        !std::fs::read_to_string(home.join("box/opencode.json"))
            .unwrap()
            .contains("marketplace-example")
    );
    let found = relay.computer_servers(&home).await;
    assert!(
        relay
            .relayed_servers(session, holder, &home, &found, false)
            .await
            .unwrap()
            .is_empty()
    );
    // Generic calls retain bot scope and existing per-tool Blocks, rather
    // than using the shared Kuvo connection as a shortcut around them.
    let scope = home.join(".kuvo-marketplace.json");
    std::fs::write(
        &scope,
        json!({"request":"fixture","agent":"fixture","version":"1","skills":[],"apps":[]})
            .to_string(),
    )
    .unwrap();
    assert!(!named(
        &request("tools/list", json!({})).await,
        "integration_example__lookup"
    ));
    assert_eq!(request("tools/call", json!({"name":"integration_call","arguments":{"integration":"example","tool":"lookup","arguments":{}}})).await["isError"], true);
    std::fs::write(
        &scope,
        json!({"request":"fixture","agent":"fixture","version":"1","skills":[],"apps":["example"]})
            .to_string(),
    )
    .unwrap();
    let project_settings = home.join("opencode.json");
    std::fs::write(&project_settings, json!({"policies":[{"action":"tool.use","resource":"marketplace-example_lookup","effect":"deny"}]}).to_string()).unwrap();
    assert_eq!(request("tools/call", json!({"name":"integration_call","arguments":{"integration":"example","tool":"lookup","arguments":{}}})).await["isError"], true);
    std::fs::write(
        &project_settings,
        json!({"policies":[{"action":"mcp.use","resource":"marketplace-example","effect":"deny"}]})
            .to_string(),
    )
    .unwrap();
    assert_eq!(
        request(
            "tools/call",
            json!({"name":"integration_example__lookup","arguments":{}})
        )
        .await["isError"],
        true
    );
    std::fs::write(&project_settings, "{}").unwrap();
    assert_eq!(
        request(
            "tools/call",
            json!({"name":"integration_example__lookup","arguments":{}})
        )
        .await["content"][0]["text"],
        "example result"
    );
    let (_, pending) = ask(
        &a,
        http::Method::POST,
        "example/sign-in-all",
        Some(json!({"action":"start"})),
    )
    .await;
    assert_eq!(pending["state"], "running");
    assert!(pending.get("current").is_none());
    assert_eq!(pending["computers"][1]["state"], "waiting-for-integration");
    assert_eq!(pending["computers"][2]["state"], "waiting-for-integration");
    // The process-level test proves the actual signed setup replication. Here
    // supply that same installation to the two separate local services.
    for svc in [&b, &c] {
        assert_eq!(
            svc.shared_mutation("save-app", &json!({"app":app})).await.0,
            200
        );
    }
    let (_, status) = ask(&a, http::Method::GET, "example/connections", None).await;
    assert_eq!(status["computers"][0]["state"], "connected");
    assert_eq!(status["computers"][1]["state"], "not-signed-in");
    assert_eq!(status["computers"][2]["state"], "not-signed-in");
    let (_, detail) = ask(&b, http::Method::GET, "example", None).await;
    assert_eq!(detail["connection"], "sign-in");
    assert!(!b_vault.with_vault_now(|v| Ok(v.made())).unwrap());
    // Old local settings entry discovered after the shared installation arrived.
    let old = json!({"type":"remote","url":app.url});
    assert!(matches!(b.config.change_settings(&json!([
        {"path":["mcp","servers","Old-Example"],"value":old},
        {"path":["mcp","servers","Other"],"value":{"type":"remote","url":format!("{}/other",provider.origin)}},
        {"path":["mcp","servers","OtherAccount"],"value":{"type":"remote","url":app.url,"headers":{"X-Account":"another"}}},
        {"path":["mcp","servers","OldSignedIn"],"value":{"type":"remote","url":app.url}},
        {"path":["mcp","servers","OldDisabled"],"value":{"type":"remote","url":app.url,"disabled":true}},
        {"path":["mcp","servers","OldEditedNative"],"value":{"type":"remote","url":app.url}}
    ])), SettingsChanged::Ok(_)));
    let desk = root.path().join("Desk");
    let refused_id = kuvo_agents::tool_relay::sign_ins::integration_id("Old-Example", &app.url);
    kuvo_agents::tool_relay::sign_ins::mark_turned_down(&desk, &refused_id);
    use kuvo_agents::mcp_oauth::{FileStore, Grant, SignInStore};
    let old_id = kuvo_agents::tool_relay::sign_ins::integration_id("OldSignedIn", &app.url);
    FileStore::new(&desk).put(&old_id, &Grant {
        server:app.url.clone(), access:"legacy-fixture-credential".into(), signed_at:1, ..Grant::default()
    }).unwrap();
    let desk_relay = ToolRelay::with_host(None, Arc::new(ToolPlaces::default()),
        Arc::new(SettingsServers::new(desk.clone(), Arc::new(Engine)))).unwrap();
    desk_relay.set_native(Arc::new(crate::browser::tools::ToolServer::new(desk.clone(), false).unwrap()));
    kuvo_store::settings::project_opencode(&desk).unwrap();
    let native = desk.join("config/opencode/opencode.json");
    let mut native_settings: Value = serde_json::from_slice(&std::fs::read(&native).unwrap()).unwrap();
    native_settings["mcp"]["servers"]["OldEditedNative"]["url"] = json!(format!("{}/elsewhere", provider.origin));
    std::fs::write(&native, native_settings.to_string()).unwrap();
    // A predecessor may not yet have tracked its projected names.
    std::fs::remove_file(desk.join("box/opencode-projected-mcp-v1.json")).unwrap();
    assert!(desk_relay.computer_servers(&desk).await.servers.iter().any(|s| s.name == "Old-Example"));
    let (_, flow) = ask(
        &a,
        http::Method::POST,
        "example/sign-in-all",
        Some(json!({"action":"next","attempt":pending["attempt"]})),
    )
    .await;
    assert_eq!(flow["current"]["computer"], "Desk");
    // The walk in words: which computer, how far along, and the one after it.
    assert_eq!(flow["step"], "Signing in for Desk · 1 of 2");
    assert_eq!(flow["next"], "Next: Lab");
    let attempt = flow["attempt"].clone();
    let (_, waiting) = ask(
        &a,
        http::Method::POST,
        "example/sign-in-all",
        Some(json!({"action":"next","attempt":attempt,"computer":"Desk"})),
    )
    .await;
    assert_eq!(waiting, flow);
    let remote = &flow["current"]["signIn"];
    let response = client.get(remote["opens"].as_str().unwrap()).send().await.unwrap();
    let address = response.headers()["location"].to_str().unwrap();
    let body = json!({"attempt":remote["attempt"],"address":address});
    // The new remote flow uses Studio's browser-return port; pasting its
    // callback on Studio must forward to Desk, not store any grant here.
    assert_eq!(url::Url::parse(address).unwrap().port(), a.connections.relay_port());
    let (code, result) = ask(&a, http::Method::POST, "example/finish", Some(body)).await;
    assert_eq!(code, 200, "{result}");
    assert_eq!(result["problems"], json!([]));
    assert!(b_vault.with_vault_now(|v| Ok(v.made())).unwrap());
    // A fresh session on Desk has the shared integration and no old duplicate.
    let found = desk_relay.computer_servers(&desk).await;
    assert!(!found.servers.iter().any(|s| s.name == "Old-Example"));
    let SettingsRead::Ok(settings) = b.config.read_settings() else { panic!("settings") };
    assert_eq!(settings["mcp"]["servers"]["OldDisabled"]["disabled"], true);
    let native_after: Value = serde_json::from_slice(&std::fs::read(&native).unwrap()).unwrap();
    assert_eq!(native_after["mcp"]["servers"]["OldEditedNative"]["url"], native_settings["mcp"]["servers"]["OldEditedNative"]["url"]);
    kuvo_store::settings::project_opencode(&desk).unwrap();
    assert!(!std::fs::read_to_string(desk.join("config/opencode/opencode.json")).unwrap().contains("Old-Example"));
    assert!(found.servers.iter().any(|s| s.name == "Other"));
    let holder = desk_relay.allocate_holder();
    let names = desk_relay.relayed_servers("ses_new", holder, &desk, &found, false).await.unwrap();
    let mut names = names.iter().map(|s| s.name.as_str()).collect::<Vec<_>>();
    names.sort_unstable();
    assert_eq!(names, vec!["OldEditedNative", "OldSignedIn", "Other", "OtherAccount"]);
    let AgentTools::Http {url, headers, ..} = desk_relay.agent_tools("ses_new", holder, false).await.unwrap().unwrap() else {panic!("Expected HTTP tools")};
    let answer = client.post(&url).header("Authorization", &headers[0].1)
        .json(&json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"stand-in","version":"1"}}})).send().await.unwrap();
    assert_eq!(answer.status(), StatusCode::OK);
    let session_id = answer.headers()["mcp-session-id"].to_str().unwrap().to_owned();
    let answer = client.post(&url).header("Authorization", &headers[0].1).header("Mcp-Session-Id", &session_id)
        .json(&json!({"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}})).send().await.unwrap().json::<Value>().await.unwrap();
    assert!(named(&answer["result"], "integration_example__lookup"), "{answer}");
    let answer = client.post(&url).header("Authorization", &headers[0].1).header("Mcp-Session-Id", &session_id)
        .json(&json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"integration_example__lookup","arguments":{}}})).send().await.unwrap().json::<Value>().await.unwrap();
    assert_eq!(answer["result"]["content"][0]["text"], "example result");
    desk_relay.shutdown().await;
    let (_, flow) = ask(
        &a,
        http::Method::POST,
        "example/sign-in-all",
        Some(json!({"action":"next","attempt":attempt,"computer":"Desk"})),
    )
    .await;
    assert_eq!(flow["current"]["computer"], "Lab");
    assert_eq!(flow["step"], "Signing in for Lab · 2 of 2");
    assert!(flow.get("next").is_none(), "{flow}");
    let (_, cancelled) = ask(
        &a,
        http::Method::POST,
        "example/sign-in-all",
        Some(json!({"action":"cancel","attempt":attempt})),
    )
    .await;
    assert_eq!(cancelled["state"], "cancelled");
    assert_eq!(
        c.connections
            .sign_in_status(&app, flow["current"]["signIn"]["attempt"].as_str().unwrap())
            .await
            .unwrap_err()
            .status,
        404
    );
    let (_, skipped_flow) = ask(
        &a,
        http::Method::POST,
        "example/sign-in-all",
        Some(json!({"action":"start"})),
    )
    .await;
    assert_eq!(skipped_flow["current"]["computer"], "Lab");
    let (_, skipped) = ask(
        &a,
        http::Method::POST,
        "example/sign-in-all",
        Some(json!({"action":"skip","attempt":skipped_flow["attempt"],"computer":"Lab"})),
    )
    .await;
    assert_eq!(skipped["state"], "finished");
    assert_eq!(skipped["done"], "1 left: skipped on Lab");
    assert_eq!(skipped["computers"][2]["state"], "not-signed-in");
    assert_eq!(skipped["computers"][2]["skipped"], true);
    // A computer still online but running a release before per-computer sign-in
    // is not away, and it must not open a provider page in the bulk flow.
    network.cant_keep_lab.store(true, Ordering::SeqCst);
    let (_, unsupported) = ask(&a, http::Method::POST, "example/sign-in-all", Some(json!({"action":"start"}))).await;
    assert_eq!(unsupported["state"], "finished");
    assert!(unsupported.get("current").is_none());
    assert_eq!(unsupported["computers"][2]["state"], "unavailable");
    assert_eq!(provider.issued.lock().unwrap().len(), 2);
    network.cant_keep_lab.store(false, Ordering::SeqCst);
    network.lab_away.store(true, Ordering::SeqCst);
    let (_, flow) = ask(
        &a,
        http::Method::POST,
        "example/sign-in-all",
        Some(json!({"action":"start"})),
    )
    .await;
    assert_eq!(flow["state"], "finished");
    assert_eq!(flow["computers"][2]["state"], "away");
    network.lab_away.store(false, Ordering::SeqCst);
    let (_, status) = ask(&a, http::Method::GET, "example/connections", None).await;
    assert_eq!(status["offered"], json!(["Lab"]));
    // No reminder for a computer that's back (#5571): the integration's own row says what's
    // missing there, a dot per computer in order, and the box counts it under Not Signed In.
    let (status, browse) = a.catalog_view(&HashMap::new()).await;
    assert_eq!(status, 200);
    assert!(browse.get("reminders").is_none(), "{browse}");
    let apps = &browse["areas"][0];
    assert_eq!(apps["line"], "Tools your agents can use across your computers.");
    let card = apps["items"].as_array().unwrap().iter().find(|item| item["id"] == "example").unwrap().clone();
    assert_eq!(card["signedIn"]["words"], "Signed in on 2 of 3 computers");
    assert_eq!(card["signedIn"]["action"], json!({"id":"sign-in-all","title":"Sign In on Lab","count":1}));
    assert_eq!(card["signedIn"]["dots"], json!([
        {"computer":"Studio","name":"Studio","state":"signed-in","label":"Studio · Signed in"},
        {"computer":"Desk","name":"Desk","state":"signed-in","label":"Desk · Signed in"},
        {"computer":"Lab","name":"Lab","state":"not-yet","label":"Lab · Not signed in yet"},
    ]));
    // The page's own row: someone's needed, so it comes first and offers the sign-in.
    let row = &browse["page"]["yours"][0]["rows"][0];
    assert_eq!((&row["id"], &row["needs"], &row["line"], &row["action"]), (&json!("example"), &json!(true), &json!("Signed in on 2 of 3 computers"), &json!({"id":"sign-in","title":"Sign In"})));
    let ticks: Vec<&Value> = card["signIns"].as_array().unwrap().iter().map(|row| &row["pick"]).collect();
    assert_eq!(ticks, [&json!({"ticked":true,"enabled":false}), &json!({"ticked":true,"enabled":false}), &json!({"ticked":true,"enabled":true})]);
    assert_eq!(card["pick"]["go"], "Sign In on {count} Computers");
    // Opened for one computer's sign-in (its row in the Vault, #5638): that row says so, nothing
    // is ticked or walked, and each row offers its own actions.
    let (_, for_lab) = ask(&a, http::Method::GET, "example?computer=Lab", None).await;
    let rows = for_lab["signIns"].as_array().unwrap();
    let focused: Vec<&Value> = rows.iter().filter(|row| row["focus"] == true).map(|row| &row["computer"]).collect();
    assert_eq!(focused, [&json!("Lab")]);
    assert!(rows.iter().all(|row| row.get("pick").is_none()) && for_lab.get("pick").is_none(), "{for_lab}");
    assert_eq!(rows[2]["actions"], json!([{"id":"sign-in","title":"Sign In"}]));
    assert!(!for_lab["checklistActions"].as_array().unwrap().iter().any(|action| action["id"] == "sign-in-all"), "{for_lab}");
    let (_, for_studio) = ask(&a, http::Method::GET, "example?computer=Studio", None).await;
    assert_eq!(for_studio["signIns"][0]["actions"], json!([{"id":"turn-off","title":"Turn Off"},{"id":"sign-out","title":"Sign Out"},{"id":"sign-in-again","title":"Sign In Again"}]));
    assert_eq!(for_studio["signIns"][0]["focus"], true);
    assert_eq!(apps["filters"][1], json!({"id":"not-signed-in","title":"Not Signed In","count":1}));
    let (_, missing) = a.catalog_view(&HashMap::from([("missing".to_owned(), "true".to_owned())])).await;
    let shown: Vec<&Value> = missing["areas"][0]["items"].as_array().unwrap().iter().map(|item| &item["id"]).collect();
    assert_eq!(shown, [&json!("example")]);
    assert_eq!(missing["areas"][0]["filteredLine"], "1 integration not signed in everywhere");
    // On Desk its own row comes first.
    let (_, desk_card) = ask(&b, http::Method::GET, "example", None).await;
    assert_eq!(desk_card["signIns"][0]["computer"], "Desk");
    // Only the computers picked are walked; the others are left out.
    let (_, flow) = ask(
        &a,
        http::Method::POST,
        "example/sign-in-all",
        Some(json!({"action":"start","computers":["Lab"]})),
    )
    .await;
    assert_eq!(flow["current"]["computer"], "Lab");
    assert_eq!(flow["step"], "Signing in for Lab · 1 of 1");
    assert_eq!(flow["computers"][1]["leftOut"], true);
    finish(&a, &flow["current"]["signIn"], &client).await;
    let (_, done) = ask(
        &a,
        http::Method::POST,
        "example/sign-in-all",
        Some(json!({"action":"next","attempt":flow["attempt"],"computer":"Lab"})),
    )
    .await;
    assert_eq!(done["state"], "finished");
    assert!(
        done["computers"]
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r["state"] == "connected" && r["signedInAt"].is_number())
    );
    assert_eq!(done["done"], "All signed in");
    assert_eq!(provider.issued.lock().unwrap().len(), 3);
    let (status, browse) = a.catalog_view(&HashMap::new()).await;
    assert_eq!(status, 200);
    let card = browse["areas"][0]["items"].as_array().unwrap().iter().find(|item| item["id"] == "example").unwrap().clone();
    assert_eq!(card["signedIn"]["words"], "Signed in");
    assert!(card["signedIn"].get("dots").is_none() && card["signedIn"].get("action").is_none() && card.get("pick").is_none(), "{card}");
    assert_eq!(browse["areas"][0]["filters"].as_array().unwrap().len(), 1, "Not Signed In goes once nothing's missing");
    let row = browse["page"]["yours"][0]["rows"].as_array().unwrap().iter().find(|row| row["id"] == "example").unwrap();
    assert_eq!((&row["state"], row.get("needs"), row.get("action")), (&json!("Connected"), None, None));
    let oauth = |vault: &VaultResident| {
        vault
            .with_vault_now(|v| {
                let item = v
                    .named(&crate::marketplace::connections::credentials_name(&app))?
                    .unwrap();
                Ok(v.values(&item.id)?["oauth"].expose().to_owned())
            })
            .unwrap()
    };
    assert_ne!(oauth(&b_vault), oauth(&c_vault));

    // The service refusing an existing credential is distinct from never signing in.
    provider.refused.store(true, Ordering::SeqCst);
    let index = root.path().join("Desk/box/marketplace/mcp-tools-v1.json");
    let settings: Value = serde_json::from_slice(&std::fs::read(index).unwrap()).unwrap();
    let entry = &settings["marketplace-example"];
    let res = client
        .post(entry["url"].as_str().unwrap())
        .header(
            "authorization",
            entry["headers"]["Authorization"].as_str().unwrap(),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    let (_, status) = ask(&a, http::Method::GET, "example/connections", None).await;
    assert_eq!(status["computers"][1]["state"], "refused");
    assert_eq!(ask(&b, http::Method::GET, "example", None).await.1["connection"], "sign-in");
    assert_eq!(
        status["computers"][1]["signedInAt"],
        done["computers"][1]["signedInAt"]
    );
    provider.refused.store(false, Ordering::SeqCst);
    // Reconnect on Desk, which had a refusing credential. The other
    // computer's running relay should continue to use its own sign-in.
    let local = b.connections.start_sign_in(&app).await.unwrap();
    finish(&b, &local, &client).await;
    let (_, status) = ask(&a, http::Method::GET, "example/connections", None).await;
    assert_eq!(status["computers"][1]["state"], "connected");
    let (code, _) = ask(&a, http::Method::POST, "example/disconnect", None).await;
    assert_eq!(code, 200);
    assert!(!named(
        &request("tools/list", json!({})).await,
        "integration_example__lookup"
    ));
    assert_eq!(
        request(
            "tools/call",
            json!({"name":"integration_example__lookup","arguments":{}})
        )
        .await["isError"],
        true
    );
    let local = a.connections.start_sign_in(&app).await.unwrap();
    finish(&a, &local, &client).await;
    assert!(named(
        &request("tools/list", json!({})).await,
        "integration_example__lookup"
    ));
    let (code, _) = ask(&a, http::Method::DELETE, "example", None).await;
    assert_eq!(code, 200);
    assert!(!named(
        &request("tools/list", json!({})).await,
        "integration_example__lookup"
    ));
    assert_eq!(request("tools/call", json!({"name":"integration_call","arguments":{"integration":"example","tool":"lookup","arguments":{}}})).await["isError"], true);
    relay.shutdown().await;
    a_relay.stop().await;
    b_relay.stop().await;
    c_relay.stop().await;
    server.abort();
}

// The away computer misses the deletion entirely, and receives only the next
// installation snapshot. Its previous sign-in must not sign the new app in.
#[tokio::test]
async fn marketplace_removal_and_same_name_readd_while_a_computer_is_away() {
    let root = tempfile::tempdir().unwrap();
    let network = Arc::new(Network {
        measure: Default::default(),
        computers: Default::default(),
        lab_away: AtomicBool::new(false),
        legacy_lab: AtomicBool::new(false),
        cant_keep_lab: AtomicBool::new(false),
        keys: Default::default(),
        app_write_reply: Default::default(),
        tokens_sent: Default::default(),
        asked: Default::default(),
        alone: Default::default(),
        cant_switch_lab: Default::default(),
    });
    let (_, client, server) = provider().await;
    let (a, _, a_relay) = computer(root.path(), "Studio", network.clone(), client.clone(), None).await;
    let (b, _, b_relay) = computer(root.path(), "Desk", network.clone(), client.clone(), None).await;
    let (c, c_vault, c_relay) = computer(root.path(), "Lab", network.clone(), client, None).await;
    let body = json!({"title":"Example","url":"https://example.test/mcp","auth":"token"});
    assert_eq!(ask(&a, http::Method::POST, "custom", Some(body.clone())).await.0, 200);
    let app = a.require_app("example").unwrap();
    assert_eq!(c.shared_mutation("save-app", &json!({"app":app})).await.0, 200);
    assert_eq!(ask(&c, http::Method::POST, "example/connect", Some(json!({"token":"fixture-token"}))).await.0, 200);
    assert_eq!(ask(&c, http::Method::GET, "example", None).await.1["connection"], "ready");
    let index = root.path().join("Lab/box/marketplace/mcp-tools-v1.json");
    let catalog = || serde_json::from_slice::<Value>(&std::fs::read(&index).unwrap()).unwrap();
    let old_tools = catalog();
    assert!(old_tools["marketplace-example"]["url"].is_string());

    network.lab_away.store(true, Ordering::SeqCst);
    assert_eq!(ask(&a, http::Method::DELETE, "example", None).await.0, 200);
    assert_eq!(ask(&a, http::Method::GET, "example", None).await.0, 404);
    let (_, check) = ask(&a, http::Method::POST, "custom", Some(json!({"input":"https://example.test/mcp","title":"Example","check":true}))).await;
    assert_eq!(check["nameTaken"], false);
    assert_eq!(ask(&a, http::Method::POST, "custom", Some(body)).await.0, 200);

    network.lab_away.store(false, Ordering::SeqCst);
    network.legacy_lab.store(true, Ordering::SeqCst);
    let (_, fleet) = ask(&a, http::Method::GET, "example/connections", None).await;
    assert_eq!(fleet["computers"][2]["state"], "unavailable");
    let (status, older) = ask(&a, http::Method::POST, "example/sign-out", Some(json!({"computer":"Lab"}))).await;
    assert_eq!(status, 501, "{older}");
    assert_eq!(older["message"], "Lab needs a newer version of Kuvo to sign in or out of integrations from here. Try again after Kuvo updates automatically.");
    network.legacy_lab.store(false, Ordering::SeqCst);

    // Deliver the latest setup snapshot directly, as if the computer had missed
    // the intermediate revision. No local deletion route has run on Lab.
    let latest = a.installations.read().unwrap();
    assert!(matches!(c.installations.save(|_| Ok(latest.clone())).await, SaveOutcome::Saved { .. }));
    c.reconcile(None, &[]).await;
    c.connections.clean_removed_connections().await;
    network.lab_away.store(false, Ordering::SeqCst);
    assert_eq!(ask(&c, http::Method::GET, "example", None).await.1["connection"], "sign-in");
    assert!(c_vault.with_vault_now(|v| v.named(&crate::marketplace::connections::credentials_name(&app))).unwrap().is_none());
    assert_eq!(catalog(), json!({}), "the new installation must not inherit old tools");
    assert_eq!(ask(&c, http::Method::POST, "example/connect", Some(json!({"token":"new-fixture-token"}))).await.0, 200);
    assert_ne!(catalog(), old_tools, "the new installation has a new connection key");
    // An older main may rewrite a Marketplace record without the new optional
    // fields. The existing name and sign-in must still work, not be deleted.
    let mut legacy = c.installations.read().unwrap();
    legacy.apps[0].installation = None;
    legacy.removed_apps.clear();
    assert!(matches!(c.installations.save(|_| Ok(legacy.clone())).await, SaveOutcome::Saved { .. }));
    c.reconcile(None, &[]).await;
    c.connections.clean_removed_connections().await;
    assert_eq!(ask(&c, http::Method::GET, "example", None).await.1["connection"], "ready");
    a_relay.stop().await;
    b_relay.stop().await;
    c_relay.stop().await;
    drop(b);
    server.abort();
}

async fn start_setup(home: &Path, name: &str) -> kuvo_setup::SetupRuntime {
    kuvo_setup::SetupRuntime::prepare(home, name.into(), false, None).await.unwrap().start(None).unwrap()
}

async fn paired_setups(root: &Path) -> (kuvo_setup::SetupRuntime, kuvo_setup::SetupRuntime, Arc<Network>) {
    use std::fs;
    let main_home = root.join("Studio");
    let member_home = root.join("Desk");
    let main = start_setup(&main_home, "Studio").await;
    let old_member = start_setup(&member_home, "Desk").await;
    let link = |home: &Path| -> Value {
        kuvo_store::link::read(&home.join(kuvo_store::link::PATH)).unwrap().unwrap()
    };
    let first = link(&main_home);
    let mut second = link(&member_home);
    let primary_key = first["setup"]["primary"].as_str().unwrap().to_owned();
    let member_key = second["setup"]["primary"].as_str().unwrap().to_owned();
    drop(old_member);
    // The receiver is a member of Studio's setup, with its own identity and a stale shared copy.
    let member_row = second["shared"]["membershipAndAccess"]["value"]["boxes"][0].clone();
    second["setup"] = first["setup"].clone();
    second["setup"]["role"] = json!("member");
    second["sharedSetup"] = first["setup"]["id"].clone();
    second["leadership"] = first["leadership"].clone();
    second["shared"] = first["shared"].clone();
    let membership = &mut second["shared"]["membershipAndAccess"];
    membership["value"]["boxes"].as_array_mut().unwrap().push(member_row);
    membership["sequence"] = json!(membership["sequence"].as_u64().unwrap()+1);
    second["mac"] = json!(primary_key);
    second["macs"] = json!([primary_key]);
    second["macSigns"] = json!({(primary_key.clone()): first["setup"]["sign"]});
    let checkpoints = "run/setup-checkpoints";
    fs::create_dir_all(member_home.join(checkpoints)).unwrap();
    for entry in fs::read_dir(main_home.join(checkpoints)).unwrap() {
        let entry = entry.unwrap();
        fs::copy(entry.path(), member_home.join(checkpoints).join(entry.file_name())).unwrap();
    }
    kuvo_store::link::write(&member_home.join(kuvo_store::link::PATH), &second).unwrap();
    let member = start_setup(&member_home, "Desk").await;
    assert!(!member.handle().marketplace_setup().unwrap().main_here);
    let network = Arc::new(Network {
        measure: Default::default(),
        computers: Default::default(),
        lab_away: AtomicBool::new(true),
        legacy_lab: AtomicBool::new(false),
        cant_keep_lab: AtomicBool::new(false),
        keys: Mutex::new(HashMap::from([("Studio".into(), primary_key), ("Desk".into(), member_key)])),
        app_write_reply: Default::default(),
        tokens_sent: Default::default(),
        asked: Default::default(),
        alone: Default::default(),
        cant_switch_lab: Default::default(),
    });
    (main, member, network)
}

#[tokio::test]
async fn marketplace_twenty_full_skills_sync_and_reopen() {
    use kuvo_setup::marketplace_data::{SKILL_FILE_LIMIT, pack_file};

    let root = tempfile::tempdir().unwrap();
    let (main, member, network) = paired_setups(root.path()).await;
    let (studio, _, relay) = computer(root.path(), "Studio", network, reqwest::Client::new(), Some(main.handle())).await;
    let mut expected = Vec::new();
    for index in 0..=20 {
        let name = format!("fixture-{index}");
        let mut bytes = format!("---\nname: {name}\ndescription: Fixture {index}\n---\nInstructions\n").into_bytes();
        bytes.resize(SKILL_FILE_LIMIT, b'a' + index);
        let skill = InstalledSkill {
            name: name.clone(), files: vec![pack_file("SKILL.md", &bytes)],
            source: None, origin: "folder".into(), version: None,
        };
        let (status, reply) = studio.save_skill_with_id(skill, None).await;
        assert_eq!(status, 200, "{name}: {reply}");
        expected.push((name, bytes));
        // Start with a member that already has the first installation.
        if index == 0 || index == 20 {
            let snapshot = studio.installations.snapshot(None).await.unwrap();
            let mails = kuvo_peers::work_queue_mails(json!({"acted":{"id":"fixture","status":200,"value":snapshot}}), 1).unwrap();
            assert!(mails.iter().all(|m| m.encode().len() <= kuvo_wire::mail::MAX_PLAINTEXT));
            if index == 20 {
                let mut corrupt = snapshot.clone();
                corrupt["s"] = json!("A".repeat(86));
                assert!(member.handle().accept_marketplace_snapshot(corrupt).await.is_err());
                assert_eq!(member.handle().marketplace_setup().unwrap().sequence, 1);
            }
            member.handle().accept_marketplace_snapshot(snapshot).await.unwrap();
        }
    }
    // An over-capacity save must leave the last good revision intact.
    let refused = studio.installations.save(|mut state| {
        // Only metadata counts against the document budget now.
        state.removed_apps = (0..70_000).map(|i| format!("{i:064}")).collect();
        Ok(state)
    }).await;
    assert!(matches!(refused, SaveOutcome::Done { status: 413, .. }));
    relay.stop().await;
    drop((studio, main, member));

    for name in ["Studio", "Desk"] {
        let home = root.path().join(name);
        let runtime = start_setup(&home, name).await;
        let account = home.join("account");
        let skills = Arc::new(SkillStore::for_home(&home, &account));
        let store = InstallationsStore::new(&home, &account, Some(runtime.handle()), skills.clone(), ConfigPaths::for_home(&home, false));
        assert_eq!(store.read().unwrap().skills.len(), expected.len());
        assert_eq!(store.project_skills(None), Vec::<String>::new());
        for (id, bytes) in &expected {
            assert!(std::fs::read(skills.skills_dir.join(id).join("SKILL.md")).unwrap() == *bytes, "{name}/{id}");
        }
    }
}

// The setup actors and Marketplace routes are real; the network delivers peer operations but
// deliberately does not deliver automatic shared replication. This reproduces a member with an
// old (or absent) Marketplace revision without timing the relay.
#[tokio::test]
async fn marketplace_member_deletes_on_the_main_and_requires_a_committed_removal() {
    let root = tempfile::tempdir().unwrap();
    let (main, member, network) = paired_setups(root.path()).await;
    let (_, client, server) = provider().await;
    let (a, _, a_relay) = computer(root.path(), "Studio", network.clone(), client.clone(), Some(main.handle())).await;
    let (b, _, b_relay) = computer(root.path(), "Desk", network.clone(), client, Some(member.handle())).await;
    // Only the computer that owns the shared library checks skills for updates.
    assert!(a.owns_skill_library() && !b.owns_skill_library());
    b.check_skill_updates().await;
    assert!(b.skill_updates.lock().unwrap().is_empty());
    let skill = InstalledSkill {
        name: "pr-checklist".into(), files: vec![crate::skills::store::pack_file("SKILL.md", b"# a")],
        source: None, origin: "github".into(), version: None,
    };
    b.skill_updates.lock().unwrap().insert("pr-checklist".into(), AvailableUpdate { version: "2.0.0".into(), skill: skill.clone() });
    assert!(b.source_update(&skill).is_none(), "a member shows no update found by an owner");
    assert!(b.skill_updates.lock().unwrap().is_empty(), "and forgets it");
    let body = json!({"title":"Example","url":"https://example.test/mcp","auth":"open"});
    assert_eq!(ask(&a, http::Method::POST, "custom", Some(body.clone())).await.0, 200);
    assert!(b.installations.read().unwrap().apps.is_empty(), "the member is deliberately behind");
    // A stale member must forward even if its view has no item to delete.
    let (status, removed) = ask(&b, http::Method::DELETE, "example", None).await;
    assert_eq!(status, 200, "{removed}");
    assert_eq!(ask(&a, http::Method::GET, "example", None).await.0, 404);
    assert_eq!(ask(&b, http::Method::GET, "example", None).await.0, 404);
    let old_snapshot = a.installations.snapshot(None).await.unwrap();

    assert_eq!(ask(&a, http::Method::POST, "custom", Some(body.clone())).await.0, 200);
    // (The page reads the member's own copy: the signed list reaches it, as replication brings it.)
    b.installations.accept_snapshot(a.installations.snapshot(None).await.unwrap()).await.unwrap();
    b.reconcile(None, &[]).await;
    assert_eq!(ask(&b, http::Method::GET, "example", None).await.0, 200);
    let index = root.path().join("Desk/box/marketplace/mcp-tools-v1.json");
    let catalog = || serde_json::from_slice::<Value>(&std::fs::read(&index).unwrap()).unwrap();
    let connected = catalog();
    assert!(connected["marketplace-example"]["url"].is_string());
    for reply in [
        (409, json!({"message":"not the main"})),
        (200, json!({"installed":false})),
        (200, json!({"installationSnapshot":old_snapshot,"receipt":removed["receipt"]})),
    ] {
        *network.app_write_reply.lock().unwrap() = Some(reply);
        let (status, result) = ask(&b, http::Method::DELETE, "example", None).await;
        assert_eq!(status, 409, "a refusal or uncommitted answer must not be success: {result}");
        assert_eq!(ask(&a, http::Method::GET, "example", None).await.0, 200);
        assert_eq!(catalog(), connected, "an unconfirmed removal must not remove the member's integration tools");
    }
    *network.app_write_reply.lock().unwrap() = None;
    assert_eq!(ask(&b, http::Method::DELETE, "example", None).await.0, 200);
    assert_eq!(catalog(), json!({}), "confirmed removal withdraws the member's integration tools");
    let (_, check) = ask(&b, http::Method::POST, "custom", Some(json!({"input":"https://example.test/mcp","title":"Example","check":true}))).await;
    assert_eq!(check["nameTaken"], false);
    assert_eq!(ask(&b, http::Method::POST, "custom", Some(body)).await.0, 200);
    assert_eq!(ask(&a, http::Method::GET, "example", None).await.0, 200);
    a_relay.stop().await;
    b_relay.stop().await;
    server.abort();
}

// A reserved computer has a setup handle but no accepted setup. Even with an
// old standalone file on disk it must not report a shared installation/deletion.
#[tokio::test]
async fn marketplace_missing_setup_does_not_fall_back_to_old_local_installations() {
    let root = tempfile::tempdir().unwrap();
    let home = root.path().join("Studio");
    std::fs::write(root.path().join(".kuvo-code-adding"), []).unwrap();
    let setup = kuvo_setup::SetupRuntime::prepare(&home, "Studio".into(), false, None)
        .await.unwrap().start(None).unwrap();
    assert!(setup.handle().marketplace_setup().is_none());
    let network = Arc::new(Network {
        measure: Default::default(),
        computers: Default::default(),
        lab_away: AtomicBool::new(true),
        legacy_lab: AtomicBool::new(false),
        cant_keep_lab: AtomicBool::new(false),
        keys: Default::default(),
        app_write_reply: Default::default(),
        tokens_sent: Default::default(),
        asked: Default::default(),
        alone: Default::default(),
        cant_switch_lab: Default::default(),
    });
    let (_, client, server) = provider().await;
    let (svc, _, relay) = computer(root.path(), "Studio", network, client, Some(setup.handle())).await;
    let file = home.join("box/marketplace/standalone-v1.json");
    let old = json!({"format":1,"apps":[{"id":"example","title":"Example","category":"Yours","summary":"Custom MCP server.","url":"https://example.test/mcp","auth":"open","origin":"custom"}],"skills":[]});
    std::fs::write(&file, old.to_string()).unwrap();
    assert!(svc.installations.read().is_err());
    let (status, list) = svc.catalog_view(&HashMap::new()).await;
    assert_eq!(status, 200);
    // No list until the setup is read (shown loading), never an empty one that looks true.
    assert_eq!(list["areas"], json!([]), "{list}");
    assert!(list["readAgainIn"].is_number(), "{list}");
    assert_eq!(ask(&svc, http::Method::GET, "example", None).await.0, 503);
    assert_eq!(ask(&svc, http::Method::DELETE, "example", None).await.0, 503);
    assert_eq!(serde_json::from_slice::<Value>(&std::fs::read(file).unwrap()).unwrap(), old);
    relay.stop().await;
    server.abort();
}

#[tokio::test]
async fn marketplace_names_custom_servers_and_removes_an_integration_only_here() {
    let root = tempfile::tempdir().unwrap();
    let network = Arc::new(Network {
        measure: Default::default(),
        computers: Default::default(),
        lab_away: AtomicBool::new(true),
        legacy_lab: AtomicBool::new(false),
        cant_keep_lab: AtomicBool::new(false),
        keys: Default::default(),
        app_write_reply: Default::default(),
        tokens_sent: Default::default(),
        asked: Default::default(),
        alone: Default::default(),
        cant_switch_lab: Default::default(),
    });
    let (provider, client, server) = provider().await;
    let (a, _, a_relay) = computer(root.path(), "Studio", network.clone(), client.clone(), None).await;
    let (b, _, b_relay) = computer(root.path(), "Desk", network, client, None).await;
    let address = format!("{}/metadata", provider.origin);
    let (status, preview) = ask(&a, http::Method::POST, "custom", Some(json!({"input":address,"check":true}))).await;
    assert_eq!(status, 200, "{preview}");
    assert_eq!(preview["title"], "Fixture Cloud");
    assert_eq!(preview["name"], "Fixture Cloud");
    assert_eq!(preview["id"], "fixture-cloud");
    assert_eq!(preview["address"], provider.origin);
    // The name may change after the preview, but the icon still comes from the endpoint.
    let (status, added) = ask(&a, http::Method::POST, "custom", Some(json!({"input":address,"title":"Our Cloud"}))).await;
    assert_eq!(status, 200, "{added}");
    let app = a.require_app("our-cloud").unwrap();
    assert_eq!(app.title, "Our Cloud");
    assert!(app.logo.as_ref().is_some_and(|l| l.starts_with("data:image/png;base64,")));
    assert_eq!(b.shared_mutation("save-app", &json!({"app":app})).await.0, 200);
    let (status, card) = ask(&a, http::Method::GET, "our-cloud", None).await;
    assert_eq!(status, 200);
    assert_eq!(card["name"], "Our Cloud");
    assert_eq!(card["logo"], "kuvo/marketplace/apps/our-cloud/logo");
    let (mime, logo) = a.connections.custom_logo(&app).await.unwrap();
    assert_eq!(mime, "image/png");
    assert_eq!(logo, STANDARD.decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+j0xkAAAAASUVORK5CYII=").unwrap());
    let (status, rename) = ask(&a, http::Method::POST, "our-cloud/rename", Some(json!({"name":"Cloud at work"}))).await;
    assert_eq!(status, 200, "{rename}");
    let (_, card) = ask(&a, http::Method::GET, "our-cloud", None).await;
    assert_eq!(card["name"], "Cloud at work");
    assert_eq!(card["logo"], "kuvo/marketplace/apps/our-cloud/logo");
    let index = |computer: &str| -> Value {
        let path = root.path().join(computer).join("box/marketplace/mcp-tools-v1.json");
        serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
    };
    assert!(index("Studio")["marketplace-our-cloud"].is_object());
    assert!(index("Desk")["marketplace-our-cloud"].is_object());
    let (status, removed) = ask(&a, http::Method::DELETE, "our-cloud", Some(json!({"scope":"here"}))).await;
    assert_eq!(status, 200, "{removed}");
    assert_eq!(index("Studio")["marketplace-our-cloud"], Value::Null);
    assert!(index("Desk")["marketplace-our-cloud"].is_object());
    assert!(a.require_app("our-cloud").is_ok()); // the setup's installation still exists
    let (_, card) = ask(&a, http::Method::GET, "our-cloud", None).await;
    assert_eq!(card["connection"], "sign-in");
    let (status, added) = ask(&a, http::Method::POST, "our-cloud/add", Some(json!({}))).await;
    assert_eq!(status, 200, "{added}");
    assert!(index("Studio")["marketplace-our-cloud"].is_object());
    a_relay.stop().await;
    b_relay.stop().await;
    server.abort();
}

/// #5609: the vault waits on the Keychain or Kuvo Helper for as long as it takes. Marketplace
/// asks of the vault (a connection's state, a disconnect, a sign-in's token) wait on the vault's
/// own thread, not on one of the box's two async workers: with more of them waiting than there
/// are workers, an unrelated request is still answered at once, and each of them finishes when
/// the vault does.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_held_vault_wait_does_not_stall_an_unrelated_request() {
    let root = tempfile::tempdir().unwrap();
    let network = Arc::new(Network {
        measure: Default::default(),
        computers: Default::default(),
        lab_away: AtomicBool::new(true),
        legacy_lab: AtomicBool::new(false),
        cant_keep_lab: AtomicBool::new(false),
        keys: Default::default(),
        app_write_reply: Default::default(),
        tokens_sent: Default::default(),
        asked: Default::default(),
        alone: Default::default(),
        cant_switch_lab: Default::default(),
    });
    let (svc, vault, relay) = computer(root.path(), "Studio", network, reqwest::Client::new(), None).await;
    let app = InstalledApp {
        id: "example".into(), title: "Example".into(), category: "tools".into(), summary: "".into(),
        url: "https://example.test/mcp".into(), auth: "token".into(), origin: "custom".into(), logo: None,
        headers: Default::default(), codemode: None, vault_header: None, installation: None,
    };
    let prompt = Duration::from_secs(5);

    // The vault waits on the Keychain (a stand-in the test ends).
    let (open, keychain) = std::sync::mpsc::channel::<()>();
    let waiting = Arc::new(AtomicBool::new(false));
    let held = tokio::spawn({
        let (vault, waiting) = (vault.clone(), waiting.clone());
        async move {
            vault.with_vault(move |_| { waiting.store(true, Ordering::SeqCst); Ok(keychain.recv().is_ok()) }).await
        }
    });
    let started = Instant::now();
    while !waiting.load(Ordering::SeqCst) {
        assert!(started.elapsed() < prompt, "the vault never began to wait");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }

    // More Marketplace asks than the box has async workers.
    let connections = svc.connections.clone();
    let asks: Vec<_> = (0..9).map(|n| {
        let (connections, app) = (connections.clone(), app.clone());
        tokio::spawn(async move {
            match n % 3 {
                0 => connections.connection_state(&app).await.to_owned(),
                1 => format!("{:?}", connections.disconnect(&app).await.map_err(|e| e.status)),
                // (Each takes the projection's lock in turn, and the others wait for it off the workers.)
                _ => format!("{:?}", connections.project_apps(Some(std::slice::from_ref(&app))).await),
            }
        })
    }).collect();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(asks.iter().all(|ask| !ask.is_finished()), "they wait for the vault");

    // An unrelated request is answered at once: the relay's own listener answers a path that is
    // not one of its apps' with a refusal, and a timer fires.
    let port = connections.relay_port().expect("the relay listens");
    let answered = tokio::time::timeout(prompt, reqwest::Client::new().get(format!("http://127.0.0.1:{port}/elsewhere")).send())
        .await
        .expect("the relay answers while the vault is held")
        .unwrap();
    assert_eq!(answered.status(), StatusCode::NOT_FOUND);
    tokio::time::timeout(prompt, tokio::time::sleep(Duration::from_millis(10))).await.expect("timers fire");

    // The Keychain answers: each of them finishes, as it would have without the wait.
    open.send(()).unwrap();
    assert!(tokio::time::timeout(prompt, held).await.expect("the vault wait finishes").unwrap().unwrap());
    for (n, ask) in asks.into_iter().enumerate() {
        let said = tokio::time::timeout(prompt, ask).await.expect("an ask finishes").unwrap();
        // (Nothing was signed in, and the app isn't one this computer has installed.)
        assert_eq!(said, ["sign-in", "Err(409)", "[]"][n % 3], "ask {n}");
    }
    relay.stop().await;
}

/// A token pasted once on Studio is saved on Desk and Lab (#5571): each keeps it sealed in its own
/// vault, as if it had been entered there, and Studio's own isn't touched. A computer that's away
/// says so on its row, with Try Again; the token is never written in plain text in any home.
#[tokio::test]
async fn a_token_pasted_once_is_kept_on_each_computer_picked() {
    let root = tempfile::tempdir().unwrap();
    let network = Arc::new(Network {
        measure: Default::default(),
        computers: Default::default(),
        lab_away: AtomicBool::new(false),
        legacy_lab: AtomicBool::new(false),
        cant_keep_lab: AtomicBool::new(false),
        keys: Default::default(),
        app_write_reply: Default::default(),
        tokens_sent: Default::default(),
        asked: Default::default(),
        alone: Default::default(),
        cant_switch_lab: Default::default(),
    });
    let (provider, client, server) = provider().await;
    let (a, a_vault, a_relay) = computer(root.path(), "Studio", network.clone(), client.clone(), None).await;
    let (b, b_vault, b_relay) = computer(root.path(), "Desk", network.clone(), client.clone(), None).await;
    let (c, c_vault, c_relay) = computer(root.path(), "Lab", network.clone(), client, None).await;
    let (status, added) = ask(&a, http::Method::POST, "custom", Some(json!({"title":"Token example","url":format!("{}/mcp", provider.origin),"auth":"token"}))).await;
    assert_eq!(status, 200, "{added}");
    let app = a.require_app("token-example").unwrap();
    for svc in [&b, &c] {
        assert_eq!(svc.shared_mutation("save-app", &json!({"app":app})).await.0, 200);
    }
    // The row offers it as an OAuth row would; the sheet ticks the two missing and asks once.
    let (_, card) = ask(&a, http::Method::GET, "token-example", None).await;
    assert_eq!(card["signedIn"]["action"]["title"], "Sign In on 3 Computers");
    assert_eq!(card["pick"]["go"], "Save on {count} Computers");
    let ticks: Vec<(&str, &Value)> = card["signIns"].as_array().unwrap().iter().map(|row| (row["name"].as_str().unwrap(), &row["pick"])).collect();
    assert_eq!(ticks, [("Studio", &json!({"ticked":true,"enabled":true})), ("Desk", &json!({"ticked":true,"enabled":true})), ("Lab", &json!({"ticked":true,"enabled":true}))]);
    let secret = "fixture-token-for-this-test-only-5571";
    let kept = |vault: &Arc<VaultResident>| {
        let (vault, name) = (vault.clone(), crate::marketplace::connections::credentials_name(&app));
        async move { vault.with_vault(move |v| Ok(v.named(&name)?.is_some())).await.unwrap() }
    };
    // The service can't be reached: it can't be told, so it isn't kept. (First, before any
    // connection to it is open.)
    provider.never_connects.store(true, Ordering::SeqCst);
    let (status, unreached) = ask(&a, http::Method::POST, "token-example/save-token", Some(json!({"token":secret,"computers":["Studio","Desk","Lab"]}))).await;
    assert_eq!((status, unreached["message"].as_str()), (502, Some("Couldn’t reach Token example to check the token. Try again.")));
    provider.never_connects.store(false, Ordering::SeqCst);
    // The service refuses it: it's said, and kept nowhere, not even sent.
    let (status, refused) = ask(&a, http::Method::POST, "token-example/save-token", Some(json!({"token":secret,"computers":["Studio","Desk","Lab"]}))).await;
    assert_eq!((status, refused["message"].as_str()), (422, Some("Token example refused this token.")));
    assert!(network.tokens_sent.lock().unwrap().is_empty(), "never sent unchecked");
    for vault in [&a_vault, &b_vault, &c_vault] { assert!(!kept(vault).await, "kept nowhere unchecked"); }
    provider.issued.lock().unwrap().push(secret.to_owned());
    // The service takes it: checked once (with `initialize` and `tools/list`), then saved.
    let (status, checked) = ask(&a, http::Method::POST, "token-example/save-token", Some(json!({"token":secret,"computers":["Desk","Lab"],"check":true}))).await;
    assert_eq!((status, &checked), (200, &json!({"checked":true})));
    assert!(network.tokens_sent.lock().unwrap().is_empty(), "a check alone saves nothing");
    let listed = |provider: &Provider| provider.calls.lock().unwrap().iter().filter(|(method, _, _)| method == "tools/list").count();
    assert_eq!(listed(&provider), 1);
    let (status, saved) = ask(&a, http::Method::POST, "token-example/save-token", Some(json!({"token":secret,"computers":["Desk","Lab"]}))).await;
    assert_eq!(status, 200, "{saved}");
    assert_eq!(listed(&provider), 3, "not checked again here, but on Desk and Lab, each for itself");
    assert_eq!(saved["computers"], json!([
        {"computer":"Desk","name":"Desk","state":"signed-in","words":"Signed in"},
        {"computer":"Lab","name":"Lab","state":"signed-in","words":"Signed in"},
    ]));
    assert_eq!(*network.tokens_sent.lock().unwrap(), ["Desk", "Lab"], "sent to the computers picked, once each");
    for vault in [&b_vault, &c_vault] {
        let name = crate::marketplace::connections::credentials_name(&app);
        let token = vault.with_vault(move |v| {
            let item = v.named(&name)?.unwrap();
            Ok(v.values(&item.id)?["token"].expose().to_owned())
        }).await.unwrap();
        assert_eq!(token, secret);
    }
    let (_, status) = ask(&a, http::Method::GET, "token-example/connections", None).await;
    let states: Vec<&str> = status["computers"].as_array().unwrap().iter().map(|row| row["state"].as_str().unwrap()).collect();
    assert_eq!(states, ["not-signed-in", "connected", "connected"], "Studio's own is left as it was");
    // Away: that computer's own reason, and Try Again.
    network.lab_away.store(true, Ordering::SeqCst);
    let (_, saved) = ask(&a, http::Method::POST, "token-example/save-token", Some(json!({"token":secret,"computers":["Lab"]}))).await;
    assert_eq!(saved["computers"][0]["state"], "failed");
    assert_eq!(saved["computers"][0]["line"], "Lab is away. It can be saved there when it’s back.");
    assert_eq!(saved["computers"][0]["actions"], json!([{"id":"try-again","title":"Try Again"}]));
    assert_eq!(saved["computers"][0]["pasteAgain"], "Paste the token again to retry");
    // Nowhere written in plain text: the vaults keep it sealed.
    for entry in walkdir(root.path()) {
        let bytes = std::fs::read(&entry).unwrap_or_default();
        assert!(!bytes.windows(secret.len()).any(|window| window == secret.as_bytes()), "{} has the token in plain text", entry.display());
    }
    a_relay.stop().await;
    b_relay.stop().await;
    c_relay.stop().await;
    server.abort();
}

/// A token saved through Integrations is listed for the Vault on every computer that keeps it, one
/// entry per computer, named for it, never with the token itself; Sign Out takes its entry away, and
/// each computer's Vault page is told its vault changed (#5638).
#[tokio::test]
async fn a_token_saved_through_integrations_is_listed_where_each_computer_keeps_it() {
    let root = tempfile::tempdir().unwrap();
    let network = Arc::new(Network {
        measure: Default::default(),
        computers: Default::default(),
        lab_away: AtomicBool::new(false),
        legacy_lab: AtomicBool::new(false),
        cant_keep_lab: AtomicBool::new(false),
        keys: Default::default(),
        app_write_reply: Default::default(),
        tokens_sent: Default::default(),
        asked: Default::default(),
        alone: Default::default(),
        cant_switch_lab: Default::default(),
    });
    let (provider, client, server) = provider().await;
    let (a, a_vault, a_relay) = computer(root.path(), "Studio", network.clone(), client.clone(), None).await;
    let (b, b_vault, b_relay) = computer(root.path(), "Desk", network.clone(), client.clone(), None).await;
    let (c, _c_vault, c_relay) = computer(root.path(), "Lab", network.clone(), client, None).await;
    let (status, added) = ask(&a, http::Method::POST, "custom", Some(json!({"title":"Token example","url":format!("{}/mcp", provider.origin),"auth":"token"}))).await;
    assert_eq!(status, 200, "{added}");
    let app = a.require_app("token-example").unwrap();
    for svc in [&b, &c] {
        assert_eq!(svc.shared_mutation("save-app", &json!({"app":app})).await.0, 200);
    }
    let listed = |svc: Arc<MarketplaceService>| async move {
        let (status, answer) = ask_at(&svc, http::Method::GET, "kuvo/marketplace/tokens", None).await;
        assert_eq!(status, 200, "{answer}");
        answer
    };
    let rows = |answer: &Value| answer["tokens"].as_array().unwrap().iter()
        .map(|row| (row["title"].as_str().unwrap().to_owned(), row["computerName"].as_str().unwrap().to_owned(), row["here"] == true))
        .collect::<Vec<_>>();
    // None kept yet: nothing to list.
    assert_eq!(listed(a.clone()).await, json!({"tokens":[]}));
    let secret = "fixture-token-for-this-test-only-5638";
    provider.issued.lock().unwrap().push(secret.to_owned());
    let (mut studio_page, mut desk_page) = (a_vault.changes(), b_vault.changes());
    studio_page.borrow_and_update();
    desk_page.borrow_and_update();
    let (status, saved) = ask(&a, http::Method::POST, "token-example/save-token", Some(json!({"token":secret,"computers":["Studio","Desk"]}))).await;
    assert_eq!(status, 200, "{saved}");
    assert!(studio_page.has_changed().unwrap() && desk_page.has_changed().unwrap(), "each Vault page reads again");
    // Listed on every computer that keeps it, and on the others: this computer's first.
    // With the vault item that keeps it on the computer that answers, and never another's.
    let item_on = |vault: Arc<VaultResident>| {
        let name = crate::marketplace::connections::credentials_name(&app);
        async move { vault.with_vault(move |v| Ok(v.named(&name)?.unwrap().id)).await.unwrap() }
    };
    let (studio_item, desk_item) = (item_on(a_vault.clone()).await, item_on(b_vault.clone()).await);
    assert_ne!(studio_item, desk_item);
    let entry = json!({"app":"token-example","title":"Token example","auth":"token","computer":"Studio","computerName":"Studio","here":true,"item":studio_item});
    let on_studio = listed(a.clone()).await;
    assert_eq!(on_studio["tokens"][0], entry);
    assert!(on_studio["tokens"][1].get("item").is_none() && !on_studio.to_string().contains(&desk_item), "{on_studio}");
    let on_desk = listed(b.clone()).await;
    assert_eq!(on_desk["tokens"][0]["item"], json!(desk_item));
    assert!(on_desk["tokens"][1].get("item").is_none() && !on_desk.to_string().contains(&studio_item), "{on_desk}");
    assert!(!listed(c.clone()).await.to_string().contains("\"item\""), "Lab keeps none");
    assert_eq!(rows(&on_studio), [("Token example".into(), "Studio".into(), true), ("Token example".into(), "Desk".into(), false)]);
    assert_eq!(rows(&listed(b.clone()).await), [("Token example".into(), "Desk".into(), true), ("Token example".into(), "Studio".into(), false)]);
    assert_eq!(rows(&listed(c.clone()).await), [("Token example".into(), "Studio".into(), false), ("Token example".into(), "Desk".into(), false)]);
    assert!(!on_studio.to_string().contains(secret), "never the token itself");
    // Replacing one computer's token preserves the local item ID there.
    provider.issued.lock().unwrap().push("fixture-rotation".into());
    let (status, saved) = ask(&a, http::Method::POST, "token-example/save-token", Some(json!({"token":"fixture-rotation","computers":["Desk"]}))).await;
    assert_eq!(status, 200);
    assert_eq!(saved["computers"][0]["state"], "signed-in");
    assert_eq!(listed(b.clone()).await["tokens"][0]["item"], desk_item);
    assert!(!listed(b.clone()).await.to_string().contains("fixture-rotation"));
    // Sign Out in Integrations, for Desk from Studio: its entry goes, everywhere.
    desk_page.borrow_and_update();
    let (status, out) = ask(&a, http::Method::POST, "token-example/sign-out", Some(json!({"computer":"Desk"}))).await;
    assert_eq!(status, 200, "{out}");
    assert!(desk_page.has_changed().unwrap(), "Desk's Vault page reads again");
    for svc in [&a, &b, &c] {
        assert_eq!(rows(&listed(svc.clone()).await).into_iter().map(|(_, name, _)| name).collect::<Vec<_>>(), ["Studio"]);
    }
    // A sign-in refused on Lab, with nothing kept there: nothing to list for Lab.
    c.connections.record_refusal(&app, "The service refused the sign-in.");
    let (_, lab) = ask(&c, http::Method::GET, "token-example/connections", None).await;
    assert_eq!(lab["computers"].as_array().unwrap().iter().find(|row| row["name"] == "Lab").unwrap()["state"], "refused", "{lab}");
    assert_eq!(rows(&listed(a.clone()).await).into_iter().map(|(_, name, _)| name).collect::<Vec<_>>(), ["Studio"]);
    a_relay.stop().await;
    b_relay.stop().await;
    c_relay.stop().await;
    server.abort();
}

/// A computer refuses a token that isn't for one of its token integrations, and the row on the
/// computer it was pasted on says why in words naming that computer (#5571). An older computer
/// can't be picked, is never sent it, and says so at once; a computer picked twice is sent it once.
#[tokio::test]
async fn a_token_only_lands_where_its_integration_is_and_older_computers_say_why() {
    let root = tempfile::tempdir().unwrap();
    let network = Arc::new(Network {
        measure: Default::default(),
        computers: Default::default(),
        lab_away: AtomicBool::new(false),
        legacy_lab: AtomicBool::new(false),
        cant_keep_lab: AtomicBool::new(true),
        keys: Default::default(),
        app_write_reply: Default::default(),
        tokens_sent: Default::default(),
        asked: Default::default(),
        alone: Default::default(),
        cant_switch_lab: Default::default(),
    });
    let (provider, client, server) = provider().await;
    let (a, _, a_relay) = computer(root.path(), "Studio", network.clone(), client.clone(), None).await;
    let (b, b_vault, b_relay) = computer(root.path(), "Desk", network.clone(), client.clone(), None).await;
    let (c, _, c_relay) = computer(root.path(), "Lab", network.clone(), client, None).await;
    for (title, path) in [("Token example", "mcp"), ("Studio only", "other-mcp")] {
        let (status, added) = ask(&a, http::Method::POST, "custom", Some(json!({"title":title,"url":format!("{}/{path}", provider.origin),"auth":"token"}))).await;
        assert_eq!(status, 200, "{added}");
    }
    let app = a.require_app("token-example").unwrap();
    for svc in [&b, &c] {
        assert_eq!(svc.shared_mutation("save-app", &json!({"app":app})).await.0, 200);
    }
    let secret = "fixture-token-for-this-test-only-5571";
    provider.issued.lock().unwrap().push(secret.to_owned());
    let name = crate::marketplace::connections::credentials_name(&app);

    // Desk keeps nothing for an integration it doesn't have, or under another credential's name.
    assert_eq!(b.receive_token("studio-only", &name, secret).await.0, 409);
    assert_eq!(b.receive_token("token-example", "another-credential", secret).await.0, 409);
    let kept = b_vault.with_vault(move |v| Ok(v.named(&name)?.is_some())).await.unwrap();
    assert!(!kept, "nothing kept on a refusal");
    // Pasted on Studio for one Desk hasn't got: Desk's reason, naming Desk.
    let (_, saved) = ask(&a, http::Method::POST, "studio-only/save-token", Some(json!({"token":secret,"computers":["Desk"]}))).await;
    assert_eq!(saved["computers"][0]["state"], "failed");
    assert_eq!(saved["computers"][0]["line"], "The integration hasn’t reached Desk yet.");

    // Lab is older: its row can't be picked and says so; the sheet leaves it out.
    let (_, card) = ask(&a, http::Method::GET, "token-example", None).await;
    let lab = card["signIns"].as_array().unwrap().iter().find(|row| row["name"] == "Lab").unwrap().clone();
    assert_eq!(lab["pick"], json!({"ticked":false,"enabled":false}));
    assert_eq!(lab["line"], "It can keep sign-ins once Kuvo updates by itself.");
    assert_eq!(card["signedIn"]["action"]["title"], "Sign In on 2 Computers");
    // Asked anyway, it answers at once and is never sent it; Desk, named twice, is sent it once.
    network.tokens_sent.lock().unwrap().clear();
    let (_, saved) = ask(&a, http::Method::POST, "token-example/save-token", Some(json!({"token":secret,"computers":["Lab","Desk","Desk"]}))).await;
    assert_eq!(saved["computers"].as_array().unwrap().len(), 2);
    assert_eq!(saved["computers"][0]["line"], "Lab takes a token from here once Kuvo updates.");
    assert_eq!(saved["computers"][1]["state"], "signed-in");
    assert_eq!(*network.tokens_sent.lock().unwrap(), ["Desk"]);
    a_relay.stop().await;
    b_relay.stop().await;
    c_relay.stop().await;
    server.abort();
}

/// A token the service takes from Studio, but that Lab can't check from where it is (a network or
/// address rule there): Desk keeps it, and only Lab's row says why, in words naming it (#5571).
#[tokio::test]
async fn a_computer_whose_own_check_fails_is_the_only_row_that_does() {
    let root = tempfile::tempdir().unwrap();
    let network = Arc::new(Network {
        measure: Default::default(),
        computers: Default::default(),
        lab_away: AtomicBool::new(false),
        legacy_lab: AtomicBool::new(false),
        cant_keep_lab: AtomicBool::new(false),
        keys: Default::default(),
        app_write_reply: Default::default(),
        tokens_sent: Default::default(),
        asked: Default::default(),
        alone: Default::default(),
        cant_switch_lab: Default::default(),
    });
    let (provider, client, server) = provider().await;
    // (Lab's own way to the service leads nowhere: through a proxy on a port nothing listens on.)
    let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
    let nowhere = reqwest::Client::builder().proxy(reqwest::Proxy::all(format!("http://{closed}")).unwrap())
        .add_root_certificate(reqwest::Certificate::from_pem(include_bytes!("test-tls/ca.pem")).unwrap())
        .timeout(Duration::from_secs(5)).build().unwrap();
    let (a, _, a_relay) = computer(root.path(), "Studio", network.clone(), client.clone(), None).await;
    let (b, b_vault, b_relay) = computer(root.path(), "Desk", network.clone(), client, None).await;
    let (c, c_vault, c_relay) = computer(root.path(), "Lab", network.clone(), nowhere, None).await;
    let (status, added) = ask(&a, http::Method::POST, "custom", Some(json!({"title":"Token example","url":format!("{}/mcp", provider.origin),"auth":"token"}))).await;
    assert_eq!(status, 200, "{added}");
    let app = a.require_app("token-example").unwrap();
    for svc in [&b, &c] {
        assert_eq!(svc.shared_mutation("save-app", &json!({"app":app})).await.0, 200);
    }
    let secret = "fixture-token-for-this-test-only-5571";
    provider.issued.lock().unwrap().push(secret.to_owned());
    let (status, saved) = ask(&a, http::Method::POST, "token-example/save-token", Some(json!({"token":secret,"computers":["Desk","Lab"]}))).await;
    assert_eq!(status, 200, "{saved}");
    assert_eq!(saved["computers"][0], json!({"computer":"Desk","name":"Desk","state":"signed-in","words":"Signed in"}));
    assert_eq!(saved["computers"][1]["state"], "failed");
    assert_eq!(saved["computers"][1]["line"], "Lab couldn’t reach Token example to check the token.");
    let name = crate::marketplace::connections::credentials_name(&app);
    for (vault, kept) in [(&b_vault, true), (&c_vault, false)] {
        let name = name.clone();
        assert_eq!(vault.with_vault(move |v| Ok(v.named(&name)?.is_some())).await.unwrap(), kept);
    }
    a_relay.stop().await;
    b_relay.stop().await;
    c_relay.stop().await;
    server.abort();
}

fn walkdir(root: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let mut folders = vec![root.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(&folder).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() { folders.push(path) } else { files.push(path) }
        }
    }
    files
}

/// Older skills (from before the shared library): Studio's, from GitHub, reaches Desk.
/// Real: each computer's Marketplace, skill folder, name check and projection. Stood in: the
/// peer transport, and the setup's replication of the main's signed library (copied as it
/// arrives).
mod older_skills {
    use super::*;

    pub(super) fn network(lab_away: bool) -> Arc<Network> {
        Arc::new(Network {
        measure: Default::default(),
            computers: Default::default(),
            lab_away: AtomicBool::new(lab_away),
            legacy_lab: AtomicBool::new(false),
            cant_keep_lab: AtomicBool::new(false),
            keys: Default::default(),
            app_write_reply: Default::default(),
            tokens_sent: Default::default(),
            asked: Default::default(),
            alone: Default::default(),
            cant_switch_lab: Default::default(),
        })
    }

    /// An older skill as Kuvo kept it before the library: a folder in its own skill folder.
    pub(super) fn older(svc: &MarketplaceService, name: &str, text: &str) -> PathBuf {
        let folder = svc.skills.skills_dir.join(name);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(
            folder.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: {text}\n---\n\n{text}\n"),
        )
        .unwrap();
        folder
    }

    /// The main's (Studio's) library as the setup delivers it to `to`: what `to` couldn't
    /// project of it.
    pub(super) async fn delivered(main: &MarketplaceService, to: &MarketplaceService) -> Vec<String> {
        let kept = |svc: &MarketplaceService| svc.home.join("box/marketplace/standalone-v1.json");
        std::fs::create_dir_all(kept(to).parent().unwrap()).unwrap();
        // A main that has never shared anything has no file yet.
        let state = main.installations.read().unwrap();
        std::fs::write(kept(to), serde_json::to_vec(&state).unwrap()).unwrap();
        to.reconcile(None, &[]).await
    }

    pub(super) fn tree(folder: &Path) -> BTreeMap<String, Vec<u8>> {
        let mut out = BTreeMap::new();
        for entry in walk(folder) {
            let rel = entry.strip_prefix(folder).unwrap().to_string_lossy().into_owned();
            out.insert(rel, std::fs::read(&entry).unwrap());
        }
        out
    }

    pub(super) fn restored_local_files(folder: &Path) -> BTreeMap<String, Vec<u8>> {
        let mut files = tree(folder);
        assert_eq!(files.remove(".kuvo-local-skill"), Some(b"1".to_vec()));
        files
    }

    fn walk(folder: &Path) -> Vec<PathBuf> {
        let mut files = Vec::new();
        for entry in std::fs::read_dir(folder).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() { files.extend(walk(&path)); } else { files.push(path); }
        }
        files
    }

    pub(super) async fn row(svc: &Arc<MarketplaceService>, id: &str) -> Value {
        let (status, list) = svc.catalog_view(&HashMap::new()).await;
        assert_eq!(status, 200, "{list}");
        list["areas"].as_array().unwrap().iter().find(|area| area["id"] == "skills").unwrap()["items"]
            .as_array().unwrap().iter().find(|row| row["id"] == id).cloned()
            .unwrap_or_else(|| panic!("{id} isn't listed: {list}"))
    }

    pub(super) const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";
}
use older_skills::*;
use std::collections::BTreeMap;

#[tokio::test]
async fn an_older_skill_from_github_reaches_the_other_computer_with_its_source_by_itself() {
    let root = tempfile::tempdir().unwrap();
    let network = network(false);
    let (_, client, server) = provider().await;
    let (studio, _, studio_relay) = computer(root.path(), "Studio", network.clone(), client.clone(), None).await;
    let (desk, _, desk_relay) = computer(root.path(), "Desk", network.clone(), client.clone(), None).await;
    let (_lab, _, lab_relay) = computer(root.path(), "Lab", network, client, None).await;
    let folder = older(&studio, "frontend-design", "Distinctive front ends");
    let source = json!({"repository":"anthropics/skills","path":"skills/frontend-design","commit":COMMIT});
    std::fs::write(folder.join(".kuvo-source.json"), source.to_string()).unwrap();
    let before = tree(&folder);
    assert_eq!(row(&studio, "frontend-design").await["detail"], "Only on Studio");

    // (Desk and Lab have none by its name: every computer has answered.)
    assert!(!studio.share_legacy_skills().await, "nothing waits");
    let state = studio.installations.read().unwrap();
    let shared = state.skills.iter().find(|s| s.name == "frontend-design").expect("in the library");
    assert_eq!((shared.origin.as_str(), serde_json::to_value(&shared.source).unwrap()), ("github", source.clone()));
    let mut kept = tree(&folder);
    assert!(kept.remove(".kuvo-marketplace.json").is_some(), "Studio's own folder is the shared one now");
    assert_eq!(kept, before, "and nothing in it changed");

    // Desk, once the library reaches it: the same skill, from the same place.
    assert_eq!(delivered(&studio, &desk).await, Vec::<String>::new());
    let there = desk.skills.skills_dir.join("frontend-design");
    assert_eq!(std::fs::read(there.join("SKILL.md")).unwrap(), before["SKILL.md"]);
    let kept_source: Value = serde_json::from_slice(&std::fs::read(there.join(".kuvo-source.json")).unwrap()).unwrap();
    assert_eq!(kept_source, source);
    for svc in [&studio, &desk] {
        let listed = row(svc, "frontend-design").await;
        assert_eq!((listed["installed"].clone(), listed.get("detail")), (json!(true), None), "{listed}");
    }
    // Once is enough: shared, it isn't taken in again.
    assert!(!studio.share_legacy_skills().await);
    assert_eq!(studio.installations.read().unwrap(), state);
    for relay in [studio_relay, desk_relay, lab_relay] { relay.stop().await; }
    server.abort();
}

#[tokio::test]
async fn two_different_older_skills_of_one_name_are_both_kept_and_an_identical_one_becomes_one() {
    let root = tempfile::tempdir().unwrap();
    let network = network(false);
    let (_, client, server) = provider().await;
    let (studio, _, studio_relay) = computer(root.path(), "Studio", network.clone(), client.clone(), None).await;
    let (desk, _, desk_relay) = computer(root.path(), "Desk", network.clone(), client.clone(), None).await;
    let (lab, _, lab_relay) = computer(root.path(), "Lab", network.clone(), client, None).await;
    let studio_copy = older(&studio, "release-notes", "Release notes from the commits");
    let desk_copy = older(&desk, "release-notes", "Release notes from the commits");
    let lab_copy = older(&lab, "release-notes", "Release notes from the tickets");
    let (studio_had, lab_had) = (tree(&studio_copy), tree(&lab_copy));

    // Every computer answers: Lab's differs, so none is shared and none changes.
    for svc in [&studio, &desk, &lab] {
        assert!(!svc.share_legacy_skills().await);
    }
    assert!(studio.installations.read().unwrap().skills.is_empty());
    assert_eq!((tree(&studio_copy), tree(&desk_copy), tree(&lab_copy)), (studio_had.clone(), studio_had.clone(), lab_had.clone()));
    assert_eq!(row(&studio, "release-notes").await["detail"], "Only on Studio");
    assert_eq!(row(&lab, "release-notes").await["detail"], "Only on Lab");
    let (status, page) = ask_at(&studio, http::Method::GET, "kuvo/marketplace/skills/release-notes", None).await;
    assert_eq!(status, 200, "{page}");
    assert_eq!(page["status"]["words"], "Lab has a different release-notes. Each computer keeps its own.");
    assert_eq!(page["summary"], "Release notes from the commits");
    assert!(studio.installations.read().unwrap().skills.is_empty(), "opening its page shares nothing either");

    // Lab away: its copy can't be asked about, so nothing is shared yet; it's tried again.
    network.lab_away.store(true, Ordering::SeqCst);
    assert!(studio.share_legacy_skills().await, "it waits for Lab");
    assert!(studio.installations.read().unwrap().skills.is_empty());
    assert_eq!(tree(&lab_copy), lab_had);

    // Lab back without one of its own (taken away outside Kuvo): Studio's is shared, and Desk's,
    // the same, becomes that one.
    network.lab_away.store(false, Ordering::SeqCst);
    std::fs::remove_dir_all(&lab_copy).unwrap();
    assert!(!studio.share_legacy_skills().await);
    assert_eq!(studio.installations.read().unwrap().skills.len(), 1);
    assert_eq!(delivered(&studio, &desk).await, Vec::<String>::new());
    let mut desk_kept = tree(&desk_copy);
    assert!(desk_kept.remove(".kuvo-marketplace.json").is_some(), "Desk's identical one is the shared one");
    assert_eq!(desk_kept, studio_had);

    // A different one put in Lab's skill folder since (an older app's own route makes one): Lab
    // keeps it, nothing is replaced, and its list and page say which is which.
    let lab_copy = older(&lab, "release-notes", "Release notes from the tickets");
    let problems = delivered(&studio, &lab).await;
    assert_eq!(problems, ["A skill named release-notes is already installed on this computer."]);
    assert!(!lab.share_legacy_skills().await);
    assert_eq!(tree(&lab_copy), lab_had);
    assert_eq!(row(&lab, "release-notes").await["detail"], "Lab uses its own version");
    let (status, page) = ask_at(&lab, http::Method::GET, "kuvo/marketplace/skills/release-notes", None).await;
    assert_eq!(status, 200, "{page}");
    assert_eq!(page["status"]["words"], "Lab keeps its own release-notes. Agents there use that one.");
    assert_eq!(tree(&lab_copy), lab_had);
    assert_eq!(studio.installations.read().unwrap().skills.len(), 1);
    for relay in [studio_relay, desk_relay, lab_relay] { relay.stop().await; }
    server.abort();
}

/// Removing a shared skill takes the copies of it, one edited on its computer too (its edits are
/// in Recently Deleted). A computer's own different skill by that name stays, listed and used
/// there, and is deleted and restored there alone.
#[tokio::test]
async fn removing_a_shared_skill_leaves_a_computers_own_different_one() {
    let root = tempfile::tempdir().unwrap();
    let network = network(false);
    let (_, client, server) = provider().await;
    let (studio, _, studio_relay) = computer(root.path(), "Studio", network.clone(), client.clone(), None).await;
    let (desk, _, desk_relay) = computer(root.path(), "Desk", network.clone(), client.clone(), None).await;
    let (lab, _, lab_relay) = computer(root.path(), "Lab", network, client, None).await;
    let shared = older(&studio, "kept-notes", "Notes from the commits");
    let had = tree(&shared);
    older(&studio, "kept-tone", "Plain words");
    // Desk's is identical, so it becomes the shared one; its copy of the other is edited there.
    let identical = older(&desk, "kept-notes", "Notes from the commits");
    assert!(!studio.share_legacy_skills().await);
    assert_eq!(studio.installations.read().unwrap().skills.len(), 2);
    assert_eq!(delivered(&studio, &desk).await, Vec::<String>::new());
    assert!(identical.join(MARKETPLACE_SKILL).exists());
    let edited = desk.skills.skills_dir.join("kept-tone");
    std::fs::write(edited.join("SKILL.md"), "---\nname: kept-tone\ndescription: Edited here\n---\n").unwrap();
    // Lab's is different, with a file of its own. So is one whose folder has another name.
    let own = older(&lab, "kept-notes", "Notes from the tickets");
    std::fs::write(own.join("example.txt"), "Only on Lab.").unwrap();
    let renamed = lab.skills.skills_dir.join("my-tone");
    std::fs::create_dir_all(&renamed).unwrap();
    std::fs::write(renamed.join("SKILL.md"), "---\nname: kept-tone\ndescription: Lab's tone\n---\n").unwrap();
    let (own_had, renamed_had) = (tree(&own), tree(&renamed));
    assert_eq!(delivered(&studio, &lab).await, ["A skill named kept-notes is already installed on this computer."]);

    for name in ["kept-notes", "kept-tone"] {
        let path = format!("kuvo/marketplace/skills/{name}");
        let (_, page) = ask_at(&studio, http::Method::GET, &path, None).await;
        let (status, answer) = ask_at(&studio, http::Method::DELETE, &path, Some(json!({"was": page["revision"]}))).await;
        assert_eq!((status, answer["problems"].clone()), (200, json!([])), "{answer}");
    }
    let archived = |svc: &MarketplaceService, name: &str| {
        svc.skills.skill_trash_entries().into_iter().find(|entry| entry["folder"] == name)
            .map(|entry| svc.skills.trash_dir.join(entry["id"].as_str().unwrap()))
    };
    // (Twice: the same list again, as after a restart, changes nothing more.)
    for _ in 0..2 {
        assert_eq!(delivered(&studio, &desk).await, Vec::<String>::new());
        assert_eq!(delivered(&studio, &lab).await, Vec::<String>::new());
    }
    assert!(!shared.exists() && !identical.exists() && !edited.exists());
    let mut gone = tree(&archived(&desk, "kept-notes").expect("Desk's copy is in Recently Deleted"));
    assert!(gone.remove(MARKETPLACE_SKILL).is_some());
    assert_eq!(gone, had);
    let edits = std::fs::read_to_string(archived(&desk, "kept-tone").unwrap().join("SKILL.md")).unwrap();
    assert!(edits.contains("Edited here"));
    let off = |svc: &MarketplaceService| kuvo_store::skills::removed(&svc.home).into_iter().collect::<Vec<_>>();
    assert_eq!(off(&desk), ["kept-notes", "kept-tone"]);

    // Lab's own stay as they were, for its agents and in its list, and aren't shared.
    assert_eq!((tree(&own), tree(&renamed)), (own_had.clone(), renamed_had));
    assert!(!lab.skills.skills_dir.join("kept-tone").exists(), "only the shared copy went");
    assert_eq!(archived(&lab, "kept-notes"), None);
    assert_eq!(off(&lab), Vec::<String>::new());
    assert_eq!(row(&lab, "kept-notes").await["detail"], "Only on Lab");
    assert!(!lab.share_legacy_skills().await);
    assert!(studio.installations.read().unwrap().skills.is_empty());

    // Deleted on Lab: to its own Recently Deleted, and back from it, changing nothing shared.
    let state = lab.installations.read().unwrap();
    let path = "kuvo/marketplace/skills/kept-notes";
    let (status, page) = ask_at(&lab, http::Method::GET, path, None).await;
    assert_eq!(status, 200, "{page}");
    assert_eq!(ask_at(&lab, http::Method::DELETE, path, Some(json!({"was": "an older one"}))).await.0, 409);
    assert_eq!(tree(&own), own_had);
    assert_eq!(ask_at(&lab, http::Method::DELETE, path, Some(json!({"was": page["revision"]}))).await.0, 200);
    let away = archived(&lab, "kept-notes").expect("in Lab's Recently Deleted");
    assert!(!own.exists());
    assert_eq!(tree(&away), own_had);
    assert_eq!(off(&lab), ["kept-notes"]);
    let id = away.file_name().unwrap().to_str().unwrap();
    let (status, answer) = ask_at(&lab, http::Method::POST, "kuvo/marketplace/skills/restore", Some(json!({"id": id}))).await;
    assert_eq!(status, 200, "{answer}");
    assert_eq!(restored_local_files(&own), own_had);
    assert_eq!(off(&lab), Vec::<String>::new());
    assert_eq!(lab.installations.read().unwrap(), state);
    for relay in [studio_relay, desk_relay, lab_relay] { relay.stop().await; }
    server.abort();
}

/// What an older version left: a removal with no word of a shared skill still goes by name (to
/// Recently Deleted), and one already archived by name stays there.
#[tokio::test]
async fn an_older_removal_without_a_shared_skill_goes_by_name_and_its_archives_stay() {
    let root = tempfile::tempdir().unwrap();
    let (_, client, server) = provider().await;
    let (lab, _, relay) = computer(root.path(), "Lab", network(false), client, None).await;
    let local = older(&lab, "local-notes", "Deleted where it was");
    let local_had = tree(&local);
    let key = |n: u8| format!("00000000-0000-0000-0000-00000000000{n}");
    let id = format!("kept-notes-{}", now_secs());
    let away = lab.skills.trash_dir.join(&id);
    std::fs::create_dir_all(&away).unwrap();
    std::fs::write(away.join("SKILL.md"), "---\nname: kept-notes\ndescription: Lab's own\n---\n").unwrap();
    let away_had = tree(&away);
    let record = json!({"name": "kept-notes", "key": key(2), "folder": lab.skills.skills_dir.join("kept-notes"), "managed": false});
    std::fs::write(lab.skills.trash_record_path(&id), record.to_string()).unwrap();
    let list = lab.home.join("box/marketplace/standalone-v1.json");
    std::fs::create_dir_all(list.parent().unwrap()).unwrap();
    std::fs::write(&list, json!({"format": 1, "apps": [], "skills": [], "removedSkills": [
        {"name": "local-notes", "key": key(1)},
        {"name": "kept-notes", "key": key(2), "managed": {"origin": "created"}},
    ]}).to_string()).unwrap();

    assert_eq!(lab.reconcile(None, &[]).await, Vec::<String>::new());
    assert!(!local.exists());
    let entries = lab.skills.skill_trash_entries();
    let gone = entries.iter().find(|entry| entry["folder"] == "local-notes").expect("in Recently Deleted");
    assert_eq!(tree(&lab.skills.trash_dir.join(gone["id"].as_str().unwrap())), local_had);
    assert_eq!(tree(&away), away_had);
    assert!(lab.skills.trash_record_path(&id).exists());
    assert_eq!(entries.len(), 2);
    relay.stop().await;
    server.abort();
}

/// The shared list can change while a computer's own skill waits to be deleted or restored there
/// (the skills folder is busy): what's on disk and off for agents afterwards follows the list as
/// it is then. The lock is held for the whole change, so the order is always the same.
#[tokio::test]
async fn deleting_or_restoring_its_own_skill_follows_shared_changes_made_meanwhile() {
    let root = tempfile::tempdir().unwrap();
    let (_, client, server) = provider().await;
    let (lab, _, relay) = computer(root.path(), "Lab", network(false), client, None).await;
    let own = older(&lab, "kept-notes", "Notes from the tickets");
    let own_had = tree(&own);
    let removal = |name: &str, key: &str| RemovedSkill {
        name: name.into(), key: key.into(), restored: None, builtin: None,
        managed: Some(RemovedManaged { origin: "created".into(), version: None, source: None }),
    };
    let first = removal("kept-notes", "00000000-0000-0000-0000-000000000001");
    let saved = lab.installations.save(|mut state| {
        state.removed_skills = Some(vec![first.clone()]);
        Ok(state)
    }).await;
    assert!(matches!(saved, SaveOutcome::Saved { .. }));
    assert_eq!(lab.reconcile(None, &[]).await, Vec::<String>::new());
    let off = || kuvo_store::skills::removed(&lab.home).into_iter().collect::<Vec<_>>();
    assert_eq!(off(), Vec::<String>::new());
    let (_, page) = ask_at(&lab, http::Method::GET, "kuvo/marketplace/skills/kept-notes", None).await;

    // Its own is being deleted, and waits: another shared skill arrives and is written.
    let busy = lab.skills.mutation_lock().unwrap();
    let body = json!({"was": page["revision"]});
    let mut deleting = std::pin::pin!(lab.skill_delete("kept-notes", &body));
    tokio::select! {
        biased;
        answer = &mut deleting => panic!("it didn't wait: {answer:?}"),
        () = std::future::ready(()) => {}
    }
    let arrived = InstalledSkill {
        name: "arrived-notes".into(), origin: "created".into(), source: None, version: None,
        files: vec![kuvo_setup::marketplace_data::pack_file("SKILL.md", b"---\nname: arrived-notes\ndescription: New\n---\n")],
    };
    let saved = lab.installations.save(|mut state| {
        state.skills.push(arrived.clone());
        Ok(state)
    }).await;
    assert!(matches!(saved, SaveOutcome::Saved { .. }));
    let package = crate::skills::store::SkillPackage { name: arrived.name.clone(), files: arrived.files.clone(), source: None };
    lab.skills.write_skill_package(&package, Some(&skill_revision(&arrived))).unwrap();
    let folder = lab.skills.skills_dir.join("arrived-notes");
    let arrived_had = tree(&folder);
    drop(busy);
    let (status, answer) = deleting.await;
    assert_eq!((status, answer["problems"].clone()), (200, json!([])), "{answer}");
    assert!(!own.exists());
    assert!(folder.exists(), "the skill that arrived meanwhile stays");
    assert_eq!(tree(&folder), arrived_had);
    assert_eq!(off(), ["kept-notes"]);

    // Its own is being restored, and waits: that shared skill is removed.
    let id = lab.skills.skill_trash_entries().iter().find(|entry| entry["folder"] == "kept-notes")
        .expect("in Recently Deleted")["id"].clone();
    let busy = lab.skills.mutation_lock().unwrap();
    let body = json!({"id": id});
    let mut restoring = std::pin::pin!(lab.skill_restore(&body));
    tokio::select! {
        biased;
        answer = &mut restoring => panic!("it didn't wait: {answer:?}"),
        () = std::future::ready(()) => {}
    }
    let second = removal("arrived-notes", "00000000-0000-0000-0000-000000000002");
    let saved = lab.installations.save(|mut state| {
        state.skills.clear();
        state.removed_skills.get_or_insert_with(Vec::new).push(second.clone());
        Ok(state)
    }).await;
    assert!(matches!(saved, SaveOutcome::Saved { .. }));
    drop(busy);
    let (status, answer) = restoring.await;
    assert_eq!(status, 200, "{answer}");
    assert_eq!(restored_local_files(&own), own_had);
    assert!(!folder.exists(), "the one removed meanwhile is gone");
    assert_eq!(off(), ["arrived-notes"]);
    let entries = lab.skills.skill_trash_entries();
    let gone = entries.iter().find(|entry| entry["folder"] == "arrived-notes").expect("in Recently Deleted");
    assert_eq!(tree(&lab.skills.trash_dir.join(gone["id"].as_str().unwrap())), arrived_had);
    assert_eq!(entries.len(), 1);
    relay.stop().await;
    server.abort();
}

/// One deleted on a computer from its own skills (to Recently Deleted there) isn't brought back
/// to it by another computer's copy of it.
#[tokio::test]
async fn an_older_skill_deleted_on_one_computer_isnt_brought_back_by_another() {
    let root = tempfile::tempdir().unwrap();
    let network = network(false);
    let (_, client, server) = provider().await;
    let (studio, _, studio_relay) = computer(root.path(), "Studio", network.clone(), client.clone(), None).await;
    let (desk, _, desk_relay) = computer(root.path(), "Desk", network.clone(), client.clone(), None).await;
    let (_lab, _, lab_relay) = computer(root.path(), "Lab", network, client, None).await;
    older(&studio, "notes", "Meeting notes");
    let deleted = older(&desk, "notes", "Meeting notes");
    // (As Settings › Skills deletes one of this computer's own: to its Recently Deleted.)
    std::fs::create_dir_all(&desk.skills.trash_dir).unwrap();
    std::fs::rename(&deleted, desk.skills.trash_dir.join("notes-1794600000")).unwrap();
    assert!(!studio.share_legacy_skills().await);
    assert!(studio.installations.read().unwrap().skills.is_empty(), "not shared");
    assert!(!deleted.exists(), "and not back on Desk");
    assert_eq!(row(&studio, "notes").await["detail"], "Only on Studio");
    for relay in [studio_relay, desk_relay, lab_relay] { relay.stop().await; }
    server.abort();
}

#[tokio::test]
async fn marketplace_large_github_update_offline_sync_and_restore() {
    use kuvo_setup::marketplace_data::{pack_file, SkillSource, GITHUB_BYTES};
    let root = tempfile::tempdir().unwrap();
    let (main, member, network) = paired_setups(root.path()).await;
    let (studio, _, relay) = computer(root.path(), "Studio", network.clone(), reqwest::Client::new(), Some(main.handle())).await;
    let mut skill = InstalledSkill {
        name: "large".into(), origin: "github".into(), version: None,
        source: Some(SkillSource {
            repository: "fixture/skills".into(), path: "skills/large".into(),
            commit: "a".repeat(40), r#ref: Some("main".into()),
        }),
        files: vec![pack_file("SKILL.md", b"---\nname: large\ndescription: Test\n---\nOriginal")],
    };
    assert_eq!(studio.save_skill_with_id(skill.clone(), None).await.0, 200);
    let first = studio.installations.snapshot(None).await.unwrap();
    member.handle().accept_marketplace_snapshot(first.clone()).await.unwrap();
    let was = json!(skill_revision(&skill));
    // Two existing skills leave room for a maximum-size GitHub package.
    for name in ["one", "two"] {
        let existing = InstalledSkill {
            name: name.into(), files: vec![pack_file("SKILL.md", &vec![b'x';65536])],
            source: None, origin: "folder".into(), version: None,
        };
        assert_eq!(studio.save_skill_with_id(existing, None).await.0, 200);
    }
    let mut doc = b"---\nname: large\ndescription: Test\n---\nUpdated".to_vec();
    doc.resize(114980, b'x');
    let raw = vec![42; GITHUB_BYTES - doc.len()];
    skill.source.as_mut().unwrap().commit = "b".repeat(40);
    skill.files = vec![pack_file("SKILL.md", &doc), pack_file("shared/data", &raw)];
    let request = json!({"act":{"item":"save-skill", "body":{"skill":skill, "was":was}}});
    assert!(kuvo_peers::work_queue_mails(request, 1).is_some());
    let (desk, _, desk_relay) = computer(root.path(), "Desk", network, reqwest::Client::new(), Some(member.handle())).await;
    let (status, result) = desk.save_skill_with_id(skill.clone(), Some(&was)).await;
    desk_relay.stop().await;
    drop(desk);
    assert_eq!(status, 200, "{result}");
    let folder = studio.skills.skills_dir.join("large");
    assert!(std::fs::read(folder.join("shared/data")).unwrap() == raw);
    let mut bad = skill.clone();
    bad.files[1].sha256 = "0".repeat(64);
    let revision = json!(skill_revision(&skill));
    assert_ne!(studio.save_skill_with_id(bad, Some(&revision)).await.0, 200);
    let mut extra = skill.clone();
    extra.name = "overflow".into();
    extra.files.extend((0..2000).map(|i| pack_file(&format!("over/{i}"), b"x")));
    assert_eq!(studio.save_skill_with_id(extra, None).await.0, 422);
    assert!(std::fs::read(folder.join("shared/data")).unwrap() == raw);

    let ask = |body| PeerAct { method: "GET".into(), item: "installation-snapshot".into(), body };
    assert_eq!(studio.marketplace_for_peer(ask(json!({"sequence":1}))).await.0, 409);
    let (status, snapshot) = studio.marketplace_for_peer(ask(json!({"sequence":1,"largeSkills":true}))).await;
    assert_eq!(status, 200);
    let mails = kuvo_peers::work_queue_mails(json!({"acted":{"id":"fixture","status":200,"value":{"installationSnapshot":snapshot}}}), 1).unwrap();
    assert!(mails.iter().all(|m| m.encode().len() <= kuvo_wire::mail::MAX_PLAINTEXT));
    let mut corrupt = snapshot.clone();
    corrupt["s"] = json!("A".repeat(86));
    assert!(member.handle().accept_marketplace_snapshot(corrupt).await.is_err());
    assert_eq!(member.handle().marketplace_setup().unwrap().sequence, 1);
    member.handle().accept_marketplace_snapshot(snapshot.clone()).await.unwrap();
    member.handle().accept_marketplace_snapshot(first).await.unwrap();
    drop(member);
    let home = root.path().join("Desk");
    let member = start_setup(&home, "Desk").await;
    let account = home.join("account");
    let skills = Arc::new(SkillStore::for_home(&home, &account));
    let store = InstallationsStore::new(&home, &account, Some(member.handle()), skills.clone(), ConfigPaths::for_home(&home, false));
    assert_eq!(store.read().unwrap().skills.len(), 3);
    assert!(store.project_skills(None).is_empty());
    let path = skills.skills_dir.join("large/shared/data");
    assert!(std::fs::read(&path).unwrap() == raw);

    assert_eq!(studio.shared_mutation("remove-skill", &json!({"id":"large","was":revision})).await.0, 200);
    member.handle().accept_marketplace_snapshot(studio.installations.snapshot(None).await.unwrap()).await.unwrap();
    member.handle().accept_marketplace_snapshot(snapshot).await.unwrap();
    assert!(store.project_skills(None).is_empty());
    assert!(!path.exists());
    let id = std::fs::read_dir(&studio.skills.trash_dir).unwrap().flatten()
        .find(|e| e.path().is_dir()).unwrap().file_name().into_string().unwrap();
    let (status, answer) = studio.skill_restore(&json!({"id":id})).await;
    assert_eq!(status, 200, "{answer}");
    assert!(std::fs::read(folder.join("shared/data")).unwrap() == raw);
    relay.stop().await;
}

/// A skill from GitHub with more files than older versions take.
fn many_files(name: &str) -> InstalledSkill {
    use kuvo_setup::marketplace_data::{pack_file, SkillSource};
    let mut files = vec![pack_file("SKILL.md", format!("---\nname: {name}\ndescription: Test\n---\nMany files").as_bytes())];
    files.extend((0..100).map(|i| pack_file(&format!("shared/{i}.md"), b"x")));
    InstalledSkill {
        name: name.into(), files, origin: "github".into(), version: None,
        source: Some(SkillSource { repository: "fixture/skills".into(), path: name.into(), commit: "a".repeat(40), r#ref: None }),
    }
}

fn one_file(name: &str) -> InstalledSkill {
    InstalledSkill {
        name: name.into(), source: None, origin: "folder".into(), version: None,
        files: vec![kuvo_setup::marketplace_data::pack_file("SKILL.md", format!("---\nname: {name}\ndescription: Test\n---\nSmall").as_bytes())],
    }
}

/// Leaves a stopped computer's library as an older version stores the copy made for it. `saved`:
/// that version then led the setup and saved a change, so it's a newer list, without the note.
fn left_by_an_older_version(home: &Path, saved: bool) {
    let file = home.join(kuvo_store::link::PATH);
    let mut link: Value = kuvo_store::link::read(&file).unwrap().unwrap();
    let entry = &mut link["shared"]["marketplaceInstallations"];
    let mut copy = kuvo_setup::marketplace_data::blobs::inline(home, &entry["value"], false).unwrap();
    if saved {
        // Saving reserializes the fields this version knows, losing all copy markers.
        copy = json!(serde_json::from_value::<Installations>(copy).unwrap());
        entry["sequence"] = json!(entry["sequence"].as_u64().unwrap() + 1);
    }
    entry["value"] = copy;
    kuvo_store::link::write(&file, &link).unwrap();
}

fn names(svc: &MarketplaceService) -> Vec<String> {
    svc.installations.read().unwrap().skills.into_iter().map(|skill| skill.name).collect()
}

#[tokio::test]
async fn a_rename_in_an_inline_list_never_sends_the_old_skill_back() {
    for older_writer in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let (main, member, network) = paired_setups(root.path()).await;
        let (studio, _, relay) = computer(
            root.path(),
            "Studio",
            network.clone(),
            reqwest::Client::new(),
            Some(main.handle()),
        )
        .await;
        let (desk, _, desk_relay) = computer(
            root.path(),
            "Desk",
            network.clone(),
            reqwest::Client::new(),
            Some(member.handle()),
        )
        .await;
        let mut before = one_file("before");
        // Exactly at the legacy limit, including the instructions.
        let size = kuvo_setup::marketplace_data::SKILL_FILE_LIMIT
            - STANDARD.decode(&before.files[0].data).unwrap().len();
        before.files.push(kuvo_setup::marketplace_data::pack_file(
            "support",
            &vec![0; size],
        ));
        assert_eq!(studio.save_skill_with_id(before.clone(), None).await.0, 200);
        desk.ask_main(Duration::from_secs(5)).await.unwrap();
        let revision = member.handle().marketplace_setup().unwrap().sequence;
        assert_eq!(names(&desk), ["before"]);

        let after = one_file("after");
        if older_writer {
            let inline = json!({"format":1,"apps":[],"skills":[after]});
            main.handle()
                .save_marketplace_installations(Some(revision), inline)
                .await
                .unwrap();
        } else {
            let edit = json!({"skill":after,"original":before.name,"was":skill_revision(&before)});
            assert_eq!(studio.shared_mutation("edit-skill", &edit).await.0, 200);
        }
        let snapshot = studio.installations.snapshot(Some(revision)).await.unwrap();
        desk.installations.accept_snapshot(snapshot).await.unwrap();
        let state = member.handle().marketplace_setup().unwrap();
        assert_eq!(state.sequence, revision + 1);
        assert_eq!(names(&desk), ["after"]);
        assert!(state.kept.is_empty());
        *network.measure.lock().unwrap() = Some(Sent::default());
        assert!(!desk.return_kept_skills().await);
        assert_eq!(
            network.measure.lock().unwrap().take().unwrap().mail_bytes,
            0
        );
        assert_eq!(names(&studio), ["after"]);
        relay.stop().await;
        desk_relay.stop().await;
    }
}

#[tokio::test]
async fn an_older_computers_sign_in_and_small_skills_outlast_a_larger_skill() {
    let root = tempfile::tempdir().unwrap();
    let (main, member, network) = paired_setups(root.path()).await;
    let (provider, client, server) = provider().await;
    let (studio, _, relay) = computer(root.path(), "Studio", network.clone(), client.clone(), Some(main.handle())).await;
    let (desk, vault, desk_relay) = computer(root.path(), "Desk", network.clone(), client.clone(), Some(member.handle())).await;
    let (status, added) = ask(&studio, http::Method::POST, "custom", Some(json!({"title":"Token example","url":format!("{}/mcp", provider.origin),"auth":"token"}))).await;
    assert_eq!(status, 200, "{added}");
    assert_eq!(studio.save_skill_with_id(one_file("small"), None).await.0, 200);
    desk.ask_main(Duration::from_secs(5)).await.unwrap();
    desk.reconcile(None, &[]).await;
    let app = studio.require_app("token-example").unwrap();
    let name = crate::marketplace::connections::credentials_name(&app);
    let secret = "fixture-token-for-this-test-only-5814";
    provider.issued.lock().unwrap().push(secret.to_owned());
    let (status, message) = desk.receive_token(&app.id, &name, secret).await;
    assert_eq!(status, 200, "{message}");
    let token = || {
        let (vault, name) = (vault.clone(), name.clone());
        async move {
            vault.with_vault(move |v| {
                let Some(item) = v.named(&name)? else { return Ok(None) };
                Ok(Some(v.values(&item.id)?["token"].expose().to_owned()))
            }).await.unwrap()
        }
    };
    assert_eq!(token().await.as_deref(), Some(secret));

    // The main adds a larger skill, then Desk is left with the copy an older version reads.
    assert_eq!(studio.save_skill_with_id(many_files("large"), None).await.0, 200);
    desk.ask_main(Duration::from_secs(5)).await.unwrap();
    desk_relay.stop().await;
    drop(desk);
    drop(member);
    let home = root.path().join("Desk");
    left_by_an_older_version(&home, false);
    let member = start_setup(&home, "Desk").await;
    let (desk, _, desk_relay) = computer_with_vault(root.path(), "Desk", network, client, Some(member.handle()), |_, _| vault.clone()).await;
    desk.reconcile(None, &[]).await;
    desk.connections.clean_removed_connections().await;
    assert_eq!(names(&desk), ["small"]);
    assert_eq!(token().await.as_deref(), Some(secret), "its sign-in is only on this computer");
    assert!(desk.skills.skills_dir.join("small/SKILL.md").exists());

    // Updated, it asks for what it lacks, and nothing it had is touched.
    desk.ask_main(Duration::from_secs(5)).await.unwrap();
    desk.reconcile(None, &[]).await;
    desk.connections.clean_removed_connections().await;
    assert_eq!(names(&desk), ["small", "large"]);
    assert!(desk.skills.skills_dir.join("small/SKILL.md").exists());
    assert!(desk.skills.skills_dir.join("large/shared/99.md").exists());
    assert_eq!(token().await.as_deref(), Some(secret));
    relay.stop().await;
    desk_relay.stop().await;
    server.abort();
}

#[tokio::test]
async fn a_main_gets_back_the_larger_skills_it_lost_while_an_older_version_led() {
    for saved in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let (main, member, network) = paired_setups(root.path()).await;
        let (studio, _, relay) = computer(root.path(), "Studio", network.clone(), reqwest::Client::new(), Some(main.handle())).await;
        for skill in [one_file("small"), many_files("large"), many_files("second")] {
            assert_eq!(studio.save_skill_with_id(skill, None).await.0, 200);
        }
        let (desk, _, desk_relay) = computer(root.path(), "Desk", network.clone(), reqwest::Client::new(), Some(member.handle())).await;
        desk.ask_main(Duration::from_secs(5)).await.unwrap();
        assert_eq!(names(&desk), ["small", "large", "second"]);

        relay.stop().await;
        drop(studio);
        drop(main);
        let home = root.path().join("Studio");
        left_by_an_older_version(&home, saved);
        let main = start_setup(&home, "Studio").await;
        let (studio, _, relay) = computer(root.path(), "Studio", network, reqwest::Client::new(), Some(main.handle())).await;
        studio.reconcile(None, &[]).await;
        assert_eq!(names(&studio), ["small"]);

        // Desk hears from it again. It kept both, and gives them back once.
        desk.ask_main(Duration::from_secs(5)).await.unwrap();
        assert_eq!(names(&desk), ["small", "large", "second"], "saved: {saved}");
        assert_eq!(member.handle().marketplace_setup().unwrap().kept, ["large", "second"]);
        assert!(!desk.return_kept_skills().await, "nothing still waits");
        assert_eq!(names(&studio), ["small", "large", "second"]);
        assert!(studio.skills.skills_dir.join("large/shared/99.md").exists());
        let (ours, theirs) = (main.handle().marketplace_setup().unwrap(), member.handle().marketplace_setup().unwrap());
        assert_eq!((ours.sequence, ours.value), (theirs.sequence, theirs.value));
        assert!(theirs.kept.is_empty());
        relay.stop().await;
        desk_relay.stop().await;
    }
}

/// Larger than any version before 0.8.0 takes from GitHub: it reaches the other computer whole, and
/// that one still knows where it's from.
#[tokio::test]
async fn a_github_skill_over_the_earlier_limits_keeps_its_source_on_every_computer() {
    let root = tempfile::tempdir().unwrap();
    let (main, member, network) = paired_setups(root.path()).await;
    let (studio, _, relay) = computer(root.path(), "Studio", network.clone(), reqwest::Client::new(), Some(main.handle())).await;
    let mut skill = many_files("wide");
    skill.files.extend((100..551).map(|i| kuvo_setup::marketplace_data::pack_file(&format!("shared/{i}.md"), &[b'x'; 6000])));
    let (status, answer) = studio.save_skill_with_id(skill.clone(), None).await;
    assert_eq!(status, 200, "{answer}");
    let (desk, _, desk_relay) = computer(root.path(), "Desk", network, reqwest::Client::new(), Some(member.handle())).await;
    desk.ask_main(Duration::from_secs(5)).await.unwrap();
    desk.reconcile(None, &[]).await;
    assert_eq!(desk.installations.read().unwrap().skills, [skill.clone()]);
    assert_eq!(std::fs::read_dir(desk.skills.skills_dir.join("wide/shared")).unwrap().count(), 551);

    // A newer commit of it, saved from the other computer.
    let was = json!(skill_revision(&skill));
    skill.source.as_mut().unwrap().commit = "b".repeat(40);
    skill.files[1] = kuvo_setup::marketplace_data::pack_file(&skill.files[1].path, b"newer");
    let (status, answer) = desk.save_skill_with_id(skill.clone(), Some(&was)).await;
    assert_eq!(status, 200, "{answer}");
    // (Compared before it's printed: it's 4 MB of files.)
    assert!(studio.installations.read().unwrap().skills == [skill], "the other computer has the newer one, and where it's from");
    relay.stop().await;
    desk_relay.stop().await;
}

/// An older version that handed a larger skill on left out where it's from. A computer that still
/// knows puts that back, and so does adding it from its link again; its files stay as they are.
#[tokio::test]
async fn a_larger_skill_that_lost_where_its_from_gets_it_back() {
    let root = tempfile::tempdir().unwrap();
    let (main, _, network) = paired_setups(root.path()).await;
    let (studio, _, relay) = computer(root.path(), "Studio", network, reqwest::Client::new(), Some(main.handle())).await;
    let whole = many_files("large");
    let mut lost = whole.clone();
    (lost.origin, lost.source) = ("folder".into(), None);
    let kept = || studio.installations.read().unwrap().skills == [whole.clone()];

    assert_eq!(studio.save("adopt-skill", json!({"skill": lost}), &[]).await.0, 200);
    assert!(!kept());
    assert_eq!(studio.save("adopt-skill", json!({"skill": whole}), &[]).await.0, 200);
    assert!(kept(), "given back by a computer that knows it");
    // The one without it, given after: nothing is lost.
    studio.save("adopt-skill", json!({"skill": lost}), &[]).await;
    assert!(kept());

    let was = json!(skill_revision(&whole));
    assert_eq!(ask_at(&studio, http::Method::DELETE, "kuvo/marketplace/skills/large", Some(json!({"was": was}))).await.0, 200);
    assert_eq!(studio.save("save-skill", json!({"skill": lost}), &[]).await.0, 200);
    assert_eq!(studio.save("save-skill", json!({"skill": whole, "rejectTaken": true}), &[]).await.0, 200);
    assert!(kept(), "added from its link again");
    relay.stop().await;
}

async fn install_notes(svc: &MarketplaceService) -> InstalledSkill {
    let skill = one_file("kept-notes");
    let saved = svc.installations.save(|mut state| {
        state.skills.push(skill.clone());
        Ok(state)
    }).await;
    assert!(matches!(saved, SaveOutcome::Saved { .. }));
    assert!(svc.reconcile(None, &[]).await.is_empty());
    skill
}

async fn remove_notes(svc: &Arc<MarketplaceService>, skill: &InstalledSkill) -> String {
    let body = json!({"was": skill_revision(skill)});
    assert_eq!(ask_at(svc, http::Method::DELETE, "kuvo/marketplace/skills/kept-notes", Some(body)).await.0, 200);
    svc.skills.skill_trash_entries()[0]["id"].as_str().unwrap().into()
}

async fn restore_notes(svc: &Arc<MarketplaceService>, id: &str) -> u16 {
    ask_at(svc, http::Method::POST, "kuvo/marketplace/skills/restore", Some(json!({"id": id}))).await.0
}

async fn assert_deleted(svc: &Arc<MarketplaceService>, id: &str) {
    let (status, list) = svc.catalog_view(&HashMap::new()).await;
    assert_eq!(status, 200);
    let skills = list["areas"].as_array().unwrap().iter().find(|a| a["id"] == "skills").unwrap();
    assert!(skills["here"]["deleted"]["items"].as_array().unwrap().iter().any(|i| i["id"] == id));
}

#[tokio::test]
async fn restore_notes_from_an_older_local_archive_never_shares_private_files() {
    for managed in [Some(false), None] {
        let root = tempfile::tempdir().unwrap();
        let network = network(false);
        let (_, client, server) = provider().await;
        let (studio, _, a) = computer(root.path(), "Studio", network.clone(), client.clone(), None).await;
        let (desk, _, b) = computer(root.path(), "Desk", network, client, None).await;
        let skill = install_notes(&studio).await;
        let shared = remove_notes(&studio, &skill).await;
        assert!(delivered(&studio, &desk).await.is_empty());
        let removed = desk.installations.read().unwrap();
        let key = &removal_for(&removed, &skill.name).unwrap().key;
        let folder = desk.skills.skills_dir.join(&skill.name);
        let id = format!("kept-notes-{}", now_secs());
        let away = desk.skills.trash_dir.join(&id);
        std::fs::create_dir_all(&away).unwrap();
        std::fs::write(away.join("SKILL.md"), "---\nname: kept-notes\ndescription: Desk\n---\n").unwrap();
        std::fs::write(away.join("private.txt"), "desk").unwrap();
        let private = tree(&away);
        let mut record = json!({"name": skill.name, "key": key, "folder": folder});
        if let Some(flag) = managed { record["managed"] = json!(flag); }
        std::fs::write(desk.skills.trash_record_path(&id), record.to_string()).unwrap();
        assert_eq!(restore_notes(&desk, &id).await, 200);
        desk.share_legacy_skills().await;
        assert_eq!(desk.installations.read().unwrap(), removed);
        assert_eq!(restored_local_files(&folder), private);
        assert!(!studio.skills.skills_dir.join(&skill.name).exists());
        assert_eq!(restore_notes(&studio, &shared).await, 200);
        assert_eq!(studio.installations.read().unwrap().skills, vec![skill.clone()]);
        delivered(&studio, &desk).await;
        assert_eq!(restored_local_files(&folder), private);
        assert!(!studio.skills.skills_dir.join(&skill.name).join("private.txt").exists());
        a.stop().await;
        b.stop().await;
        server.abort();
    }
}

#[tokio::test]
async fn restore_notes_keeps_the_other_computers_edits_in_recently_deleted() {
    let root = tempfile::tempdir().unwrap();
    let network = network(false);
    let (_, client, server) = provider().await;
    let (studio, _, a) = computer(root.path(), "Studio", network.clone(), client.clone(), None).await;
    let (desk, _, b) = computer(root.path(), "Desk", network.clone(), client.clone(), None).await;
    let (lab, _, c) = computer(root.path(), "Lab", network, client, None).await;
    let skill = install_notes(&studio).await;
    assert!(delivered(&studio, &desk).await.is_empty());
    // Lab goes offline until after the restore and misses the removal.
    assert!(delivered(&studio, &lab).await.is_empty());
    let offline = lab.skills.skills_dir.join(&skill.name);
    std::fs::write(offline.join("lab.txt"), "lab").unwrap();
    let lab_edits = tree(&offline);
    let folder = desk.skills.skills_dir.join(&skill.name);
    std::fs::write(folder.join("desk.txt"), "desk").unwrap();
    let edits = tree(&folder);
    std::fs::write(studio.skills.skills_dir.join(&skill.name).join("studio.txt"), "studio").unwrap();
    let id = remove_notes(&studio, &skill).await;
    assert!(delivered(&studio, &desk).await.is_empty());
    let other = desk.skills.skill_trash_entries()[0]["id"].as_str().unwrap().to_owned();
    assert_eq!(restore_notes(&studio, &id).await, 200);
    let revision = skill_revision(&studio.installations.read().unwrap().skills[0]);
    assert_ne!(revision, skill_revision(&skill));
    for _ in 0..2 {
        assert!(delivered(&studio, &desk).await.is_empty());
        assert_eq!(std::fs::read_to_string(folder.join(MARKETPLACE_SKILL)).unwrap(), revision);
        assert_eq!(std::fs::read(folder.join("studio.txt")).unwrap(), b"studio");
        assert!(!folder.join("desk.txt").exists());
        assert_eq!(tree(&desk.skills.trash_dir.join(&other)), edits);
        assert_deleted(&desk, &other).await;
        assert_eq!(restore_notes(&desk, &other).await, 409);
    }
    assert!(delivered(&studio, &lab).await.is_empty());
    assert_eq!(std::fs::read_to_string(offline.join(MARKETPLACE_SKILL)).unwrap(), revision);
    let entries = lab.skills.skill_trash_entries();
    assert_eq!(entries.len(), 1);
    assert_eq!(tree(&lab.skills.trash_dir.join(entries[0]["id"].as_str().unwrap())), lab_edits);
    c.stop().await;
    a.stop().await;
    b.stop().await;
    server.abort();
}

#[tokio::test]
async fn deleting_a_restored_shared_skill_again_keeps_another_computers_conflict_in_recently_deleted() {
    let root = tempfile::tempdir().unwrap();
    let network = network(false);
    let (_, client, server) = provider().await;
    let (studio, _, a) = computer(root.path(), "Studio", network.clone(), client.clone(), None).await;
    let (desk, _, b) = computer(root.path(), "Desk", network, client, None).await;
    let skill = install_notes(&studio).await;
    assert!(delivered(&studio, &desk).await.is_empty());
    let folder = desk.skills.skills_dir.join(&skill.name);
    std::fs::write(folder.join("desk.txt"), "desk").unwrap();
    let edits = tree(&folder);
    let first = remove_notes(&studio, &skill).await;
    assert!(delivered(&studio, &desk).await.is_empty());
    let conflict = desk.skills.skill_trash_entries()[0]["id"].as_str().unwrap().to_owned();
    assert_eq!(restore_notes(&studio, &first).await, 200);
    for _ in 0..2 {
        assert!(delivered(&studio, &desk).await.is_empty());
        assert_deleted(&desk, &conflict).await;
        assert_eq!(tree(&desk.skills.trash_dir.join(&conflict)), edits);
        assert_eq!(restore_notes(&desk, &conflict).await, 409);
    }
    let path = "kuvo/marketplace/skills/kept-notes";
    let (_, page) = ask_at(&studio, http::Method::GET, path, None).await;
    let (status, answer) = ask_at(&studio, http::Method::DELETE, path, Some(json!({"was": page["revision"]}))).await;
    assert_eq!(status, 200, "{answer}");
    for _ in 0..2 {
        assert!(delivered(&studio, &desk).await.is_empty());
        assert_deleted(&desk, &conflict).await;
        assert_eq!(tree(&desk.skills.trash_dir.join(&conflict)), edits);
        assert_eq!(restore_notes(&desk, &conflict).await, 409);
    }
    let mut previous_revision = page["revision"].clone();
    for _ in 0..2 {
        let id = studio.skills.skill_trash_entries().into_iter().find(|entry| entry["folder"] == "kept-notes")
            .and_then(|entry| entry["id"].as_str().map(str::to_owned)).expect("in Recently Deleted");
        assert_eq!(restore_notes(&studio, &id).await, 200);
        let (status, fresh) = ask_at(&studio, http::Method::GET, path, None).await;
        assert_eq!(status, 200, "{fresh}");
        assert_ne!(fresh["revision"], previous_revision, "the restore key changed with the new removal");
        for _ in 0..2 {
            assert!(delivered(&studio, &desk).await.is_empty());
            assert_deleted(&desk, &conflict).await;
            assert_eq!(tree(&desk.skills.trash_dir.join(&conflict)), edits);
            assert_eq!(restore_notes(&desk, &conflict).await, 409);
        }
        let (status, answer) = ask_at(&studio, http::Method::DELETE, path, Some(json!({"was": fresh["revision"]}))).await;
        assert_eq!(status, 200, "{answer}");
        for _ in 0..2 {
            assert!(delivered(&studio, &desk).await.is_empty());
            assert_deleted(&desk, &conflict).await;
            assert_eq!(tree(&desk.skills.trash_dir.join(&conflict)), edits);
            assert_eq!(restore_notes(&desk, &conflict).await, 409);
        }
        previous_revision = fresh["revision"].clone();
    }
    a.stop().await;
    b.stop().await;
    server.abort();
}

#[tokio::test]
async fn restore_notes_without_a_library_entry_keeps_the_only_marked_copy() {
    let root = tempfile::tempdir().unwrap();
    let network = network(false);
    let (_, client, server) = provider().await;
    let (studio, _, a) = computer(root.path(), "Studio", network.clone(), client.clone(), None).await;
    let (desk, _, b) = computer(root.path(), "Desk", network, client, None).await;
    let skill = install_notes(&desk).await;
    let folder = desk.skills.skills_dir.join(&skill.name);
    std::fs::write(folder.join("only.txt"), "desk").unwrap();
    let edits = tree(&folder);
    let saved = studio.installations.save(|mut state| {
        state.removed_skills = Some(vec![RemovedSkill {
            name: skill.name.clone(), key: "00000000-0000-0000-0000-000000000001".into(),
            restored: None, builtin: None, managed: None,
        }]);
        Ok(state)
    }).await;
    assert!(matches!(saved, SaveOutcome::Saved { .. }));
    assert!(delivered(&studio, &desk).await.is_empty());
    let id = desk.skills.skill_trash_entries()[0]["id"].as_str().unwrap().to_owned();
    let key = removal_for(&studio.installations.read().unwrap(), &skill.name).unwrap().key.clone();
    assert_eq!(studio.shared_mutation("restore-skill", &json!({"id": skill.name, "key": key})).await.0, 200);
    assert!(delivered(&studio, &desk).await.is_empty());
    assert!(desk.reconcile(None, &[]).await.is_empty());
    assert!(desk.installations.read().unwrap().skills.is_empty());
    assert_eq!(tree(&desk.skills.trash_dir.join(&id)), edits);
    assert_deleted(&desk, &id).await;
    a.stop().await;
    b.stop().await;
    server.abort();
}

#[tokio::test]
async fn restore_notes_to_the_original_local_parent_only() {
    let root = tempfile::tempdir().unwrap();
    let (_, client, server) = provider().await;
    let (desk, _, relay) = computer(root.path(), "Desk", network(false), client, None).await;
    let skill = install_notes(&desk).await;
    remove_notes(&desk, &skill).await;
    let parent = desk.skills.skills_dir.join("team");
    let folder = parent.join(&skill.name);
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("SKILL.md"), "---\nname: kept-notes\ndescription: Local\n---\n").unwrap();
    std::fs::write(folder.join("notes.txt"), "local").unwrap();
    let files = tree(&folder);
    let path = "kuvo/marketplace/skills/kept-notes";
    let (_, page) = ask_at(&desk, http::Method::GET, path, None).await;
    assert_eq!(ask_at(&desk, http::Method::DELETE, path, Some(json!({"was": page["revision"]}))).await.0, 200);
    let id = desk.skills.skill_trash_entries()[0]["id"].as_str().unwrap().to_owned();
    assert_deleted(&desk, &id).await;
    std::fs::create_dir(&folder).unwrap();
    assert_eq!(restore_notes(&desk, &id).await, 409);
    std::fs::remove_dir(&folder).unwrap();
    std::fs::write(parent.join("SKILL.md"), "---\nname: team\ndescription: Parent\n---\n").unwrap();
    assert_eq!(restore_notes(&desk, &id).await, 409);
    assert!(!folder.exists());
    std::fs::remove_file(parent.join("SKILL.md")).unwrap();
    std::fs::remove_dir(&parent).unwrap();
    #[cfg(unix)]
    {
        let outside = root.path().join("outside");
        std::fs::create_dir(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, &parent).unwrap();
        assert_eq!(restore_notes(&desk, &id).await, 409);
        assert!(!outside.join(&skill.name).exists());
        std::fs::remove_file(&parent).unwrap();
    }
    assert_eq!(restore_notes(&desk, &id).await, 200);
    assert!(!desk.skills.skills_dir.join(&skill.name).exists());
    assert_eq!(restored_local_files(&folder), files);
    std::fs::write(parent.join("SKILL.md"), "---\nname: team\ndescription: Parent\n---\n").unwrap();
    assert!(desk.skills.legacy_package("team").is_err());
    relay.stop().await;
    server.abort();
}

#[tokio::test]
async fn restore_notes_after_an_offline_edit_with_the_same_marker() {
    let root = tempfile::tempdir().unwrap();
    let network = network(false);
    let (_, client, server) = provider().await;
    let (studio, _, a) = computer(root.path(), "Studio", network.clone(), client.clone(), None).await;
    let (desk, _, b) = computer(root.path(), "Desk", network, client, None).await;
    let skill = install_notes(&studio).await;
    assert!(delivered(&studio, &desk).await.is_empty());
    let folder = desk.skills.skills_dir.join(&skill.name);
    std::fs::write(folder.join("desk.txt"), "desk").unwrap();
    let edits = tree(&folder);
    let id = remove_notes(&studio, &skill).await;
    assert_eq!(restore_notes(&studio, &id).await, 200);
    assert!(delivered(&studio, &desk).await.is_empty());
    assert_eq!(std::fs::read_to_string(folder.join(MARKETPLACE_SKILL)).unwrap(), skill_revision(&skill));
    assert!(!folder.join("desk.txt").exists());
    let entries = desk.skills.skill_trash_entries();
    assert_eq!(entries.len(), 1);
    assert_eq!(tree(&desk.skills.trash_dir.join(entries[0]["id"].as_str().unwrap())), edits);
    std::fs::write(folder.join("later.txt"), "later").unwrap();
    assert!(delivered(&studio, &desk).await.is_empty());
    assert_eq!(std::fs::read(folder.join("later.txt")).unwrap(), b"later");
    a.stop().await;
    b.stop().await;
    server.abort();
}

#[tokio::test]
async fn probe_local_legacy_route() {
    let root = tempfile::tempdir().unwrap();
    let (_, client, server) = provider().await;
    let (desk, _, relay) = computer(root.path(), "Desk", network(false), client, None).await;
    let folder = desk.skills.skills_dir.join("kept-notes");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("SKILL.md"), "local").unwrap();
    assert_eq!(ask_at(&desk, http::Method::DELETE, "kuvo/skills/kept-notes", None).await.0, 200);
    let id = desk.skills.skill_trash_entries()[0]["id"].as_str().unwrap().to_owned();
    let restore = format!("kuvo/skill-trash/{id}/restore");
    std::fs::create_dir(&folder).unwrap();
    assert_eq!(ask_at(&desk, http::Method::POST, &restore, None).await.0, 409);
    std::fs::remove_dir(&folder).unwrap();
    let result = ask_at(&desk, http::Method::POST, &restore, None).await;
    assert_eq!(result.0, 200, "{result:?}");
    assert_eq!(std::fs::read(folder.join("SKILL.md")).unwrap(), b"local");
    relay.stop().await;
    server.abort();
}

#[tokio::test]
async fn probe_old_delete() {
    let root = tempfile::tempdir().unwrap();
    let (_, client, server) = provider().await;
    let (studio, _, relay) = computer(root.path(), "Studio", network(false), client, None).await;
    let skill = install_notes(&studio).await;
    let stale = json!({"was": skill_revision(&skill)});
    let id = remove_notes(&studio, &skill).await;
    assert_eq!(restore_notes(&studio, &id).await, 200);
    let result = ask_at(&studio, http::Method::DELETE, "kuvo/marketplace/skills/kept-notes", Some(stale)).await;
    assert_eq!(result.0, 409);
    assert!(studio.skills.skills_dir.join(&skill.name).exists());
    let path = "kuvo/marketplace/skills/kept-notes";
    let (_, page) = ask_at(&studio, http::Method::GET, path, None).await;
    assert_ne!(page["revision"], skill_revision(&skill));
    let fresh = json!({"was":page["revision"]});
    assert_eq!(ask_at(&studio, http::Method::DELETE, path, Some(fresh)).await.0, 200);
    assert!(!studio.skills.skills_dir.join(&skill.name).exists());
    relay.stop().await;
    server.abort();
}

async fn probe_after_edit(offline: bool) {
    let root = tempfile::tempdir().unwrap();
    let network = network(false);
    let (_, client, server) = provider().await;
    let (studio, _, a) = computer(root.path(), "Studio", network.clone(), client.clone(), None).await;
    let (desk, _, b) = computer(root.path(), "Desk", network, client, None).await;
    let skill = install_notes(&studio).await;
    assert!(delivered(&studio, &desk).await.is_empty());
    let folder = desk.skills.skills_dir.join(&skill.name);
    std::fs::write(folder.join("desk.txt"), "unique").unwrap();
    let edits = tree(&folder);
    let id = remove_notes(&studio, &skill).await;
    if !offline {
        assert!(delivered(&studio, &desk).await.is_empty());
    }
    assert_eq!(restore_notes(&studio, &id).await, 200);
    if !offline {
        assert!(delivered(&studio, &desk).await.is_empty());
        assert_deleted(&desk, desk.skills.skill_trash_entries()[0]["id"].as_str().unwrap()).await;
    }
    let mut next = skill.clone();
    next.files.push(kuvo_setup::marketplace_data::pack_file("added.txt", b"studio"));
    let result =
        studio.shared_mutation("edit-skill", &json!({"original":skill.name,"was":skill_revision(&skill),"skill":next})).await;
    assert_eq!(result.0, 200, "{result:?}");
    assert!(delivered(&studio, &desk).await.is_empty());
    let entries = desk.skills.skill_trash_entries();
    assert_eq!(entries.len(), 1, "active files {:?}", tree(&folder).keys());
    let away = entries[0]["id"].as_str().unwrap();
    assert_eq!(tree(&desk.skills.trash_dir.join(away)), edits);
    assert_deleted(&desk, away).await;
    let path = "kuvo/marketplace/skills/kept-notes";
    let (_, page) = ask_at(&studio, http::Method::GET, path, None).await;
    // Desk edits again after seeing the restore, before Studio's next save.
    std::fs::write(folder.join("later.txt"), "later").unwrap();
    let later = tree(&folder);
    let mut update = next;
    update.files.push(kuvo_setup::marketplace_data::pack_file("extra.txt", b"studio"));
    assert_eq!(studio.shared_mutation("save-skill", &json!({"was":page["revision"],"skill":update})).await.0, 200);
    assert!(delivered(&studio, &desk).await.is_empty());
    assert_eq!(std::fs::read(folder.join("extra.txt")).unwrap(), b"studio");
    assert_eq!(tree(&desk.skills.trash_dir.join(away)), edits);
    assert_deleted(&desk, away).await;
    let entries = desk.skills.skill_trash_entries();
    assert_eq!(entries.len(), 2);
    let second = entries.iter().find(|e| e["id"] != away).unwrap()["id"].as_str().unwrap();
    assert_eq!(tree(&desk.skills.trash_dir.join(second)), later);
    assert_deleted(&desk, second).await;
    a.stop().await;
    b.stop().await;
    server.abort();
}

#[tokio::test]
async fn probe_missed_restore() {
    probe_after_edit(true).await;
}
#[tokio::test]
async fn probe_visibility() {
    probe_after_edit(false).await;
}

#[tokio::test]
async fn probe_private_rollback() {
    let root = tempfile::tempdir().unwrap();
    let network = network(false);
    let (_, client, server) = provider().await;
    let (studio, _, a) = computer(root.path(), "Studio", network.clone(), client.clone(), None).await;
    let (desk, _, b) = computer(root.path(), "Desk", network.clone(), client.clone(), None).await;
    let (_lab, _, c) = computer(root.path(), "Lab", network, client, None).await;
    let id = format!("kept-notes-{}", now_secs());
    let away = studio.skills.trash_dir.join(&id);
    std::fs::create_dir_all(&away).unwrap();
    std::fs::write(away.join("SKILL.md"), "---\nname: kept-notes\ndescription: Personal\n---\nprivate").unwrap();
    std::fs::write(away.join("private.txt"), "private").unwrap();
    assert_eq!(restore_notes(&studio, &id).await, 200);
    studio.share_legacy_skills().await;
    assert!(studio.installations.read().unwrap().skills.is_empty());
    // Simulate the old importer's view without any path-based privacy records.
    std::fs::create_dir_all(studio.home.join("box/marketplace/local-skills")).unwrap();
    std::fs::rename(studio.home.join("box/marketplace/local-skills"), studio.home.join("box/marketplace/ignored")).unwrap();
    studio.share_legacy_skills().await;
    assert!(studio.installations.read().unwrap().skills.is_empty());
    assert_eq!(std::fs::read(studio.skills.skills_dir.join("kept-notes/private.txt")).unwrap(), b"private");
    assert!(delivered(&studio, &desk).await.is_empty());
    assert!(!desk.skills.skills_dir.join("kept-notes/private.txt").exists());
    a.stop().await;
    b.stop().await;
    c.stop().await;
    server.abort();
}

#[tokio::test]
async fn probe_private_parent_move() {
    let root = tempfile::tempdir().unwrap();
    let network = network(false);
    let (_, client, server) = provider().await;
    let (studio, _, a) = computer(root.path(), "Studio", network.clone(), client.clone(), None).await;
    let (desk, _, b) = computer(root.path(), "Desk", network.clone(), client.clone(), None).await;
    let (_lab, _, c) = computer(root.path(), "Lab", network, client, None).await;
    let nested = studio.skills.skills_dir.join("team/kept-notes");
    std::fs::create_dir_all(&nested).unwrap();
    std::fs::write(nested.join("SKILL.md"), "---\nname: kept-notes\ndescription: Personal\n---\nprivate").unwrap();
    std::fs::write(nested.join("private.txt"), "private").unwrap();
    studio.skills.trash_own(&nested).unwrap();
    let id = studio.skills.skill_trash_entries()[0]["id"].as_str().unwrap().to_owned();
    assert_eq!(restore_notes(&studio, &id).await, 200);
    std::fs::rename(nested, studio.skills.skills_dir.join("kept-notes")).unwrap();
    studio.share_legacy_skills().await;
    assert!(studio.installations.read().unwrap().skills.is_empty());
    assert_eq!(std::fs::read(studio.skills.skills_dir.join("kept-notes/private.txt")).unwrap(), b"private");
    assert!(delivered(&studio, &desk).await.is_empty());
    assert!(!desk.skills.skills_dir.join("kept-notes/private.txt").exists());
    a.stop().await;
    b.stop().await;
    c.stop().await;
    server.abort();
}

#[tokio::test]
async fn probe_private_move_into_shared_package() {
    let root = tempfile::tempdir().unwrap();
    let network = network(false);
    let (_, client, server) = provider().await;
    let (studio, _, a) = computer(root.path(), "Studio", network.clone(), client.clone(), None).await;
    let (desk, _, b) = computer(root.path(), "Desk", network, client, None).await;
    let private = older(&studio, "personal", "Personal");
    std::fs::write(private.join("private.txt"), "private").unwrap();
    studio.skills.trash_own(&private).unwrap();
    let id = studio.skills.skill_trash_entries()[0]["id"].as_str().unwrap().to_owned();
    assert_eq!(restore_notes(&studio, &id).await, 200);
    let skill = install_notes(&studio).await;
    assert!(delivered(&studio, &desk).await.is_empty());
    let shared = studio.skills.skills_dir.join(&skill.name);
    std::fs::rename(private, shared.join("personal")).unwrap();
    let id = remove_notes(&studio, &skill).await;
    assert_eq!(restore_notes(&studio, &id).await, 422);
    assert!(studio.installations.read().unwrap().skills.is_empty());
    let saved = studio.skills.trash_dir.join(id).join("personal/private.txt");
    assert_eq!(std::fs::read(saved).unwrap(), b"private");
    assert!(delivered(&studio, &desk).await.is_empty());
    assert!(!desk.skills.skills_dir.join(&skill.name).exists());
    assert!(desk.installations.read().unwrap().skills.is_empty());
    a.stop().await;
    b.stop().await;
    server.abort();
}

#[tokio::test]
async fn marketplace_vault_header() {
    let root = tempfile::tempdir().unwrap();
    let network = Arc::new(Network {
        measure: Default::default(),
        computers: Default::default(),
        lab_away: AtomicBool::new(true),
        legacy_lab: AtomicBool::new(false),
        cant_keep_lab: AtomicBool::new(false),
        keys: Default::default(),
        app_write_reply: Default::default(),
        tokens_sent: Default::default(),
        asked: Default::default(),
        alone: Default::default(),
        cant_switch_lab: Default::default(),
    });
    let (provider, client, server) = provider().await;
    let (a, vault, a_relay) =
        computer(root.path(), "Studio", network.clone(), client.clone(), None).await;
    let (b, other, b_relay) =
        computer(root.path(), "Desk", network.clone(), client.clone(), None).await;
    provider.refused.store(true, Ordering::SeqCst);
    let mut form = json!({"input":format!("{}/mcp",provider.origin),"name":"Stats"});
    let (status, answer) = ask(&a, http::Method::POST, "custom", Some(form.clone())).await;
    assert_eq!(
        (status, answer["needsKey"].as_bool()),
        (409, Some(true)),
        "{answer}"
    );
    let secret = "fixture-stats-vault-key";
    form["apiKey"] = json!({"name":"Stats read only","value":secret});
    network.legacy_lab.store(true, Ordering::SeqCst);
    assert_eq!(
        ask(&a, http::Method::POST, "custom", Some(form.clone()))
            .await
            .0,
        409
    );
    network.legacy_lab.store(false, Ordering::SeqCst);
    let mut collision = form.clone();
    collision["headers"] = json!({"aUtHoRiZaTiOn":"Bearer {env:KEY}"});
    assert_eq!(
        ask(&a, http::Method::POST, "custom", Some(collision))
            .await
            .0,
        400
    );
    let mut command = form.clone();
    command["input"] = json!("npx example");
    assert_eq!(
        ask(&a, http::Method::POST, "custom", Some(command)).await.0,
        400
    );
    assert_eq!(
        ask(&a, http::Method::POST, "custom", Some(form.clone()))
            .await
            .0,
        422
    );
    assert!(!vault.with_vault(|v| Ok(v.made())).await.unwrap());
    assert!(a.read_state().unwrap().apps.is_empty());
    provider.refused.store(false, Ordering::SeqCst);
    provider.issued.lock().unwrap().push(secret.to_owned());
    let (status, added) = ask(&a, http::Method::POST, "custom", Some(form.clone())).await;
    assert_eq!(status, 200, "{added}");
    assert!(!added.to_string().contains(secret));
    let app = a.require_app("stats").unwrap();
    let key_id = app.vault_header.as_ref().unwrap().item.clone();
    // Before the integration reaches Desk, its row says so and the dialog reads itself again.
    let (status, waiting) = ask(&a, http::Method::GET, "stats", None).await;
    assert_eq!(status, 200, "{waiting}");
    assert_eq!(waiting["readAgainIn"], 1000);
    let waiting_rows = waiting["signIns"].as_array().unwrap();
    let desk = waiting_rows.iter().find(|row| row["name"] == "Desk").unwrap();
    assert_eq!((desk["state"].as_str(), desk["words"].as_str()), (Some("waiting-for-integration"), Some("Waiting for integration")));
    let studio = waiting_rows.iter().find(|row| row["name"] == "Studio").unwrap();
    assert_eq!((studio["state"].as_str(), studio["words"].as_str(), studio["actions"][0]["id"].as_str()), (Some("signed-in"), Some("Connected"), Some("turn-off")));
    assert_eq!(waiting["signedIn"]["words"], "Connected on 1 of 3 computers");
    assert!(waiting.get("pick").is_none() && waiting["signedIn"].get("action").is_none(), "{waiting}");
    let shown = shown_words(&waiting).to_lowercase();
    assert!(!shown.contains("sign") && !shown.contains("browser"), "{shown}");
    // The list keeps its slower interval while a row settles.
    let (_, listed) = a.catalog_view(&HashMap::new()).await;
    assert_eq!(listed["readAgainIn"], 3000, "{listed}");
    let (_, list) = ask_at(&a, http::Method::GET, "kuvo/vault", None).await;
    assert_eq!(list["items"][0]["id"], key_id);
    assert_eq!(list["items"][0]["integrations"][0]["id"], app.id);
    assert_eq!(list["grants"], json!([]));
    let grant = json!({"item":key_id,"who":{"bots":true},"how":"own"});
    assert_eq!(
        ask_at(&a, http::Method::POST, "kuvo/vault/grants", Some(grant))
            .await
            .0,
        409
    );
    assert!(!list.to_string().contains(secret));
    let preview = json!({"input":app.url,"name":"Other","check":true});
    let (_, checked) = ask(&a, http::Method::POST, "custom", Some(preview)).await;
    assert_eq!(checked["suggestedKey"]["id"], key_id);
    assert!(!checked.to_string().contains(secret));
    let other_port = json!({"input":"https://localhost/mcp","name":"Other","check":true});
    let (status, different_port) = ask(&a, http::Method::POST, "custom", Some(other_port)).await;
    assert_eq!(status, 200);
    assert!(different_port["suggestedKey"].is_null());
    let mut changed = app.clone();
    changed.url.push_str("/new");
    assert_ne!(a.connections.connection_state(&changed).await, "ready");
    let (_, different) = ask(
        &a,
        http::Method::POST,
        "custom",
        Some(json!({"input":"https://other.invalid/mcp","name":"Other","check":true})),
    )
    .await;
    assert!(different["suggestedKey"].is_null());
    assert_eq!(
        b.shared_mutation("save-app", &json!({"app":app})).await.0,
        200
    );
    assert_eq!(b.connections.connection_state(&app).await, "unavailable");
    let (_, without_key) = ask(&a, http::Method::GET, "stats", None).await;
    assert_eq!(without_key["readAgainIn"], 1000);
    let desk = without_key["signIns"].as_array().unwrap().iter().find(|row| row["name"] == "Desk").unwrap();
    assert_eq!((desk["state"].as_str(), desk["words"].as_str()), (Some("waiting-for-key"), Some("Waiting for the key")));
    let shown = shown_words(&without_key).to_lowercase();
    assert!(!shown.contains("sign") && !shown.contains("browser"), "{shown}");
    let (mut item, values) = vault
        .with_vault(move |v| Ok((v.item(&key_id)?.unwrap(), v.values(&key_id)?)))
        .await
        .unwrap();
    // Older computers saved only the host. Their approval still names the exact URL.
    assert_eq!(item.sites, [provider.origin.trim_start_matches("https://")]);
    item.sites = vec!["localhost".to_owned()];
    other
        .with_vault(move |v| v.receive_test_copy(item, values))
        .await
        .unwrap();
    assert_eq!(b.connections.connection_state(&app).await, "ready");
    assert_ne!(b.connections.connection_state(&changed).await, "ready");
    b.connections.project_apps(None).await;
    let (_, connected) = ask(&a, http::Method::GET, "stats", None).await;
    assert!(connected.get("readAgainIn").is_none(), "{connected}");
    let desk = connected["signIns"].as_array().unwrap().iter().find(|row| row["name"] == "Desk").unwrap();
    assert_eq!((desk["state"].as_str(), desk["words"].as_str(), desk["actions"][0]["id"].as_str()), (Some("signed-in"), Some("Connected"), Some("turn-off")));
    assert_eq!(connected["signedIn"]["words"], "Connected on 2 of 3 computers");
    assert!(connected.get("pick").is_none() && connected["signedIn"].get("action").is_none(), "{connected}");
    let shown = shown_words(&connected).to_lowercase();
    assert!(!shown.contains("sign") && !shown.contains("browser"), "{shown}");
    let proxies: Value = serde_json::from_slice(
        &std::fs::read(root.path().join("Desk/box/marketplace/mcp-tools-v1.json")).unwrap(),
    )
    .unwrap();
    let proxy = &proxies["marketplace-stats"];
    assert!(!proxies.to_string().contains(secret));
    let post = |message: Value| {
        client
            .post(proxy["url"].as_str().unwrap())
            .header(
                "authorization",
                proxy["headers"]["Authorization"].as_str().unwrap(),
            )
            .json(&message)
    };
    let answer = post(json!({"id":1,"method":"initialize"}))
        .send()
        .await
        .unwrap();
    assert_eq!(answer.status(), 200);
    let session = answer.headers()["mcp-session-id"].clone();
    let answer = post(json!({"id":2,"method":"tools/list"}))
        .header("mcp-session-id", session.clone())
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(answer["result"]["tools"][0]["name"], "lookup");
    assert!(!answer.to_string().contains(secret));
    let reflected = post(json!({"id":3,"method":"reflect"}))
        .header("mcp-session-id", session)
        .send()
        .await;
    if let Ok(response) = reflected {
        assert!(!response.text().await.unwrap_or_default().contains(secret));
    }
    assert_eq!(ask(&b, http::Method::DELETE, "stats", Some(json!({"scope":"here"}))).await.0, 200);
    let (status, card) = ask(&b, http::Method::GET, "stats", None).await;
    assert_eq!(status, 200);
    let here = &card["signIns"][0];
    assert_eq!(here["here"], true);
    assert_eq!(here["focus"], true);
    assert_eq!(here["actions"][0]["id"], "add");
    assert_eq!(ask(&b, http::Method::POST, "stats/add", Some(json!({"computer":here["computer"]}))).await.0, 200);
    assert_eq!(b.connections.connection_state(&app).await, "ready");
    assert_eq!(b.require_app("stats").unwrap(), app);
    let reuse = json!({"input":format!("{}/other-mcp",provider.origin),"name":"Second","apiKey":{"item":checked["suggestedKey"]["id"],"changed":checked["suggestedKey"]["changed"]}});
    // The dispatcher denies an untrusted process and a revoked pairing before
    // either can use the existing item in a check, read it or change it.
    {
        use kuvo_server::{Caller, DispatchRequest, LineTiming, LocalOrigin, Pairing, Registry, Transport};
        let mut routes = Registry::new();
        register(&mut routes, a.clone());
        vault.register(&mut routes);
        let dispatch = routes.build(LineTiming::default());
        let count = provider.calls.lock().unwrap().len();
        let path = format!("kuvo/vault/items/{}", checked["suggestedKey"]["id"].as_str().unwrap());
        let (status, shown) = ask_at(&a, http::Method::GET, &format!("{path}/values"), None).await;
        assert_eq!(status, 200);
        assert!(shown["values"]["value"] == secret);
        for caller in [
            Caller::Local(Transport::Ssh { internal: false }),
            Caller::Local(Transport::Http { origin: LocalOrigin::App, internal: true }),
            Caller::Paired { transport: Transport::Relay, pairing: Pairing::verified([2;32], "paired".into(), "Paired".into(), true, || true) },
        ] {
            let req = DispatchRequest { method: http::Method::GET, path: format!("{path}/values"),
                headers: Default::default(), caller, body: Bytes::new() };
            let reply = dispatch.dispatch(req, tokio_util::sync::CancellationToken::new()).await;
            assert_eq!(reply.status, StatusCode::FORBIDDEN);
        }
        for caller in [
            Caller::Local(Transport::Http { origin: LocalOrigin::Direct, internal: false }),
            Caller::Paired { transport: Transport::Relay, pairing: Pairing::verified([1;32], "old".into(), "Old".into(), true, || false) },
        ] {
            for (method, path, body) in [
                (http::Method::POST, "kuvo/marketplace/apps/custom".to_owned(), reuse.clone()),
                (http::Method::GET, format!("{path}/values"), Value::Null),
                (http::Method::PATCH, path.clone(), json!({"values":{"value":"changed-key"}})),
            ] {
                let req = DispatchRequest { method, path, headers: Default::default(), caller: caller.clone(),
                    body: if body.is_null() { Bytes::new() } else { Bytes::from(body.to_string()) } };
                let reply = dispatch.dispatch(req, tokio_util::sync::CancellationToken::new()).await;
                assert_eq!(reply.status, StatusCode::FORBIDDEN);
            }
        }
        assert_eq!(provider.calls.lock().unwrap().len(), count);
    }
    assert_eq!(
        ask(&a, http::Method::POST, "custom", Some(reuse)).await.0,
        200
    );
    let (_, list) = ask_at(&a, http::Method::GET, "kuvo/vault", None).await;
    assert_eq!(list["items"].as_array().unwrap().len(), 1);
    assert_eq!(
        list["items"][0]["integrations"].as_array().unwrap().len(),
        2
    );
    let path = format!(
        "kuvo/vault/items/{}",
        app.vault_header.as_ref().unwrap().item
    );
    assert_eq!(
        ask_at(
            &a,
            http::Method::PATCH,
            &path,
            Some(json!({"values":{"value":"rotated-example"}}))
        )
        .await
        .0,
        200
    );
    let (_, list) = ask_at(&a, http::Method::GET, "kuvo/vault", None).await;
    assert_eq!(
        list["items"][0]["integrations"].as_array().unwrap().len(),
        2
    );
    assert_eq!(ask_at(&a, http::Method::DELETE, &path, None).await.0, 200);
    assert_ne!(a.connections.connection_state(&app).await, "ready");
    // An existing API key with command grants can be suggested by name,
    // but can't be linked even if a client skips the warning.
    let (status, created) = ask_at(
        &a,
        http::Method::POST,
        "kuvo/vault/items",
        Some(
            json!({"kind":"key","sites":[provider.origin],"name":"Existing","values":{"value":secret}}),
        ),
    )
    .await;
    assert_eq!(status, 200);
    let (status, check) = ask(
        &a,
        http::Method::POST,
        "custom",
        Some(json!({"input":app.url,"name":"Other","check":true})),
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(check["suggestedKey"]["id"], created["item"]["id"]);
    assert_eq!(check["suggestedKey"]["shared"], true);
    let linked = json!({"input":format!("{}/another",provider.origin),"name":"Denied",
        "apiKey":{"item":created["item"]["id"],"changed":created["item"]["changed"]}});
    assert_eq!(
        ask(&a, http::Method::POST, "custom", Some(linked)).await.0,
        409
    );
    for entry in walkdir(root.path()) {
        let bytes = std::fs::read(&entry).unwrap_or_default();
        assert!(
            !bytes
                .windows(secret.len())
                .any(|window| window == secret.as_bytes()),
            "{}",
            entry.display()
        );
    }
    a_relay.stop().await;
    b_relay.stop().await;
    server.abort();
}

async fn proxy_for(svc: &Arc<MarketplaceService>, root: &Path, name: &str, id: &str) -> Value {
    svc.connections.project_apps(None).await;
    let text = std::fs::read(root.join(name).join("box/marketplace/mcp-tools-v1.json")).unwrap();
    let proxies: Value = serde_json::from_slice(&text).unwrap();
    proxies[format!("marketplace-{id}")].clone()
}

#[tokio::test]
async fn marketplace_vault_key_works_as_bearer_and_tool_calls_never_retry() {
    let root = tempfile::tempdir().unwrap();
    let (provider, client, server) = provider().await;
    let (a, _, a_relay) = computer(root.path(), "Studio", network(false), client.clone(), None).await;
    let secret = "fixture-bearer-key-only-once";
    provider.issued.lock().unwrap().push(secret.into());
    let form = json!({
        "input": format!("{}/mcp", provider.origin),
        "name": "Stats",
        "apiKey": {"name": "Stats read only", "value": secret},
    });
    let (status, added) = ask(&a, http::Method::POST, "custom", Some(form)).await;
    assert_eq!(status, 200, "{added}");
    assert!(!added.to_string().contains(secret));
    let app = a.require_app("stats").unwrap();
    let header = app.vault_header.as_ref().unwrap();
    assert_eq!((header.header.as_str(), header.bearer), ("Authorization", true));
    assert!(header.item.starts_with("v_"));
    let seen = provider.seen.lock().unwrap().clone();
    assert_eq!(seen.iter().filter(|request| request.mcp_method.as_deref() == Some("initialize")).count(), 1);
    assert!(seen.iter().all(|request| request.path == "/mcp"));
    assert!(seen.iter().all(|request| request.header("x-api-key").is_none()));
    assert!(seen.iter().all(|request| request.header("authorization").is_some_and(|value| value == format!("Bearer {secret}"))));
    drop(seen);

    let proxy = proxy_for(&a, root.path(), "Studio", "stats").await;
    let url = proxy["url"].as_str().unwrap().to_owned();
    let local = proxy["headers"]["Authorization"].as_str().unwrap().to_owned();
    let post = |message: Value| client.post(&url).header("authorization", &local).json(&message);
    let answer = post(json!({"id":1,"method":"initialize"})).send().await.unwrap();
    assert_eq!(answer.status(), 200);
    let session = answer.headers()["mcp-session-id"].clone();
    let listed = post(json!({"id":2,"method":"tools/list"})).header("mcp-session-id", session.clone()).send().await.unwrap().json::<Value>().await.unwrap();
    assert_eq!(listed["result"]["tools"][0]["name"], "lookup");
    let called = post(json!({"id":3,"method":"tools/call","params":{"name":"lookup","arguments":{}}}))
        .header("mcp-session-id", session.clone()).send().await.unwrap().json::<Value>().await.unwrap();
    assert_eq!(called["result"]["content"][0]["text"], "example result");

    // The server now accepts only X-API-Key: an actual tool call is refused once, never retried.
    *provider.accept.lock().unwrap() = AcceptedKey::XApiKey;
    let before = provider.seen.lock().unwrap().len();
    let refused = post(json!({"id":4,"method":"tools/call","params":{"name":"lookup","arguments":{}}}))
        .header("mcp-session-id", session).send().await.unwrap();
    assert_eq!(refused.status(), 401);
    let seen = provider.seen.lock().unwrap().clone();
    assert_eq!(seen.len(), before + 1);
    assert_eq!(seen.last().unwrap().mcp_method.as_deref(), Some("tools/call"));
    assert!(seen.last().unwrap().header("authorization").is_some_and(|value| value == format!("Bearer {secret}")));
    assert!(seen.last().unwrap().header("x-api-key").is_none());
    assert_eq!(a.require_app("stats").unwrap().vault_header.unwrap().header, "Authorization");
    a_relay.stop().await;
    server.abort();
}

#[tokio::test]
async fn marketplace_vault_key_falls_back_to_x_api_key_and_uses_only_that_afterwards() {
    let root = tempfile::tempdir().unwrap();
    let (provider, client, server) = provider().await;
    *provider.accept.lock().unwrap() = AcceptedKey::XApiKey;
    let (a, vault, a_relay) = computer(root.path(), "Studio", network(false), client.clone(), None).await;
    let secret = "fixture-x-api-key-only";
    provider.issued.lock().unwrap().push(secret.into());
    let form = json!({
        "input": format!("{}/mcp", provider.origin),
        "name": "Stats",
        "apiKey": {"name": "Stats read only", "value": secret},
    });
    let (status, added) = ask(&a, http::Method::POST, "custom", Some(form)).await;
    assert_eq!(status, 200, "{added}");
    assert!(!added.to_string().contains(secret));
    let app = a.require_app("stats").unwrap();
    let header = app.vault_header.as_ref().unwrap();
    assert_eq!((header.header.as_str(), header.bearer), ("X-API-Key", false));
    let seen = provider.seen.lock().unwrap().clone();
    let initializes: Vec<_> = seen.iter().filter(|request| request.mcp_method.as_deref() == Some("initialize")).collect();
    assert_eq!(initializes.len(), 2, "one Bearer try, then one X-API-Key retry");
    assert!(initializes.iter().all(|request| request.path == "/mcp" && request.http_method == "POST"));
    assert!(initializes[0].header("authorization").is_some_and(|value| value == format!("Bearer {secret}")));
    assert!(initializes[0].header("x-api-key").is_none());
    assert_eq!(initializes[0].status, 401);
    assert_eq!(initializes[1].path, "/mcp");
    assert!(initializes[1].header("authorization").is_none());
    assert_eq!(initializes[1].header("x-api-key"), Some(secret));
    assert_eq!(initializes[1].status, 200);
    assert!(seen.iter().skip_while(|request| request.header("authorization").is_some()).all(|request| request.header("authorization").is_none() && request.header("x-api-key") == Some(secret)));
    let before_calls = seen.len();
    drop(seen);

    let proxy = proxy_for(&a, root.path(), "Studio", "stats").await;
    let url = proxy["url"].as_str().unwrap().to_owned();
    let local = proxy["headers"]["Authorization"].as_str().unwrap().to_owned();
    let post = |message: Value| client.post(&url).header("authorization", &local).json(&message);
    let answer = post(json!({"id":1,"method":"initialize"})).send().await.unwrap();
    assert_eq!(answer.status(), 200);
    let session = answer.headers()["mcp-session-id"].clone();
    let listed = post(json!({"id":2,"method":"tools/list"})).header("mcp-session-id", session.clone()).send().await.unwrap().json::<Value>().await.unwrap();
    assert_eq!(listed["result"]["tools"][0]["name"], "lookup");
    let called = post(json!({"id":3,"method":"tools/call","params":{"name":"lookup","arguments":{}}}))
        .header("mcp-session-id", session).send().await.unwrap().json::<Value>().await.unwrap();
    assert_eq!(called["result"]["content"][0]["text"], "example result");
    let after = provider.seen.lock().unwrap().clone();
    for request in after.iter().skip(before_calls) {
        assert!(request.header("authorization").is_none(), "{:?}", request.headers);
        assert_eq!(request.header("x-api-key"), Some(secret));
    }
    let (_, list) = ask_at(&a, http::Method::GET, "kuvo/vault", None).await;
    assert_eq!(list["items"][0]["id"], app.vault_header.unwrap().item);
    assert!(!list.to_string().contains(secret));
    assert!(vault.with_vault(|v| Ok(v.made())).await.unwrap());
    a_relay.stop().await;
    server.abort();
}

#[tokio::test]
async fn marketplace_vault_key_refused_by_both_headers_asks_for_a_header_and_saves_nothing() {
    let root = tempfile::tempdir().unwrap();
    let (provider, client, server) = provider().await;
    let (a, vault, a_relay) = computer(root.path(), "Studio", network(false), client, None).await;
    let secret = "fixture-refused-by-both-headers";
    let form = json!({
        "input": format!("{}/mcp", provider.origin),
        "name": "Stats",
        "apiKey": {"name": "Stats read only", "value": secret},
    });
    let (status, refused) = ask(&a, http::Method::POST, "custom", Some(form.clone())).await;
    assert_eq!(status, 422, "{refused}");
    assert_eq!(refused["reason"], "headerNeeded");
    assert_eq!(refused["message"], "The key was refused as Authorization: Bearer and as X-API-Key. Check the key, or enter the name your service’s setup gives.");
    assert!(!refused.to_string().contains(secret), "the key never appears in an error");
    assert!(!vault.with_vault(|v| Ok(v.made())).await.unwrap());
    assert!(a.read_state().unwrap().apps.is_empty());
    let seen = provider.seen.lock().unwrap().clone();
    let initializes: Vec<_> = seen.iter().filter(|request| request.mcp_method.as_deref() == Some("initialize")).collect();
    assert_eq!(initializes.len(), 2);
    for request in &initializes {
        assert_eq!(request.path, "/mcp");
        assert_eq!(request.status, 401);
    }
    assert!(initializes[0].header("authorization").is_some_and(|value| value == format!("Bearer {secret}")));
    assert!(initializes[0].header("x-api-key").is_none());
    assert!(initializes[1].header("authorization").is_none());
    assert_eq!(initializes[1].header("x-api-key"), Some(secret));
    drop(seen);

    // A header name given after both refused is sent exactly as given and not retried.
    let count = provider.seen.lock().unwrap().len();
    let mut custom = form;
    custom["apiKey"] = json!({"name": "Stats read only", "value": secret, "header": "X-Custom-Key", "bearer": false});
    let (status, refused) = ask(&a, http::Method::POST, "custom", Some(custom)).await;
    assert_eq!(status, 422, "{refused}");
    assert_eq!(refused["reason"], "headerNeeded");
    assert!(refused["message"].as_str().is_some_and(|words| words.contains("X-Custom-Key")));
    assert!(!refused.to_string().contains(secret));
    assert!(a.read_state().unwrap().apps.is_empty());
    let seen = provider.seen.lock().unwrap().clone();
    assert_eq!(seen.len(), count + 1);
    assert_eq!(seen.last().unwrap().header("x-custom-key"), Some(secret));
    assert!(seen.last().unwrap().header("authorization").is_none());
    assert!(seen.last().unwrap().header("x-api-key").is_none());
    drop(seen);
    for entry in walkdir(root.path()) {
        let bytes = std::fs::read(&entry).unwrap_or_default();
        assert!(!bytes.windows(secret.len()).any(|window| window == secret.as_bytes()), "{}", entry.display());
        let text = String::from_utf8_lossy(&bytes);
        assert!(!text.contains(secret), "{}", entry.display());
    }
    a_relay.stop().await;
    server.abort();
}

#[tokio::test]
async fn marketplace_vault_key_only_retries_refusals_and_never_saves_a_collision() {
    for (method, failure) in [("initialize", 403), ("tools/list", 401), ("tools/list", 403), ("initialize", 302), ("collision", 400)] {
        let root = tempfile::tempdir().unwrap();
        let (provider, client, server) = provider().await;
        let (a, vault, relay) = computer(root.path(), "Studio", network(false), client, None).await;
        let mut form = json!({
            "input": format!("{}/mcp", provider.origin),
            "name": "Stats",
            "apiKey": {"name": "Stats read only", "value": "fixture-probe"},
        });
        provider.issued.lock().unwrap().push("fixture-probe".into());
        if method == "collision" {
            *provider.accept.lock().unwrap() = AcceptedKey::XApiKey;
            form["headers"] = json!({"x-Api-Key":"fixed"});
        } else {
            *provider.fail_method.lock().unwrap() = Some((method, failure));
        }
        let (status, answer) = ask(&a, http::Method::POST, "custom", Some(form)).await;
        let seen = provider.seen.lock().unwrap().clone();
        let starts: Vec<_> = seen.iter().filter(|r| r.mcp_method.as_deref() == Some("initialize")).collect();
        match failure {
            400 => assert_eq!(status, 400),
            302 => {
                assert_eq!(status, 502);
                assert_eq!(starts.len(), 1);
                assert_eq!(starts[0].status, 302);
                assert_eq!(provider.redirected.load(Ordering::SeqCst), 0);
            }
            _ => {
                assert_eq!(status, 422);
                assert_eq!(answer["reason"], "headerNeeded");
                assert_eq!(starts.len(), 2);
                assert!(starts[0].header("authorization").is_some() && starts[0].header("x-api-key").is_none());
                assert!(starts[1].header("authorization").is_none() && starts[1].header("x-api-key").is_some());
                if method == "tools/list" {
                    assert_eq!(starts[0].status, 200);
                    assert!(seen.iter().any(|r| r.mcp_method.as_deref() == Some(method) && r.status == failure));
                }
            }
        }
        assert!(!answer.to_string().contains("fixture-probe"));
        assert!(!vault.with_vault(|v| Ok(v.made())).await.unwrap());
        assert!(a.read_state().unwrap().apps.is_empty());
        relay.stop().await;
        server.abort();
    }
}

#[tokio::test]
async fn marketplace_vault_key_retry_does_not_follow_a_redirect() {
    let root = tempfile::tempdir().unwrap();
    let (provider, client, server) = provider().await;
    *provider.accept.lock().unwrap() = AcceptedKey::XApiKey;
    *provider.redirect_x_api_key.lock().unwrap() = Some(format!("{}/redirected", provider.origin));
    let (a, vault, a_relay) = computer(root.path(), "Studio", network(false), client, None).await;
    let secret = "fixture-retry-redirect";
    provider.issued.lock().unwrap().push(secret.into());
    let form = json!({
        "input": format!("{}/mcp", provider.origin),
        "name": "Stats",
        "apiKey": {"name": "Stats read only", "value": secret},
    });
    let (status, failed) = ask(&a, http::Method::POST, "custom", Some(form)).await;
    assert_eq!(status, 502, "{failed}");
    assert!(!failed.to_string().contains(secret));
    assert_eq!(provider.redirected.load(Ordering::SeqCst), 0, "the retry never follows its redirect");
    let seen = provider.seen.lock().unwrap().clone();
    let initializes: Vec<_> = seen.iter().filter(|request| request.mcp_method.as_deref() == Some("initialize")).collect();
    assert_eq!(initializes.len(), 2);
    assert_eq!((initializes[0].path.as_str(), initializes[0].status), ("/mcp", 401));
    assert_eq!((initializes[1].path.as_str(), initializes[1].status), ("/mcp", 302));
    assert_eq!(initializes[1].header("x-api-key"), Some(secret));
    assert!(initializes[1].header("authorization").is_none());
    assert!(!vault.with_vault(|v| Ok(v.made())).await.unwrap());
    assert!(a.read_state().unwrap().apps.is_empty());
    a_relay.stop().await;
    server.abort();
}

#[tokio::test]
async fn marketplace_vault_key_custom_header_and_extra_headers_are_used_for_calls() {
    let root = tempfile::tempdir().unwrap();
    let (provider, client, server) = provider().await;
    *provider.accept.lock().unwrap() = AcceptedKey::Custom { header: "X-Custom-Key".into(), bearer: false };
    let (a, _, a_relay) = computer(root.path(), "Studio", network(false), client.clone(), None).await;
    let secret = "fixture-custom-header-key";
    provider.issued.lock().unwrap().push(secret.into());
    let form = json!({
        "input": format!("{}/mcp", provider.origin),
        "name": "Stats",
        "headers": {"X-Tenant": "acme"},
        "apiKey": {"name": "Stats read only", "value": secret, "header": "X-Custom-Key", "bearer": false},
    });
    let (status, added) = ask(&a, http::Method::POST, "custom", Some(form)).await;
    assert_eq!(status, 200, "{added}");
    assert!(!added.to_string().contains(secret));
    let app = a.require_app("stats").unwrap();
    let header = app.vault_header.as_ref().unwrap();
    assert_eq!((header.header.as_str(), header.bearer), ("X-Custom-Key", false));
    assert_eq!(app.headers.get("X-Tenant").map(String::as_str), Some("acme"));
    let seen = provider.seen.lock().unwrap().clone();
    assert_eq!(seen.iter().filter(|request| request.mcp_method.as_deref() == Some("initialize")).count(), 1);
    for request in &seen {
        assert_eq!(request.header("x-custom-key"), Some(secret));
        assert_eq!(request.header("x-tenant"), Some("acme"));
        assert!(request.header("authorization").is_none());
        assert!(request.header("x-api-key").is_none());
    }
    let before_calls = seen.len();
    drop(seen);
    let proxy = proxy_for(&a, root.path(), "Studio", "stats").await;
    let url = proxy["url"].as_str().unwrap().to_owned();
    let local = proxy["headers"]["Authorization"].as_str().unwrap().to_owned();
    let post = |message: Value| client.post(&url).header("authorization", &local).json(&message);
    let answer = post(json!({"id":1,"method":"initialize"})).send().await.unwrap();
    assert_eq!(answer.status(), 200);
    let session = answer.headers()["mcp-session-id"].clone();
    let called = post(json!({"id":2,"method":"tools/call","params":{"name":"lookup","arguments":{}}}))
        .header("mcp-session-id", session).send().await.unwrap().json::<Value>().await.unwrap();
    assert_eq!(called["result"]["content"][0]["text"], "example result");
    let after = provider.seen.lock().unwrap().clone();
    assert!(after.len() > before_calls);
    for request in after.iter().skip(before_calls) {
        assert_eq!(request.header("x-custom-key"), Some(secret));
        assert_eq!(request.header("x-tenant"), Some("acme"));
        assert!(request.header("authorization").is_none());
        assert!(request.header("x-api-key").is_none());
    }
    a_relay.stop().await;
    server.abort();
}

#[tokio::test]
async fn marketplace_vault_key_pasted_with_bearer_goes_bare_in_a_custom_header() {
    let root = tempfile::tempdir().unwrap();
    let (provider, client, server) = provider().await;
    *provider.accept.lock().unwrap() = AcceptedKey::Custom { header: "X-Custom-Key".into(), bearer: false };
    let (a, _, a_relay) = computer(root.path(), "Studio", network(false), client, None).await;
    let secret = "fixture-pasted-with-bearer";
    provider.issued.lock().unwrap().push(secret.into());
    let form = json!({
        "input": format!("{}/mcp", provider.origin),
        "name": "Stats",
        "apiKey": {"name": "Stats read only", "value": format!("Bearer {secret}"), "header": "X-Custom-Key", "bearer": false},
    });
    let (status, added) = ask(&a, http::Method::POST, "custom", Some(form)).await;
    assert_eq!(status, 200, "{added}");
    let header = a.require_app("stats").unwrap().vault_header.unwrap();
    assert_eq!((header.header.as_str(), header.bearer), ("X-Custom-Key", false));
    let seen = provider.seen.lock().unwrap().clone();
    assert!(!seen.is_empty());
    assert!(seen.iter().all(|request| request.header("x-custom-key") == Some(secret)));
    drop(seen);
    a_relay.stop().await;
    server.abort();
}

#[tokio::test]
async fn marketplace_vault_header_retry_reuses_the_saved_key_and_removal_keeps_it() {
    let root = tempfile::tempdir().unwrap();
    let (main, member, network) = paired_setups(root.path()).await;
    let (provider, client, server) = provider().await;
    let (a, _, a_relay) = computer(root.path(), "Studio", network.clone(), client.clone(), Some(main.handle())).await;
    let (b, _, b_relay) = computer(root.path(), "Desk", network.clone(), client, Some(member.handle())).await;
    let key = "fixture-retry-key";
    provider.issued.lock().unwrap().push(key.into());
    let mut form = json!({"input":format!("{}/mcp", provider.origin),"name":"Stats","apiKey":{"value":key}});
    *network.app_write_reply.lock().unwrap() = Some((503, json!({})));
    let (status, failed) = ask(&b, http::Method::POST, "custom", Some(form.clone())).await;
    assert_eq!(status, 409);
    assert!(!failed.to_string().contains(key));
    assert!(a.read_state().unwrap().apps.is_empty());
    let saved = &failed["savedKey"];
    let id = saved["id"].as_str().unwrap();
    *network.app_write_reply.lock().unwrap() = None;
    form["apiKey"] = json!({"item":id,"changed":saved["changed"]});
    assert_eq!(ask(&b, http::Method::POST, "custom", Some(form)).await.0, 200);
    assert_eq!(a.require_app("stats").unwrap().vault_header.unwrap().item, id);
    assert_eq!(ask(&b, http::Method::DELETE, "stats", None).await.0, 200);
    assert!(a.read_state().unwrap().apps.is_empty());
    let (status, list) = ask_at(&b, http::Method::GET, "kuvo/vault", None).await;
    assert_eq!(status, 200);
    assert_eq!(list["items"].as_array().unwrap().len(), 1);
    assert_eq!(list["items"][0]["id"], id);
    assert_eq!(list["items"][0]["integrationOnly"], true);
    assert_eq!(list["grants"], json!([]));
    let path = format!("kuvo/vault/items/{id}/values");
    let (status, shown) = ask_at(&b, http::Method::GET, &path, None).await;
    assert_eq!(status, 200);
    assert!(shown["values"]["value"] == key);
    b_relay.stop().await;
    a_relay.stop().await;
    server.abort();
}

#[tokio::test]
async fn marketplace_vault_header_enable_failure_returns_the_saved_key_and_keeps_the_installation() {
    let root = tempfile::tempdir().unwrap();
    let (provider, client, server) = provider().await;
    let (a, _, a_relay) = computer(root.path(), "Studio", network(false), client, None).await;
    let secret = "fixture-enable-failure-key";
    provider.issued.lock().unwrap().push(secret.into());
    // Clearing the local removal marker fails when its folder cannot be traversed.
    let dir = root.path().join("Studio/box/marketplace");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("removed-here-v1"), b"not a directory").unwrap();
    let form = json!({
        "input": format!("{}/mcp", provider.origin),
        "name": "Stats",
        "apiKey": {"name": "Stats read only", "value": secret},
    });
    let (status, added) = ask(&a, http::Method::POST, "custom", Some(form)).await;
    assert_eq!(status, 200, "{added}");
    assert!(!added.to_string().contains(secret));
    assert_eq!((added["id"].as_str(), added["kind"].as_str()), (Some("stats"), Some("web")));
    assert!(added["enableError"].as_str().is_some_and(|s| !s.is_empty()), "{added}");
    let saved = &added["savedKey"];
    let id = saved["id"].as_str().unwrap();
    let app = a.require_app("stats").unwrap();
    assert_eq!(app.vault_header.as_ref().unwrap().item, id);
    let (status, list) = ask_at(&a, http::Method::GET, "kuvo/vault", None).await;
    assert_eq!(status, 200);
    assert_eq!(list["items"].as_array().unwrap().len(), 1, "the key was saved once");
    assert_eq!(list["items"][0]["id"], id);
    a_relay.stop().await;
    server.abort();
}

#[tokio::test]
async fn a_tools_projection_that_waited_for_the_lock_uses_the_installed_apps_at_that_time() {
    let root = tempfile::tempdir().unwrap();
    let network = Arc::new(Network {
        measure: Default::default(),
        computers: Default::default(),
        lab_away: AtomicBool::new(false),
        legacy_lab: AtomicBool::new(false),
        cant_keep_lab: AtomicBool::new(false),
        keys: Default::default(),
        app_write_reply: Default::default(),
        tokens_sent: Default::default(),
        asked: Default::default(),
        alone: Default::default(),
        cant_switch_lab: Default::default(),
    });
    let (svc, _, relay) = computer(root.path(), "Studio", network, reqwest::Client::new(), None).await;
    let app = |id: &str, title: &str| InstalledApp {
        id: id.into(),
        title: title.into(),
        category: "tools".into(),
        summary: "An app.".into(),
        url: "https://example.test/mcp".into(),
        auth: "open".into(),
        origin: "custom".into(),
        logo: None,
        headers: Default::default(),
        codemode: None,
        vault_header: None,
        installation: None,
    };
    let first = app("first", "First");
    assert!(matches!(
        svc.installations.save(|mut state| { state.apps.push(first.clone()); Ok(state) }).await,
        SaveOutcome::Saved { .. }
    ));
    let lock = svc.installations.marketplace_dir.join("mcp-projection.lock");
    let held = kuvo_store::locks::OwnedLock::acquire(&lock, std::time::Duration::from_secs(5)).unwrap();
    let projecting = tokio::spawn({
        let connections = svc.connections.clone();
        async move { connections.project_apps(None).await }
    });
    // (Let the projection reach the lock before the next installation is saved.)
    for _ in 0..20 {
        tokio::task::yield_now().await;
    }
    let second = app("second", "Second");
    assert!(matches!(
        svc.installations.save(|mut state| { state.apps.push(second.clone()); Ok(state) }).await,
        SaveOutcome::Saved { .. }
    ));
    drop(held);
    let problems = tokio::time::timeout(std::time::Duration::from_secs(5), projecting)
        .await
        .expect("the projection finishes once the lock is free")
        .unwrap();
    assert_eq!(problems, Vec::<String>::new());
    let index = svc.installations.marketplace_dir.join("mcp-tools-v1.json");
    let tools: Value = serde_json::from_slice(&std::fs::read(index).unwrap()).unwrap();
    assert!(tools["marketplace-first"].is_object(), "{tools}");
    assert!(tools["marketplace-second"].is_object(), "{tools}");
    relay.stop().await;
}

#[tokio::test]
async fn marketplace_import_migrates_and_only_the_changed_file_crosses_again() {
    use kuvo_setup::marketplace_data::{blobs, pack_file};
    let root = tempfile::tempdir().unwrap();
    let (main, member, network) = paired_setups(root.path()).await;
    let (studio, _, a) = computer(root.path(), "Studio", network.clone(), reqwest::Client::new(), Some(main.handle())).await;
    let (desk, _, b) = computer(root.path(), "Desk", network.clone(), reqwest::Client::new(), Some(member.handle())).await;
    let old = one_file("old");
    let inline = json!({"format":1,"apps":[],"skills":[old]});
    main.handle().save_marketplace_installations(Some(0), inline.clone()).await.unwrap();
    desk.ask_main(Duration::from_secs(5)).await.unwrap();
    assert_eq!(desk.read_state().unwrap().skills, [old.clone()]);
    studio.installations.migrate_inline().await;
    assert_eq!(studio.read_state().unwrap().skills, [old.clone()]);
    let persisted = main.handle().marketplace_setup().unwrap().value.unwrap();
    assert_eq!(blobs::references(&persisted).len(), 1);
    let measure = || network.measure.lock().unwrap().replace(Sent::default()).unwrap_or_default();
    measure();
    desk.ask_main(Duration::from_secs(5)).await.unwrap();
    assert!(measure().files.is_empty());
    let source = studio.account_home.join(".cursor/skills/notes");
    std::fs::create_dir_all(&source).unwrap();
    let readme = b"---\nname: notes\ndescription: Writes notes\n---\nInstructions\n";
    std::fs::write(source.join("SKILL.md"), readme).unwrap();
    for i in 0..128u8 {
        std::fs::write(source.join(format!("{i}.bin")), vec![i; 40960]).unwrap();
    }
    let (status, result) = studio.skill_import_apply_with_env(
        &json!({"picks":[{"agent":"cursor","skill":"notes"}]}), kuvo_os::platform::Environment::new()
    ).await;
    assert_eq!(status, 200);
    assert_eq!(result["copied"][0]["name"], "notes", "{result}");
    // beta.67 asks for a signed inline copy. It can still use the old skill.
    let (status, snapshot) = studio.marketplace_for_peer(PeerAct {
        method:"GET".into(), item:"installation-snapshot".into(), body:json!({"sequence":0,"largeSkills":true}),
    }).await;
    assert_eq!(status, 200);
    let signed = kuvo_wire::documents::verify(serde_json::from_value(snapshot).unwrap()).unwrap();
    let legacy = &signed.body["marketplaceSnapshot"];
    assert_eq!(legacy["skills"], inline["skills"]);
    assert_eq!(legacy["fileSkillsLeftOut"], json!(["notes"]));

    desk.ask_main(Duration::from_secs(5)).await.unwrap();
    desk.reconcile(None, &[]).await;
    let first = measure();
    assert_eq!(first.files.len(), 129);
    assert_eq!(first.decoded, 5 * 1024 * 1024 + readme.len());
    assert_eq!(first.files.iter().map(|f| f.1).sum::<usize>(), 5 * 1024 * 1024 + readme.len());
    let mut skill = studio.read_state().unwrap().skills.pop().unwrap();
    assert!(desk.read_state().unwrap().skills[1] == skill);
    let target = desk.skills.skills_dir.join("notes/12.bin");
    assert!(std::fs::read(&target).unwrap() == vec![12;40960]);
    let was = json!(skill_revision(&skill));
    let changed = pack_file("12.bin", b"revised");
    *skill.files.iter_mut().find(|f| f.path == "12.bin").unwrap() = changed.clone();
    assert_eq!(studio.save_skill_with_id(skill.clone(), Some(&was)).await.0, 200);
    desk.ask_main(Duration::from_secs(5)).await.unwrap();
    desk.reconcile(None, &[]).await;
    let edit = measure();
    assert_eq!(edit.files, [(changed.sha256.clone(), 7)]);
    assert_eq!(edit.decoded, 7);
    assert!(edit.mail_bytes < 8 * 1024, "{edit:?}");
    eprintln!("first {} file bytes, {} mail bytes; edit 7 file bytes, {} mail bytes", 5 * 1024 * 1024 + readme.len(), first.mail_bytes, edit.mail_bytes);
    assert_eq!(std::fs::read(&target).unwrap(), b"revised");
    desk.ask_main(Duration::from_secs(5)).await.unwrap();
    assert!(measure().files.is_empty());

    // Forwarding a member's edit also transfers just its one new file.
    let was = skill_revision(&skill);
    let changed = pack_file("12.bin", b"from desk");
    *skill.files.iter_mut().find(|f| f.path == "12.bin").unwrap() = changed.clone();
    let edit = desk.save("edit-skill", json!({"original":"notes","skill":skill,"was":was}), &[]).await;
    assert_eq!(edit.0, 200, "{edit:?}");
    assert_eq!(measure().files, [(changed.sha256.clone(), 9)]);
    assert_eq!(std::fs::read(studio.skills.skills_dir.join("notes/12.bin")).unwrap(), b"from desk");
    assert_eq!(studio.shared_mutation("remove-skill", &json!({"id":"notes","was":skill_revision(&skill)})).await.0, 200);
    desk.ask_main(Duration::from_secs(5)).await.unwrap();
    desk.reconcile(None, &[]).await;
    for svc in [studio, desk] {
        assert_eq!(names(&svc), ["old"]);
        assert!(!svc.skills.skills_dir.join("notes").exists());
        assert!(!blobs::directory(&svc.home).join(&changed.sha256).exists());
        assert_eq!(std::fs::read_dir(blobs::directory(&svc.home)).unwrap().count(), 1);
    }
    assert!(measure().files.is_empty());
    a.stop().await;
    b.stop().await;
}

#[tokio::test]
async fn a_member_can_resend_a_missing_file_named_in_the_main_list() {
    use kuvo_setup::marketplace_data::blobs;
    let root = tempfile::tempdir().unwrap();
    let (main, member, network) = paired_setups(root.path()).await;
    let (studio, _, a) = computer(root.path(), "Studio", network.clone(), reqwest::Client::new(), Some(main.handle())).await;
    let (desk, _, b) = computer(root.path(), "Desk", network, reqwest::Client::new(), Some(member.handle())).await;
    let skill = install_notes(&studio).await;
    desk.ask_main(Duration::from_secs(5)).await.unwrap();
    let path = blobs::directory(&studio.home).join(&skill.files[0].sha256);
    std::fs::remove_file(&path).unwrap();
    let (status, _) = desk.save_skill_with_id(skill.clone(), None).await;
    assert_eq!(status, 200);
    assert_eq!(studio.read_state().unwrap().skills, [skill]);
    a.stop().await;
    b.stop().await;
}

#[tokio::test]
async fn import_from_a_member_cannot_erase_an_unseen_deletion() {
    let root = tempfile::tempdir().unwrap();
    let (main, member, network) = paired_setups(root.path()).await;
    let (studio, _, a) = computer(root.path(), "Studio", network.clone(), reqwest::Client::new(), Some(main.handle())).await;
    let (desk, _, b) = computer(root.path(), "Desk", network, reqwest::Client::new(), Some(member.handle())).await;
    let skill = install_notes(&studio).await;
    remove_notes(&studio, &skill).await;
    let deleted = studio.read_state().unwrap();
    assert!(removal_for(&deleted, &skill.name).is_some());
    let source = desk.account_home.join(".cursor/skills/kept-notes");
    std::fs::create_dir_all(&source).unwrap();
    std::fs::write(source.join("SKILL.md"), "---\nname: kept-notes\ndescription: Desk\n---\nDifferent").unwrap();
    let (status, result) = desk.skill_import_apply_with_env(
        &json!({"picks":[{"agent":"cursor","skill":"kept-notes"}]}), kuvo_os::platform::Environment::new()
    ).await;
    assert_eq!(status, 200, "{result}");
    assert_eq!(result["failed"][0]["name"], "kept-notes");
    assert_eq!(studio.read_state().unwrap(), deleted);
    a.stop().await;
    b.stop().await;
}

#[tokio::test]
async fn restart_reclaims_an_interrupted_skill_upload_but_keeps_both_saved_lists() {
    use kuvo_setup::marketplace_data::{blobs, sha256_hex};
    let root = tempfile::tempdir().unwrap();
    let home = root.path().join("Studio");
    let main = start_setup(&home, "Studio").await;
    let (studio, _, relay) = computer(root.path(), "Studio", network(false), reqwest::Client::new(), Some(main.handle())).await;
    let skill = one_file("installed");
    assert_eq!(studio.save_skill_with_id(skill.clone(), None).await.0, 200);
    let shared = one_file("both");
    assert_eq!(studio.save_skill_with_id(shared.clone(), None).await.0, 200);
    let local = Installations { skills: vec![one_file("local"), shared.clone()], ..Default::default() };
    let standalone = blobs::store(&home, &local).unwrap();
    std::fs::write(home.join("box/marketplace/standalone-v1.json"), standalone.to_string()).unwrap();
    let removed = studio.shared_mutation("remove-skill", &json!({"id":"both","was":skill_revision(&shared)})).await;
    assert_eq!(removed.0, 200);
    assert_eq!(blobs::load(&home, Some(&standalone)).unwrap(), local);
    let bytes = b"pending upload";
    let hash = sha256_hex(bytes);
    let (status, _) = studio.marketplace_for_peer(PeerAct {
        method: "POST".into(), item: "skill-files".into(),
        body: json!({"files":{(hash.clone()):bytes.len()},"offset":0,"digest":hash,"data":STANDARD.encode(bytes)}),
    }).await;
    assert_eq!(status, 200);
    assert_eq!(blobs::read(&home, &hash, bytes.len()).unwrap(), bytes);
    relay.stop().await;
    drop((studio, main));
    let file = home.join(kuvo_store::link::PATH);
    let mut link: Value = kuvo_store::link::read(&file).unwrap().unwrap();
    link["joinWork"] = json!({});
    kuvo_store::link::write(&file, &link).unwrap();
    drop(start_setup(&home, "Studio").await);
    assert!(blobs::directory(&home).join(&hash).exists());
    link.as_object_mut().unwrap().remove("joinWork");
    kuvo_store::link::write(&file, &link).unwrap();
    let restarted = start_setup(&home, "Studio").await;
    let saved = restarted.handle().marketplace_setup().unwrap().value.unwrap();
    assert_eq!(blobs::load(&home, Some(&saved)).unwrap().skills, [skill]);
    assert_eq!(blobs::load(&home, Some(&standalone)).unwrap(), local);
    assert!(!blobs::directory(&home).join(&hash).exists());
}

#[test]
fn the_skill_takeover_wait_keeps_the_list_unconfirmed_and_refreshing() {
    let state = list_state::ListState::WaitingForSkills;
    assert!(!state.confirmed());
    assert_eq!(state.id(), "checking");
    assert!(state.read_again_in().is_some());
    assert!(state.not_known().is_some());
    let mut page = json!({"areas":[{"id":"skills","actions":[{"enabled":true}],
        "filters":[{"id":"added","count":0}]}]});
    unconfirmed_areas(&mut page, &state);
    let skills = &page["areas"][0];
    assert!(skills["line"].as_str().is_some_and(|line| !line.is_empty()));
    assert_eq!(skills["actions"][0]["enabled"], false);
    assert!(skills["filters"][0].get("count").is_none());
}

#[path = "switch_tests.rs"]
mod switch_tests;
