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
                    reply(200, json!({"ok":true}))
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
    let local = a.connections.start_sign_in(&app).await.unwrap();
    finish(&a, &local, &client).await;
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
    let SettingsRead::Ok(settings) = b.config.read_settings() else {
        panic!("read settings");
    };
    let entry = &settings["mcp"]["servers"]["marketplace-example"];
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
    let res = client
        .post(entry["url"].as_str().unwrap())
        .header(
            "authorization",
            entry["headers"]["Authorization"].as_str().unwrap(),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let (_, status) = ask(&a, http::Method::GET, "example/connections", None).await;
    assert_eq!(status["computers"][1]["state"], "connected");
    assert_eq!(
        status["computers"][1]["signedInAt"],
        done["computers"][1]["signedInAt"]
    );
    a_relay.stop().await;
    b_relay.stop().await;
    c_relay.stop().await;
    server.abort();
}
