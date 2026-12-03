// Scenario with three actual Marketplace services, relay listeners, vaults and
// independent configuration homes. Only the peer transport and provider are fixtures.
// The process conformance case separately exercises the real setup sync/mail.
use super::*;
use crate::{
    marketplace::{
        catalog::CatalogStore, connections::Connections, installations::InstallationsStore,
    },
    skills::{library::SkillLibrary, store::SkillStore},
    vault::{Launch, Resident as VaultResident},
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
    sync::atomic::{AtomicBool, Ordering},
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
                key: name.into(),
                name: name.into(),
                here: name == self.key,
                available: name != "Lab" || !self.network.lab_away.load(Ordering::SeqCst),
                supports_skill_removal: true,
                supports_integrations: true,
                supports_fleet: true,
            })
            .collect()
    }
    fn peer_bots(&self) -> HashMap<String, Vec<AgentBotRef>> {
        HashMap::new()
    }
    fn forward<'a>(&'a self, key: &'a str, act: PeerAct) -> PeerActFuture<'a> {
        let peer = self
            .network
            .computers
            .lock()
            .unwrap()
            .get(key)
            .and_then(Weak::upgrade)
            .unwrap();
        Box::pin(async move { peer.marketplace_for_peer(act).await })
    }
}

struct Provider {
    origin: String,
    codes: Mutex<HashMap<String, (String, String)>>,
    issued: Mutex<Vec<String>>,
    refused: AtomicBool,
    sessions: Mutex<HashMap<String, String>>,
    calls: Mutex<Vec<(String, String, String)>>,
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
        match path.as_str() {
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
                reply(200, json!({"authorization_servers":[self.origin]}))
            }
            "/.well-known/oauth-authorization-server" => reply(
                200,
                json!({
                    "authorization_endpoint":format!("{}/authorize",self.origin),"token_endpoint":format!("{}/token",self.origin)
                }),
            ),
            "/authorize" => {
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
    let vault = VaultResident::new(
        &home,
        false,
        Launch::default(),
        account.clone(),
        &account,
        Some(name.into()),
    );
    vault.with_vault(|v| v.make()).unwrap();
    let installs = Arc::new(InstallationsStore::new(
        &home,
        &account,
        None,
        skills.clone(),
        config.clone(),
    ));
    let mut connections = Connections::new(installs.clone(), vault.clone(), config.clone());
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
        serde_json::from_slice(&reply.body.collect().await.unwrap().to_bytes()).unwrap();
    if status == 200 {
        let shape = kuvo_protocol::route(method.as_str(), &path)
            .unwrap()
            .answer(200)
            .unwrap();
        kuvo_protocol::check_shape(shape, Some(&value)).unwrap();
    }
    (status, value)
}

#[tokio::test]
async fn marketplace_fleet_walks_three_separate_oauth_sign_ins_and_offers_away_computers() {
    let root = tempfile::tempdir().unwrap();
    let network = Arc::new(Network {
        computers: Default::default(),
        lab_away: AtomicBool::new(false),
    });
    let (provider, client, server) = provider().await;
    let (a, _, a_relay) = computer(root.path(), "Studio", network.clone(), client.clone()).await;
    let (b, b_vault, b_relay) =
        computer(root.path(), "Desk", network.clone(), client.clone()).await;
    let (c, c_vault, c_relay) = computer(root.path(), "Lab", network.clone(), client.clone()).await;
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
    finish(&b, &flow["current"]["signIn"], &client).await;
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
    let (_, flow) = ask(
        &a,
        http::Method::POST,
        "example/sign-in-all",
        Some(json!({"action":"start"})),
    )
    .await;
    assert_eq!(flow["current"]["computer"], "Lab");
    finish(&c, &flow["current"]["signIn"], &client).await;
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
    let oauth = |vault: &VaultResident| {
        vault
            .with_vault(|v| {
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
