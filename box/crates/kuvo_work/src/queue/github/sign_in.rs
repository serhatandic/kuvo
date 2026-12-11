//! GitHub CLI's device-code attempt, owned by the client that starts it.

use super::command;
use crate::queue::routes::{internal, local_work_queue_app};
use http::{HeaderMap, StatusCode};
use kuvo_server::{Caller, Refusal};
use regex::Regex;
use serde_json::{Value, json};
use std::{path::PathBuf, process::Stdio, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    sync::{Mutex, oneshot, watch},
    time::{Instant, timeout},
};

const INTEGRATION: &str = super::account_facts::WORK_QUEUE;
const PAGE: &str = "https://github.com/login/device";
const INSTRUCTIONS: &str = "Open GitHub, sign in, and enter the code shown here.";
const LIFETIME: Duration = Duration::from_secs(900);

#[derive(Clone)]
pub(in crate::queue) struct SignIn {
    /// Where OpenCode's providers' sign-ins go (its server).
    engine: Option<kuvo_engine::Engine>,
    limits: Option<kuvo_services::usage::limits::Service>,
    /// This computer's name, as the other computers know it (none: not named yet).
    name: Arc<dyn Fn() -> String + Send + Sync>,
    returns: Arc<super::returns::Returns>,
    /// The box's `run` folder; its parent is the box's home, where the usage service reads the
    /// engine's kept keys to tell which plan subscriptions ended.
    run: PathBuf,
    temporary: PathBuf,
    directory: PathBuf,
    attempt: Arc<Mutex<Option<Attempt>>>,
    account: Arc<Mutex<Option<(Instant, bool)>>>,
    /// An explicit Accounts read can take longer than a client's request. Keep just that read
    /// until the next request takes its answer, not a provider catalogue on disk.
    provider_read: Arc<Mutex<Option<ProviderRead>>>,
    pattern: Arc<Regex>,
}

type ProviderRead = tokio::task::JoinHandle<(Instant, Result<Vec<Value>, Value>)>;

struct Attempt {
    id: String,
    owner: String,
    answer: Value,
    state: watch::Receiver<Progress>,
    _cancel: oneshot::Sender<()>,
}

#[derive(Clone)]
struct Progress {
    state: State,
    code: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Pending,
    Complete,
    Failed,
    Expired,
}

impl SignIn {
    pub fn register(&self, registry: &mut kuvo_server::Registry) {
        use crate::queue::routes::typed;
        use kuvo_protocol::routes::*;
        use kuvo_server::{Access, Refusal};

        let service = self.clone();
        registry.register::<get_api_integration_github_work_queue::Spec, _, _>(
            Access::Any,
            move |_| {
                let service = service.clone();
                async move { typed(service.located(service.integration().await)) }
            },
        );

        let service = self.clone();
        registry.register::<post_api_integration_github_work_queue_connect_oauth::Spec, _, _>(
            Access::Any,
            move |call| {
                let service = service.clone();
                async move {
                    let owner = asking(&call.request.caller, &call.request.headers)?;
                    let body: Value =
                        serde_json::from_slice(&call.request.body).unwrap_or_default();
                    if body["methodID"] != "device" {
                        return Err(Refusal::new(
                            StatusCode::BAD_REQUEST,
                            "GitHub sign-in didn’t answer. Try again.",
                        ));
                    }
                    let answer = service
                        .start(owner)
                        .await
                        .map_err(|error| wrap(error, "GitHub sign-in didn’t answer. Try again."))?;
                    typed(service.located(answer))
                }
            },
        );

        let service = self.clone();
        registry
            .register::<get_api_integration_github_work_queue_connect_oauth_attempt::Spec, _, _>(
                Access::Any,
                move |call| {
                    let service = service.clone();
                    async move {
                        let owner = asking(&call.request.caller, &call.request.headers)?;
                        let attempt = attempt_id(call.param("attempt"))?;
                        typed(service.located(service.status(&attempt, &owner).await))
                    }
                },
            );

        let service = self.clone();
        registry
            .register::<delete_api_integration_github_work_queue_connect_oauth_attempt::Spec, _, _>(
                Access::Any,
                move |call| {
                    let service = service.clone();
                    async move {
                        let owner = asking(&call.request.caller, &call.request.headers)?;
                        let attempt = attempt_id(call.param("attempt"))?;
                        service.cancel(&attempt, &owner).await;
                        typed(json!({"data":{}}))
                    }
                },
            );

        let service = self.clone();
        registry.register::<post_kuvo_accounts_provider_forget::Spec, _, _>(Access::Any, move |call| {
            let service = service.clone();
            async move {
                let provider = percent_encoding::percent_decode_str(call.param("provider").unwrap_or_default())
                    .decode_utf8().ok().filter(|id| !id.is_empty() && !id.contains('/'))
                    .ok_or_else(|| Refusal::json(StatusCode::NOT_FOUND, json!({})))?;
                let engine = service.engine.as_ref().ok_or_else(|| {
                    Refusal::new(StatusCode::SERVICE_UNAVAILABLE, "OpenCode isn't running.")
                })?;
                let forgotten = engine.forget_plan(&provider).await;
                // Even a partial refusal can remove credentials. Don't return an older discovery
                // of the plan from before Disconnect on the subsequent Accounts read.
                service.forget_provider_read().await;
                forgotten?;
                typed(json!({}))
            }
        });

        // COMPAT(2027-03-11): (since 2026-12-10) clients before settings.tabs still draw Accounts from this catalog.
        // Goes when no supported client reads Accounts from the catalog route.
        let service = self.clone();
        registry.register::<get_kuvo_accounts_catalog::Spec, _, _>(Access::Any, move |call| {
            let service = service.clone();
            async move { typed(service.catalog(&call.request, call.dispatcher()).await) }
        });

        let service = self.clone();
        registry.register::<get_kuvo_setup_ready::Spec, _, _>(Access::Any, move |call| {
            let service = service.clone();
            async move { typed(service.first_run(&call.request, call.dispatcher()).await?) }
        });

        // (For clients from before the catalog: one side's accounts, each with its facts.)
        let service = self.clone();
        registry.register::<get_kuvo_sign_in_accounts::Spec, _, _>(Access::Any, move |call| {
            let service = service.clone();
            async move {
                let agents = query(&call.request.path, "agents").as_deref() == Some("1");
                let computer = service.computer(&call.request.caller);
                let side = if agents {
                    agents_accounts(&call.request, call.dispatcher()).await
                } else {
                    service.engine_accounts().await
                };
                let accounts = side.map_err(|why| Refusal::json(StatusCode::SERVICE_UNAVAILABLE, why))?;
                let ended = if agents { Default::default() } else { service.ended_sign_ins().await? };
                let ended_subscriptions = if agents { Default::default() } else { service.ended_subscriptions().await };
                let facts: Vec<Value> = super::account_facts::describe(&accounts, agents, &ended, &computer, &ended_subscriptions)
                    .into_iter()
                    .map(|(_, facts)| facts)
                    .collect();
                typed(json!({ "accounts": facts }))
            }
        });

        let service = self.clone();
        registry.register::<get_kuvo_sign_in_methods::Spec, _, _>(Access::Any, move |call| {
            let service = service.clone();
            async move {
                // (OpenCode's own row: its accounts are its providers, one chosen first.)
                let agents = query(&call.request.path, "agents").as_deref() == Some("1");
                if agents && provider(&call.request.path).as_deref() == Some(super::account_facts::PROVIDERS_AGENT_ID) {
                    return typed(service.provider_choices(&call.request).await?);
                }
                // (One of OpenCode's providers, on its server, or a coding agent's.)
                if let Some(integration) = provider(&call.request.path) {
                    let side = service.side(&call.request, call.dispatcher())?;
                    return typed(super::providers::methods(&side, &integration).await?);
                }
                require_integration(&call.request.path)?;
                if service.integration().await.is_null() {
                    return Err(Refusal::new(StatusCode::NOT_FOUND, "Install GitHub CLI on this computer to sign in for Work Queue."));
                }
                typed(json!({"methods":[{"type":"oauth","id":"device","label":"Sign in with GitHub"}],"environment":[],"hint":"Sign in with GitHub"}))
            }
        });

        let service = self.clone();
        registry.register::<post_kuvo_sign_in_start::Spec, _, _>(Access::Any, move |call| {
            let service = service.clone();
            async move {
                let body: Value = serde_json::from_slice(&call.request.body).unwrap_or_default();
                if let Some(integration) = provider(&call.request.path) {
                    let side = service.side(&call.request, call.dispatcher())?;
                    let asker = service.asker(&call.request);
                    let started = super::providers::start(&side, &integration, &body, &asker, &service.returns).await?;
                    if !side.agents() {
                        service.forget_provider_read().await;
                    }
                    return typed(started);
                }
                require_integration(&call.request.path)?;
                let owner = asking(&call.request.caller, &call.request.headers)?;
                if body["methodID"] != "device" {
                    return Err(Refusal::new(
                        StatusCode::BAD_REQUEST,
                        "The sign-in couldn’t be started. Try again.",
                    ));
                }
                typed(
                    service.start(owner).await.map_err(|error| {
                        wrap(error, "The sign-in couldn’t be started. Try again.")
                    })?,
                )
            }
        });

        let service = self.clone();
        registry.register::<get_kuvo_sign_in_status::Spec, _, _>(Access::Any, move |call| {
            let service = service.clone();
            async move {
                let wait = query(&call.request.path, "wait")
                    .and_then(|seconds| seconds.parse::<u64>().ok())
                    .unwrap_or(0)
                    .min(25);
                if let Some(integration) = provider(&call.request.path) {
                    let attempt = query(&call.request.path, "attempt")
                        .filter(|attempt| !attempt.trim().is_empty())
                        .ok_or_else(|| Refusal::new(StatusCode::BAD_REQUEST, "Say which sign-in (integration, attempt)."))?;
                    let side = service.side(&call.request, call.dispatcher())?;
                    let asker = service.asker(&call.request);
                    let wait = Duration::from_secs(wait);
                    let said = super::providers::status(&side, &integration, attempt.trim(), wait, &asker, &service.returns, &call.cancel);
                    let progress = said.await?;
                    if !side.agents() && progress["status"] == "complete" {
                        service.forget_provider_read().await;
                    }
                    return typed(progress);
                }
                require_integration(&call.request.path)?;
                let owner = asking(&call.request.caller, &call.request.headers)?;
                let attempt = attempt_id(query(&call.request.path, "attempt").as_deref())?;
                let mut progress = service.status(&attempt, &owner).await;
                let first = progress.clone();
                let expires = Instant::now() + Duration::from_secs(wait);
                while progress["status"] == "pending"
                    && progress == first
                    && Instant::now() < expires
                {
                    tokio::select! {
                        _ = call.cancel.cancelled() => break,
                        _ = tokio::time::sleep(Duration::from_secs(1)) => ()
                    }
                    progress = service.status(&attempt, &owner).await;
                }
                if progress["status"] == "expired" {
                    progress["message"] = "The sign-in timed out. Try again.".into();
                }
                if let Some(message) = progress.get("message").cloned() {
                    progress["failure"] = message;
                }
                typed(progress)
            }
        });

        let service = self.clone();
        registry.register::<post_kuvo_sign_in_action::Spec, _, _>(Access::Any, move |call| {
            let service = service.clone();
            async move {
                let body: Value = serde_json::from_slice(&call.request.body).unwrap_or_default();
                // (One of OpenCode's providers, on its server, started for it; or a coding agent's.)
                if !body.is_object() {
                    return Err(Refusal::new(StatusCode::BAD_REQUEST, "Name the account and what to do."));
                }
                if let Some(provider) = provider(&call.request.path) {
                    let action = Action::parse(&body).ok_or_else(|| {
                        Refusal::new(StatusCode::BAD_REQUEST, "Name the sign-in action and what it needs.")
                    })?;
                    let side = service.side(&call.request, call.dispatcher())?;
                    let added_key = matches!(&action, Action::AddKey { .. });
                    let cancelled = match &action { Action::Cancel { attempt } => Some(attempt.clone()), _ => None };
                    let (method, path, body) = action.request(&provider);
                    // (A coding agent's may download its program first.)
                    let wait = Duration::from_secs(if side.agents() { 120 } else { 60 });
                    let answer = side.call(method, &path, body.as_ref(), wait).await.map_err(|why| {
                        // Never surface an upstream error that might echo the pasted key.
                        if !side.agents() && added_key {
                            let words = if why.status() == StatusCode::GATEWAY_TIMEOUT {
                                "OpenCode didn’t answer in time. Try again."
                            } else {
                                "OpenCode couldn’t add the key. Try again."
                            };
                            Refusal::new(why.status(), words)
                        } else {
                            why
                        }
                    })?;
                    if let Some(attempt) = cancelled
                        && let Some(owner) = owner(&call.request.caller, &call.request.headers)
                    {
                        service.returns.ended(&owner, &provider, &attempt, side.agents());
                    }
                    if !side.agents() {
                        if added_key && let Some(engine) = &service.engine {
                            engine.provider_credentials_changed().await;
                        }
                        service.forget_provider_read().await;
                    }
                    return typed(answer);
                }
                require_integration(&call.request.path)?;
                if body["action"] != "cancel" {
                    return Err(Refusal::new(
                        StatusCode::BAD_REQUEST,
                        "Name the sign-in action and what it needs.",
                    ));
                }
                let owner = asking(&call.request.caller, &call.request.headers)?;
                let attempt = attempt_id(body["attempt"].as_str())?;
                service.cancel(&attempt, &owner).await;
                typed(json!({"data":{}}))
            }
        });

        // A sign-in's page came back to this computer: the address a client elsewhere pasted.
        let service = self.clone();
        registry.register::<post_kuvo_sign_in_return::Spec, _, _>(Access::Any, move |call| {
            let service = service.clone();
            async move {
                let given: Value = serde_json::from_slice(&call.request.body).unwrap_or_default();
                let owner = owner(&call.request.caller, &call.request.headers);
                let agents = super::providers::Side::Agents { dispatcher: call.dispatcher(), asked: &call.request };
                let refused = || Refusal::new(StatusCode::BAD_REQUEST, "Paste the address from this sign-in, or start again.");
                let opencode = service.engine.as_ref().map(super::providers::Side::OpenCode);
                let opencode = opencode.as_ref().unwrap_or(&agents);
                if given["agents"] != true && service.engine.is_none() {
                    return Err(refused());
                }
                let answer = service.returns.take(&given, owner.as_deref(), opencode, &agents).await?;
                if given["agents"] != true {
                    service.forget_provider_read().await;
                }
                typed(answer)
            }
        });
    }

    /// `run`: the box's `run` folder, where sign-ins started elsewhere are kept until they return.
    pub fn new(temporary: PathBuf, directory: PathBuf, run: &std::path::Path) -> Self {
        Self {
            engine: None,
            limits: None,
            name: Arc::new(String::new),
            returns: Arc::new(super::returns::Returns::new(run)),
            run: run.to_owned(),
            temporary,
            directory,
            attempt: Arc::default(),
            account: Arc::default(),
            provider_read: Arc::default(),
            pattern: Arc::new(
                Regex::new(r"(?i)One-time code\s*:\s*([A-Z0-9]{4}-[A-Z0-9]{4})")
                    .expect("device code"),
            ),
        }
    }

    /// OpenCode's providers' sign-ins go through `engine` (OpenCode's server).
    pub fn with_engine(mut self, engine: kuvo_engine::Engine) -> Self {
        self.engine = Some(engine);
        self
    }

    pub fn with_limits(mut self, limits: kuvo_services::usage::limits::Service) -> Self {
        self.limits = Some(limits);
        self
    }

    async fn ended_subscriptions(&self) -> std::collections::BTreeSet<String> {
        match (&self.limits, self.run.parent()) {
            (Some(limits), Some(home)) => limits.ended_engine_subscriptions(home.to_owned()).await,
            _ => Default::default(),
        }
    }

    /// This computer named by `name`, as its sentences name it.
    pub fn with_name(mut self, name: impl Fn() -> String + Send + Sync + 'static) -> Self {
        self.name = Arc::new(name);
        self
    }

    /// This computer, as a sentence to `caller` names it: "this Mac" to the Mac's own app, else
    /// by its name.
    fn computer(&self, caller: &Caller) -> String {
        let mac = kuvo_os::mac_box::started_by_mac_app();
        if mac && local_work_queue_app(caller) {
            return "this Mac".into();
        }
        match (self.name)() {
            name if name.is_empty() => "this computer".into(),
            name => name,
        }
    }

    /// Every account Accounts lists here, each side read once: OpenCode's providers (with GitHub
    /// for Work Queue) and the coding agents'. A side that can't be read is left out, saying why.
    async fn catalog(&self, asked: &kuvo_server::DispatchRequest, dispatcher: kuvo_server::Dispatcher) -> Value {
        let agents_only = query(&asked.path, "agents").as_deref() == Some("1");
        // Help must not wake OpenCode just to answer a question about the app.
        let passive = query(&asked.path, "passive").as_deref() == Some("1");
        let (mut engine, agents, computer) = if passive {
            let (engine, agents) = tokio::join!(
                async {
                    if agents_only {
                        return Ok(Vec::new());
                    }
                    match &self.engine {
                        Some(engine) => engine.live_opencode_accounts().await.ok_or_else(|| json!({
                            "message": "OpenCode's sign-ins aren't currently known.",
                            "reason": "notRunning",
                        })),
                        None => Ok(Vec::new()),
                    }
                },
                agents_accounts(asked, dispatcher),
            );
            (engine, agents, self.computer(&asked.caller))
        } else {
            self.sides(asked, dispatcher, agents_only).await
        };
        let ended = if agents_only { Default::default() } else {
            match self.ended_sign_ins().await {
                Ok(ended) => ended,
                Err(why) => {
                    engine = Err(said(why.reply()).await.1);
                    Default::default()
                }
            }
        };
        let ended_subscriptions = if agents_only || passive { Default::default() } else { self.ended_subscriptions().await };
        let rows = |side: &Result<Vec<Value>, Value>, agents: bool| -> Vec<Value> {
            let listed = side.as_ref().map(Vec::as_slice).unwrap_or_default();
            super::account_facts::describe(listed, agents, &ended, &computer, &ended_subscriptions)
                .into_iter()
                .filter(|(account, facts)| facts["listed"] == true && account["name"].is_string())
                .map(|(account, mut facts)| {
                    let section = match (agents, facts["state"].as_str()) {
                        (true, _) if account["metadata"]["removed"] == true => super::account_facts::REMOVED_SECTION,
                        (true, _) => "codingAgents",
                        (false, Some("signedOut")) => "addProvider",
                        (false, _) => "providers",
                    };
                    facts["name"] = account["name"].clone();
                    facts["metadata"] = shown_metadata(&account["metadata"]);
                    facts["section"] = section.into();
                    facts
                })
                .collect()
        };
        let mut answer = if query(&asked.path, "layout").as_deref() == Some("rows") && !agents_only {
            let (agents, apart) = super::account_facts::rows(rows(&agents, true), engine.is_ok().then(|| rows(&engine, false)));
            json!({ "agents": agents, "engine": apart, "layout": "rows" })
        } else {
            json!({ "engine": rows(&engine, false), "agents": rows(&agents, true) })
        };
        if let Err(why) = engine {
            answer["engineDown"] = why;
        }
        if let Err(why) = agents {
            answer["agentsDown"] = why;
        }
        answer
    }

    /// Whether first run can go straight to choosing a project. Unknown lists never count as ready.
    async fn first_run(
        &self,
        asked: &kuvo_server::DispatchRequest,
        dispatcher: kuvo_server::Dispatcher,
    ) -> Result<Value, Refusal> {
        let models = async {
            Some(self.engine.as_ref()?.settings_offered_models().await)
        };
        let engine_accounts = async {
            self.engine.as_ref()?.live_opencode_accounts().await
        };
        let (models, engine, agents) = tokio::join!(
            models, engine_accounts, agents_accounts(asked, dispatcher)
        );
        let engine_models_known = models.as_ref().is_some_and(|models| models.engine == Some(true));
        // OpenCode is optional; absence must never hold up first run with another agent.
        // When installed, its own models and provider sign-ins may be read on demand.
        let engine_known = engine_models_known && engine.is_some() || self.engine.is_some();
        let agents_known = models.as_ref().is_some_and(|models| models.agents == Some(true))
            && agents.is_ok();
        let runs = models.as_ref().is_some_and(|models| {
            models.models.iter().any(|model| {
                model["retiring"] != true && model["hidden"] != true
                    && (model["side"] == "agents" || (engine_models_known && model["free"] != true))
            })
        });
        let ended = self.ended_sign_ins().await?;
        let name = self.computer(&asked.caller);
        let mut needs_you = super::account_facts::needing(
            agents.as_deref().unwrap_or_default(), true, &Default::default(), &name,
        );
        needs_you.extend(super::account_facts::needing(
            engine.as_deref().unwrap_or_default(), false, &ended, &name,
        ));
        let mut pending = Vec::new();
        if !engine_known {
            pending.push("engine");
        }
        if !agents_known || models.as_ref().is_some_and(|models| models.agents_listing) {
            pending.push("agents");
        }
        let mut answer = json!({
            "ready": engine_known && agents_known && runs && needs_you.is_empty(),
            "runs": runs, "needsYou": needs_you, "pending": pending,
        });
        // The welcome's coding agents, one row each, where their side could be read (#5629).
        if let Ok(listed) = &agents
            && let Some(welcome) = super::first_run_agents::of_accounts(listed, engine.as_deref(), &ended, &name)
        {
            answer["welcome"] = welcome;
        }
        Ok(answer)
    }

    async fn ended_sign_ins(&self) -> Result<serde_json::Map<String, Value>, Refusal> {
        match self.engine.as_ref() {
            Some(engine) => engine.ended_sign_ins().await,
            None => Ok(Default::default()),
        }
    }

    /// Both sides' accounts as listed, each read once, and this computer as named to `asked`.
    async fn sides(
        &self,
        asked: &kuvo_server::DispatchRequest,
        dispatcher: kuvo_server::Dispatcher,
        agents_only: bool,
    ) -> (Result<Vec<Value>, Value>, Result<Vec<Value>, Value>, String) {
        let computer = self.computer(&asked.caller);
        let (engine, agents) = tokio::join!(
            async {
                if agents_only { return Ok(Vec::new()); }
                if query(&asked.path, "deferVersions").as_deref() == Some("1") {
                    let service = self.clone();
                    let reading = tokio::spawn(async move { service.engine_accounts_with_wait(Duration::from_millis(1000)).await });
                    timeout(Duration::from_millis(1150), reading).await.ok().and_then(Result::ok).unwrap_or_else(|| Err(json!({"message":"OpenCode’s providers couldn’t be read in time. Try again.","reason":"timedOut"})))
                } else { self.engine_accounts().await }
            },
            async {
                if query(&asked.path, "deferVersions").as_deref() == Some("1") {
                    timeout(Duration::from_millis(1200), agents_accounts(asked, dispatcher)).await.unwrap_or_else(|_| Err(json!({"message":"Coding Agents couldn’t be read in time. Try again.","reason":"timedOut"})))
                } else { agents_accounts(asked, dispatcher).await }
            },
        );
        (engine, agents, computer)
    }

    /// Only Accounts asks for discovery. A read in flight is shared across requests. If it
    /// takes longer than an ordinary page read, say so and let it finish; the next request
    /// takes its answer. A completed answer left unread for over a minute is too old.
    async fn engine_accounts(&self) -> Result<Vec<Value>, Value> { self.engine_accounts_with_wait(Duration::from_secs(2)).await }

    async fn engine_accounts_with_wait(&self, wait: Duration) -> Result<Vec<Value>, Value> {
        let mut accounts = if let Some(engine) = &self.engine {
            let reading = || json!({
                "message": "Reading OpenCode’s providers. This may take a few seconds.",
                "reason": "providersReading",
            });
            let Ok(mut pending) = self.provider_read.try_lock() else {
                return Err(reading());
            };
            loop {
                let task = pending.get_or_insert_with(|| {
                    let engine = engine.clone();
                    tokio::spawn(async move {
                        let answer = match engine.opencode_accounts().await {
                            Ok(accounts) => Ok(accounts),
                            Err(refusal) => Err(said(refusal.reply()).await.1),
                        };
                        (Instant::now(), answer)
                    })
                });
                match timeout(wait, task).await {
                    Err(_) => return Err(reading()),
                    Ok(joined) => {
                        *pending = None;
                        let (at, answer) = joined.map_err(|_| json!({
                            "message": "The accounts couldn’t be read. Try again.",
                        }))?;
                        if at.elapsed() < Duration::from_secs(60) {
                            break answer?;
                        }
                    }
                }
            }
        } else {
            Vec::new()
        };
        let github = self.integration().await;
        if !github.is_null() {
            accounts.push(github);
        }
        Ok(accounts)
    }

    /// The ways in from OpenCode's row: none of its own, its providers to choose from
    /// (`choices`), each then signed in to by its own ways. While OpenCode still reads them, this
    /// waits for them (up to a minute) rather than say so.
    async fn provider_choices(&self, asked: &kuvo_server::DispatchRequest) -> Result<Value, Refusal> {
        let started = Instant::now();
        let listed = loop {
            match self.engine_accounts().await {
                Ok(listed) => break listed,
                Err(why) if why["reason"] == "providersReading" && started.elapsed() < Duration::from_secs(60) => {
                    tokio::time::sleep(Duration::from_millis(500)).await;
                }
                Err(why) => return Err(Refusal::json(StatusCode::SERVICE_UNAVAILABLE, why)),
            }
        };
        let ended = self.ended_sign_ins().await?;
        let described = super::account_facts::describe(&listed, false, &ended, &self.computer(&asked.caller), &Default::default());
        Ok(json!({ "methods": [], "environment": [], "hint": "", "choices": super::account_facts::choices(&described) }))
    }

    /// A sign-in has changed: the page that reads again must not take an older completed
    /// discovery. Let a task that was still starting OpenCode finish, but forget its answer.
    async fn forget_provider_read(&self) {
        self.provider_read.lock().await.take();
    }

    /// Where `asked`'s sign-in is: a coding agent's (`agents=1`), else on OpenCode's server.
    fn side<'a>(&'a self, asked: &'a kuvo_server::DispatchRequest, dispatcher: kuvo_server::Dispatcher) -> Result<super::providers::Side<'a>, Refusal> {
        if query(&asked.path, "agents").as_deref() == Some("1") {
            return Ok(super::providers::Side::Agents { dispatcher, asked });
        }
        self.engine
            .as_ref()
            .map(super::providers::Side::OpenCode)
            .ok_or_else(|| Refusal::new(StatusCode::SERVICE_UNAVAILABLE, "OpenCode isn't set up on this computer."))
    }

    /// Who asks: here or elsewhere, which client, and this computer as named to them.
    fn asker(&self, asked: &kuvo_server::DispatchRequest) -> super::providers::Asker {
        super::providers::Asker {
            local: local_work_queue_app(&asked.caller),
            owner: owner(&asked.caller, &asked.headers),
            computer: self.computer(&asked.caller),
        }
    }

    pub fn located(&self, data: Value) -> Value {
        json!({"location":{"directory":self.directory},"data":data})
    }

    pub async fn integration(&self) -> Value {
        let Ok(mut gh) = command::gh(&["auth", "status", "--hostname", "github.com"]) else {
            return Value::Null;
        };
        gh.current_dir(&self.temporary)
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let mut cache = self.account.lock().await;
        let now = Instant::now();
        let signed_in = if let Some((until, found)) = *cache
            && now < until
        {
            found
        } else {
            let connected = timeout(Duration::from_secs(5), gh.status())
                .await
                .ok()
                .and_then(Result::ok)
                .is_some_and(|result| result.success());
            *cache = Some((now + Duration::from_secs(30), connected));
            connected
        };
        json!({
            "id":INTEGRATION,"name":"GitHub for Work Queue","metadata":{"source":"work-queue"},
            "methods":[{"type":"oauth","id":"device","label":"Sign in with GitHub"}],
            "connections":if signed_in { json!([{"type":"external","method":"oauth","status":{"status":"connected","message":"Signed in to GitHub"}}]) } else { json!([]) },
        })
    }

    pub async fn start(&self, owner: String) -> Result<Value, Refusal> {
        let mut current = self.attempt.lock().await;
        if let Some(pending) = current
            .as_ref()
            .filter(|attempt| attempt.state.borrow().state == State::Pending)
        {
            if pending.owner != owner {
                return Err(Refusal::new(StatusCode::CONFLICT, BUSY));
            }
            return Ok(pending.answer.clone());
        }
        let mut gh = command::gh(&["auth","login","--hostname","github.com","--web"])
            .map_err(|_| unavailable("Install GitHub CLI on the computer that runs the Work Queue, then try again in Settings → Accounts."))?;
        for name in ["GH_TOKEN", "GITHUB_TOKEN"] {
            if std::env::var_os(name).is_some_and(|value| !value.is_empty()) {
                return Err(unavailable(
                    "The Work Queue uses a GitHub token set on this computer. Remove that setting before signing in here.",
                ));
            }
        }
        current.take();
        let temporary = self.temporary.clone();
        let folder = tokio::task::spawn_blocking(move || {
            kuvo_store::files::create_private_dirs(&temporary)?;
            tempfile::Builder::new()
                .prefix(&format!("kuvo-signin-{}-", std::process::id()))
                .tempdir_in(temporary)
        })
        .await
        .map_err(internal)?
        .map_err(internal)?;
        let no_browser = no_browser(folder.path()).map_err(internal)?;
        gh.env("BROWSER", &no_browser).stdin(Stdio::piped());
        let mut child = gh
            .spawn()
            .map_err(|_| unavailable("The sign-in program couldn’t start. Try again."))?;
        let input = child.stdin.take();
        let output = child.stdout.take().expect("GitHub output");
        let errors = child.stderr.take().expect("GitHub errors");
        let (progress, mut state) = watch::channel(Progress {
            state: State::Pending,
            code: None,
        });
        let (cancel, mut canceled) = oneshot::channel();
        let pattern = self.pattern.clone();
        let account = self.account.clone();
        tokio::spawn(async move {
            let _folder = folder;
            let _input = input;
            let (found, mut text) = tokio::sync::mpsc::channel(4);
            let a = tokio::spawn(read(output, found.clone()));
            let b = tokio::spawn(read(errors, found));
            let mut buffer = String::new();
            let end = Instant::now() + LIFETIME;
            let mut reading = true;
            loop {
                tokio::select! {
                    _ = &mut canceled => break,
                    _ = tokio::time::sleep_until(end) => {
                        progress.send_modify(|value| value.state = State::Expired);
                        break;
                    }
                    line = text.recv(), if reading => if let Some(line) = line {
                        if progress.borrow().code.is_none() {
                            buffer.push_str(&line);
                            if let Some(code) = pattern.captures(&buffer).and_then(|found| found.get(1)) {
                                progress.send_modify(|value| value.code = Some(code.as_str().into()));
                            }
                            if buffer.len() > 8192 {
                                buffer.clear();
                            }
                        }
                    } else { reading = false; },
                    result = child.wait() => {
                        let connected = result.is_ok_and(|status| status.success());
                        if connected { *account.lock().await = None; }
                        progress.send_modify(|value| value.state = if connected { State::Complete } else { State::Failed });
                        break;
                    }
                }
            }
            a.abort();
            b.abort();
        });
        let _ = timeout(
            Duration::from_secs(7),
            state.wait_for(|value| value.code.is_some() || value.state != State::Pending),
        )
        .await;
        let code = state.borrow().code.clone();
        let mut random = [0; 15];
        getrandom::fill(&mut random).map_err(internal)?;
        let nonce: String = random.iter().map(|byte| format!("{byte:02x}")).collect();
        let id = format!("att_{nonce}");
        let created = jiff::Timestamp::now().as_millisecond();
        let mut answer = json!({"attemptID":id,"url":if code.is_some() { PAGE } else { "" },"instructions":INSTRUCTIONS,
            "mode":"auto","time":{"created":created,"expires":created + 900_000}});
        if let Some(code) = code {
            answer["userCode"] = code.into();
        }
        *current = Some(Attempt {
            id,
            owner,
            answer: answer.clone(),
            state,
            _cancel: cancel,
        });
        Ok(answer)
    }

    pub async fn status(&self, id: &str, owner: &str) -> Value {
        let current = self.attempt.lock().await;
        let Some(attempt) = current
            .as_ref()
            .filter(|attempt| attempt.id == id && attempt.owner == owner)
        else {
            return json!({"status":"expired"});
        };
        let progress = attempt.state.borrow();
        match progress.state {
            State::Pending => progress.code.as_ref().map_or_else(
                || json!({"status":"pending"}),
                |code| json!({"status":"pending","userCode":code,"url":PAGE}),
            ),
            State::Complete => json!({"status":"complete"}),
            State::Failed => {
                json!({"status":"failed","message":"GitHub didn’t finish signing in. Start again for a new code."})
            }
            State::Expired => json!({"status":"expired"}),
        }
    }

    pub async fn cancel(&self, id: &str, owner: &str) {
        let mut current = self.attempt.lock().await;
        if current
            .as_ref()
            .is_some_and(|attempt| attempt.id == id && attempt.owner == owner)
        {
            current.take();
        }
    }
}

fn unavailable(message: &str) -> Refusal {
    Refusal::new(StatusCode::BAD_GATEWAY, message)
}

fn owner(caller: &Caller, headers: &HeaderMap) -> Option<String> {
    if let Some(pairing) = caller.pairing() {
        let key: String = pairing
            .key
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        return Some(format!("key:{key}"));
    }
    if let Some(client) = headers
        .get("x-kuvo-sign-in-client")
        .and_then(|value| value.to_str().ok())
        .filter(|id| {
            id.len() == 32
                && id
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        })
    {
        return Some(format!("client:{client}"));
    }
    local_work_queue_app(caller).then(|| "local".to_owned())
}

async fn read(mut pipe: impl AsyncRead + Unpin, lines: tokio::sync::mpsc::Sender<String>) {
    let mut buffer = [0u8; 4096];
    while let Ok(count) = pipe.read(&mut buffer).await {
        if count == 0
            || lines
                .send(String::from_utf8_lossy(&buffer[..count]).into())
                .await
                .is_err()
        {
            break;
        }
    }
}

pub(in crate::queue) fn prepare(temporary: &std::path::Path) -> std::io::Result<()> {
    use kuvo_os::process::ProcessIdentity;
    kuvo_store::files::create_private_dirs(temporary)?;
    for folder in kuvo_store::files::list_of(temporary) {
        let pid = folder
            .to_str()
            .and_then(|name| name.strip_prefix("kuvo-signin-"))
            .and_then(|name| name.split_once('-'))
            .and_then(|(pid, _)| pid.parse::<u32>().ok());
        if let Some(pid) = pid.filter(|pid| *pid != 0 && *pid != std::process::id())
            && matches!(ProcessIdentity::read(pid), Ok(None))
        {
            let _ = std::fs::remove_dir_all(temporary.join(folder));
        }
    }
    Ok(())
}

fn no_browser(temporary: &std::path::Path) -> std::io::Result<PathBuf> {
    let name = if cfg!(windows) {
        "browser.cmd"
    } else {
        "browser"
    };
    let path = temporary.join(name);
    if cfg!(windows) {
        std::fs::write(&path, "@exit /b 0\r\n")?;
    } else {
        std::fs::write(&path, "#!/bin/sh\nexit 0\n")?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(path)
}
const BUSY: &str =
    "GitHub sign-in is already open on another device. Finish it there or wait for it to expire.";

fn wrap(error: Refusal, message: &str) -> Refusal {
    let status = error.reply().status;
    Refusal::new(
        status,
        if status == StatusCode::CONFLICT {
            BUSY
        } else {
            message
        },
    )
}

fn asking(caller: &Caller, headers: &HeaderMap) -> Result<String, Refusal> {
    owner(caller, headers).ok_or_else(|| {
        Refusal::new(
            StatusCode::BAD_REQUEST,
            "Start GitHub sign-in from Accounts.",
        )
    })
}

/// Only an account's display fields: its connections and metadata can carry more.
fn shown_metadata(metadata: &Value) -> Value {
    let mut shown = serde_json::Map::new();
    for key in ["accountLabel", "version"] {
        if let Some(text) = metadata[key].as_str() {
            shown.insert(key.into(), text.into());
        }
    }
    if metadata["settingsDeferred"] == true {
        for key in ["versionChecked", "unchecked"] {
            if let Some(value) = metadata[key].as_bool() { shown.insert(key.into(), value.into()); }
        }
    }
    let update = &metadata["programUpdate"];
    if let Some(state) = update["state"].as_str() {
        let mut kept = json!({ "state": state });
        for key in ["version", "message"] {
            if let Some(text) = update[key].as_str() {
                kept[key] = text.into();
            }
        }
        shown.insert("programUpdate".into(), kept);
    }
    Value::Object(shown)
}

/// What a reply said: its status and its JSON.
async fn said(reply: kuvo_server::Reply) -> (StatusCode, Value) {
    use http_body_util::BodyExt;
    let status = reply.status;
    let bytes = reply.body.collect().await.map(|body| body.to_bytes()).unwrap_or_default();
    (status, serde_json::from_slice::<Value>(&bytes).unwrap_or(Value::Null))
}

/// The coding agents' accounts, as Settings › Accounts lists them (`kuvo/agents/api/integration`).
async fn agents_accounts(asked: &kuvo_server::DispatchRequest, dispatcher: kuvo_server::Dispatcher) -> Result<Vec<Value>, Value> {
    let request = kuvo_server::DispatchRequest {
        method: http::Method::GET,
        path: if query(&asked.path, "passive").as_deref() == Some("1") {
            "kuvo/agents/api/integration?passive=1".into()
        } else if query(&asked.path, "deferVersions").as_deref() == Some("1") {
            "kuvo/agents/api/integration?deferVersions=1".into()
        } else {
            "kuvo/agents/api/integration".into()
        },
        headers: asked.headers.clone(),
        body: Default::default(),
        caller: asked.caller.clone(),
    };
    let (status, mut value) = said(dispatcher.dispatch(request, Default::default()).await).await;
    if !status.is_success() {
        let mut why = json!({ "message": value["message"].as_str().map_or_else(|| format!("It said no ({}).", status.as_u16()), str::to_owned) });
        for key in ["reason", "action"] {
            if !value[key].is_null() {
                why[key] = value[key].take();
            }
        }
        return Err(why);
    }
    match value.get_mut("data").map(Value::take).unwrap_or_default() {
        Value::Array(accounts) => Ok(accounts),
        _ => Err(json!({ "message": "The accounts couldn’t be read. Try again." })),
    }
}

fn query(url: &str, field: &str) -> Option<String> {
    let (_, input) = url.split_once('?')?;
    url::form_urlencoded::parse(input.as_bytes())
        .find_map(|(key, value)| (key == field).then(|| value.into_owned()))
}

/// One of OpenCode's providers named (not GitHub for Work Queue).
fn provider(path: &str) -> Option<String> {
    query(path, "integration").filter(|id| id != INTEGRATION && !id.is_empty())
}

/// What a sign-in action asks of one of OpenCode's providers or a coding agent's account.
enum Action {
    Cancel { attempt: String },
    Complete { attempt: String, code: String },
    AddKey { key: String, answer: Option<Value> },
    External { method: String, answer: Option<Value> },
}

impl Action {
    fn parse(body: &Value) -> Option<Self> {
        let text = |key: &str| body[key].as_str().filter(|text| !text.is_empty()).map(str::to_owned);
        let answer = body["answer"].is_object().then(|| body["answer"].clone());
        Some(match body["action"].as_str()? {
            "cancel" => Self::Cancel { attempt: text("attempt")? },
            "complete" => Self::Complete { attempt: text("attempt")?, code: body["code"].as_str()?.to_owned() },
            "addKey" => Self::AddKey { key: body["key"].as_str()?.to_owned(), answer },
            "external" => Self::External { method: text("methodID")?, answer },
            _ => return None,
        })
    }

    /// Its request to the account's own sign-in routes (OpenCode's, or the coding agents').
    fn request(self, provider: &str) -> (http::Method, String, Option<Value>) {
        let base = format!("api/integration/{}/connect", super::providers::segment(provider));
        let with = |mut body: Value, answer: Option<Value>| {
            if let Some(answer) = answer {
                body["answer"] = answer;
            }
            Some(body)
        };
        match self {
            Self::Cancel { attempt } => (http::Method::DELETE, format!("{base}/oauth/{}", super::providers::segment(&attempt)), None),
            Self::Complete { attempt, code } => (http::Method::POST, format!("{base}/oauth/{}/complete", super::providers::segment(&attempt)), Some(json!({"code": code}))),
            Self::AddKey { key, answer } => (http::Method::POST, format!("{base}/key"), with(json!({"key": key}), answer)),
            Self::External { method, answer } => (http::Method::POST, format!("{base}/external"), with(json!({"methodID": method}), answer)),
        }
    }
}


fn require_integration(path: &str) -> Result<(), Refusal> {
    match query(path, "integration").as_deref() {
        Some(INTEGRATION) => Ok(()),
        Some(_) => Err(Refusal::json(StatusCode::NOT_FOUND, json!({}))),
        None => Err(Refusal::new(
            StatusCode::BAD_REQUEST,
            "Say which account (integration).",
        )),
    }
}

fn attempt_id(id: Option<&str>) -> Result<String, Refusal> {
    id.filter(|id| {
        id.strip_prefix("att_").is_some_and(|value| {
            !value.is_empty() && value.bytes().all(|ch| ch.is_ascii_alphanumeric())
        })
    })
    .map(str::to_owned)
    .ok_or_else(|| {
        Refusal::new(
            StatusCode::BAD_REQUEST,
            "Say which sign-in (integration, attempt).",
        )
    })
}
