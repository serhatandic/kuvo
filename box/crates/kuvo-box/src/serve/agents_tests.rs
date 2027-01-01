//! The real router uses an adapter stand-in that only answers account and model queries.

use super::*;
use futures_util::future::BoxFuture;
use http::{HeaderMap, Method, StatusCode};
use kuvo_agents::{
    account_check::{AccountStatus, CheckFailure},
    accounts::Account,
    catalog::{Model, Models as VendorModels},
    hold::{Controller, Record, TurnNote},
    roster::Agent,
    runtime::{AdapterCall, Adoption},
    sign_in::{Attempt, Mode, Page, Status},
};
use kuvo_server::{Caller, DispatchRequest, Dispatcher, LineTiming, LocalOrigin, Transport};
use std::path::PathBuf;
use tokio_util::sync::CancellationToken;

#[derive(Clone, Copy)]
enum Fixture {
    Accounts,
    IdleCodex,
}

impl Factory for Fixture {
    fn create(&self, _: &Account, _: Option<PathBuf>) -> io::Result<Arc<dyn Agent>> {
        Ok(Arc::new(*self))
    }
}

impl Adoption for Fixture {
    fn accepts(&self, _: &Record, _: &BTreeMap<String, TurnNote>) -> bool {
        false
    }

    fn attach<'a>(
        &'a self,
        _: &'a Account,
        _: Record,
        _: BTreeMap<String, TurnNote>,
        _: Controller,
    ) -> AdapterCall<'a, ()> {
        Box::pin(async { unreachable!("this account fixture does not start a process") })
    }
}

impl Agent for Fixture {
    fn plan_sign_in(&self) -> BoxFuture<'_, Option<kuvo_agents::roster::PlanSignIn>> {
        Box::pin(async {
            matches!(self, Self::IdleCodex).then(|| kuvo_agents::roster::PlanSignIn {
                mark: "fixture".into(), identity: "fixture".into(), login: None,
            })
        })
    }

    fn read_plan_limits(
        &self,
        start: bool,
    ) -> AdapterCall<'_, Option<kuvo_agents::session::DirectPlanReading>> {
        use kuvo_agents::session::{DirectPlanReading, LimitWindow, PlanLimitReading};
        Box::pin(async move {
            // The app-server has idled out.
            Ok((start && matches!(self, Self::IdleCodex)).then(|| {
                let mut reading = DirectPlanReading::windows(PlanLimitReading {
                    windows: vec![LimitWindow {
                        id: "secondary".into(), used: 0.84, minutes: Some(10080),
                        resets_at: None, model: None,
                    }],
                    sign_in: Some("fixture".into()),
                });
                reading.plan = Some("prolite".into());
                reading
            }))
        })
    }

    fn probe_account(&self) -> BoxFuture<'_, Result<AccountStatus, CheckFailure>> {
        Box::pin(async {
            Ok(AccountStatus {
                installed: true,
                signed_in: true,
                label: Some("Fixture".into()),
                identity: None,
                sign_in_ends_at: None,
                label_describes_method: false,
                message: None,
                ended: false,
                unchecked: false,
            })
        })
    }

    fn models(&self, _: bool) -> AdapterCall<'_, VendorModels> {
        Box::pin(async {
            Ok(VendorModels {
                generation: Some("fixture".into()),
                complete: true,
                models: vec![Model {
                    id: "model".into(),
                    name: "Model".into(),
                    aliases: vec!["latest".into()],
                    default_effort: None,
                    efforts: vec!["low".into()],
                    speeds: Vec::new(),
                    hidden: false,
                    retiring: false,
                    provisional: false,
                    context: None,
                }],
                ..Default::default()
            })
        })
    }

    fn remote_sign_in(&self) -> bool {
        true
    }

    fn sign_in(&self, request: Request) -> AdapterCall<'_, Arc<dyn Attempt>> {
        Box::pin(async move {
            assert_eq!(request.method, "oauth");
            assert!(request.remote && request.browser_return);
            Ok(Arc::new(FixtureAttempt(tokio::sync::watch::channel(false).0)) as Arc<dyn Attempt>)
        })
    }

    fn shutdown(&self) -> AdapterCall<'_, ()> {
        Box::pin(async { Ok(()) })
    }
}

struct FixtureAttempt(tokio::sync::watch::Sender<bool>);

impl Attempt for FixtureAttempt {
    fn status(&self) -> Status {
        if *self.0.borrow() {
            return Status::Complete;
        }
        Status::Pending {
            page: Page {
                url: "https://example.invalid/sign-in".into(),
                instructions: "Enter the code.".into(),
                mode: Mode::Code,
                accepts_code: true,
                user_code: None, message: None,
            },
        }
    }

    fn terminal(&self) -> AdapterCall<'_, Status> {
        Box::pin(async {
            let mut finished = self.0.subscribe();
            finished.wait_for(|done| *done).await.map_err(io::Error::other)?;
            Ok(Status::Complete)
        })
    }

    fn submit_code(&self, code: String) -> AdapterCall<'_, ()> {
        Box::pin(async move {
            assert_eq!(code, "fixture");
            self.0.send_replace(true);
            Ok(())
        })
    }

    fn cancel(&self) {}
}

async fn request(
    dispatcher: &Dispatcher,
    method: Method,
    path: &str,
    body: serde_json::Value,
) -> (StatusCode, serde_json::Value) {
    let answer = dispatcher
        .dispatch(
            DispatchRequest {
                method: method.clone(),
                path: path.into(),
                headers: HeaderMap::new(),
                body: body.to_string().into(),
                caller: Caller::Local(Transport::Http {
                    origin: LocalOrigin::App,
                    internal: false,
                }),
            },
            CancellationToken::new(),
        )
        .await;
    let status = answer.status;
    let bytes = answer.checked_body(method.as_str(), path).await;
    (status, serde_json::from_slice(&bytes).unwrap())
}

#[tokio::test]
async fn agent_account_routes_keep_the_models_and_signup_on_their_own_account() {
    const ACCOUNTS: &str = "kuvo/agents/api/kuvo/accounts";
    let scratch = tempfile::tempdir().unwrap();
    let home = kuvo_store::home::Home::new(scratch.path().to_owned()).unwrap();
    let runtime = Runtime::for_home(&home);
    let (agents, failures) = ResidentAgents::start(
        runtime.clone(),
        HashMap::from([(
            AgentKind::Codex,
            Arc::new(Fixture::Accounts) as Arc<dyn Factory>,
        )]),
    )
    .await
    .unwrap();
    assert!(failures.is_empty());
    let mut routes = Registry::new();
    register(agents.clone(), &mut routes);
    let dispatcher = routes.build(LineTiming::default());
    let source = Models { runtime, agents, limits: None, standalone: None, rows: None };

    let (status, added) = request(
        &dispatcher,
        Method::POST,
        ACCOUNTS,
        json!({"provider":"codex-cli","label":"Work"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let provider = added["data"]["providerID"].as_str().unwrap();
    assert!(provider.starts_with("codex-cli@"));
    let encoded = provider.replace('@', "%40");
    let path = format!("{ACCOUNTS}/{encoded}");
    assert_eq!(
        request(
            &dispatcher,
            Method::PATCH,
            &path,
            json!({"label":" Office "})
        )
        .await,
        (StatusCode::OK, json!({})),
    );

    let signed_in = source.catalog(false).await.unwrap();
    assert_eq!(signed_in.accounts.len(), 2);
    assert_eq!(signed_in.accounts[1].label.as_deref(), Some("Office"));
    assert_eq!(signed_in.accounts[0].name, "Codex · Plan not checked · Fixture");
    assert_eq!(signed_in.accounts[1].name, "Codex · Plan not checked · Fixture · Office");
    assert_eq!(signed_in.models[0].provider, "codex-cli");
    assert_eq!(signed_in.models[1].provider, provider);
    assert_eq!(signed_in.models[1].aliases, ["latest"]);
    assert_eq!(signed_in.generations[provider], "fixture");

    let unsigned_only = format!("{path}?onlyUnsigned=1");
    assert_eq!(
        request(&dispatcher, Method::DELETE, &unsigned_only, json!(null))
            .await
            .0,
        StatusCode::OK
    );
    assert_eq!(source.catalog(false).await.unwrap().accounts.len(), 2);
    assert_eq!(
        request(&dispatcher, Method::DELETE, &path, json!(null))
            .await
            .0,
        StatusCode::OK
    );
    let remaining = source.catalog(false).await.unwrap();
    assert_eq!(remaining.accounts.len(), 1);
    assert_eq!(remaining.models[0].provider, "codex-cli");
    // Its own account: the agent itself, removed from this computer (#993). It stays listed to the
    // model picker, removed, and none of its models runs.
    assert_eq!(
        request(
            &dispatcher,
            Method::DELETE,
            &format!("{ACCOUNTS}/codex-cli"),
            json!(null)
        )
        .await,
        (StatusCode::OK, json!({}))
    );
    let removed = source.catalog(false).await.unwrap();
    assert_eq!(removed.accounts.len(), 1);
    assert!(removed.accounts[0].removed);
    assert!(source.agents.removed().has(AgentKind::Codex));
}

#[tokio::test]
async fn agent_account_routes_keep_an_oauth_attempt_on_its_provider() {
    const OAUTH: &str = "kuvo/agents/api/integration/codex-cli/connect/oauth";
    let scratch = tempfile::tempdir().unwrap();
    let home = kuvo_store::home::Home::new(scratch.path().to_owned()).unwrap();
    let runtime = Runtime::for_home(&home);
    let (agents, failures) = ResidentAgents::start(
        runtime,
        HashMap::from([(
            AgentKind::Codex,
            Arc::new(Fixture::Accounts) as Arc<dyn Factory>,
        )]),
    )
    .await
    .unwrap();
    assert!(failures.is_empty());
    let mut routes = Registry::new();
    register(agents, &mut routes);
    let dispatcher = routes.build(LineTiming::default());

    let (code, started) = request(
        &dispatcher,
        Method::POST,
        OAUTH,
        json!({
            "methodID":"oauth","remote":true,"browserReturn":true,
        }),
    )
    .await;
    assert_eq!(code, StatusCode::OK, "{started}");
    let id = started["data"]["attemptID"].as_str().unwrap();
    assert_eq!(started["data"]["mode"], "code");
    assert_eq!(
        started["data"]["time"]["expires"].as_u64().unwrap()
            - started["data"]["time"]["created"].as_u64().unwrap(),
        30 * 60_000
    );
    let status = format!("{OAUTH}/{id}");
    assert_eq!(
        request(&dispatcher, Method::GET, &status, json!(null))
            .await
            .1["data"]["status"],
        "pending"
    );
    assert_eq!(
        request(
            &dispatcher,
            Method::POST,
            &format!("{status}/complete"),
            json!({"code":"fixture"})
        )
        .await
        .0,
        StatusCode::OK
    );
    assert_eq!(
        request(&dispatcher, Method::GET, &status, json!(null))
            .await
            .1["data"]["status"],
        "complete"
    );
    assert_eq!(
        request(&dispatcher, Method::GET, &status, json!(null))
            .await
            .0,
        StatusCode::NOT_FOUND
    );
}

/// Every coding agent's second account is a provider of its own in the catalog the model picker
/// reads, with its own models, beside the first.
#[tokio::test]
async fn each_agents_second_account_lists_its_own_models_beside_the_first() {
    for kind in AgentKind::ALL.into_iter().filter(|kind| kind.in_accounts()) {
        let scratch = tempfile::tempdir().unwrap();
        let home = kuvo_store::home::Home::new(scratch.path().to_owned()).unwrap();
        let runtime = Runtime::for_home(&home);
        let (agents, failures) = ResidentAgents::start(
            runtime.clone(),
            HashMap::from([(kind, Arc::new(Fixture::Accounts) as Arc<dyn Factory>)]),
        )
        .await
        .unwrap();
        assert!(failures.is_empty());
        let mut routes = Registry::new();
        register(agents.clone(), &mut routes);
        let dispatcher = routes.build(LineTiming::default());
        let (status, added) = request(
            &dispatcher,
            Method::POST,
            "kuvo/agents/api/kuvo/accounts",
            json!({"provider": kind.provider(), "label": "Another"}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{kind:?}: {added}");
        let second = added["data"]["providerID"].as_str().unwrap().to_owned();
        let catalog = Models { runtime, agents, limits: None, standalone: None, rows: None }.catalog(false).await.unwrap();
        let providers: Vec<&str> = catalog.models.iter().map(|m| m.provider.as_str()).collect();
        assert_eq!(catalog.accounts.len(), 2, "{kind:?}");
        assert_eq!(providers, [kind.provider(), second.as_str()], "{kind:?}");
    }
}

#[tokio::test]
async fn usage_refreshes_idle_codex_before_the_week_goes_stale() {
    use crate::serve::usage;
    use kuvo_services::usage::{limits, readings::{IDLE_READ_MS, Source, Window}, settings};

    let scratch = tempfile::tempdir().unwrap();
    let home = kuvo_store::home::Home::new(scratch.path().to_owned()).unwrap();
    let (agents, failures) = ResidentAgents::start(
        Runtime::for_home(&home),
        HashMap::from([(AgentKind::Codex, Arc::new(Fixture::IdleCodex) as Arc<dyn Factory>)]),
    ).await.unwrap();
    assert!(failures.is_empty());
    let setup = kuvo_setup::SetupRuntime::prepare(scratch.path(), "Fixture".into(), false, None)
        .await.unwrap().start(None).unwrap();
    let service = limits::Service::new(scratch.path().to_owned(),
        settings::Service::new(scratch.path().to_owned(), setup.handle()),
        Default::default(), "Fixture".into(), "fixture".into());
    usage::confirm(&service, &agents).await;
    let read = limits::now() - IDLE_READ_MS - 60_000;
    service.observe(limits::Account {
        provider: "codex-cli".into(), service: limits::Provider::Codex,
        account: Some("default".into()), identity: Some(limits::Account::identity_of("fixture")),
        sign_in: "fixture".into(), label: None, login: None, notice_card: None,
    }, vec![Window {
        id: "secondary".into(), minutes: Some(10080), used: 0.8, read,
        source: Source::Turn, resets_at: None, model: None, name: None, amount: None,
    }], read).unwrap();
    assert_eq!(service.answer(limits::now())["data"]["rows"][0]["rings"]["long"]["state"], "fresh");

    assert!(!usage::refresh(service.clone(), agents, None, false).await);
    let row = &service.answer(read + 2 * IDLE_READ_MS)["data"]["rows"][0];
    assert_eq!(row["rings"]["long"]["state"], "fresh", "{row}");
    assert_eq!(row["windows"][0]["id"], "secondary");
    assert_eq!(row["currentPlan"], "prolite");
    assert_eq!(row["rings"]["long"]["used"], 0.84);
    assert_eq!((row["card"]["left"].as_f64().unwrap() * 100.).round(), 16.);
}
