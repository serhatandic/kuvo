//! Codex, driven through its app-server (`codex app-server`, JSON-RPC on its pipes): your own
//! `codex`, signed in with ChatGPT or an API key (what `codex login` keeps). One app-server serves
//! every conversation on an account, each one of its threads.

mod account;
mod asks;
pub(crate) use asks::ASKS_KUVO;
mod citations;
mod generate;
mod program;
pub(crate) mod projection;
mod rewind;
mod replay_questions;
mod server;
mod terminals;
mod thread;
mod weigh;
pub(crate) use weigh::Answering;

use std::{
    collections::{BTreeMap, HashMap},
    io,
    path::PathBuf,
    sync::Arc,
    time::Duration,
};

use futures_util::future::{BoxFuture, join_all};
use kuvo_store::home::Home;
use serde_json::Value;
use tokio::sync::Mutex;

use crate::{
    account_check::{AccountStatus, CheckFailure},
    accounts::Account,
    catalog::Models,
    hold::{Controller, HoldKind, Record, TurnNote},
    program_updates::{Definition, Early, Native},
    roster::{Agent, Factory},
    runtime::{AdapterCall, Adoption},
    session::{SessionContext, Thread},
    sign_in::{Attempt, Request},
    tool_relay::{Holder, ToolRelay},
};

use server::Shared;

pub(crate) use asks::elicitation_form;
pub(crate) use program::{codex_home, fingerprint};

/// A reply of Codex's kept from before its directives in its words were read (an older bridge
/// kept them as words), as it reads now; any other row as it is. Each row is read so as it's
/// read, a page at a time: a long conversation's history is never searched for them.
pub fn read_kept_reply(row: &mut Value) {
    if let Some(reply) = citations::kept_reply(row) {
        *row = reply;
    }
}

/// A conversation's title kept with one of Codex's directives, as it reads now: read once, as the
/// conversation is first needed (or as the resident starts, for one whose turn goes on). Its
/// replies are read so as they're read ([`read_kept_reply`]). Whether it changed.
pub async fn read_kept_title(
    store: &crate::session_store::SessionStore,
    id: &str,
) -> io::Result<bool> {
    let mut changed = false;
    let Some(header) = store.read(id).await? else {
        return Ok(changed);
    };
    let fields = Value::Object(header.into_fields());
    let codex = fields["model"]["providerID"]
        .as_str()
        .and_then(crate::accounts::Provider::parse)
        .is_some_and(|provider| provider.kind == crate::accounts::AgentKind::Codex);
    if let Some(title) = fields["title"]
        .as_str()
        .filter(|title| codex && title.contains(":codex-"))
    {
        let plain = citations::plain(title);
        changed |= store
            .change_header(id, move |header| {
                header.insert("title".into(), plain.into());
            })
            .await?;
    }
    Ok(changed)
}

#[derive(Clone)]
pub struct CodexFactory {
    home: Home,
    holder_binary: PathBuf,
    relay: Option<ToolRelay>,
    feed: Option<crate::feed::Feed>,
}

impl CodexFactory {
    /// `relay`: the resident's, for Kuvo's tools and the computer's MCP servers.
    pub fn new(home: Home, holder_binary: PathBuf, relay: Option<ToolRelay>) -> Self {
        Self {
            home,
            holder_binary,
            relay,
            feed: None,
        }
    }

    /// Where its accounts say their sign-in changed.
    pub fn with_feed(mut self, feed: crate::feed::Feed) -> Self {
        self.feed = Some(feed);
        self
    }
}

impl Factory for CodexFactory {
    fn create(&self, account: &Account, home: Option<PathBuf>) -> io::Result<Arc<dyn Agent>> {
        let program = program::Program::new(
            self.home.clone(),
            self.holder_binary.clone(),
            account.provider().to_string(),
            home,
        );
        let shared = Shared::new(program)?;
        if let Some(feed) = &self.feed {
            shared
                .account
                .tell_on(feed.clone(), account.provider().to_string());
        }
        Ok(Arc::new(Codex {
            shared,
            relay: self.relay.clone(),
            feed: self.feed.clone(),
            pending_tools: self.relay.as_ref().map_or(0, ToolRelay::allocate_holder),
            threads: Mutex::default(),
        }))
    }
}

struct Codex {
    shared: Arc<Shared>,
    relay: Option<ToolRelay>,
    feed: Option<crate::feed::Feed>,
    pending_tools: Holder,
    threads: Mutex<HashMap<String, thread::Conversation>>,
}

impl Codex {
    async fn conversation(&self, context: SessionContext) -> thread::Conversation {
        let mut threads = self.threads.lock().await;
        let session = context.session_id.clone();
        // A reader can die while its native thread and shared app-server live on.
        // Keep its tools registered and resume from the saved thread on the next turn.
        let holder = match threads.get(&session) {
            Some(thread) if !thread.is_closed() => return thread.clone(),
            Some(thread) => thread.holder,
            None => self.relay.as_ref().map_or(0, |relay| relay.thread_holder(&session, self.pending_tools)),
        };
        let thread =
            thread::Conversation::spawn(self.shared.clone(), self.relay.clone(), holder, context);
        threads.insert(session, thread.clone());
        thread
    }

    /// Its conversations let go of, and their app-server stopped: they're loaded again in a new one
    /// as they're next used.
    async fn stop_all(&self, signed_out: bool) {
        // (A start under way fails first: a thread waiting on it is closed next.)
        self.shared.halt();
        let threads: Vec<_> = self
            .threads
            .lock()
            .await
            .drain()
            .map(|(_, thread)| thread)
            .collect();
        join_all(threads.iter().map(|thread| thread.close(signed_out))).await;
        self.shared.shutdown().await;
    }
}

impl Agent for Codex {
    fn conversation_files(
        &self,
        _: &std::path::Path,
        _: &serde_json::Value,
        state: &crate::session::VendorState,
    ) -> crate::native_carry::Inventory {
        self.shared
            .program
            .codex_home()
            .map_or(crate::native_carry::Inventory::Missing, |home| {
                crate::native_carry::codex_files(&home, state)
            })
    }
    fn conversation_roots(&self, _directory: &std::path::Path) -> Vec<std::path::PathBuf> {
        self.shared
            .program
            .codex_home()
            .map(|home| vec![home.join("sessions"), home.join("archived_sessions")])
            .unwrap_or_default()
    }
    fn conversation_item(
        &self,
        _: &std::path::Path,
        _: &serde_json::Value,
        state: &crate::session::VendorState,
        name: &str,
    ) -> Option<std::path::PathBuf> {
        let native = state.get("codexThread")?.as_str()?;
        if !name.ends_with(&format!("-{native}.jsonl")) {
            return None;
        }
        crate::native_carry::codex_place(&self.shared.program.codex_home()?, name)
    }

    fn can_generate(&self) -> bool {
        true
    }

    fn generate<'a>(
        &'a self,
        prompt: &'a str,
        model: Option<&'a crate::session::ModelRef>,
    ) -> AdapterCall<'a, crate::generate::OneOff> {
        let (shared, prompt, model) = (self.shared.clone(), prompt.to_owned(), model.cloned());
        Box::pin(crate::generate::stoppable(move |stop| generate::answer(shared, prompt, model, stop)))
    }

    fn login_identity(&self) -> BoxFuture<'_, Option<String>> {
        self.account_identity()
    }

    fn login_mark(&self) -> BoxFuture<'_, Option<String>> {
        Box::pin(self.shared.program.login_mark())
    }

    fn account_identity(&self) -> BoxFuture<'_, Option<String>> {
        Box::pin(async {
            self.shared.program.identity().await.filter(|identity| {
                !identity.starts_with("chatgpt:") || identity.contains('/')
            })
        })
    }

    fn key_identity<'a>(&'a self, key: &'a str) -> BoxFuture<'a, Option<String>> {
        Box::pin(async move {
            (!key.trim().is_empty()).then(|| format!("api-key:{}", program::fingerprint(key.trim())))
        })
    }

    fn plan_sign_in(&self) -> BoxFuture<'_, Option<crate::roster::PlanSignIn>> {
        Box::pin(self.shared.program.plan_sign_in())
    }

    fn read_plan_limits(
        &self,
        explicit: bool,
    ) -> AdapterCall<'_, Option<crate::session::DirectPlanReading>> {
        Box::pin(async move {
            let mut accepted = None;
            let asked = kuvo_store::now_ms_u64();
            // A switch may race the first ask, or the maker may tell us an
            // app-server kept a different account. Reconcile once in this
            // demand round rather than waiting for the next manual refresh.
            for _ in 0..if explicit { 2 } else { 1 } {
                let Some((started_as, identity)) = self.shared.program.plan_proof().await else {
                    return Ok(None);
                };
                let answer: io::Result<Option<Value>> = async {
                    let _used = self.shared.using();
                    let server = if explicit {
                        self.shared.server().await?
                    } else if let Some(server) = self.shared.current().await {
                        server
                    } else {
                        return Ok(None);
                    };
                    if server::lock(&server.signed_in_as).as_deref() != Some(started_as.as_str())
                    {
                        return Ok(None);
                    }
                    let value = server
                        .rpc
                        .request(
                            "account/rateLimits/read",
                            Some(serde_json::json!({})),
                            Some(Duration::from_secs(20)),
                        )
                        .await
                        .map_err(io::Error::other)?;
                    // The maker may include the workspace that owns the reading.
                    // Never attach a snapshot explicitly belonging to another one,
                    // even if an app-server was changing its own sign-in.
                    let expected = identity
                        .strip_prefix("chatgpt:")
                        .and_then(|id| id.split('/').next());
                    if value["accountId"]
                        .as_str()
                        .is_some_and(|id| expected != Some(id.to_ascii_lowercase().as_str()))
                    {
                        self.shared.retire_reader(&server, &started_as).await;
                        return Ok(None);
                    }
                    if server::lock(&server.signed_in_as).as_deref() != Some(started_as.as_str()) {
                        return Ok(None);
                    }
                    let mut value = value;
                    if value.is_object() && account::snapshot_plan(&value).is_none() {
                        // planType is optional on a quota snapshot. Ask the same
                        // server which account it read, without renewing a token.
                        if let Ok(info) = server.rpc.request(
                            "account/read", Some(serde_json::json!({"refreshToken":false})),
                            Some(Duration::from_secs(10)),
                        ).await && info["account"]["type"] == "chatgpt" {
                            value["account"] = info["account"].clone();
                        }
                    }
                    Ok(Some(value))
                }
                .await;
                if matches!(&answer, Ok(None)) {
                    continue;
                }
                let Some((mark, current)) = self.shared.program.plan_proof().await else {
                    return Ok(None);
                };
                if current != identity || started_as != mark {
                    continue;
                }
                accepted = Some((mark, answer));
                break;
            }
            let Some((mark, answer)) = accepted else {
                return Ok(None);
            };
            let value = match answer {
                Ok(Some(value)) => value,
                Ok(None) => return Ok(None),
                Err(error) => {
                    eprintln!("Could not refresh Codex limits: {error}");
                    let status = if error.kind() == io::ErrorKind::TimedOut {
                        crate::session::DirectPlanStatus::TimedOut
                    } else {
                        crate::session::DirectPlanStatus::Failed
                    };
                    return Ok(Some(crate::session::DirectPlanReading::failed(
                        mark, status,
                    )));
                }
            };
            let mut windows = vec![];
            if let Some(by_id) = value["rateLimitsByLimitId"].as_object() {
                for (id, snapshot) in by_id {
                    let mut snapshot = snapshot.clone();
                    if !snapshot.is_object() {
                        continue;
                    }
                    snapshot["limitId"] = serde_json::json!(id);
                    windows.extend(account::windows(&snapshot));
                }
                if !by_id.contains_key("codex") {
                    windows.extend(account::windows(&value["rateLimits"]));
                }
            } else {
                windows.extend(account::windows(&value["rateLimits"]));
            }
            if windows.is_empty()
                && !value["rateLimits"].is_object()
                && !value["rateLimitsByLimitId"].is_object()
            {
                return Ok(Some(crate::session::DirectPlanReading::failed(
                    mark,
                    crate::session::DirectPlanStatus::Changed,
                )));
            }
            self.shared.account.record_limits(&value, &mark);
            let mut direct =
                crate::session::DirectPlanReading::windows(crate::session::PlanLimitReading {
                    windows,
                    sign_in: Some(mark),
                });
            let main = value["rateLimitsByLimitId"]
                .get("codex")
                .unwrap_or(&value["rateLimits"]);
            direct.plan = account::snapshot_plan(&value).map(account::plan_name);
            if main["credits"]["hasCredits"] == true {
                let balance = &main["credits"]["balance"];
                direct.credits = balance
                    .as_f64()
                    .or_else(|| balance.as_str()?.parse().ok())
                    .filter(|n| n.is_finite())
                    .map(|n| n.max(0.0).floor());
            }
            if let Some(count) = value["rateLimitResetCredits"]["availableCount"].as_u64() {
                let now = kuvo_store::now_ms_u64();
                let mut targets = value["rateLimitResetCredits"]["credits"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|credit| {
                        if credit["status"].as_str().is_some_and(|s| s != "available") {
                            return None;
                        }
                        let id = credit["id"].as_str()?.to_owned();
                        if id.is_empty()
                            || id.len() > 100
                            || !id
                                .bytes()
                                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
                        {
                            return None;
                        }
                        let expires_at =
                            credit["expiresAt"].as_u64().map(|n| n.saturating_mul(1000));
                        if expires_at.is_some_and(|at| at <= now) {
                            return None;
                        }
                        Some(crate::session::ResetTarget { id, expires_at })
                    })
                    .collect::<Vec<_>>();
                targets.sort_by_key(|t| t.expires_at.unwrap_or(u64::MAX));
                direct.resets = Some(crate::session::ResetInventory {
                    count: count.min(u64::from(u32::MAX)) as u32,
                    read: asked,
                    targets,
                    refills: vec![],
                    display_expiries: None,
                });
            }
            Ok(Some(direct))
        })
    }

    fn consume_plan_reset<'a>(
        &'a self,
        identity: &'a str,
        request: &'a str,
        target: &'a str,
    ) -> AdapterCall<'a, crate::session::ResetOutcome> {
        Box::pin(async move {
            use crate::session::ResetOutcome;
            let _used = self.shared.using();
            let server = match self.shared.server().await {
                Ok(server) => server,
                Err(_) => return Ok(ResetOutcome::Failed),
            };
            let Some((mark, member)) = self.shared.program.plan_proof().await else {
                return Ok(ResetOutcome::NotNow);
            };
            if member != identity
                || server::lock(&server.signed_in_as).as_deref() != Some(mark.as_str())
            {
                return Ok(ResetOutcome::NotNow);
            }
            // The server may have kept the previous login in memory. Ask it, not just
            // the credential file, before a request can spend an account's credit.
            let maker = server
                .rpc
                .request(
                    "account/rateLimits/read",
                    Some(serde_json::json!({"excludeResetCreditDetails":true})),
                    Some(Duration::from_secs(20)),
                )
                .await;
            let Some(maker) = maker
                .ok()
                .and_then(|m| m["accountId"].as_str().map(str::to_ascii_lowercase))
            else {
                return Ok(ResetOutcome::NotNow);
            };
            let expected = identity
                .strip_prefix("chatgpt:")
                .and_then(|id| id.split('/').next());
            if expected != Some(maker.as_str())
                || self
                    .shared
                    .program
                    .plan_proof()
                    .await
                    .is_none_or(|(_, raw)| raw != identity)
            {
                return Ok(ResetOutcome::NoReset);
            }
            let answer = server
                .rpc
                .request(
                    "account/rateLimitResetCredit/consume",
                    Some(serde_json::json!({"idempotencyKey":request,"creditId":target})),
                    Some(Duration::from_secs(20)),
                )
                .await;
            Ok(
                match answer.as_ref().ok().and_then(|a| a["outcome"].as_str()) {
                    Some("reset") => ResetOutcome::Reset,
                    Some("alreadyRedeemed") => ResetOutcome::AlreadyRedeemed,
                    Some("nothingToReset") => ResetOutcome::NothingToReset,
                    Some("noCredit") => ResetOutcome::MakerNoReset,
                    _ => ResetOutcome::Unknown,
                },
            )
        })
    }

    fn probe_account(&self) -> BoxFuture<'_, Result<AccountStatus, CheckFailure>> {
        Box::pin(self.shared.account.probe(&self.shared))
    }

    fn models(&self, refresh: bool) -> AdapterCall<'_, Models> {
        Box::pin(async move {
            let listed = self.shared.account.models(&self.shared, refresh).await?;
            Ok(Models { listed_at: self.shared.program.models_listed_at(), ..listed })
        })
    }

    fn known_models(&self) -> AdapterCall<'_, Models> {
        Box::pin(async move {
            let known = self.shared.account.known_models(&self.shared).await?;
            Ok(Models { listed_at: self.shared.program.models_listed_at(), ..known })
        })
    }

    /// Codex asks for its catalog again, and a fresh app-server lists it. Turns that run finish
    /// on the one before.
    fn ask_models(&self) -> AdapterCall<'_, Models> {
        Box::pin(self.shared.account.ask_models(&self.shared))
    }

    fn refresh_plan_models(&self) {
        self.shared.refresh_plan_models();
    }

    fn keep_account(&self) -> Duration {
        Duration::from_secs(30)
    }

    /// `auth.json`, and `config.toml` that says where it's kept. (One kept in the Keychain or
    /// keyring is read again only when asked for.)
    fn sign_in_files(&self) -> Vec<PathBuf> {
        let Some(home) = self.shared.program.codex_home() else {
            return Vec::new();
        };
        vec![home.join("auth.json"), home.join("config.toml")]
    }

    /// Its app-server keeps the sign-in it started with.
    fn sign_in_changed(&self) -> AdapterCall<'_, ()> {
        Box::pin(async {
            self.shared.reconcile_sign_in().await;
            Ok(())
        })
    }

    /// ChatGPT's device code works wherever its page is opened.
    fn remote_sign_in(&self) -> bool {
        true
    }

    fn compacts(&self) -> bool {
        true
    }

    fn sign_in(&self, request: Request) -> AdapterCall<'_, Arc<dyn Attempt>> {
        Box::pin(self.shared.account.sign_in(&self.shared, request))
    }

    fn sign_in_with_key(&self, key: String) -> AdapterCall<'_, ()> {
        Box::pin(self.shared.account.sign_in_with_key(&self.shared, key))
    }

    /// Its app-servers read the sign-in as they start: the next one, signed out. A turn running
    /// on it stops.
    fn sign_out(&self) -> AdapterCall<'_, ()> {
        Box::pin(async {
            self.shared.program.logout().await?;
            self.stop_all(true).await;
            self.shared.account.clear_catalog(&self.shared).await;
            Ok(())
        })
    }

    /// An added account signs out as it goes: Codex forgets the sign-in tied to its folder, the
    /// Keychain's or keyring's item too, before the folder goes.
    fn remove_credentials(&self) -> AdapterCall<'_, ()> {
        Box::pin(async {
            self.stop_all(false).await;
            if self.shared.program.added() {
                let _ = self.shared.program.logout().await;
            }
            self.shared.account.clear_catalog(&self.shared).await;
            Ok(())
        })
    }

    fn shutdown(&self) -> AdapterCall<'_, ()> {
        Box::pin(async {
            self.stop_all(false).await;
            Ok(())
        })
    }

    /// Updated by its own updater (`codex update`) where its installer put it, else by npm's.
    fn program(&self) -> Option<Definition> {
        let env = self.shared.program.environment();
        Some(Definition {
            name: "Codex".into(),
            executable: self.shared.program.own_executable(&env)?.path().to_owned(),
            npm_package: Some("@openai/codex".into()),
            native: Some(Native {
                args: vec!["update".into()],
                markers: vec!["/.codex/".into()],
                dist_tag: None,
            }),
            early: Early::here(self.shared.program.home.root(), crate::accounts::AgentKind::Codex, &["alpha"], program::build()),
        })
    }

    fn program_updated(&self) -> AdapterCall<'_, ()> {
        Box::pin(async {
            self.shared.retire_server().await;
            Ok(())
        })
    }

    /// The next resident goes on with its turns in the same held app-server: the holder keeps its
    /// lines from where the earliest began.
    fn prepare_replacement(&self) -> AdapterCall<'_, ()> {
        Box::pin(async {
            // Withdraw a not-yet-started app-server before handing over the existing ones.
            self.shared.halt();
            let threads = self
                .threads
                .lock()
                .await
                .values()
                .cloned()
                .collect::<Vec<_>>();
            for thread in &threads {
                thread.prepare_children().await?;
            }
            for server in self.shared.all_running().await {
                let Some(from) = server.earliest_turn() else {
                    server.rpc.prepare_idle().await;
                    continue;
                };
                if !server.rpc.prepare(from).await {
                    return Err(io::Error::other(
                        "Codex's holder couldn't keep its turns for the next resident.",
                    ));
                }
            }
            let threads: Vec<_> = self
                .threads
                .lock()
                .await
                .drain()
                .map(|(_, thread)| thread)
                .collect();
            let result = join_all(threads.iter().map(thread::Conversation::handover))
                .await
                .into_iter()
                .find_map(Result::err);
            self.shared.detach().await;
            result.map_or(Ok(()), Err)
        })
    }

    fn rewind_state(
        &self,
        _session: &str,
        _directory: &std::path::Path,
        state: crate::session::VendorState,
        removed: &[Value],
    ) -> Option<crate::session::VendorState> {
        rewind::plan(state, removed)
    }

    fn open_thread(&self, context: SessionContext) -> AdapterCall<'_, Arc<dyn Thread>> {
        Box::pin(async move { Ok(Arc::new(self.conversation(context).await) as Arc<dyn Thread>) })
    }

    fn open_sessions(&self) -> AdapterCall<'_, Vec<String>> {
        Box::pin(async move {
            let threads = self.threads.lock().await;
            Ok(threads.keys().cloned().collect())
        })
    }

    fn waiting_before_turn<'a>(&'a self, session: &'a str) -> BoxFuture<'a, Option<crate::roster::TurnReadiness>> {
        Box::pin(self.shared.waiting_before_turn(session))
    }

    fn keeps_working(&self, session: &str) -> AdapterCall<'_, bool> {
        let busy = self
            .shared
            .routes()
            .get(session)
            .is_some_and(|route| route.busy.load(std::sync::atomic::Ordering::Relaxed));
        Box::pin(async move { Ok(busy) })
    }

    fn close_thread(&self, session: &str) -> AdapterCall<'_, ()> {
        let session = session.to_owned();
        Box::pin(async move {
            let thread = self.threads.lock().await.remove(&session);
            match thread {
                Some(thread) if thread.is_closed() => {
                    if let Some(relay) = &self.relay {
                        relay.drop_relayed(&session, thread.holder);
                    }
                    Ok(())
                }
                Some(thread) => thread.close(false).await,
                None => Ok(()),
            }
        })
    }
}

impl Adoption for Codex {
    fn accepts(&self, record: &Record, turns: &BTreeMap<String, TurnNote>) -> bool {
        record.kind == HoldKind::JsonRpc
            && record.meta.get("kind").and_then(serde_json::Value::as_str) == Some("codex")
            && record
                .meta
                .get("provider")
                .and_then(serde_json::Value::as_str)
                == Some(&self.shared.program.provider)
            && record
                .meta
                .get("key")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("")
                .is_empty()
            && record.exited.is_none()
            && turns.values().all(|turn| turn.turn.is_some())
    }

    fn attach<'a>(
        &'a self,
        _: &'a Account,
        record: Record,
        turns: BTreeMap<String, TurnNote>,
        controller: Controller,
    ) -> AdapterCall<'a, ()> {
        Box::pin(async move {
            if record.meta.get("initialized") == Some(&Value::Bool(false)) {
                self.shared.discard(controller).await;
                return Ok(());
            }
            self.shared
                .adopt(controller, &record.program, !record.bounded_journal())
                .await?;
            if let Some(relay) = &self.relay {
                for turn in turns.values() {
                    relay.resume(&turn.session, self.pending_tools);
                }
            }
            Ok(())
        })
    }

    fn background_replay(&self, record: &Record) -> Option<u64> {
        record
            .meta
            .get("backgroundSessions")?
            .as_object()?
            .values()
            .flat_map(thread::child_checkpoints)
            .map(|child| child.from)
            .min()
    }

    fn restore_idle<'a>(
        &'a self,
        store: &'a crate::session_store::SessionStore,
        record: &'a Record,
    ) -> AdapterCall<'a, ()> {
        Box::pin(async move {
            let Some(saved) = record
                .meta
                .get("backgroundSessions")
                .and_then(Value::as_object)
            else {
                return Ok(());
            };
            let result = async {
                let active = record.turns()?;
                for (session, snapshot) in saved {
                    let parent_active = active.values().any(|turn| &turn.session == session);
                    if parent_active && thread::child_checkpoints(snapshot).is_empty() {
                        continue;
                    }
                    let Some(context) = store
                        .context(session, &self.shared.program.provider)
                        .await?
                    else {
                        continue;
                    };
                    self.conversation(context)
                        .await
                        .restore_idle(
                            snapshot.clone(),
                            store.clone(),
                            self.feed.clone(),
                            parent_active,
                        )
                        .await?;
                }
                Ok(())
            }
            .await;
            for server in self.shared.all_running().await {
                server.ready("background");
            }
            result
        })
    }

    /// A turn the resident won't take up: Codex is told to stop it, and the app-server's lines
    /// for the others come.
    fn let_go<'a>(&'a self, turn: &'a TurnNote) -> AdapterCall<'a, ()> {
        Box::pin(async move {
            if let Some(relay) = &self.relay {
                relay.drop_relayed(&turn.session, self.pending_tools);
            }
            let thread = self.threads.lock().await.get(&turn.session).cloned();
            match thread {
                Some(thread) => thread.let_go(turn.clone()).await,
                None => self.shared.let_go(turn).await,
            }
        })
    }
}

/// The two canonical Codex windows. A familiar explicit duration wins over
/// the slot it happened to arrive in; an unknown duration keeps its slot.
pub fn usage_window_slots(durations: [Option<u32>; 2]) -> Vec<(&'static str, usize, u32)> {
    [("primary", 300), ("secondary", 10080)]
        .into_iter()
        .enumerate()
        .filter_map(|(index, (id, span))| {
            let exact = durations.iter().position(|d| *d == Some(span));
            let source = exact
                .or_else(|| (!matches!(durations[index], Some(300 | 10080))).then_some(index))?;
            Some((id, source, durations[source].unwrap_or(span)))
        })
        .collect()
}

#[cfg(test)]
#[test]
fn codex_usage_window_length_takes_precedence_over_its_slot() {
    assert_eq!(
        usage_window_slots([Some(10080), None]),
        vec![("secondary", 0, 10080)]
    );
    assert_eq!(
        usage_window_slots([None, Some(300)]),
        vec![("primary", 1, 300)]
    );
    assert_eq!(
        usage_window_slots([Some(10080), Some(300)]),
        vec![("primary", 1, 300), ("secondary", 0, 10080)]
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn refreshing_the_same_account_cannot_retry_a_refused_login() {
        use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
        use serde_json::json;

        let root = tempfile::tempdir().unwrap();
        let home = Home::new(root.path().join("home")).unwrap();
        let folder = root.path().join("stand-in");
        std::fs::create_dir(&folder).unwrap();
        let account: Account = serde_json::from_value(json!({"kind":"codex","id":"work"})).unwrap();
        let agent = CodexFactory::new(home, "unused".into(), None)
            .create(&account, Some(folder.clone())).unwrap();
        let save = |user: &str, refresh: u64| {
            let claims = json!({"https://api.openai.com/auth":{
                "chatgpt_account_id":"team", "chatgpt_user_id":user
            }});
            let token = format!("e30.{}.fixture", URL_SAFE_NO_PAD.encode(claims.to_string()));
            let data = json!({"auth_mode":"chatgpt","tokens":{"account_id":"team","access_token":token},"last_refresh":refresh});
            std::fs::write(folder.join("auth.json"), data.to_string()).unwrap();
        };
        save("one", 1);
        let refused = agent.login_mark().await.unwrap();
        save("one", 100);
        assert_eq!(agent.login_mark().await.as_ref(), Some(&refused));
        save("another", 1000);
        assert_ne!(agent.login_mark().await.unwrap(), refused);
    }
}
