//! Attach coding agents to the resident router and model picker.

use std::{
    collections::{BTreeMap, HashMap},
    io,
    sync::Arc,
};

use kuvo_agents::{
    account_rows::look,
    accounts::{AgentKind, Provider},
    acp::AcpFactory,
    claude::{ClaudeFactory, adopt_console_folder},
    codex::CodexFactory,
    cursor::CursorFactory,
    resident::ResidentAgents,
    roster::Factory,
    runtime::Runtime,
    sign_in::Request,
};
use kuvo_engine::{
    AgentCatalog, AgentModel, AgentModelSource, CatalogRead, ModelAccount, ModelSpeed,
};
use kuvo_protocol::routes::{
    delete_kuvo_agents_api_integration_provider_connect_oauth_attempt as cancel_oauth,
    delete_kuvo_agents_api_kuvo_accounts_provider as delete_account,
    get_kuvo_agents_api_integration_provider_connect_oauth_attempt as oauth_status,
    patch_kuvo_agents_api_kuvo_accounts_provider as patch_account,
    post_kuvo_agents_api_integration_provider_connect_key as add_key,
    post_kuvo_agents_api_integration_provider_connect_oauth as begin_oauth,
    post_kuvo_agents_api_integration_provider_connect_oauth_attempt_complete as complete_oauth,
    post_kuvo_agents_api_integration_provider_disconnect as disconnect,
    post_kuvo_agents_api_kuvo_accounts as post_account,
};
use kuvo_server::{Access, Refusal, Registry, RouteReply};
use serde_json::json;

pub(super) mod asks;
pub(super) mod background;
pub(super) mod rows;
pub(super) mod project_starts;
pub(super) mod suggestions;
pub(super) mod sessions;
pub(super) mod shells;
pub(super) mod tools;
pub(super) mod turns;

#[cfg(test)]
mod move_tests;
#[cfg(test)]
mod agents_own_tests;
#[cfg(test)]
mod bot_seen_tests;
#[cfg(test)]
mod cap_line_tests;
#[cfg(test)]
mod find_tests;
#[cfg(test)]
mod step_groups_tests;

/// What a resident making way leaves for the next about the coding agents'
/// turns that go on.
pub(super) fn handover_file(home: &std::path::Path) -> std::path::PathBuf {
    home.join("run/agents-handover.json")
}

/// Make way for the next resident: the turns that go on in held agents are
/// handed over with what they were asking and what was approved for them.
pub(super) async fn hand_over(
    home: &std::path::Path,
    runs: &kuvo_agents::session_runs::SessionRuns,
    runtime: &Runtime,
) {
    let result = async {
        let held = runtime.held_sessions().await?;
        let handover =
            tokio::time::timeout(std::time::Duration::from_secs(2), runs.hand_over(held))
                .await
                .map_err(io::Error::other)??;
        if handover.is_empty() {
            return Ok(());
        }
        handover.save(&handover_file(home))
    }
    .await;
    if let Err(error) = result {
        eprintln!("Kuvo could not hand the coding agents' turns over: {error}");
    }
}

/// The adapters, each given the resident's tools relay for its agents'
/// tools (the 4.2–4.5 adapters take it up).
pub(super) async fn factories(
    home: &std::path::Path,
    relay: &kuvo_agents::tool_relay::ToolRelay,
    feed: &kuvo_agents::feed::Feed,
    opencode: Option<kuvo_agents::opencode::Server>,
) -> HashMap<AgentKind, Arc<dyn Factory>> {
    #[cfg(feature = "agent-runtime-fixture")]
    if let Some(fixture) = fixture::for_home(home, relay.clone()) {
        let kind = std::env::var("KUVO_TEST_FIXTURE_PROVIDER").ok()
            .and_then(|id| Provider::parse(&id)).map_or(AgentKind::Codex, |p| p.kind);
        return HashMap::from([(kind, fixture)]);
    }

    let Ok(home) = kuvo_store::home::Home::new(home.to_owned()) else {
        return HashMap::new();
    };
    if let Err(error) = adopt_console_folder(&home).await {
        eprintln!("Kuvo could not register the previous Claude Code account: {error}");
    }
    kuvo_agents::acp::retire_earlier_antigravity(&home).await;
    kuvo_agents::acp::stop_grok_holders(&home).await;
    let Ok(binary) = std::env::current_exe() else {
        return HashMap::new();
    };
    let codex: Arc<dyn Factory> = Arc::new(
        CodexFactory::new(home.clone(), binary.clone(), Some(relay.clone()))
            .with_feed(feed.clone()),
    );
    let antigravity: Arc<dyn Factory> = Arc::new(
        AcpFactory::new(home.clone(), binary.clone(), Some(relay.clone()))
            .with_feed(feed.clone()),
    );
    let opencode: Arc<dyn Factory> = Arc::new(
        kuvo_agents::opencode::OpenCodeFactory::new(home.clone(), opencode).with_feed(feed.clone()),
    );
    let cursor: Arc<dyn Factory> = Arc::new(
        CursorFactory::new(home.clone(), binary.clone(), Some(relay.clone()))
            .with_feed(feed.clone()),
    );
    let claude: Arc<dyn Factory> = Arc::new(
        ClaudeFactory::new(home, binary)
            .with_feed(feed.clone())
            .with_relay(relay.clone()),
    );
    HashMap::from([
        (AgentKind::Claude, claude),
        (AgentKind::Codex, codex),
        (AgentKind::Cursor, cursor),
        (AgentKind::Antigravity, antigravity),
        (AgentKind::OpenCode, opencode),
    ])
}

/// OpenCode's one server on this computer, where it's set up: its program, the same
/// settings and data as before, run with `env`, and Kuvo's tools from `relay`.
pub(crate) fn opencode_server(
    home: &std::path::Path,
    env: kuvo_os::platform::Environment,
    relay: Option<&kuvo_agents::tool_relay::ToolRelay>,
) -> Option<kuvo_agents::opencode::Server> {
    let program = kuvo_agents::opencode::agent_program(home, env)
        .map(|(executable, env)| kuvo_agents::opencode::OpenCodeProgram { executable, env })
        .inspect_err(|error| eprintln!("Kuvo could not prepare OpenCode: {error}"))
        .ok()?;
    let home = kuvo_store::home::Home::new(home.to_owned()).ok()?;
    Some(kuvo_agents::opencode::Server::for_home(&home, program, relay.cloned()))
}

type Call<'a, T> = std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send + 'a>>;

/// The engine side's reads of OpenCode (its models, its providers' sign-ins), on that server.
pub(crate) struct OpenCodePort(pub kuvo_agents::opencode::Server);

impl OpenCodePort {
    fn port(used: kuvo_agents::opencode::server::Use) -> kuvo_engine::ServerUse {
        let caller = used.caller();
        let server = used.server().clone();
        kuvo_engine::ServerUse {
            pid: used.record.pid,
            port: used.record.port,
            version: used.record.version.clone(),
            requests: Arc::new(move |method, path| caller.request(method, path)),
            opens: Arc::new(move |folder, session| {
                let server = server.clone();
                Box::pin(async move {
                    // (One that can't be told is left closed.)
                    server.for_folder(std::path::Path::new(&folder), session.as_deref()).await.is_ok_and(|there| there.held().is_some())
                })
            }),
            held: Box::new(used),
        }
    }
}

impl kuvo_engine::OpenCodeServer for OpenCodePort {
    // Reading Accounts is not an installation request. The agent can still
    // prepare an old private user's installation when they continue a chat.
    fn installed(&self) -> bool { self.0.executable().is_file() }

    fn legacy_auth(&self) -> io::Result<Option<std::path::PathBuf>> {
        self.0.legacy_auth().map(Some)
    }

    fn running(&self) -> Call<'_, Option<kuvo_engine::ServerUse>> {
        Box::pin(async { self.0.use_running().await.map(Self::port) })
    }

    fn observe(&self) -> Call<'_, Option<kuvo_engine::ServerUse>> {
        Box::pin(async { self.0.observe().await.map(Self::port) })
    }

    fn start(&self) -> Call<'_, io::Result<kuvo_engine::ServerUse>> {
        Box::pin(async { self.0.use_it().await.map(Self::port) })
    }

    fn events(&self) -> tokio::sync::mpsc::UnboundedReceiver<(String, serde_json::Value)> {
        let (send, events) = tokio::sync::mpsc::unbounded_channel();
        let mut heard = self.0.events();
        tokio::spawn(async move {
            loop {
                match heard.recv().await {
                    Ok(event) => {
                        let name = match event.kind {
                            kuvo_agents::opencode::server::Kind::Exited => {
                                kuvo_engine::SERVER_EXITED.to_owned()
                            }
                            _ => event.name.clone(),
                        };
                        if send.send((name, event.data.clone())).is_err() {
                            return;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
                }
            }
        });
        events
    }
}

/// OpenCode's models, for a look for new ones: its server lists them to the engine.
pub(super) struct OpenCodeModels(pub kuvo_engine::Engine);

fn listed(from: kuvo_engine::EngineModels) -> look::Listed {
    look::Listed { models: from.models, at: from.listed_at }
}

impl look::Elsewhere for OpenCodeModels {
    fn kept(&self) -> futures_util::future::BoxFuture<'_, Option<look::Listed>> {
        Box::pin(async { self.0.kept_models().await.map(listed) })
    }

    fn ask(&self) -> futures_util::future::BoxFuture<'_, std::io::Result<look::Listed>> {
        Box::pin(async {
            let answer = self.0.ask_models().await;
            answer.map(listed).ok_or_else(|| std::io::Error::other("OpenCode couldn't ask its providers."))
        })
    }
}

pub(super) struct Models {
    pub runtime: Runtime,
    pub agents: ResidentAgents,
    /// Where each account's plan ("Max") is read, as its usage was last read here (none: no plans).
    pub limits: Option<kuvo_services::usage::limits::Service>,
    /// The readers of accounts Kuvo reads itself (Antigravity's, from agy's own server).
    pub standalone: Option<kuvo_services::usage::standalone::Readers>,
    /// What each agent's program is, as Accounts last read it.
    pub rows: Option<kuvo_agents::account_rows::AccountRows>,
}

impl Models {
    /// The accounts and their models, as the picker offers them.
    async fn offered(&self, read: Vec<kuvo_agents::catalog::CatalogEntry>) -> AgentCatalog {
        let roster = self.agents.roster();
        let mut catalog = AgentCatalog {
            accounts: Vec::new(),
            models: Vec::new(),
            unavailable: Vec::new(),
            generations: BTreeMap::new(),
        };
        // (OpenCode's models are the picker's as OpenCode lists them; it's an agent here only
        // where it never ran, with the one it picks itself.)
        let rows = read.into_iter();
        let removed = self.agents.removed().clone();
        let listed = |row: &kuvo_agents::catalog::CatalogEntry| {
            row.account.kind.in_accounts()
                // (OpenCode removed here: said, for its providers' models too.)
                || removed.has(row.account.kind)
                || row
                    .models
                    .as_ref()
                    .is_some_and(|models| !models.models.is_empty())
        };
        let names = std::cell::OnceCell::new();
        for row in rows.filter(listed) {
            let provider = row.account.provider().to_string();
            let known = row.status.ok();
            let status = known.as_ref();
            if row.unavailable || status.is_none() {
                catalog.unavailable.push(provider.clone());
            }
            let named = if let (Some(limits), Some(status), Some(entry)) =
                (&self.limits, status, roster.find(&row.account.provider()))
                && let Some(mark) = entry.display_mark(status).await
            {
                names.get_or_init(|| limits.account_names()).of(&provider, Some(&mark))
            } else { None };
            let (name, plan) = named.unwrap_or_else(|| (row.account.display_name(status), None));
            let state = row.models.as_ref().and_then(|models| models.state).map(|state| state.code().to_owned());
            catalog.accounts.push(ModelAccount {
                provider: provider.clone(),
                kind: row.account.kind.name().into(),
                id: row.account.id,
                short_name: kuvo_agents::accounts::short_account_name(&name).to_owned(),
                name: name.clone(),
                label: row.account.label,
                signed_in_as: status.filter(|status| status.signed_in && !status.unchecked).map(|_| name),
                plan,
                installed: status.is_some_and(|status| status.installed),
                signed_in: status.is_some_and(|status| status.signed_in),
                complete: row.models.as_ref().is_some_and(|models| models.complete),
                removed: self.agents.removed().has(row.account.kind),
                state,
            });
            let Some(models) = row.models else { continue };
            if let Some(generation) = models.generation {
                catalog.generations.insert(provider.clone(), generation);
            }
            catalog
                .models
                .extend(models.models.into_iter().map(|model| {
                    AgentModel {
                        provider: provider.clone(),
                        id: model.id,
                        name: model.name,
                        aliases: model.aliases,
                        efforts: model.efforts,
                        default_effort: model.default_effort,
                        hidden: model.hidden,
                        retiring: model.retiring,
                        provisional: model.provisional,
                        speeds: model
                            .speeds
                            .into_iter()
                            .map(|speed| ModelSpeed {
                                id: speed.id,
                                name: speed.name,
                                description: speed.description,
                            })
                            .collect(),
                    }
                }));
        }
        let mut counts = HashMap::new();
        for account in &catalog.accounts {
            *counts.entry(account.name.clone()).or_insert(0usize) += 1;
        }
        for account in &mut catalog.accounts {
            if counts[&account.name] > 1 {
                account.name.push_str(&format!(" · {}", account.id));
                account.short_name = kuvo_agents::accounts::short_account_name(&account.name).to_owned();
            }
        }
        catalog
    }
}

impl AgentModelSource for Models {
    fn recheck_program<'a>(&'a self, id: &'a str) -> CatalogRead<'a, bool> {
        Box::pin(async move {
            let Some(provider) = Provider::parse(id) else { return Ok(false) };
            Ok(self.agents.look_again(Some(provider.kind)).await)
        })
    }

    fn login_mark<'a>(&'a self, id: &'a str) -> CatalogRead<'a, Option<String>> {
        Box::pin(async move {
            let roster = self.agents.roster();
            let Some(entry) = Provider::parse(id).and_then(|provider| roster.find(&provider)) else { return Ok(None) };
            Ok(entry.agent.login_mark().await)
        })
    }

    fn login_identity<'a>(&'a self, id: &'a str) -> CatalogRead<'a, Option<String>> {
        Box::pin(async move {
            let roster = self.agents.roster();
            let Some(entry) = Provider::parse(id).and_then(|provider| roster.find(&provider)) else { return Ok(None) };
            Ok(entry.agent.login_identity().await)
        })
    }

    fn sign_in<'a>(&'a self, id: &'a str, refresh: bool) -> CatalogRead<'a, Option<kuvo_engine::signed::Reading>> {
        use kuvo_engine::signed::{Account, First, Need, Reading, Side, Why};
        Box::pin(async move {
            let Some(provider) = Provider::parse(id) else { return Ok(None) };
            let roster = self.agents.roster();
            if self.agents.removed().has(provider.kind) { return Ok(None); }
            let Some(entry) = roster.find(&provider) else {
                // The roster knows the agent, but this named slot hasn't arrived yet.
                let Some(agent) = roster.all().iter().find(|e| e.account.kind == provider.kind) else { return Ok(None) };
                let name = format!("{} · {}", provider.kind.display_name(), provider.account);
                let account = Account { id:id.into(), short_name:provider.account.clone(), name, label:None };
                let Some(status) = agent.status(false).await.ok().filter(|s| !s.unchecked) else {
                    return Ok(Some(Reading::NoSlot));
                };
                return Ok(Some(Reading::Missing(Need { account, side:Side::Agents, why:Why::Never,
                    first:if status.installed { First::SignIn } else { First::Install } })));
            };
            let status = entry.status(refresh).await.ok().filter(|status| !status.unchecked);
            let name = entry.account.display_name(status.as_ref());
            let account = Account {
                id: id.into(), short_name: kuvo_agents::accounts::short_account_name(&name).into(),
                name, label: entry.account.label.clone(),
            };
            let Some(status) = status else { return Ok(Some(Reading::Checking(account))) };
            Ok(Some(if status.installed && status.signed_in && !status.ended {
                // The cached status can still be signed in just after a rejection.
                // Compare the same local login on both sides of that transition.
                Reading::Ready(account, entry.agent.login_mark().await.or(status.identity))
            } else {
                Reading::Missing(Need {
                    account, side: Side::Agents,
                    first: if status.installed { First::SignIn } else { First::Install },
                    why: if status.ended || entry.seen_signed_in().await { Why::Ended } else { Why::Never },
                })
            }))
        })
    }

    fn plan_limit_reset(&self, provider: &str, model: &str, stopped_at: u64, model_scoped: bool) -> Option<u64> {
        self.limits.as_ref()?.plan_limit_reset(provider, model, stopped_at, model_scoped)
    }

    fn plan_identity(&self, provider: &str) -> Option<String> {
        self.limits.as_ref()?.plan_identity(provider)
    }

    fn has_plan_caps(&self) -> bool {
        self.limits.as_ref().is_some_and(|limits| limits.has_plan_caps())
    }

    fn plan_caps_enabled(&self, provider: &str, conversations: &[String]) -> bool {
        self.limits.as_ref().is_some_and(|limits| limits.plan_caps_enabled(provider, conversations))
    }

    fn plan_cap(&self, provider: &str, model: &str, conversations: &[String]) -> Option<kuvo_engine::PlanCap> {
        self.limits.as_ref()?.plan_cap(provider, model, conversations)
    }

    fn plan_meters(&self, provider: &str, model: &str, conversations: &[String]) -> Option<Vec<kuvo_engine::PlanMeter>> {
        self.limits.as_ref()?.plan_meters(provider, model, conversations)
    }

    fn plan_cap_cleared(&self, provider: &str, _model: &str, conversations: &[String], held: &kuvo_engine::PlanCap) -> bool {
        self.limits.as_ref().is_some_and(|limits| limits.plan_cap_cleared(provider, conversations, held))
    }

    fn plan_limit_changes(&self) -> Option<tokio::sync::watch::Receiver<u64>> {
        Some(self.limits.as_ref()?.subscribe())
    }

    fn plan_limit_read(&self, provider: &str) {
        let (Some(limits), Some(readers)) = (&self.limits, &self.standalone) else {
            return;
        };
        // (Only what's read from its agent's own running program: never a CLI started for it.)
        if !limits.read_while_running(provider) {
            return;
        }
        let (limits, readers, provider) = (limits.clone(), readers.clone(), provider.to_owned());
        tokio::spawn(async move {
            readers.refresh(limits, Some(&provider), false).await;
        });
    }

    fn plan_account(&self, provider: &str) -> Option<kuvo_engine::PlanAccount> {
        let (title, pays) = self.limits.as_ref()?.plan_account(provider)?;
        Some(kuvo_engine::PlanAccount { title, pays })
    }

    fn early_version(&self, provider: &str) -> Option<kuvo_engine::EarlyVersion> {
        let (installed, normal) = self.rows.as_ref()?.early_version(provider)?;
        Some(kuvo_engine::EarlyVersion { installed, normal })
    }

    fn catalog(&self, refresh: bool) -> CatalogRead<'_, AgentCatalog> {
        Box::pin(async move { Ok(self.offered(self.agents.roster().catalog(refresh).await).await) })
    }

    fn known_catalog(&self) -> CatalogRead<'_, AgentCatalog> {
        Box::pin(async move { Ok(self.offered(self.agents.roster().known_catalog().await).await) })
    }

    fn session_effort<'a>(&'a self, session: &'a str, provider: &'a str, model: &'a str) -> CatalogRead<'a, Option<String>> {
        Box::pin(async move {
            if !Provider::of_model(provider).is_some_and(|provider| provider.kind == AgentKind::Codex) {
                return Ok(None);
            }
            let Some(state) = self.runtime.sessions().saved_state(session, provider).await? else { return Ok(None) };
            let effort = state.get("codexEffectiveEffort")
                .filter(|effort| effort["model"] == model)
                .and_then(|effort| effort["effort"].as_str())
                .filter(|effort| !effort.trim().is_empty())
                .map(str::to_owned);
            Ok(effort)
        })
    }

    fn session_folder<'a>(&'a self, session: &'a str) -> CatalogRead<'a, Option<String>> {
        Box::pin(self.runtime.session_folder(session))
    }
}

pub(super) fn register(agents: ResidentAgents, routes: &mut Registry) {
    register_sign_in(agents.clone(), routes);
    let add = agents.clone();
    routes.register::<post_account::Spec, _, _>(Access::Any, move |call| {
        let agents = add.clone();
        async move {
            let kind = if let Some(given) = &call.body.agent {
                AgentKind::ALL.into_iter().find(|kind| kind.name() == given)
            } else {
                call.body
                    .provider
                    .as_deref()
                    .and_then(Provider::parse)
                    .map(|provider| provider.kind)
            };
            let kind = kind.ok_or_else(|| {
                Refusal::new(
                    http::StatusCode::BAD_REQUEST,
                    "That isn't one of the coding agents.",
                )
            })?;
            let account = agents.add(kind, call.body.label).await.map_err(refuse)?;
            let answer = serde_json::from_value(
                json!({"data":{"providerID":account.provider().to_string()}}),
            )
            .map_err(|error| refuse(error.into()))?;
            Ok(RouteReply::json::<200>(answer))
        }
    });

    let rename = agents.clone();
    routes.register::<patch_account::Spec, _, _>(Access::Any, move |call| {
        let agents = rename.clone();
        async move {
            let provider = provider(call.param("provider"))?;
            agents
                .rename(provider, call.body.label)
                .await
                .map_err(refuse)?;
            let answer = serde_json::from_value(json!({})).map_err(|error| refuse(error.into()))?;
            Ok(RouteReply::json::<200>(answer))
        }
    });

    routes.register::<delete_account::Spec, _, _>(Access::Any, move |call| {
        let agents = agents.clone();
        async move {
            let provider = provider(call.param("provider"))?;
            let only_unsigned = call.request.path.split_once('?').is_some_and(|(_, query)| {
                query
                    .split('&')
                    .any(|parameter| parameter == "onlyUnsigned=1")
            });
            agents
                .remove(provider, only_unsigned)
                .await
                .map_err(refuse)?;
            let answer = serde_json::from_value(json!({})).map_err(|error| refuse(error.into()))?;
            Ok(RouteReply::json::<200>(answer))
        }
    });
}

fn register_sign_in(agents: ResidentAgents, routes: &mut Registry) {
    let start = agents.clone();
    routes.register::<begin_oauth::Spec, _, _>(Access::Any, move |call| {
        let agents = start.clone();
        async move {
            let (provider, name) = agent(&agents, call.param("provider"))?;
            let started = agents
                .start_sign_in(
                    &provider,
                    Request {
                        method: call.body.method_id,
                        remote: call.body.remote.unwrap_or_default(),
                        browser_return: call.body.browser_return.unwrap_or_default(),
                    },
                )
                .await
                .map_err(|error| sign_in_refusal(name, Step::Page, error))?;
            let answer = serde_json::from_value(located(json!(started)))
                .map_err(|error| refuse(error.into()))?;
            Ok(RouteReply::json::<200>(answer))
        }
    });

    let status = agents.clone();
    routes.register::<oauth_status::Spec, _, _>(Access::Any, move |call| {
        let agents = status.clone();
        async move {
            let raw = call.param("provider").unwrap_or_default();
            let raw = percent_encoding::percent_decode_str(raw).decode_utf8_lossy();
            let provider = Provider::parse(&raw).ok_or_else(|| Refusal::new(http::StatusCode::NOT_FOUND, "No such account."))?;
            let name = provider.kind.display_name();
            let attempt = call.param("attempt").unwrap_or_default();
            let status = agents
                .sign_in_status(&provider, attempt)
                .await
                .map_err(|error| sign_in_refusal(name, Step::Page, error))?;
            let answer = serde_json::from_value(located(json!(status)))
                .map_err(|error| refuse(error.into()))?;
            Ok(RouteReply::json::<200>(answer))
        }
    });

    let complete = agents.clone();
    routes.register::<complete_oauth::Spec, _, _>(Access::Any, move |call| {
        let agents = complete.clone();
        async move {
            let (provider, name) = agent(&agents, call.param("provider"))?;
            let attempt = call.param("attempt").unwrap_or_default().to_owned();
            agents
                .submit_code(&provider, &attempt, call.body.code)
                .await
                .map_err(|error| sign_in_refusal(name, Step::Page, error))?;
            let answer = serde_json::from_value(json!({})).map_err(|error| refuse(error.into()))?;
            Ok(RouteReply::json::<200>(answer))
        }
    });

    let cancel = agents.clone();
    routes.register::<cancel_oauth::Spec, _, _>(Access::Any, move |call| {
        let agents = cancel.clone();
        async move {
            let provider = provider(call.param("provider"))?;
            let name = provider.kind.display_name();
            let attempt = call.param("attempt").unwrap_or_default();
            agents
                .cancel_sign_in(&provider, attempt)
                .await
                .map_err(|error| sign_in_refusal(name, Step::Page, error))?;
            let answer = serde_json::from_value(json!({})).map_err(|error| refuse(error.into()))?;
            Ok(RouteReply::json::<200>(answer))
        }
    });

    let key = agents.clone();
    routes.register::<add_key::Spec, _, _>(Access::Any, move |call| {
        let agents = key.clone();
        async move {
            let (provider, name) = agent(&agents, call.param("provider"))?;
            agents
                .sign_in_with_key(&provider, call.body.key, call.body.attempt)
                .await
                .map_err(|error| sign_in_refusal(name, Step::Direct, error))?;
            let answer = serde_json::from_value(json!({})).map_err(|error| refuse(error.into()))?;
            Ok(RouteReply::json::<200>(answer))
        }
    });

    routes.register::<disconnect::Spec, _, _>(Access::Any, move |call| {
        let agents = agents.clone();
        async move {
            let (provider, name) = agent(&agents, call.param("provider"))?;
            agents
                .sign_out(&provider)
                .await
                .map_err(|error| sign_in_refusal(name, Step::Direct, error))?;
            let answer = serde_json::from_value(json!({})).map_err(|error| refuse(error.into()))?;
            Ok(RouteReply::json::<200>(answer))
        }
    });
}

fn located(data: serde_json::Value) -> serde_json::Value {
    let directory = std::env::current_dir().unwrap_or_default();
    json!({"data":data,"location":{"directory":directory.to_string_lossy()}})
}

fn provider(raw: Option<&str>) -> Result<Provider, Refusal> {
    raw.and_then(|raw| percent_encoding::percent_decode_str(raw).decode_utf8().ok())
        .and_then(|decoded| Provider::parse(&decoded))
        .ok_or_else(|| Refusal::new(http::StatusCode::NOT_FOUND, "No such account."))
}

/// The agent account a sign-in is for, and its agent's name; none by that id is said as asked.
fn agent(agents: &ResidentAgents, raw: Option<&str>) -> Result<(Provider, &'static str), Refusal> {
    let raw = raw
        .map(|raw| percent_encoding::percent_decode_str(raw).decode_utf8_lossy())
        .unwrap_or_default();
    let roster = agents.roster();
    Provider::parse(&raw)
        .and_then(|provider| {
            let name = roster.find(&provider)?.account.kind.display_name();
            Some((provider, name))
        })
        .ok_or_else(|| Refusal::new(http::StatusCode::NOT_FOUND, format!("No agent {raw}.")))
}

/// Where a sign-in goes on: on its page (and the code it gives), or at once (a key, signing out).
#[derive(Clone, Copy)]
enum Step {
    Page,
    Direct,
}

/// A sign-in step that didn't go. What isn't asked right (none such, a way it doesn't offer, a
/// code it can't take) says so in its words; its program failing is the sign-in's failure, never
/// a computer that can't be reached: on a page, in plain words, else as its program said.
fn sign_in_refusal(name: &str, step: Step, error: io::Error) -> Refusal {
    use http::StatusCode;
    if let Some(not_offered) = kuvo_agents::roster::NotOffered::of(&error) {
        return Refusal::new(StatusCode::BAD_REQUEST, not_offered.words(name));
    }
    match (error.kind(), step) {
        (io::ErrorKind::NotFound, _) => Refusal::new(StatusCode::NOT_FOUND, error.to_string()),
        (io::ErrorKind::AlreadyExists, _) => Refusal::new(StatusCode::CONFLICT, error.to_string()),
        (io::ErrorKind::InvalidInput | io::ErrorKind::Unsupported, _) => {
            Refusal::new(StatusCode::BAD_REQUEST, error.to_string())
        }
        (_, Step::Page) => Refusal::new(
            StatusCode::BAD_GATEWAY,
            "The sign-in couldn’t continue. Try again.",
        ),
        (_, Step::Direct) => {
            Refusal::new(StatusCode::INTERNAL_SERVER_ERROR, error.to_string())
        }
    }
}

/// An answer read back as the route's typed reply; one that doesn't fit is the box's own fault.
fn typed<T: serde::de::DeserializeOwned>(value: serde_json::Value) -> Result<T, Refusal> {
    serde_json::from_value(value).map_err(|error| {
        Refusal::new(http::StatusCode::INTERNAL_SERVER_ERROR, error.to_string())
    })
}

fn refuse(error: io::Error) -> Refusal {
    use http::StatusCode;
    let status = match error.kind() {
        io::ErrorKind::NotFound => StatusCode::NOT_FOUND,
        io::ErrorKind::AlreadyExists => StatusCode::CONFLICT,
        io::ErrorKind::InvalidInput | io::ErrorKind::Unsupported => StatusCode::BAD_REQUEST,
        _ => StatusCode::SERVICE_UNAVAILABLE,
    };
    Refusal::new(status, error.to_string())
}

#[cfg(test)]
#[path = "agents_tests.rs"]
mod tests;

#[cfg(feature = "agent-runtime-fixture")]
#[path = "../../tests/fixtures/agent_runtime.rs"]
mod fixture;
