//! Who Codex is signed in as, signing in (ChatGPT, its device code, an API key), the plan's usage
//! windows as it says them, and its models.

use std::{
    collections::HashMap,
    io,
    sync::{
        Arc, Mutex as Plain,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use futures_util::future::{BoxFuture, FutureExt, Shared as SharedFuture};
use serde_json::{Value, json};

use crate::{
    account_check::{AccountStatus, CheckFailure},
    catalog::{Model, Models, Speed},
    runtime::AdapterCall,
    session::{Limit, LimitScope, LimitWindow},
    sign_in::{Attempt, Mode, Page, Request, Status},
};

use super::server::{Server, Shared, lock};

const ASK: Duration = Duration::from_secs(30);

#[derive(Default)]
pub(super) struct Account {
    logins: Plain<HashMap<String, Arc<Login>>>,
    /// The plan's usage windows as Codex last said, by limit ("codex" is the plan's).
    rate_limits: Plain<HashMap<String, Value>>,
    /// The plan Codex last said, and who it said it of.
    plan_read: Plain<Option<(Option<String>, String)>>,
    token_plan: Plain<Option<String>>,
    models: Plain<Option<CachedModels>>,
    listing: tokio::sync::Mutex<()>,
    /// The first list, while an app-server started for it makes it: asks meanwhile take its answer.
    first_listing: Plain<Option<SharedFuture<BoxFuture<'static, Result<Models, String>>>>>,
    /// Moves as what Codex listed goes: a listing begun before isn't kept.
    generation: AtomicU64,
    /// This adapter's own, so a client tells its lists from another's.
    prefix: String,
    /// How much each model holds, as Codex said in a turn.
    windows: Plain<HashMap<String, u64>>,
    /// Where it says its sign-in changed, and of which account.
    told: std::sync::OnceLock<(crate::feed::Feed, String)>,
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct CachedModels {
    identity: Option<String>,
    // None records a failed listing for this identity, so even Codex's native cache
    // cannot revive the unconfirmed list after its app-server stops.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    models: Option<Models>,
}

impl Account {
    pub fn new() -> io::Result<Self> {
        let mut bytes = [0; 16];
        getrandom::fill(&mut bytes).map_err(io::Error::other)?;
        Ok(Self {
            prefix: hex::encode(bytes),
            ..Self::default()
        })
    }

    /// Says its sign-in changed (who, or the plan) on `feed`, as account `provider`.
    pub fn tell_on(&self, feed: crate::feed::Feed, provider: String) {
        let _ = self.told.set((feed, provider));
    }

    fn changed(&self) {
        if let Some((feed, provider)) = self.told.get() {
            feed.emit(
                "kuvo.agent.account.changed",
                serde_json::json!({ "integrationID": provider, "checkPlan": true }),
            );
        }
    }

    pub(super) fn thinking_changed(&self) {
        if let Some((feed, _)) = self.told.get() {
            feed.emit("model.updated", json!({"program":"codex"}));
        }
    }

    pub fn signing_in(&self) -> bool {
        !lock(&self.logins).is_empty()
    }

    pub fn server_stopped(&self, _server: u64) {}

    /// Return the current sign-in when a plan update also belongs to live turns.
    pub async fn heard(
        &self,
        shared: &Arc<Shared>,
        server: &Server,
        method: &str,
        params: &Value,
    ) -> Option<String> {
        match method {
            "account/login/completed" => {
                let login = params["loginId"]
                    .as_str()
                    .and_then(|id| lock(&self.logins).remove(id));
                if let Some(login) = login {
                    shared.note_activity();
                    let status = if params["success"] == true {
                        Status::Complete
                    } else {
                        Status::Failed {
                            message: params["error"]
                                .as_str()
                                .unwrap_or("Signing in didn't work.")
                                .to_owned(),
                            reason: None,
                        }
                    };
                    if status == Status::Complete {
                        self.signed_in(shared, server).await;
                    }
                    *lock(&login.status) = status;
                    login.finished.notify_waiters();
                }
                None
            }
            "account/updated" => {
                let identity = shared.program.server_sign_in().await;
                // (A new plan for the same sign-in says so itself; anything else is said here.)
                let noted = params["planType"]
                    .as_str()
                    .filter(|plan| *plan != "unknown")
                    .is_some_and(|plan| {
                        *lock(&server.signed_in_as) == identity && self.note_plan(plan, identity)
                    });
                if !noted {
                    self.changed();
                }
                None
            }
            "account/rateLimits/updated" => {
                let Some((mark, _)) = shared.program.plan_proof().await else {
                    return None;
                };
                let identity = Some(mark.clone());
                let snapshot = &params["rateLimits"];
                if snapshot.is_object() && *lock(&server.signed_in_as) == identity {
                    let id = snapshot["limitId"].as_str().unwrap_or("codex").to_owned();
                    let mut limits = lock(&self.rate_limits);
                    let previous = limits.get(&id).cloned().unwrap_or(Value::Null);
                    // A rolling update can omit the windows or the model name.
                    let mut kept = snapshot.clone();
                    for key in ["normalModelSlug", "primary", "secondary"] {
                        if kept[key].is_null() && !previous[key].is_null() {
                            kept[key] = previous[key].clone();
                        }
                    }
                    let changed = ["primary", "secondary"].iter().any(|slot| {
                        let minutes = &snapshot[*slot]["windowDurationMins"];
                        !minutes.is_null() && minutes != &previous[*slot]["windowDurationMins"]
                    });
                    limits.insert(id, kept);
                    drop(limits);
                    let noted = snapshot["planType"].as_str()
                        .filter(|plan| *plan != "unknown")
                        .is_some_and(|plan| self.note_plan(plan, identity));
                    if changed && !noted && previous.is_object() {
                        self.changed();
                    }
                    return Some(mark);
                }
                None
            }
            _ => None,
        }
    }

    /// Rolling notifications can omit a window. Only the full account
    /// answer can replace the inventory used to explain a limit stop.
    pub(super) fn record_limits(&self, value: &Value, mark: &str) {
        let mut limits = lock(&self.rate_limits);
        limits.clear();
        if let Some(by_id) = value["rateLimitsByLimitId"].as_object() {
            limits.extend(by_id.iter().map(|(id, value)| (id.clone(), value.clone())));
        }
        if value["rateLimits"].is_object() {
            limits.entry("codex".into()).or_insert_with(|| value["rateLimits"].clone());
        }
        *lock(&self.plan_read) = snapshot_plan(value)
            .map(|plan| (Some(mark.to_owned()), plan.to_owned()));
    }

    /// The plan Codex said: whether it's news (and if so, said).
    fn note_plan(&self, plan: &str, identity: Option<String>) -> bool {
        let read = Some((identity, plan.to_owned()));
        let mut kept = lock(&self.plan_read);
        if *kept == read {
            return false;
        }
        *kept = read;
        drop(kept);
        self.changed();
        true
    }

    /// Signed in on `server`: what Codex said of the last sign-in goes, and the app-server reads the
    /// new one as it starts again.
    async fn signed_in(&self, shared: &Shared, server: &Server) {
        let identity = shared.program.server_sign_in().await;
        server
            .rpc
            .note(crate::hold::Metadata::from_iter([(
                "signInIdentity".into(),
                json!(identity.as_deref().map(super::program::fingerprint)),
            )]))
            .await;
        *lock(&server.signed_in_as) = identity;
        lock(&self.rate_limits).clear();
        *lock(&self.plan_read) = None;
        *lock(&self.token_plan) = None;
        // A sign-in can expose a different catalog. Don't serve the prior account's copy.
        self.clear_catalog(shared).await;
        let _ = self.refresh_models(shared, server).await;
    }

    pub async fn clear_catalog(&self, shared: &Shared) {
        self.forget_models();
        let _listing = self.listing.lock().await;
        self.forget_models();
        let _ = tokio::fs::remove_file(shared.program.catalog_file()).await;
    }

    pub fn forget_models(&self) {
        let mut models = lock(&self.models);
        self.generation.fetch_add(1, Ordering::Relaxed);
        *models = None;
    }

    pub async fn probe(&self, shared: &Arc<Shared>) -> Result<AccountStatus, CheckFailure> {
        let mut answer = AccountStatus {
            installed: false,
            signed_in: false,
            label: None,
            identity: None,
            label_describes_method: false,
            message: None,
            ended: false,
            unchecked: false,
        };
        if !shared.program.installed() {
            answer.message = Some("Install Codex, then sign in here.".into());
            return Ok(answer);
        }
        answer.installed = true;
        let Some((info, identity)) = shared.program.account_info().await? else {
            answer.message = Some("Sign in to Codex with ChatGPT or an OpenAI API key.".into());
            return Ok(answer);
        };
        answer.signed_in = true;
        if info["type"] == "chatgpt" {
            let plan = info["planType"].as_str().map(str::to_owned);
            let sign_in = info["signIn"].as_str();
            let mut token_plan = lock(&self.token_plan);
            if token_plan.is_some() && *token_plan != plan {
                *lock(&self.plan_read) = None;
            }
            *token_plan = plan.clone();
            drop(token_plan);
            let read = lock(&self.plan_read)
                .clone()
                .filter(|(who, _)| who.as_deref() == sign_in)
                .map(|(_, plan)| plan);
            let plan = read
                .or(plan)
                .filter(|plan| plan != "unknown")
                .map(|plan| plan_name(&plan));
            let email = info["email"].as_str().filter(|email| !email.is_empty());
            let plan = plan.map_or_else(|| "ChatGPT".to_owned(), |plan| format!("ChatGPT {plan}"));
            answer.label = Some(match email {
                Some(email) => format!("{email} · {plan}"),
                None => plan,
            });
            answer.label_describes_method = email.is_none();
            answer.identity = identity;
        } else {
            answer.label = Some(match info["type"].as_str() {
                Some("apiKey") => "OpenAI API key".into(),
                Some(other) => other.into(),
                None => info["type"].to_string(),
            });
            answer.label_describes_method = true;
        }
        Ok(answer)
    }

    pub async fn sign_in(
        &self,
        shared: &Arc<Shared>,
        request: Request,
    ) -> io::Result<Arc<dyn Attempt>> {
        let _used = shared.using();
        let server = shared.server().await?;
        // On another device: a code to enter on ChatGPT's page, as `codex login --device-auth`.
        let login = |kind: &str| server.rpc.request(
            "account/login/start", Some(json!({"type":kind})), Some(ASK),
        );
        let mut device = request.remote && !request.browser_return;
        let started = match login(if device { "chatgptDeviceCode" } else { "chatgpt" }).await {
            // A rental has no local browser. When Codex explicitly refuses
            // browser login, ask for its device code. A timeout or a closed
            // connection might already have started a login, so never replay it.
            Err(crate::rpc::Failure::Refused(_)) if request.remote && !device
                && kuvo_os::rental::rented(shared.program.home.root()) =>
            {
                device = true;
                login("chatgptDeviceCode").await?
            }
            answer => answer?,
        };
        let id = started["loginId"].as_str().unwrap_or_default().to_owned();
        let page = if device {
            let code = started["userCode"].as_str().unwrap_or_default().to_owned();
            Page {
                url: started["verificationUrl"]
                    .as_str()
                    .unwrap_or_default()
                    .into(),
                instructions: format!("Open ChatGPT's page, sign in, and enter the code {code}."),
                mode: Mode::Auto,
                accepts_code: false,
                user_code: Some(code),
                message: None,
            }
        } else {
            Page {
                url: started["authUrl"].as_str().unwrap_or_default().into(),
                instructions: "Finish signing in with ChatGPT in your browser.".into(),
                mode: Mode::Auto,
                accepts_code: false,
                user_code: None, message: None,
            }
        };
        let login = Arc::new(Login {
            id: id.clone(),
            server: server.clone(),
            status: Plain::new(Status::Pending { page }),
            finished: tokio::sync::Notify::new(),
            account: Arc::downgrade(shared),
        });
        lock(&self.logins).insert(id, login.clone());
        shared.note_activity();
        Ok(login)
    }

    pub async fn sign_in_with_key(&self, shared: &Arc<Shared>, key: String) -> io::Result<()> {
        let _used = shared.using();
        let server = shared.server().await?;
        crate::sign_in::keys::saving()?;
        server
            .rpc
            .request(
                "account/login/start",
                Some(json!({"type":"apiKey","apiKey":key})),
                Some(ASK),
            )
            .await?;
        self.signed_in(shared, &server).await;
        Ok(())
    }

    /// The running app-server's list, else the last one kept or Codex's own cache. With none of
    /// those, an app-server starts to list: from an empty picker no turn could start one. A client
    /// asks to look again (`refresh`) each time a picker opens, so that alone starts nothing.
    pub async fn models(&self, shared: &Arc<Shared>, refresh: bool) -> io::Result<Models> {
        self.read_models(shared, refresh, true).await
    }

    /// As it last listed them, or as a server that runs anyway does: never started for it.
    pub async fn known_models(&self, shared: &Arc<Shared>) -> io::Result<Models> {
        self.read_models(shared, false, false).await
    }

    async fn read_models(&self, shared: &Arc<Shared>, refresh: bool, start: bool) -> io::Result<Models> {
        let identity = shared.program.server_sign_in().await;
        if !refresh
            && let Some(cached) = lock(&self.models).clone()
            && cached.identity == identity
            && let Some(models) = cached.models
        {
            return Ok(models);
        }
        let _used = shared.using();
        if let Some(server) = shared.current().await
            && *lock(&server.signed_in_as) == identity
        {
            return self.refresh_models(shared, &server).await;
        }
        let kept = self.kept(shared, &identity).await;
        if start
            && kept.is_none()
            && shared.program.installed()
            && shared.program.account_info().await.is_ok_and(|info| info.is_some())
        {
            return self.first_list(shared, identity).await;
        }
        let mut models = kept.unwrap_or_default();
        for model in &mut models.models {
            if let Some(window) = lock(&self.windows).get(&model.id) {
                model.context = Some(*window);
            }
        }
        models.generation = Some(format!(
            "{}-{}",
            self.prefix,
            self.generation.load(Ordering::Relaxed)
        ));
        Ok(models)
    }

    /// The list kept for this sign-in, or else what Codex's own cache has, if it names any.
    async fn kept(&self, shared: &Shared, identity: &Option<String>) -> Option<Models> {
        if let Ok(bytes) = tokio::fs::read(shared.program.catalog_file()).await
            && let Ok(cached) = serde_json::from_slice::<CachedModels>(&bytes)
        {
            // The native file may still be the very list we kept for the
            // prior login. It has no sign-in proof of its own.
            return cached.models.filter(|_| cached.identity == *identity);
        }
        let file = shared.program.models_cache()?;
        let bytes = tokio::fs::read(file).await.ok()?;
        native_models(&serde_json::from_slice(&bytes).ok()?)
            .filter(|cache| !cache.models.is_empty())
    }

    /// Starts the app-server, as a turn does, and lists; it stops later as an idle one does. A
    /// start that fails is each waiting ask's answer, and a later ask tries again.
    async fn first_list(
        &self,
        shared: &Arc<Shared>,
        identity: Option<String>,
    ) -> io::Result<Models> {
        let listing = lock(&self.first_listing)
            .get_or_insert_with(|| {
                let shared = shared.clone();
                // A task of its own: an ask given up (a read's deadline) doesn't cut the start short.
                let task = tokio::spawn(async move {
                    let listed = async {
                        let _used = shared.using();
                        let server = shared.server().await?;
                        // (One still busy under the sign-in before would list that one's.)
                        if *lock(&server.signed_in_as) != identity {
                            return Err(account_changed());
                        }
                        shared.account.refresh_models(&shared, &server).await
                    }
                    .await;
                    // (Waits for the lock held until this task is kept, so it's cleared after.)
                    lock(&shared.account.first_listing).take();
                    listed.map_err(|error: io::Error| {
                        eprintln!("Codex couldn't list its models: {error}");
                        error.to_string()
                    })
                });
                async move { task.await.map_err(|error| error.to_string())? }
                    .boxed()
                    .shared()
            })
            .clone();
        listing.await.map_err(io::Error::other)
    }

    /// Its models as OpenAI lists them now. The list kept stays as it was if it can't say.
    pub async fn ask_models(&self, shared: &Arc<Shared>) -> io::Result<Models> {
        if !shared.program.installed() || shared.program.account_info().await.ok().flatten().is_none() {
            return Err(io::Error::other("Codex isn't signed in here."));
        }
        let _used = shared.using();
        shared.program.refresh_catalog().await?;
        // (An API key's models are Codex's own: it asks nobody for them.)
        if shared.program.credentials().await.is_some() {
            crate::catalog::maker_answered(&shared.program.models_cache().unwrap_or_default())?;
        }
        // A running app-server keeps the catalog it started with.
        shared.retire_server().await;
        let server = shared.server().await?;
        let _listing = self.listing.lock().await;
        let generation = self.generation.load(Ordering::Relaxed);
        let identity = lock(&server.signed_in_as).clone();
        let listed = self.list(&server).await?;
        let mut models = self.publish(shared, &server, listed, identity, generation).await?;
        crate::catalog::confirmed(&shared.program.catalog_file());
        models.listed_at = Some(kuvo_store::now_ms_u64());
        Ok(models)
    }

    /// Update the cache from a server that runs. A change tells the model picker, even if it was
    /// opened before the first turn.
    pub async fn refresh_models(&self, shared: &Shared, server: &Server) -> io::Result<Models> {
        let _listing = self.listing.lock().await;
        let generation = self.generation.load(Ordering::Relaxed);
        let identity = lock(&server.signed_in_as).clone();
        let models = match self.list(server).await {
            Ok(models) => models,
            Err(error) => {
                // A failed current read invalidates the last confirmed list. Keep that fact
                // for this sign-in even if the server stops before the next attempt.
                if self.generation.load(Ordering::Relaxed) == generation {
                    self.forget_models();
                    let record = CachedModels { identity, models: None };
                    let path = shared.program.catalog_file();
                    let bytes = serde_json::to_vec(&record)?;
                    let _ = tokio::task::spawn_blocking(move || kuvo_store::files::write_atomic(&path, &bytes)).await;
                }
                return Err(error);
            }
        };
        self.publish(shared, server, models, identity, generation).await
    }

    async fn publish(
        &self,
        shared: &Shared,
        server: &Server,
        mut models: Models,
        identity: Option<String>,
        generation: u64,
    ) -> io::Result<Models> {
        // A concurrently changed sign-in or stopped server cannot publish the old list.
        if shared.program.server_sign_in().await != identity
            || server.closed() || *lock(&server.signed_in_as) != identity
        {
            return Err(account_changed());
        }
        let changed = {
            let mut kept = lock(&self.models);
            if self.generation.load(Ordering::Relaxed) != generation {
                return Err(account_changed());
            }
            let changed = kept.as_ref().is_none_or(|before| {
                before.identity != identity
                    || before.models.as_ref().is_none_or(|before| before.models != models.models || before.complete != models.complete)
            });
            let generation = if changed {
                self.generation.fetch_add(1, Ordering::Relaxed) + 1
            } else {
                generation
            };
            models.generation = Some(format!("{}-{generation}", self.prefix));
            *kept = Some(CachedModels {
                identity: identity.clone(),
                models: Some(models.clone()),
            });
            changed
        };
        if changed {
            let path = shared.program.catalog_file();
            let bytes = serde_json::to_vec(&CachedModels {
                identity,
                models: Some(models.clone()),
            })?;
            let _ =
                tokio::task::spawn_blocking(move || kuvo_store::files::write_atomic(&path, &bytes))
                    .await;
            if let Some((feed, _)) = self.told.get() {
                feed.emit("model.updated", json!({"program":"codex"}));
            }
        }
        Ok(models)
    }

    async fn list(&self, server: &Server) -> io::Result<Models> {
        let mut models: Vec<Model> = Vec::new();
        let mut defaults = Vec::new();
        let mut cursor: Option<String> = None;
        loop {
            let mut params = json!({"includeHidden":true});
            if let Some(cursor) = &cursor {
                params["cursor"] = json!(cursor);
            }
            let page = server
                .rpc
                .request("model/list", Some(params), Some(ASK))
                .await?;
            for info in page["data"].as_array().into_iter().flatten() {
                let Some(id) = info["model"].as_str().or_else(|| info["id"].as_str()) else {
                    continue;
                };
                let model = Model {
                    id: id.to_owned(),
                    name: info["displayName"].as_str().unwrap_or(id).to_owned(),
                    aliases: Vec::new(),
                    efforts: info["supportedReasoningEfforts"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|effort| effort["reasoningEffort"].as_str().map(str::to_owned))
                        .collect(),
                    default_effort: info["defaultReasoningEffort"].as_str().map(str::to_owned),
                    speeds: speeds(&info["serviceTiers"]),
                    hidden: info["hidden"] == true,
                    retiring: false,
                    provisional: false,
                    context: Some(lock(&self.windows).get(id).copied().unwrap_or(400_000)),
                };
                // Listed in Codex's order: its default first.
                if info["isDefault"] == true {
                    defaults.push(model);
                } else {
                    models.push(model);
                }
            }
            cursor = page["nextCursor"]
                .as_str()
                .filter(|next| !next.is_empty())
                .map(str::to_owned);
            if cursor.is_none() {
                break;
            }
        }
        defaults.extend(models);
        Ok(Models {
            generation: None,
            complete: true,
            models: defaults,
            ..Default::default()
        })
    }

    /// How much `model` holds, as Codex said in a turn: the models list it from then on.
    pub fn note_context(&self, model: &str, window: Option<u64>) {
        let Some(window) = window.filter(|window| *window > 0) else {
            return;
        };
        if lock(&self.windows).insert(model.to_owned(), window) != Some(window) {
            self.forget_models();
        }
    }

    /// A usage or rate limit in Codex's error: the plan's, or one model's.
    pub fn limit_of(&self, error: &Value, model: &str) -> Option<Limit> {
        let info = error["codexErrorInfo"].as_str()?;
        if info != "usageLimitExceeded" && info != "rateLimitExceeded" {
            return None;
        }
        let windows =
            |snapshot: &Value| [snapshot["primary"].clone(), snapshot["secondary"].clone()];
        let reached = |snapshot: &Value| {
            snapshot["rateLimitReachedType"]
                .as_str()
                .is_some_and(|kind| !kind.is_empty())
                || windows(snapshot)
                    .iter()
                    .any(|window| window["usedPercent"].as_f64().unwrap_or(0.0) >= 100.0)
        };
        let resets = |snapshot: &Value| {
            windows(snapshot)
                .iter()
                .filter(|window| window["usedPercent"].as_f64().unwrap_or(0.0) >= 100.0)
                .filter_map(|window| window["resetsAt"].as_u64())
                .map(|at| at * 1000)
                .max()
        };
        let limits = lock(&self.rate_limits);
        for (id, snapshot) in limits.iter() {
            if id == "codex" || !reached(snapshot) {
                continue;
            }
            if let Some(slug) = snapshot["normalModelSlug"].as_str()
                && (model == slug || model.starts_with(&format!("{slug}-")))
            {
                return Some(Limit {
                    scope: LimitScope::Model,
                    brief: false,
                    resets_at: resets(snapshot),
                });
            }
        }
        let plan = limits.get("codex").cloned().unwrap_or(Value::Null);
        if info == "rateLimitExceeded" && !reached(&plan) {
            return Some(Limit {
                scope: LimitScope::Model,
                brief: true,
                resets_at: None,
            });
        }
        Some(Limit {
            scope: LimitScope::Provider,
            brief: false,
            resets_at: resets(&plan),
        })
    }
}

fn account_changed() -> io::Error {
    io::Error::other("Codex's account changed while listing models.")
}

/// Codex keeps its catalog in its own `models_cache.json` as model specifications. Until the
/// app-server has provided the definitive picker list, this is a useful initial list, not proof
/// that a model missing from it is gone.
fn native_models(cache: &Value) -> Option<Models> {
    let mut specs = cache["models"].as_array()?.iter().collect::<Vec<_>>();
    specs.sort_by_key(|info| info["priority"].as_i64().unwrap_or(i64::MAX));
    let models = specs
        .into_iter()
        .filter_map(|info| {
            let id = info["slug"].as_str()?;
            Some(Model {
                id: id.into(),
                name: info["display_name"].as_str().unwrap_or(id).into(),
                aliases: Vec::new(),
                efforts: info["supported_reasoning_levels"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|level| level["effort"].as_str().map(str::to_owned))
                    .collect(),
                default_effort: info["default_reasoning_level"].as_str().map(str::to_owned),
                speeds: speeds(&info["service_tiers"]),
                hidden: info["visibility"] == "hide",
                retiring: false,
                provisional: false,
                context: info["context_window"].as_u64(),
            })
        })
        .collect();
    Some(Models {
        models,
        ..Models::default()
    })
}

/// The speeds a model runs at besides its standard one: its service tiers (one called `default`
/// would be standard).
fn speeds(listed: &Value) -> Vec<Speed> {
    let mut out: Vec<Speed> = Vec::new();
    for each in listed.as_array().into_iter().flatten() {
        let Some(id) = each["id"].as_str() else {
            continue;
        };
        let valid = !id.is_empty()
            && id.len() <= 64
            && id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'-'));
        if !valid || id == "default" || out.iter().any(|speed| speed.id == id) {
            continue;
        }
        let text = |key: &str| {
            each[key]
                .as_str()
                .map(str::trim)
                .filter(|text| !text.is_empty())
        };
        out.push(Speed {
            id: id.into(),
            name: text("name").unwrap_or(id).into(),
            description: text("description").map(str::to_owned),
        });
    }
    out
}

/// "Plus", "Pro": a ChatGPT plan's name, from Codex's word for it.
pub(super) fn plan_name(kind: &str) -> String {
    kind.split('_')
        .map(|word| {
            let mut letters = word.chars();
            letters
                .next()
                .map(|first| first.to_uppercase().chain(letters).collect::<String>())
                .unwrap_or_default()
        })
        .collect::<Vec<_>>()
        .join(" ")
}

pub(super) fn snapshot_plan(value: &Value) -> Option<&str> {
    [&value["rateLimitsByLimitId"]["codex"], &value["rateLimits"], &value["account"]]
        .into_iter()
        .filter_map(|snapshot| snapshot["planType"].as_str())
        .find(|plan| !plan.is_empty() && *plan != "unknown")
}

/// A Codex usage snapshot's windows: the plan's (`primary`, `secondary`), or a model's own.
pub(super) fn windows(snapshot: &Value) -> Vec<LimitWindow> {
    if !snapshot.is_object() {
        return Vec::new();
    }
    let limit = snapshot["limitId"]
        .as_str()
        .filter(|id| !id.is_empty())
        .unwrap_or("codex");
    let model = (limit != "codex").then(|| {
        snapshot["limitName"]
            .as_str()
            .or_else(|| snapshot["normalModelSlug"].as_str())
            .unwrap_or(limit)
            .to_owned()
    });
    let slots = [&snapshot["primary"], &snapshot["secondary"]];
    let durations = slots.map(|window| {
        window["windowDurationMins"]
            .as_u64()
            .filter(|m| *m > 0)
            .and_then(|m| u32::try_from(m).ok())
    });
    super::usage_window_slots(durations)
        .into_iter()
        .filter_map(|(slot, index, minutes)| {
            let window = slots[index];
            let used = window["usedPercent"].as_f64()?;
            Some(LimitWindow {
                id: if limit == "codex" {
                    slot.into()
                } else {
                    format!("{limit}.{slot}")
                },
                used: used / 100.0,
                minutes: Some(minutes),
                resets_at: window["resetsAt"]
                    .as_u64()
                    .filter(|at| *at > 0)
                    .map(|at| at * 1000),
                model: model.clone().filter(|model| !model.is_empty()),
            })
        })
        .collect()
}

/// A ChatGPT sign-in under way: Codex says how it went.
struct Login {
    id: String,
    server: Arc<Server>,
    status: Plain<Status>,
    finished: tokio::sync::Notify,
    account: std::sync::Weak<Shared>,
}

impl Attempt for Login {
    fn status(&self) -> Status {
        lock(&self.status).clone()
    }

    fn terminal(&self) -> AdapterCall<'_, Status> {
        Box::pin(crate::sign_in::wait_for_terminal(&self.finished, || {
            self.status()
        }))
    }

    fn submit_code(&self, _code: String) -> AdapterCall<'_, ()> {
        Box::pin(async {
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "Codex finishes signing in on ChatGPT's page.",
            ))
        })
    }

    fn cancel_and_wait(&self) -> AdapterCall<'_, ()> {
        Box::pin(async {
            let used = self.account.upgrade().map(|shared| {
                let used = shared.using();
                shared.note_activity();
                used
            });
            let _used = used;
            let result = self.server.rpc.request(
                "account/login/cancel", Some(json!({"loginId":self.id})), Some(ASK),
            ).await;
            if let Some(shared) = self.account.upgrade() {
                lock(&shared.account.logins).remove(&self.id);
            }
            result.map(|_| ()).map_err(io::Error::from)
        })
    }

    fn cancel(&self) {
        let used = self.account.upgrade().map(|shared| {
            let used = shared.using();
            lock(&shared.account.logins).remove(&self.id);
            shared.note_activity();
            used
        });
        let rpc = self.server.rpc.clone();
        let id = self.id.clone();
        tokio::spawn(async move {
            let _used = used;
            let _ = rpc
                .request(
                    "account/login/cancel",
                    Some(json!({"loginId":id})),
                    Some(ASK),
                )
                .await;
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plan_is_named_as_chatgpt_names_it() {
        assert_eq!(plan_name("plus"), "Plus");
        assert_eq!(plan_name("pro_lite"), "Pro Lite");
    }

    #[test]
    fn the_windows_are_the_plans_or_a_models_own() {
        let plan =
            windows(&json!({"primary":{"usedPercent":42,"windowDurationMins":300,"resetsAt":10}}));
        assert_eq!(plan[0].id, "primary");
        assert_eq!(
            (plan[0].used, plan[0].minutes, plan[0].resets_at),
            (0.42, Some(300), Some(10_000))
        );
        let model = windows(
            &json!({"limitId":"gpt-x","limitName":"GPT X","secondary":{"usedPercent":100}}),
        );
        assert_eq!(
            (model[0].id.as_str(), model[0].model.as_deref()),
            ("gpt-x.secondary", Some("GPT X"))
        );
    }

    #[test]
    fn a_model_at_its_own_limit_waits_alone() {
        let account = Account::default();
        lock(&account.rate_limits).insert(
            "gpt-x".into(),
            json!({"normalModelSlug":"gpt-x","primary":{"usedPercent":100,"resetsAt":7}}),
        );
        let error = json!({"codexErrorInfo":"usageLimitExceeded"});
        let limit = account.limit_of(&error, "gpt-x-mini").unwrap();
        assert_eq!(
            (limit.scope, limit.resets_at),
            (LimitScope::Model, Some(7000))
        );
        assert_eq!(
            account.limit_of(&error, "gpt-y").unwrap().scope,
            LimitScope::Provider
        );
        let rate = json!({"codexErrorInfo":"rateLimitExceeded"});
        assert_eq!(
            account.limit_of(&rate, "gpt-y").unwrap().scope,
            LimitScope::Model
        );
        assert!(account.limit_of(&json!({}), "gpt-y").is_none());
    }
}

#[cfg(all(test, unix))]
impl Account {
    pub(super) fn pending_login(&self, shared: &Arc<Shared>, server: &Arc<Server>) {
        let id = String::from("test");
        lock(&self.logins).insert(id.clone(), Arc::new(Login {
            id, server: server.clone(), account: Arc::downgrade(shared),
            status: Plain::new(Status::Pending { page: Page {
                url: String::new(), instructions: String::new(), mode: Mode::Auto,
                accepts_code: false, user_code: None, message: None,
            }}),
            finished: tokio::sync::Notify::new(),
        }));
    }
}
