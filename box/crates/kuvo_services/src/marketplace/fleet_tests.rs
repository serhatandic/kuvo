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

struct Network {
    computers: Mutex<HashMap<String, Weak<MarketplaceService>>>,
    lab_away: AtomicBool,
    legacy_lab: AtomicBool,
    cant_keep_lab: AtomicBool,
    keys: Mutex<HashMap<String, String>>,
    removal_reply: Mutex<Option<(u16, Value)>>,
}
struct Peer {
    key: String,
    network: Arc<Network>,
}
impl MarketplacePeers for Peer {
    fn computers(&self, _: &str) -> Vec<MarketplaceComputer> {
        ["Studio", "Desk", "Lab"]
            .into_iter()
            .map(|name| MarketplaceComputer {
                key: self.network.keys.lock().unwrap().get(name).cloned().unwrap_or_else(|| name.into()),
                name: name.into(),
                here: name == self.key,
                available: name != "Lab" || !self.network.lab_away.load(Ordering::SeqCst),
                present: name != "Lab" || !self.network.lab_away.load(Ordering::SeqCst),
                supports_skill_removal: true,
                supports_integrations: true,
                supports_fleet: name != "Lab" || !self.network.cant_keep_lab.load(Ordering::SeqCst),
                supports_remote_sign_in: name != "Lab" || !self.network.cant_keep_lab.load(Ordering::SeqCst),
                supports_app_snapshot: name != "Lab" || !self.network.legacy_lab.load(Ordering::SeqCst),
            })
            .collect()
    }
    fn peer_bots(&self) -> HashMap<String, Vec<AgentBotRef>> {
        HashMap::new()
    }
    fn forward<'a>(&'a self, key: &'a str, act: PeerAct) -> PeerActFuture<'a> {
        if act.item == "remove-app"
            && let Some(reply) = self.network.removal_reply.lock().unwrap().clone()
        {
            return Box::pin(async move { reply });
        }
        let name = self.network.keys.lock().unwrap().iter()
            .find_map(|(name, known)| (key == known).then(|| name.clone()))
            .unwrap_or_else(|| key.into());
        let peer = self.network.computers.lock().unwrap().get(&name).and_then(Weak::upgrade);
        Box::pin(async move {
            match peer {
                Some(peer) if kuvo_peers::memory_read::marketplace_sign_in_item(&act.item) => peer.marketplace_memory_sign_in(act).await,
                Some(peer) => peer.marketplace_for_peer(act).await,
                None => (503, json!({"message":"That computer is away."})),
            }
        })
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
    never_connects: AtomicBool,
    initializers: AtomicUsize,
}
impl Provider {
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
            "/mcp" => {
                let auth = req
                    .headers()
                    .get("authorization")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("");
                if !self.refused.load(Ordering::SeqCst)
                    && self
                        .issued
                        .lock()
                        .unwrap()
                        .iter()
                        .any(|token| auth == format!("Bearer {token}"))
                {
                    let auth = auth.to_owned();
                    let session = req
                        .headers()
                        .get("mcp-session-id")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or_default()
                        .to_owned();
                    if req.method() == http::Method::DELETE {
                        self.sessions.lock().unwrap().remove(&session);
                        return reply(200, json!({}));
                    }
                    let bytes = req.into_body().collect().await.unwrap().to_bytes();
                    let message: Value = serde_json::from_slice(&bytes).unwrap_or_default();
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
                            return result;
                        }
                        Some(_) if self.sessions.lock().unwrap().get(&session) != Some(&auth) => {
                            return reply(404, json!({"error":"No such session"}));
                        }
                        Some("tools/list") => {
                            json!({"tools":[{"name":"lookup","description":"Look up the example.","inputSchema":{"type":"object","properties":{}}}]})
                        }
                        Some("tools/call") if message["params"]["name"] == "lookup" => {
                            json!({"content":[{"type":"text","text":"example result"}]})
                        }
                        Some("notifications/initialized") => return reply(202, json!({})),
                        _ => json!({"ok":true}),
                    };
                    self.calls.lock().unwrap().push((
                        message["method"].as_str().unwrap_or_default().to_owned(),
                        auth,
                        session,
                    ));
                    reply(
                        200,
                        json!({"jsonrpc":"2.0","id":message["id"],"result":result}),
                    )
                } else {
                    reply(401, json!({"error":"sign-in"}))
                }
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
                    json!({"access_token":token,"refresh_token":random_uuid_v4(),"expires_in":3600}),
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
        never_connects: AtomicBool::new(false),
        initializers: AtomicUsize::new(0),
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
    use kuvo_server::{Caller, DispatchRequest, LineTiming, LocalOrigin, Registry, Transport};
    let mut routes = Registry::new();
    register(&mut routes, svc.clone());
    let dispatch = routes.build(LineTiming::default());
    let path = format!("kuvo/marketplace/apps/{tail}");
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

#[tokio::test]
async fn marketplace_add_reaches_cloudflare_sign_in_after_a_failed_connection() {
    let root = tempfile::tempdir().unwrap();
    let network = Arc::new(Network {
        computers: Default::default(),
        lab_away: AtomicBool::new(true),
        legacy_lab: AtomicBool::new(false),
        cant_keep_lab: AtomicBool::new(false),
        keys: Default::default(),
        removal_reply: Default::default(),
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
        computers: Default::default(),
        lab_away: AtomicBool::new(true),
        legacy_lab: AtomicBool::new(false),
        cant_keep_lab: AtomicBool::new(false),
        keys: Default::default(),
        removal_reply: Default::default(),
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
        computers: Default::default(),
        lab_away: AtomicBool::new(true),
        legacy_lab: AtomicBool::new(false),
        cant_keep_lab: AtomicBool::new(false),
        keys: Default::default(),
        removal_reply: Default::default(),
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
        computers: Default::default(),
        lab_away: AtomicBool::new(true),
        legacy_lab: AtomicBool::new(false),
        cant_keep_lab: AtomicBool::new(false),
        keys: Default::default(),
        removal_reply: Default::default(),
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
        computers: Default::default(),
        lab_away: AtomicBool::new(false),
        legacy_lab: AtomicBool::new(true),
        cant_keep_lab: AtomicBool::new(false),
        keys: Default::default(),
        removal_reply: Default::default(),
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
    let relay = ToolRelay::with_host(
        None,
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
    // A connection read must see the same presence transition as the rows.
    // In this fixture there is no resident presence watcher to rescue it.
    let (status, browse) = a.catalog_view(&HashMap::new()).await;
    assert_eq!(status, 200);
    assert_eq!(browse["reminders"], json!([{
        "computer":"Lab","name":"Lab","words":"Lab is back. Example isn’t signed in there yet.",
        "integrations":[{"id":"example","name":"Example"}],
        "actions":[{"id":"sign-in","title":"Sign In on Lab"},{"id":"later","title":"Later"}]
    }]));
    let (_, flow) = ask(
        &a,
        http::Method::POST,
        "example/sign-in-all",
        Some(json!({"action":"start"})),
    )
    .await;
    assert_eq!(flow["current"]["computer"], "Lab");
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
    assert_eq!(provider.issued.lock().unwrap().len(), 3);
    let (status, browse) = a.catalog_view(&HashMap::new()).await;
    assert_eq!(status, 200);
    assert!(browse.get("reminders").is_none(), "{browse}");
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
        computers: Default::default(),
        lab_away: AtomicBool::new(false),
        legacy_lab: AtomicBool::new(false),
        cant_keep_lab: AtomicBool::new(false),
        keys: Default::default(),
        removal_reply: Default::default(),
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

// The setup actors and Marketplace routes are real; the network delivers peer operations but
// deliberately does not deliver automatic shared replication. This reproduces a member with an
// old (or absent) Marketplace revision without timing the relay.
#[tokio::test]
async fn marketplace_member_deletes_on_the_main_and_requires_a_committed_removal() {
    use kuvo_setup::SetupRuntime;
    use std::fs;
    let root = tempfile::tempdir().unwrap();
    let main_home = root.path().join("Studio");
    let member_home = root.path().join("Desk");
    let start = |home: std::path::PathBuf, name: &'static str| async move {
        SetupRuntime::prepare(&home, name.into(), false, None).await.unwrap().start(None).unwrap()
    };
    let main = start(main_home.clone(), "Studio").await;
    let old_member = start(member_home.clone(), "Desk").await;
    let link = |home: &Path| -> Value {
        serde_json::from_slice(&fs::read(home.join("run/link.json")).unwrap()).unwrap()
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
    fs::write(member_home.join("run/link.json"), second.to_string()).unwrap();
    let member = start(member_home.clone(), "Desk").await;
    assert!(!member.handle().marketplace_setup().unwrap().main_here);
    let network = Arc::new(Network {
        computers: Default::default(),
        lab_away: AtomicBool::new(true),
        legacy_lab: AtomicBool::new(false),
        cant_keep_lab: AtomicBool::new(false),
        keys: Mutex::new(HashMap::from([("Studio".into(), primary_key), ("Desk".into(), member_key)])),
        removal_reply: Default::default(),
    });
    let (_, client, server) = provider().await;
    let (a, _, a_relay) = computer(root.path(), "Studio", network.clone(), client.clone(), Some(main.handle())).await;
    let (b, _, b_relay) = computer(root.path(), "Desk", network.clone(), client, Some(member.handle())).await;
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
    assert_eq!(ask(&b, http::Method::GET, "example", None).await.0, 200);
    let index = member_home.join("box/marketplace/mcp-tools-v1.json");
    let catalog = || serde_json::from_slice::<Value>(&std::fs::read(&index).unwrap()).unwrap();
    let connected = catalog();
    assert!(connected["marketplace-example"]["url"].is_string());
    for reply in [
        (409, json!({"message":"not the main"})),
        (200, json!({"installed":false})),
        (200, json!({"installationSnapshot":old_snapshot,"receipt":removed["receipt"]})),
    ] {
        *network.removal_reply.lock().unwrap() = Some(reply);
        let (status, result) = ask(&b, http::Method::DELETE, "example", None).await;
        assert_eq!(status, 409, "a refusal or uncommitted answer must not be success: {result}");
        assert_eq!(ask(&a, http::Method::GET, "example", None).await.0, 200);
        assert_eq!(catalog(), connected, "an unconfirmed removal must not remove the member's integration tools");
    }
    *network.removal_reply.lock().unwrap() = None;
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
        computers: Default::default(),
        lab_away: AtomicBool::new(true),
        legacy_lab: AtomicBool::new(false),
        cant_keep_lab: AtomicBool::new(false),
        keys: Default::default(),
        removal_reply: Default::default(),
    });
    let (_, client, server) = provider().await;
    let (svc, _, relay) = computer(root.path(), "Studio", network, client, Some(setup.handle())).await;
    let file = home.join("box/marketplace/standalone-v1.json");
    let old = json!({"format":1,"apps":[{"id":"example","title":"Example","category":"Yours","summary":"Custom MCP server.","url":"https://example.test/mcp","auth":"open","origin":"custom"}],"skills":[]});
    std::fs::write(&file, old.to_string()).unwrap();
    assert!(svc.installations.read().is_err());
    let (status, list) = svc.catalog_view(&HashMap::new()).await;
    assert_eq!(status, 200);
    assert!(!list["areas"][0]["items"].as_array().unwrap().iter().any(|row| row["id"] == "example"));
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
        computers: Default::default(),
        lab_away: AtomicBool::new(true),
        legacy_lab: AtomicBool::new(false),
        cant_keep_lab: AtomicBool::new(false),
        keys: Default::default(),
        removal_reply: Default::default(),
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
        computers: Default::default(),
        lab_away: AtomicBool::new(true),
        legacy_lab: AtomicBool::new(false),
        cant_keep_lab: AtomicBool::new(false),
        keys: Default::default(),
        removal_reply: Default::default(),
    });
    let (svc, vault, relay) = computer(root.path(), "Studio", network, reqwest::Client::new(), None).await;
    let app = InstalledApp {
        id: "example".into(), title: "Example".into(), category: "tools".into(), summary: "".into(),
        url: "https://example.test/mcp".into(), auth: "token".into(), origin: "custom".into(), logo: None,
        headers: Default::default(), codemode: None, installation: None,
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
