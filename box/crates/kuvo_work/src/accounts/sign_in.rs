//! Signing in to every account Accounts lists: OpenCode's providers, the coding agents' accounts
//! and GitHub for Work Queue (whose own device-code sign-in is the Work Queue's), with the
//! catalog of them and whether first run is ready.

use super::{account_facts, provider_reads::{Known, ProviderReads}, providers, returns};
use crate::queue::{GitHubSignIn, local_work_queue_app};
use http::{HeaderMap, StatusCode};
use kuvo_agents::accounts::{AgentKind, Provider};
use kuvo_agents::sign_in::keys::Keys;
use kuvo_engine::PlanAttempt;
use kuvo_server::{Caller, Refusal};
use kuvo_services::first_jobs::{Agent, FirstJobs};
use kuvo_services::settings::CheckAccounts;
use serde_json::{Value, json};
use std::{path::PathBuf, sync::Arc, time::Duration};
use tokio::time::{Instant, timeout};

const INTEGRATION: &str = account_facts::WORK_QUEUE;

#[derive(Clone)]
pub struct SignIn {
    /// Where OpenCode's providers' sign-ins go (its server).
    engine: Option<kuvo_engine::Engine>,
    limits: Option<kuvo_services::usage::limits::Service>,
    /// This computer's name, as the other computers know it (none: not named yet).
    name: Arc<dyn Fn() -> String + Send + Sync>,
    returns: Arc<returns::Returns>,
    /// The box's `run` folder; its parent is the box's home, where the usage service reads the
    /// engine's kept keys to tell which plan subscriptions ended.
    run: PathBuf,
    /// GitHub for Work Queue, listed and signed in to here among the rest.
    github: GitHubSignIn,
    /// An explicit Accounts read can take longer than a client's request: shared by every request,
    /// with the list last confirmed, in memory only, never a provider catalogue on disk.
    provider_reads: ProviderReads,
    /// The sign-ins under way here, for what Chief's first message waits for.
    signing_in: super::SigningIn,
    /// What to do first in the projects here, for the agents these accounts are.
    first_jobs: Option<FirstJobs>,
    /// The keys being added to OpenCode's providers.
    adding_keys: Keys,
    bots: Option<crate::bots::Bots>,
    agents: Option<kuvo_agents::resident::ResidentAgents>,
}

impl SignIn {
    pub fn register(&self, registry: &mut kuvo_server::Registry) {
        use crate::queue::typed;
        use kuvo_protocol::routes::*;
        use kuvo_server::{Access, Refusal};

        let service = self.clone();
        registry.register::<post_kuvo_accounts_provider_forget::Spec, _, _>(Access::Any, move |call| {
            let service = service.clone();
            async move {
                let provider = percent_encoding::percent_decode_str(call.param("provider").unwrap_or_default())
                    .decode_utf8().ok().filter(|id| !id.is_empty() && !id.contains('/'))
                    .ok_or_else(|| Refusal::new(StatusCode::NOT_FOUND, "OpenCode couldn’t identify this provider. Refresh Accounts and try again."))?;
                let engine = service.engine.as_ref().ok_or_else(|| {
                    Refusal::new(StatusCode::SERVICE_UNAVAILABLE, "OpenCode isn't running.")
                })?;
                let forgotten = engine.forget_plan(&provider).await.inspect_err(|error| {
                    eprintln!("OpenCode disconnect failed (HTTP {}).", error.status().as_u16());
                });
                // Even a partial refusal can remove credentials. Don't return an older discovery
                // of the plan from before Disconnect on the subsequent Accounts read.
                match &forgotten {
                    Ok(()) => service.provider_reads.signed_out(&provider),
                    Err(_) => service.provider_reads.changed(Some(&provider)),
                }
                forgotten?;
                typed(json!({}))
            }
        });

        // COMPAT(2027-03-11): (since 2026-12-10) clients before settings.tabs still draw Accounts from this catalog.
        // Goes when no supported client reads Accounts from the catalog route.
        let service = self.clone();
        registry.register::<get_kuvo_accounts_catalog::Spec, _, _>(Access::Any, move |call| {
            let service = service.clone();
            async move {
                let asking = if let Some(check) = call.extension::<CheckAccounts>() {
                    Asking::Change(check.account.as_deref())
                } else if query(&call.request.path, "passive").as_deref() == Some("1") {
                    Asking::Help
                } else if query(&call.request.path, "ahead").as_deref() == Some("1")
                    && query(&call.request.path, "used").as_deref() == Some("1")
                {
                    Asking::Plans
                } else {
                    Asking::Accounts
                };
                typed(service.catalog_as(&call.request, call.dispatcher(), asking).await)
            }
        });

        if let Some(jobs) = self.first_jobs.clone() {
            let service = self.clone();
            registry.register::<get_kuvo_first_jobs::Spec, _, _>(Access::Any, move |call| {
                let (service, jobs) = (service.clone(), jobs.clone());
                async move {
                    let agents = service.job_takers(&call.request, call.dispatcher());
                    typed(jobs.answer(agents, &service.computer(&call.request.caller)).await)
                }
            });
        }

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
                let facts: Vec<Value> = account_facts::describe_on(&service.run, &accounts, agents, &ended, &computer, &ended_subscriptions)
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
                if agents && provider(&call.request.path).as_deref() == Some(account_facts::PROVIDERS_AGENT_ID) {
                    return typed(service.provider_choices(&call.request).await?);
                }
                // (One of OpenCode's providers, on its server, or a coding agent's.)
                if let Some(integration) = provider(&call.request.path) {
                    let side = service.side(&call.request, call.dispatcher())?;
                    return typed(providers::methods(&side, &integration).await?);
                }
                require_integration(&call.request.path)?;
                typed(service.github.methods().await?)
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
                    let began = kuvo_store::now_ms_u64();
                    let target = service.target(&body, &integration, began).await?;
                    let started = providers::start(&side, &integration, &body, &asker, &service.returns).await?;
                    if let Some(attempt) = started.get("attemptID").and_then(Value::as_str) {
                        service.signing_in.started(&integration, attempt, kuvo_store::now_ms_u64());
                        service.hold(&integration, attempt, side.agents(), target, began).await;
                    }
                    if !side.agents() {
                        service.provider_reads.changed(Some(&integration));
                    }
                    return typed(started);
                }
                require_integration(&call.request.path)?;
                typed(service.github.start_for(&call.request.caller, &call.request.headers, &body).await?)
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
                    let said = providers::status(&side, &integration, attempt.trim(), wait, &asker, &service.returns, &call.cancel);
                    let progress = said.await.inspect_err(|refusal| {
                        // (One its agent no longer knows is over.)
                        if refusal.status() == StatusCode::NOT_FOUND {
                            service.signing_in.ended(&integration, attempt.trim());
                        }
                    })?;
                    if progress["status"] != "pending" {
                        service.signing_in.ended(&integration, attempt.trim());
                    }
                    if !side.agents() && progress["status"] == "complete" {
                        service.signed_in(&integration);
                    }
                    return typed(progress);
                }
                require_integration(&call.request.path)?;
                let attempt = query(&call.request.path, "attempt");
                let wait = Duration::from_secs(wait);
                let progress = service.github.status_for(&call.request.caller, &call.request.headers, attempt.as_deref(), wait, &call.cancel);
                typed(progress.await?)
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
                    let mut action = Action::parse(&body).ok_or_else(|| {
                        Refusal::new(StatusCode::BAD_REQUEST, "Name the sign-in action and what it needs.")
                    })?;
                    let side = service.side(&call.request, call.dispatcher())?;
                    let began = kuvo_store::now_ms_u64();
                    let added_key = matches!(&action, Action::AddKey { .. });
                    let target = if added_key { service.target(&body, &provider, began).await? } else { None };
                    let cancelled = match &action { Action::Cancel { attempt } => Some(attempt.clone()), _ => None };
                    // (OpenCode knows no key's name: its providers' are given up here.)
                    let adding = match &mut action {
                        Action::AddKey { attempt, .. } if !side.agents() => Some(service.adding_keys.begin(&provider, attempt.take())),
                        Action::Cancel { attempt } if !side.agents() && Keys::named(attempt) => {
                            service.adding_keys.cancel(&provider, attempt);
                            return typed(json!({}));
                        }
                        _ => None,
                    };
                    let stop = adding.as_ref().map(|adding| adding.stop().clone()).unwrap_or_default();
                    let (method, path, body) = action.request(&provider);
                    // (An agent's key may wait for what the agent needs, which ends by itself.)
                    let wait = Duration::from_secs(if side.agents() && added_key { 30 * 60 } else { 60 });
                    let answer = side.call_until(method, &path, body.as_ref(), wait, &stop).await.map_err(|why| {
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
                    if let Some(attempt) = &cancelled {
                        service.signing_in.ended(&provider, attempt);
                    }
                    if let Some(attempt) = cancelled
                        && let Some(owner) = owner(&call.request.caller, &call.request.headers)
                    {
                        service.returns.ended(&owner, &provider, &attempt, side.agents());
                    }
                    if !side.agents() {
                        if added_key {
                            kuvo_store::plan_refusal::set(&service.run, &provider, false);
                        }
                        if added_key && let Some(engine) = &service.engine {
                            engine.provider_credentials_changed().await;
                        }
                        service.provider_reads.changed(Some(&provider));
                    }
                    if added_key {
                        service.completed(&provider, target, began).await;
                    }
                    return typed(answer);
                }
                require_integration(&call.request.path)?;
                typed(service.github.action_for(&call.request.caller, &call.request.headers, &body).await?)
            }
        });

        // A sign-in's page came back to this computer: the address a client elsewhere pasted.
        let service = self.clone();
        registry.register::<post_kuvo_sign_in_return::Spec, _, _>(Access::Any, move |call| {
            let service = service.clone();
            async move {
                let given: Value = serde_json::from_slice(&call.request.body).unwrap_or_default();
                let owner = owner(&call.request.caller, &call.request.headers);
                let agents = providers::Side::Agents { dispatcher: call.dispatcher(), asked: &call.request };
                let refused = || Refusal::new(StatusCode::BAD_REQUEST, "Paste the address from this sign-in, or start again.");
                let opencode = service.engine.as_ref().map(providers::Side::OpenCode);
                let opencode = opencode.as_ref().unwrap_or(&agents);
                if given["agents"] != true && service.engine.is_none() {
                    return Err(refused());
                }
                let answer = service.returns.take(&given, owner.as_deref(), opencode, &agents).await?;
                if given["agents"] != true {
                    service.provider_reads.changed(None);
                }
                typed(answer)
            }
        });
    }

    /// `run`: the box's `run` folder, where sign-ins started elsewhere are kept until they return.
    /// `work_queue` signs in to GitHub for Work Queue.
    pub fn new(run: &std::path::Path, work_queue: &crate::queue::Runtime) -> Self {
        let github = work_queue.github_sign_in.clone();
        Self {
            engine: None,
            limits: None,
            name: Arc::new(String::new),
            returns: Arc::new(returns::Returns::new(run)),
            run: run.to_owned(),
            github,
            provider_reads: ProviderReads::default(),
            signing_in: super::SigningIn::default(),
            first_jobs: None,
            adding_keys: Keys::default(),
            bots: None,
            agents: None,
        }
    }

    /// The sign-ins under way are kept in `signing_in` (shared with the bots).
    pub fn with_signing_in(mut self, signing_in: super::SigningIn) -> Self {
        self.signing_in = signing_in;
        self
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

    pub fn with_first_jobs(mut self, jobs: FirstJobs) -> Self {
        self.first_jobs = Some(jobs);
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

    /// Use the Settings heading for the local app and the computer's name elsewhere.
    fn computer(&self, caller: &Caller) -> String {
        if local_work_queue_app(caller) {
            return if kuvo_os::platform::ON_MAC || kuvo_os::platform::ON_WINDOWS {
                format!("This {}", kuvo_os::platform::KIND_NAME)
            } else {
                "This Computer".into()
            };
        }
        match (self.name)() {
            name if name.is_empty() => "this computer".into(),
            name => name,
        }
    }

    /// This computer's accounts as your others are told them, without starting a program for it that
    /// isn't needed: OpenCode's providers and the agents' versions as they're known. None where the
    /// coding agents couldn't be read.
    pub async fn told(&self, dispatcher: kuvo_server::Dispatcher) -> Option<kuvo_peers::lists::accounts::Accounts> {
        let asked = kuvo_server::DispatchRequest {
            method: http::Method::GET,
            path: "kuvo/accounts/catalog?layout=rows&deferVersions=1&versions=known".into(),
            headers: Default::default(),
            body: Default::default(),
            caller: Caller::Local(kuvo_server::Transport::Http { origin: kuvo_server::LocalOrigin::Direct, internal: true }),
        };
        let mut catalog = self.catalog_as(&asked, dispatcher, Asking::Told).await;
        if catalog["agentsDown"].is_object() {
            return None;
        }
        let mut rows = |side: &str| match catalog[side].take() {
            Value::Array(rows) => rows.into_iter().map(told_row).collect(),
            _ => Vec::new(),
        };
        Some(kuvo_peers::lists::accounts::Accounts {
            rows: rows("agents"),
            apart: rows("engine"),
            unread: catalog["engineDown"]["message"].as_str().map(str::to_owned),
        })
    }

    /// What else changes what `told` says, beside the agents' own events and OpenCode's files:
    /// GitHub for Work Queue signed in or out, here or in a terminal.
    pub fn github_changes(&self) -> tokio::sync::watch::Receiver<u64> {
        self.github.changes()
    }

    pub fn github_file(&self) -> Option<PathBuf> {
        GitHubSignIn::accounts_file()
    }

    /// Every account Accounts lists here, each side read once: OpenCode's providers (with GitHub
    /// for Work Queue) and the coding agents'. A side that can't be read is left out, saying why.
    async fn catalog_as(&self, asked: &kuvo_server::DispatchRequest, dispatcher: kuvo_server::Dispatcher, asking: Asking<'_>) -> Value {
        let agents_only = query(&asked.path, "agents").as_deref() == Some("1");
        let passive = matches!(asking, Asking::Help | Asking::Told);
        let (mut engine, known, agents, computer) = if passive {
            let (engine, agents) = tokio::join!(
                async {
                    if agents_only {
                        return Ok(Vec::new());
                    }
                    let Some(engine) = &self.engine else { return Ok(Vec::new()) };
                    if asking == Asking::Told {
                        let mut accounts = engine.opencode_accounts_sure().await.ok_or_else(|| json!({
                            "message": "OpenCode hasn’t answered there yet.",
                            "reason": "notRunning",
                        }))?;
                        let github = self.github.told();
                        if !github.is_null() {
                            accounts.push(github);
                        }
                        return Ok(accounts);
                    }
                    engine.live_opencode_accounts().await.ok_or_else(|| json!({
                        "message": "OpenCode's sign-ins aren't currently known.",
                        "reason": "notRunning",
                    }))
                },
                agents_accounts(asked, dispatcher),
            );
            (engine, None, agents, self.computer(&asked.caller))
        } else {
            self.sides(asked, dispatcher, agents_only, asking).await
        };
        // (Nobody's listed where OpenCode isn't installed: who will be, once it is.)
        if query(&asked.path, "ahead").as_deref() == Some("1")
            && !agents_only
            && let Ok(listed) = &mut engine
            && listed.iter().all(|account| account["id"] == account_facts::WORK_QUEUE)
        {
            listed.splice(..0, super::ahead::providers());
        }
        // Those last confirmed, while they're read again: shown as that, with nothing to do to them.
        let mut reading = None;
        let refreshing = known.is_some();
        let complete = known.as_ref().is_some_and(|known| known.complete);
        if let Some(known) = known {
            reading = std::mem::replace(&mut engine, Ok(known.accounts)).err();
        }
        // Legacy entries are for disconnecting in Accounts. A new computer can
        // offer plans before OpenCode has even chosen its data folder.
        let older_error = if !agents_only && !passive && asking != Asking::Plans
            && let (Some(service), Ok(plans)) = (&self.engine, &mut engine)
            && let Err(error) = service.include_older_sign_ins(plans).await
        {
            Some(said(error.reply()).await.1)
        } else {
            None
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
            account_facts::describe_on(&self.run, listed, agents, &ended, &computer, &ended_subscriptions)
                .into_iter()
                .filter(|(account, facts)| facts["listed"] == true && account["name"].is_string())
                .map(|(account, mut facts)| {
                    let section = match (agents, facts["state"].as_str()) {
                        (true, _) if account["metadata"]["removed"] == true => account_facts::REMOVED_SECTION,
                        (true, _) => "codingAgents",
                        (false, Some("signedOut")) => "addProvider",
                        (false, _) => "providers",
                    };
                    facts["name"] = account["name"].clone();
                    facts["metadata"] = kuvo_protocol::settings_pages::accounts::shown_metadata(&account["metadata"]);
                    facts["section"] = section.into();
                    facts
                })
                .collect()
        };
        let mut providers = engine.is_ok().then(|| rows(&engine, false));
        if refreshing && let Some(listed) = &mut providers {
            if account_facts::being_read_again(listed) {
                if complete && let Some(reading) = &mut reading {
                    reading["reason"] = "providersRefreshing".into();
                }
            } else {
                providers = None;
            }
        }
        let mut answer = if query(&asked.path, "layout").as_deref() == Some("rows") && !agents_only {
            let (agents, apart) = account_facts::rows(rows(&agents, true), providers);
            json!({ "agents": agents, "engine": apart, "layout": "rows" })
        } else {
            json!({ "engine": providers.unwrap_or_default(), "agents": rows(&agents, true) })
        };
        if let Some(why) = engine.err().or(older_error).or(reading) {
            answer["engineDown"] = why;
        }
        if let Err(why) = agents {
            answer["agentsDown"] = why;
        }
        if query(&asked.path, "used").as_deref() == Some("1") && answer["agentsDown"].is_null()
            && let Some(mut plans) = self.bots.as_ref().and_then(crate::bots::Bots::other_accounts)
        {
            plans.retain(|plan| !["agents", "engine"].into_iter().any(|side| {
                answer[side].as_array().into_iter().flatten().any(|row| row["id"] == plan["id"]
                    && matches!(row["state"].as_str(), Some("signedIn" | "unchecked")))
            }));
            answer["usedElsewhere"] = plans.into();
        }
        answer
    }

    /// The coding agents a first job can go to now. OpenCode is never started to say whether it can,
    /// and nobody can where the accounts take longer than the jobs do.
    async fn job_takers(&self, asked: &kuvo_server::DispatchRequest, dispatcher: kuvo_server::Dispatcher) -> Vec<Agent> {
        // (Their versions aren't waited for either.)
        let asked = kuvo_server::DispatchRequest { path: "kuvo/first-jobs?versions=known".into(), ..asked.clone() };
        let computer = self.computer(&asked.caller);
        let described = |listed: &[Value], agents: bool, ended: &serde_json::Map<String, Value>| {
            account_facts::describe_on(&self.run, listed, agents, ended, &computer, &Default::default())
        };
        let opencode = async {
            let (providers, ended) = (self.engine.as_ref()?.opencode_accounts_known().await, self.ended_sign_ins().await.ok()?);
            Some(account_facts::engine_ready(&described(&providers, false, &ended)))
        };
        let (agents, opencode) = tokio::join!(
            timeout(Duration::from_millis(1500), agents_accounts(&asked, dispatcher)),
            timeout(Duration::from_millis(1000), opencode),
        );
        let Ok(Ok(agents)) = agents else { return Vec::new() };
        let signing_in = self.signing_in.last(kuvo_store::now_ms_u64()).map(|(account, _)| account);
        job_takers(&described(&agents, true, &Default::default()), opencode == Ok(Some(true)), signing_in.as_deref())
    }

    async fn ended_sign_ins(&self) -> Result<serde_json::Map<String, Value>, Refusal> {
        match self.engine.as_ref() {
            Some(engine) => engine.ended_sign_ins().await,
            None => Ok(Default::default()),
        }
    }

    /// Both sides' accounts as listed, each read once, and this computer as named to `asked`. For
    /// a whole tab (`deferVersions`), OpenCode's still being read come with those last confirmed.
    async fn sides(
        &self,
        asked: &kuvo_server::DispatchRequest,
        dispatcher: kuvo_server::Dispatcher,
        agents_only: bool,
        asking: Asking<'_>,
    ) -> (Result<Vec<Value>, Value>, Option<Known>, Result<Vec<Value>, Value>, String) {
        let computer = self.computer(&asked.caller);
        let ((engine, known), agents) = tokio::join!(
            async {
                if agents_only { return (Ok(Vec::new()), None); }
                // A signed-out computer can offer the last known providers, or the
                // shipped list if OpenCode has never run. Choosing one starts it.
                if asking == Asking::Plans && let Some(engine) = &self.engine
                    && !engine.opencode_running().await
                    && engine.checked_provider_sign_in().await == Some(false)
                {
                    let mut accounts = engine.opencode_accounts_known().await;
                    let github = self.github.told();
                    if !github.is_null() {
                        accounts.push(github);
                    }
                    return (Ok(accounts), None);
                }
                if let Asking::Change(target) = asking {
                    // Join the same discovery as the page, without substituting its read-only rows.
                    let mut accounts = self.engine_accounts_with_wait(CheckAccounts::WAIT).await;
                    if let (Some(id), Some(engine), Ok(plans)) = (target, &self.engine, &mut accounts)
                        && id != INTEGRATION
                        && let Err(error) = engine.confirm_provider(id, plans).await
                    {
                        return (Err(said(error.reply()).await.1), None);
                    }
                    return (accounts, None);
                }
                if query(&asked.path, "deferVersions").as_deref() == Some("1") {
                    let service = self.clone();
                    // (Looked at meanwhile, for the rows last confirmed where OpenCode is slow.)
                    let github = self.github.clone();
                    let github = tokio::spawn(async move { github.integration().await });
                    let reading = tokio::spawn(async move { service.engine_accounts_with_wait(Duration::from_millis(1000)).await });
                    let engine = timeout(Duration::from_millis(1150), reading).await.ok().and_then(Result::ok).unwrap_or_else(|| Err(json!({"message":"OpenCode’s providers couldn’t be read in time. Try again.","reason":"timedOut"})));
                    let known = match &engine {
                        Err(why) if why["reason"] == "providersReading" || why["reason"] == "timedOut" => self.known_accounts(github).await,
                        _ => None,
                    };
                    (engine, known)
                } else { (self.engine_accounts().await, None) }
            },
            async {
                if asking == Asking::Plans {
                    let asked = kuvo_server::DispatchRequest { path: "kuvo/accounts/catalog?versions=known".into(), ..asked.clone() };
                    return agents_accounts(&asked, dispatcher).await;
                }
                if let Asking::Change(target) = asking {
                    let mut rows = agents_accounts(asked, dispatcher.clone()).await?;
                    // The list leaves a slow probe running. Join only a probe we need, without
                    // starting every other agent to check versions.
                    for row in &mut rows {
                        if row["metadata"]["unchecked"] != true || target.is_some_and(|id| row["id"] != id && row["metadata"]["agent"] != id) {
                            continue;
                        }
                        let Some(id) = row["id"].as_str() else { continue };
                        let request = kuvo_server::DispatchRequest {
                            path: format!("kuvo/agents/api/integration/{}", providers::segment(id)),
                            ..asked.clone()
                        };
                        let (status, mut reply) = said(dispatcher.dispatch(request, Default::default()).await).await;
                        if status.is_success() && reply["data"]["id"] == id && reply["data"]["metadata"]["unchecked"] == false {
                            *row = reply["data"].take();
                        }
                    }
                    return Ok(rows);
                }
                if query(&asked.path, "deferVersions").as_deref() == Some("1") {
                    timeout(Duration::from_millis(1200), agents_accounts(asked, dispatcher)).await.unwrap_or_else(|_| Err(json!({"message":"Coding Agents couldn’t be read in time. Try again.","reason":"timedOut"})))
                } else { agents_accounts(asked, dispatcher).await }
            },
        );
        (engine, known, agents, computer)
    }

    /// Only Accounts asks for discovery. A read in flight is shared across requests, each waiting
    /// for it. If it takes longer than an ordinary page read, say so and let it finish; the next
    /// request takes its answer. A completed answer left unread for over a minute is too old.
    async fn engine_accounts(&self) -> Result<Vec<Value>, Value> { self.engine_accounts_with_wait(Duration::from_secs(2)).await }

    async fn engine_accounts_with_wait(&self, wait: Duration) -> Result<Vec<Value>, Value> {
        let mut accounts = if let Some(engine) = &self.engine {
            let read = self.provider_reads.read(wait, || {
                let engine = engine.clone();
                async move {
                    match engine.opencode_accounts().await {
                        Ok(accounts) => Ok(accounts),
                        Err(refusal) if refusal.status() == StatusCode::GATEWAY_TIMEOUT => {
                            let mut why = said(refusal.reply()).await.1;
                            why["reason"] = "timedOut".into();
                            Err(why)
                        }
                        Err(refusal) => Err(said(refusal.reply()).await.1),
                    }
                }
            });
            read.await.unwrap_or_else(|| Err(json!({
                "message": "Reading OpenCode’s providers. This may take a few seconds.",
                "reason": "providersReading",
            })))?
        } else {
            Vec::new()
        };
        let github = self.github.integration().await;
        if !github.is_null() {
            accounts.push(github);
        }
        Ok(accounts)
    }

    /// The engine's accounts as last confirmed, while OpenCode's are read again, with GitHub for
    /// Work Queue as it is now (`github`); where that takes too long, the list isn't complete.
    async fn known_accounts(&self, github: tokio::task::JoinHandle<Value>) -> Option<Known> {
        let mut known = self.provider_reads.known()?;
        match timeout(Duration::from_millis(100), github).await {
            Ok(Ok(github)) if github.is_null() => {}
            Ok(Ok(github)) => known.accounts.push(github),
            _ => known.complete = false,
        }
        Some(known)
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
        let described = account_facts::describe(&listed, false, &ended, &self.computer(&asked.caller), &Default::default());
        Ok(json!({ "methods": [], "environment": [], "hint": "", "choices": account_facts::choices(&described) }))
    }

    pub fn for_conversations(mut self, bots: crate::bots::Bots, agents: Option<kuvo_agents::resident::ResidentAgents>) -> Self {
        self.bots = Some(bots);
        self.agents = agents;
        self
    }

    async fn target(&self, body: &Value, provider: &str, began: u64) -> Result<Option<PlanAttempt>, Refusal> {
        let Some(id) = body["for"].as_str() else { return Ok(None) };
        let missing = || Refusal::new(StatusCode::NOT_FOUND, "That conversation isn’t here.");
        let header = self.engine.as_ref().ok_or_else(missing)?.work_engine()
            .session_data(id).await.map_err(|_| missing())?;
        if header["model"]["providerID"] == provider { return Ok(None); }
        self.engine.as_ref().ok_or_else(missing)?
            .reserve_plan(id, provider, header["model"].clone(), began).await
            .map(Some)
            .map_err(|_| Refusal::new(StatusCode::CONFLICT, "That conversation changed. Try again."))
    }

    async fn completed(&self, provider: &str, target: Option<PlanAttempt>, began: u64) {
        if let Some(target) = target && let Err(error) = target.complete().await {
            eprintln!("Recording the sign-in for a conversation: {error}");
        }
        if let Some(engine) = &self.engine {
            engine.signed_in_again(provider, began).await;
        }
    }

    /// OpenCode stays up until this sign-in of its ends, followed by a client or not; one that
    /// completes counts as signed in even if no client is left to hear it.
    async fn hold(&self, integration: &str, attempt: &str, agents: bool, target: Option<PlanAttempt>, began: u64) {
        let Some(engine) = self.engine.clone() else { return };
        let native = if agents {
            let (Some(agents), Some(provider)) = (&self.agents, Provider::parse(integration)) else { return };
            Some(agents.follow_sign_in(&provider, attempt).await)
        } else { None };
        let (service, integration, attempt) = (self.clone(), integration.to_owned(), attempt.to_owned());
        tokio::spawn(async move {
            let complete = if let Some(result) = native {
                result.await
            } else {
                engine.hold_sign_in(&providers::attempt_route(&integration, &attempt)).await
            };
            if complete {
                if !agents { service.signed_in(&integration); }
                service.completed(&integration, target, began).await;
            }
            service.signing_in.ended(&integration, &attempt);
        });
    }

    /// One of OpenCode's providers was signed in to.
    fn signed_in(&self, integration: &str) {
        kuvo_store::plan_refusal::set(&self.run, integration, false);
        self.provider_reads.changed(Some(integration));
    }

    /// Where `asked`'s sign-in is: a coding agent's (`agents=1`), else on OpenCode's server.
    fn side<'a>(&'a self, asked: &'a kuvo_server::DispatchRequest, dispatcher: kuvo_server::Dispatcher) -> Result<providers::Side<'a>, Refusal> {
        if query(&asked.path, "agents").as_deref() == Some("1") {
            return Ok(providers::Side::Agents { dispatcher, asked });
        }
        self.engine
            .as_ref()
            .map(providers::Side::OpenCode)
            .ok_or_else(|| Refusal::new(StatusCode::SERVICE_UNAVAILABLE, "OpenCode isn't set up on this computer."))
    }

    /// Who asks: here or elsewhere, which client, and this computer as named to them.
    fn asker(&self, asked: &kuvo_server::DispatchRequest) -> providers::Asker {
        providers::Asker {
            local: local_work_queue_app(&asked.caller),
            owner: owner(&asked.caller, &asked.headers),
            computer: self.computer(&asked.caller),
        }
    }
}

/// Who started a sign-in: a paired device by its key, a client by the id it sends, or this
/// computer's own app.
pub(crate) fn owner(caller: &Caller, headers: &HeaderMap) -> Option<String> {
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

/// What a reply said: its status and its JSON.
pub(crate) async fn said(reply: kuvo_server::Reply) -> (StatusCode, Value) {
    use http_body_util::BodyExt;
    let status = reply.status;
    let bytes = reply.body.collect().await.map(|body| body.to_bytes()).unwrap_or_default();
    (status, serde_json::from_slice::<Value>(&bytes).unwrap_or(Value::Null))
}

/// Who asks for the accounts: what may be started to read them.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Asking<'a> {
    Accounts,
    /// Sign-in choices, including plans used on other computers. No version checks.
    Plans,
    /// A change, optionally to a single account named by another computer.
    Change(Option<&'a str>),
    /// Help, which reads only what's known.
    Help,
    /// Your other computers: the agents' sign-ins are read, and nothing is started for the rest.
    Told,
}

/// One of the accounts' rows as another computer is told it: what Accounts draws, nothing else.
fn told_row(row: Value) -> Value {
    const SHOWN: [&str; 10] = ["id", "name", "side", "service", "state", "line", "section", "added", "actions", "metadata"];
    let Value::Object(mut row) = row else { return Value::Null };
    // (What an installer printed is for whoever looks at that computer.)
    if let Some(install) = row.get_mut("metadata").and_then(|metadata| metadata.get_mut("programInstall")).and_then(Value::as_object_mut) {
        install.remove("details");
    }
    Value::Object(row.into_iter().filter(|(key, value)| SHOWN.contains(&key.as_str()) && !value.is_null()).collect())
}

/// The coding agents' accounts, as Settings › Accounts lists them (`kuvo/agents/api/integration`).
async fn agents_accounts(asked: &kuvo_server::DispatchRequest, dispatcher: kuvo_server::Dispatcher) -> Result<Vec<Value>, Value> {
    let request = kuvo_server::DispatchRequest {
        method: http::Method::GET,
        path: if query(&asked.path, "passive").as_deref() == Some("1") {
            "kuvo/agents/api/integration?passive=1".into()
        } else if query(&asked.path, "versions").as_deref() == Some("known") {
            "kuvo/agents/api/integration?deferVersions=1&versions=known".into()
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

/// The coding agents a first job can go to, by their accounts as described: those signed in (with an
/// account added beside their own too), and those being installed or signed in to now. `opencode`:
/// whether one of its providers is signed in; `signing_in`: the account whose sign-in is under way.
fn job_takers(described: &[(Value, Value)], opencode: bool, signing_in: Option<&str>) -> Vec<Agent> {
    let kind_of = |account: &str| Provider::parse(account).map(|provider| provider.kind);
    // (An account that's no agent's own is one of OpenCode's providers.)
    let signing_in = signing_in.map(|account| kind_of(account).unwrap_or(AgentKind::OpenCode));
    let is_in = |facts: &Value| facts["state"] == "signedIn";
    let own = described.iter().filter(|(account, facts)| facts["added"] != true && account["metadata"]["removed"] != true);
    own.filter_map(|(account, facts)| {
        let kind = kind_of(facts["id"].as_str()?)?;
        let added_in = || described.iter().any(|(_, each)| each["added"] == true && each["service"] == facts["service"] && is_in(each));
        // (Signed in to once, its program can be gone since.)
        let signed_in = account["metadata"]["installed"] != false && if kind == AgentKind::OpenCode { opencode } else { is_in(facts) || added_in() };
        let coming = account["metadata"]["programInstall"]["state"] == "installing" || signing_in == Some(kind);
        (signed_in || coming).then(|| Agent { kind, service: facts["service"].as_str().map(str::to_owned), signed_in })
    })
    .collect()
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
    AddKey { key: String, answer: Option<Value>, attempt: Option<String> },
    External { method: String, answer: Option<Value> },
}

impl Action {
    fn parse(body: &Value) -> Option<Self> {
        let text = |key: &str| body[key].as_str().filter(|text| !text.is_empty()).map(str::to_owned);
        let answer = body["answer"].is_object().then(|| body["answer"].clone());
        Some(match body["action"].as_str()? {
            "cancel" => Self::Cancel { attempt: text("attempt")? },
            "complete" => Self::Complete { attempt: text("attempt")?, code: body["code"].as_str()?.to_owned() },
            "addKey" => Self::AddKey { key: body["key"].as_str()?.to_owned(), answer, attempt: text("attempt") },
            "external" => Self::External { method: text("methodID")?, answer },
            _ => return None,
        })
    }

    /// Its request to the account's own sign-in routes (OpenCode's, or the coding agents').
    fn request(self, provider: &str) -> (http::Method, String, Option<Value>) {
        let base = format!("api/integration/{}/connect", providers::segment(provider));
        let with = |mut body: Value, answer: Option<Value>| {
            if let Some(answer) = answer {
                body["answer"] = answer;
            }
            Some(body)
        };
        match self {
            Self::Cancel { attempt } => (http::Method::DELETE, format!("{base}/oauth/{}", providers::segment(&attempt)), None),
            Self::Complete { attempt, code } => (http::Method::POST, format!("{base}/oauth/{}/complete", providers::segment(&attempt)), Some(json!({"code": code}))),
            Self::AddKey { key, answer, attempt } => {
                let mut body = json!({"key": key});
                if let Some(attempt) = attempt { body["attempt"] = attempt.into(); }
                (http::Method::POST, format!("{base}/key"), with(body, answer))
            }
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

#[cfg(test)]
mod tests {
    use super::*;

    /// By the agents' accounts as they're listed: who's signed in, whose program is being installed
    /// and whose sign-in is open. Never one that can't be asked, whatever it was signed in to.
    #[test]
    fn a_first_job_goes_to_agents_signed_in_or_on_their_way() {
        let account = |id: &str, signed_in: bool, metadata: Value| {
            let connections = if signed_in { json!([{ "type": "credential", "id": "c1", "label": "sam@example.com", "method": "oauth" }]) } else { json!([]) };
            json!({ "id": id, "name": id, "connections": connections, "metadata": metadata, "methods": [{ "type": "oauth", "id": "browser", "label": "Sign in" }] })
        };
        let listed = [
            account("claude-code", false, json!({ "agent": "claude", "installed": true })),
            account("claude-code@w0rk", true, json!({ "agent": "claude", "installed": true, "accountID": "w0rk" })),
            account("codex-cli", false, json!({ "agent": "codex", "installed": true })),
            account("cursor", true, json!({ "agent": "cursor", "installed": true, "removed": true })),
            account("antigravity", true, json!({ "agent": "antigravity", "installed": false, "programInstall": { "state": "failed" } })),
            account("opencode-agent", false, json!({ "agent": "opencode", "programOnly": true, "installed": true })),
        ];
        let takers = |listed: &[Value], opencode: bool, signing_in: Option<&str>| -> Vec<(AgentKind, bool)> {
            let described = account_facts::describe(listed, true, &Default::default(), "this Mac", &Default::default());
            let takers = job_takers(&described, opencode, signing_in);
            assert!(takers.iter().all(|agent| agent.service.as_deref() == Some(agent.kind.name())), "{takers:?}");
            takers.into_iter().map(|agent| (agent.kind, agent.signed_in)).collect()
        };
        use AgentKind::{Antigravity, Claude, Codex, OpenCode};
        // (Claude Code by the account added beside its own.)
        assert_eq!(takers(&listed, false, None), [(Claude, true)]);
        assert_eq!(takers(&listed, true, Some("codex-cli")), [(Claude, true), (Codex, false), (OpenCode, true)]);
        // A provider's sign-in is OpenCode's.
        assert_eq!(takers(&listed, false, Some("openrouter")), [(Claude, true), (OpenCode, false)]);
        let mut installing = listed.clone();
        installing[4]["metadata"]["programInstall"]["state"] = "installing".into();
        assert_eq!(takers(&installing, false, None), [(Claude, true), (Antigravity, false)]);
        assert_eq!(takers(&[], true, Some("codex-cli")), []);
    }
}
