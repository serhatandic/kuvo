//! The real Settings routes in a disposable home. Script the agents' catalog,
//! limits and start replies so no program is launched or signed in.
use http::{Method, StatusCode};
use http_body_util::BodyExt;
use kuvo_peers::{directory::Roster, setup_lists::ResidentPeers};
use kuvo_protocol::{
    Route, RouteSpec,
    routes::{get_kuvo_accounts_catalog, post_kuvo_agents_start},
    shape::{Primitive, Shape},
};
use kuvo_server::{
    Access, Caller, DispatchRequest, Dispatcher, LineTiming, LocalOrigin, Refusal, Registry, Reply,
    RouteReply, Transport,
};
use kuvo_services::{settings, usage};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};

struct Local;
impl settings::ArchiveForward for Local {
    fn write<'a>(
        &'a self,
        _: [u8; 32],
        _: Value,
        _: &'a str,
        _: &'a str,
        _: &'a str,
        _: &'a DispatchRequest,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), Refusal>> + Send + 'a>> {
        unreachable!()
    }
}

struct Limits;
impl RouteSpec for Limits {
    type Body = ();
    const ROUTE: &'static Route = &Route {
        method: "GET",
        path: "kuvo/agents/api/kuvo/limits",
        feature: "",
        answers: &[(200, &Shape::Primitive(Primitive::Any))],
        body: None,
    };
}

async fn ask(routes: &Dispatcher, path: &str, body: Option<Value>) -> Value {
    let reply = routes
        .dispatch(
            DispatchRequest {
                method: if body.is_some() {
                    Method::POST
                } else {
                    Method::GET
                },
                path: path.into(),
                headers: Default::default(),
                body: body.map(|b| b.to_string().into()).unwrap_or_default(),
                caller: Caller::Local(Transport::Http {
                    origin: LocalOrigin::App,
                    internal: false,
                }),
            },
            Default::default(),
        )
        .await;
    let bytes = reply.body.collect().await.unwrap().to_bytes();
    let answer: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(reply.status, StatusCode::OK, "{answer}");
    answer
}

const TAB: &str = "kuvo/settings/tabs/accounts";
const RESTART: &str = "The coding agents are restarting. This takes a few seconds.";
const DOWN: &str = "The coding agents keep stopping. Kuvo tries again in about 5 minutes.";
const FAILED: &str = "The coding agents didn't finish starting.";

#[tokio::test]
async fn accounts_tab_keeps_known_accounts_during_restart_and_retries_through_recovery() {
    let scratch = tempfile::tempdir().unwrap();
    let home = scratch.path();
    let setup = kuvo_setup::SetupRuntime::prepare(home, "Mini".into(), false, None)
        .await
        .unwrap()
        .start(None)
        .unwrap();
    let peers = ResidentPeers::start(
        home,
        Roster {
            here: None,
            main: None,
            name: "Mini".into(),
            members: vec![],
        },
        None,
        None,
        Arc::new(|| 1),
    )
    .await
    .unwrap();
    let engine = kuvo_engine::Engine::new(home.into(), Default::default()).unwrap();
    let sessions = engine.register(&mut Registry::new());
    let vault = kuvo_services::vault::Resident::new_fixture(home, home.into(), home, None);
    let mut registry = Registry::new();
    let prefs = usage::settings::Service::new(home.into(), setup.handle());
    usage::settings::register(&mut registry, prefs.clone());
    settings::register(
        &mut registry,
        home.into(),
        home.into(),
        setup.handle(),
        prefs,
        false,
        vault,
        peers.reader(),
        engine,
        sessions,
        None,
        Arc::new(Local),
    );

    let outage = Arc::new(Mutex::new(Value::Null));
    let current = outage.clone();
    registry.register::<get_kuvo_accounts_catalog::Spec, _, _>(Access::Any, move |_| {
        let down = current.lock().unwrap().clone();
        async move {
            let mut catalog = json!({"layout":"rows","agents":[],"engine":[]});
            let agents = catalog["agents"].as_array_mut().unwrap();
            if down.is_null() {
                agents.push(json!({"id":"codex-cli","name":"Codex","service":"codex","state":"signedIn","line":"Sam · Pro","actions":[{"id":"signOut","label":"Sign Out"}]}));
                agents.push(json!({"id":"cursor","name":"Cursor","state":"notInstalled","section":"addCodingAgent","actions":[{"id":"install","label":"Install"}]}));
            }
            agents.push(json!({"id":"openai","name":"OpenCode · OpenAI","side":"engine","state":"signedIn","line":"Personal"}));
            if !down.is_null() {
                catalog["agentsDown"] = down;
            }
            Ok(RouteReply::forwarded(Reply::json(StatusCode::OK, catalog)))
        }
    });
    let current = outage.clone();
    registry.register::<Limits, _, _>(Access::Any, move |_| {
        let down = current.lock().unwrap().clone();
        async move {
            if !down.is_null() {
                return Err(Refusal::json(StatusCode::SERVICE_UNAVAILABLE, down));
            }
            Ok(RouteReply::forwarded(Reply::json(
                StatusCode::OK,
                json!({"data":{"rows":[]}}),
            )))
        }
    });
    let current = outage.clone();
    registry.register::<post_kuvo_agents_start::Spec, _, _>(Access::Any, move |_| {
        let current = current.clone();
        async move {
            let mut down = current.lock().unwrap();
            match down["message"].as_str() {
                Some(DOWN) => {
                    down["message"] = json!(FAILED);
                    Err(Refusal::json(StatusCode::SERVICE_UNAVAILABLE, down.clone()))
                }
                Some(FAILED) => {
                    *down = Value::Null;
                    Ok(RouteReply::forwarded(Reply::json(
                        StatusCode::OK,
                        json!({}),
                    )))
                }
                _ => panic!("Unexpected start"),
            }
        }
    });
    let routes = registry.build(LineTiming::default());
    *outage.lock().unwrap() = json!({"reason":"agentsRestarting","message":RESTART});
    let cold = ask(&routes, TAB, None).await;
    let rows = &cold["sections"][0]["groups"][0]["rows"];
    assert_eq!(rows[0]["line"], RESTART);
    assert_eq!(rows[1]["title"], "OpenCode · OpenAI");
    assert_eq!(rows.as_array().unwrap().len(), 2);
    assert_eq!(cold.to_string().matches(RESTART).count(), 1);

    *outage.lock().unwrap() = Value::Null;
    let healthy = ask(&routes, TAB, None).await;
    assert_eq!(
        healthy["sections"][0]["groups"][0]["rows"][0]["title"],
        "Codex"
    );
    *outage.lock().unwrap() = json!({"reason":"agentsRestarting","message":RESTART});
    let restarting = ask(&routes, TAB, None).await;
    let rows = &restarting["sections"][0]["groups"][0]["rows"];
    assert_eq!(rows[1]["title"], "Codex");
    assert_eq!(rows[1]["line"], "Last seen · Sam · Pro");
    assert!(rows[1].get("actions").is_none());
    assert_ne!(rows[0]["tone"], "warning");
    assert_eq!(restarting.to_string().matches(RESTART).count(), 1);
    assert!(!restarting.to_string().contains("Install"));
    assert_eq!(rows[2]["title"], "OpenCode · OpenAI");
    assert_eq!(rows.as_array().unwrap().len(), 3);

    *outage.lock().unwrap() = json!({"reason":"agentsDown","message":DOWN});
    let unavailable = ask(&routes, TAB, None).await;
    let status = &unavailable["sections"][0]["groups"][0]["rows"][0];
    assert_eq!(status["tone"], "warning");
    assert!(status.get("actions").is_none());
    assert_eq!(unavailable.to_string().matches(DOWN).count(), 1);
    outage.lock().unwrap()["action"] = json!({"label":"Try Again","route":"kuvo/other"});
    let unrelated = ask(&routes, TAB, None).await;
    assert_eq!(unrelated, unavailable);
    outage.lock().unwrap()["action"] = json!({"label":"Try Again","route":"kuvo/agents/start"});
    for message in [DOWN, FAILED] {
        let tab = ask(&routes, TAB, None).await;
        assert_eq!(tab.to_string().matches(message).count(), 1);
        let rows = &tab["sections"][0]["groups"][0]["rows"];
        assert_eq!(rows.as_array().unwrap().len(), 2);
        assert_eq!(rows[1]["title"], "OpenCode · OpenAI");
        assert_eq!(rows[0]["tone"], "warning");
        let action = &rows[0]["actions"][0];
        assert_eq!(action["title"], "Try Again");
        let path = format!(
            "kuvo/settings/accounts/{}/{}",
            rows[0]["id"].as_str().unwrap(),
            action["id"].as_str().unwrap()
        );
        let page = ask(&routes, &path, Some(json!({"was":action["was"]}))).await;
        if message == DOWN {
            assert_eq!(page.to_string().matches(FAILED).count(), 1);
        } else {
            let recovered = &page["groups"][0]["rows"][0];
            assert_eq!(recovered["line"], "Sam · Pro");
            assert_eq!(recovered["actions"][0]["title"], "Sign Out");
        }
    }
    assert_eq!(ask(&routes, TAB, None).await, healthy);
}
