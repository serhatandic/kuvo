//! Cursor coding agent (`@cursor/sdk`) running in its own small pinned Bun sidecar.
//! Nothing downloads or starts until Cursor is set up or used.

pub mod bun;
pub mod folders;
mod generate;
pub(crate) mod projection;
mod settings;
mod thread;
pub(crate) use thread::ASKS_KUVO;
mod worker;

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs, io,
    path::PathBuf,
    sync::Arc,
    time::Duration,
};

use futures_util::future::{BoxFuture, join_all};
use kuvo_os::platform::{Environment, Platform, env_value};
use kuvo_store::{files, home::Home};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::Mutex;

use crate::{
    account_check::{AccountStatus, CheckFailure},
    accounts::Account,
    catalog::{Model, Models},
    codex::fingerprint,
    hold::{Controller, Directory, HoldKind, Record, TurnNote},
    program_updates::store,
    roster::{Agent, Factory},
    runtime::{AdapterCall, Adoption},
    runtime_packages::{Installer, Package, RuntimePackages},
    session::{ModelRef, SessionContext, Thread},
    sign_in::{Attempt, Request},
    tool_relay::ToolRelay,
};

pub use worker::{CURSOR_SDK as SDK_VERSION, SDK_LOCK};
use worker::{CURSOR_SDK, PREVIOUS_CURSOR_SDK};

/// 2: each model with the full sets of settings the account may run it with. An earlier list has
/// none, so it's read again.
const CATALOG_VERSION: u8 = 2;
const SIDECAR_TIMEOUT: Duration = Duration::from_secs(15);
/// 4: each conversation in a folder of its own (`folders`).
const CURSOR_ADAPTER: u64 = folders::OWN_FOLDERS;

#[derive(Clone)]
pub struct CursorFactory {
    home: Home,
    holder_binary: PathBuf,
    relay: Option<ToolRelay>,
    feed: Option<crate::feed::Feed>,
}

impl CursorFactory {
    pub fn new(home: Home, holder_binary: PathBuf, relay: Option<ToolRelay>) -> Self {
        Self {
            home,
            holder_binary,
            relay,
            feed: None,
        }
    }
    pub fn with_feed(mut self, feed: crate::feed::Feed) -> Self {
        self.feed = Some(feed);
        self
    }
}

impl Factory for CursorFactory {
    fn create(&self, account: &Account, home: Option<PathBuf>) -> io::Result<Arc<dyn Agent>> {
        let shared = Arc::new(Shared {
            home: self.home.clone(),
            holders: Directory::for_home(&self.home),
            holder_binary: self.holder_binary.clone(),
            provider: account.provider().to_string(),
            managed: home.is_some(),
            account_folder: home.unwrap_or_else(|| self.home.root().join("agents/cursor")),
            relay: self.relay.clone(),
            feed: self.feed.clone(),
            catalog_refresh: Mutex::default(),
        });
        Ok(Arc::new(Cursor {
            shared,
            threads: Mutex::default(),
        }))
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Deserialize, Serialize)]
struct CachedCatalog {
    credential: String,
    #[serde(default)]
    version: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    email: Option<String>,
    models: Vec<CachedModel>,
}

#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
struct CachedModel {
    id: String,
    name: String,
    #[serde(default)]
    aliases: Vec<String>,
    #[serde(flatten)]
    allowed: settings::Allowed,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AuthFile {
    api_key: Option<String>,
    api_key_expires_at_ms: Option<u64>,
}

pub(crate) struct Shared {
    pub home: Home,
    pub holders: Directory,
    pub holder_binary: PathBuf,
    pub provider: String,
    pub account_folder: PathBuf,
    pub managed: bool,
    pub relay: Option<ToolRelay>,
    pub feed: Option<crate::feed::Feed>,
    catalog_refresh: Mutex<()>,
}

impl Shared {
    pub fn environment(&self) -> Environment {
        let mut env: Environment = crate::login_path::agent_environment();
        worker::apply_cursor_dirs(&mut env, self.home.root());
        env
    }

    fn auth_file(&self) -> PathBuf {
        self.account_folder.join("auth.json")
    }
    fn catalog_file(&self) -> PathBuf {
        self.home
            .run()
            .join("agents/cursor/catalogs")
            .join(format!("{}.json", self.provider))
    }

    fn env_api_key(&self) -> Option<String> {
        if self.managed {
            return None;
        }
        let env: Environment = std::env::vars_os().collect();
        env_value(Platform::current(), &env, "CURSOR_API_KEY")
            .map(|v| v.to_string_lossy().trim().to_owned())
            .filter(|v| !v.is_empty())
    }

    pub fn api_key(&self) -> Option<(String, String)> {
        let (key, end) = self.key_and_end()?;
        if end.is_some_and(|at| at <= now_ms()) {
            return None;
        }
        Some((key.clone(), fingerprint(&key)))
    }

    fn key_and_end(&self) -> Option<(String, Option<u64>)> {
        if let Some(key) = self.env_api_key() {
            return Some((key, None));
        }
        let saved: AuthFile = serde_json::from_slice(&fs::read(self.auth_file()).ok()?).ok()?;
        let key = saved.api_key?.trim().to_owned();
        (!key.is_empty()).then_some((key, saved.api_key_expires_at_ms))
    }

    fn read_catalog(&self, credential: &str) -> Option<CachedCatalog> {
        let cat: CachedCatalog =
            serde_json::from_slice(&fs::read(self.catalog_file()).ok()?).ok()?;
        if cat.credential != credential {
            return None;
        }
        Some(cat)
    }

    fn write_catalog(&self, cat: &CachedCatalog) {
        let path = self.catalog_file();
        if let Some(parent) = path.parent() {
            let _ = files::private_folder(parent);
        }
        if let Ok(bytes) = serde_json::to_vec(cat) {
            let _ = files::write_atomic(&path, &bytes);
        }
    }

    pub async fn ensure_runtime(&self) -> io::Result<(bun::Resolved, PathBuf)> {
        let env = self.environment();
        let resolved_bun = bun::ensure(self.home.root(), &env).await?;
        let packages = RuntimePackages::new(
            self.home.root().join("agents/runtime"),
            self.home.root().join("agents/cache/bun"),
            Installer {
                lock: SDK_LOCK,
                program: resolved_bun.executable().to_owned(),
                leading: Vec::new(),
                env,
            },
        );
        let dir = packages
            .ensure(
                // Keep the previous SDK's native helpers available for a running
                // worker and for a rollback to the previous box release.
                &format!("cursor-{CURSOR_SDK}"),
                &[Package {
                    name: "@cursor/sdk".into(),
                    version: CURSOR_SDK.into(),
                }],
                true,
            )
            .await?;
        Ok((resolved_bun, dir))
    }

    fn save_and_cache(
        &self,
        creds: &Value,
        email: Option<String>,
        models: Option<&[Value]>,
    ) -> io::Result<()> {
        files::private_folder(&self.account_folder)?;
        files::write_atomic(&self.auth_file(), &serde_json::to_vec_pretty(creds)?)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(self.auth_file(), fs::Permissions::from_mode(0o600));
        }
        if let Some(key) = creds["apiKey"]
            .as_str()
            .map(str::trim)
            .filter(|k| !k.is_empty())
        {
            let fp = fingerprint(key);
            if let Some(list) = models {
                self.write_catalog(&build_cached_catalog(&fp, email, list));
            } else if email.is_some() {
                self.write_catalog(&CachedCatalog {
                    credential: fp,
                    version: CATALOG_VERSION,
                    email,
                    models: Vec::new(),
                });
            }
        }
        self.notify("integration.updated");
        self.notify("model.updated");
        Ok(())
    }

    fn notify(&self, kind: &str) {
        if let Some(feed) = &self.feed {
            feed.emit(
                kind,
                json!({ "integrationID": self.provider, "program": "cursor" }),
            );
        }
    }

    /// Cache only a successfully read model list, never a placeholder.
    fn accept_catalog(&self, credential: &str, raw: &Value) -> io::Result<CachedCatalog> {
        let list = raw["models"].as_array().ok_or_else(|| {
            io::Error::other("Grok Build could not list its models. Refresh models and try again.")
        })?;
        let cat = build_cached_catalog(
            credential,
            raw["userEmail"]
                .as_str()
                .map(str::to_owned)
                .or_else(|| self.read_catalog(credential).and_then(|c| c.email)),
            list,
        );
        if !self
            .api_key()
            .is_some_and(|(_, current)| current == credential)
        {
            return Err(io::Error::other(
                "Your Grok Build account changed while its models were being listed. Try again.",
            ));
        }
        if self.read_catalog(credential).as_ref() != Some(&cat) {
            self.write_catalog(&cat);
            self.notify("integration.updated");
            self.notify("model.updated");
        }
        Ok(cat)
    }

    fn catalog_params(&self, key: &str, credential: &str) -> Value {
        json!({
            "apiKey": key,
            "catalogOnly": true,
            "includeIdentity": self.read_catalog(credential).and_then(|c| c.email).is_none(),
        })
    }

    fn catalog_result(
        &self,
        credential: &str,
        raw: io::Result<Value>,
    ) -> io::Result<CachedCatalog> {
        let result = raw.and_then(|raw| self.accept_catalog(credential, &raw));
        if result.is_err()
            && self
                .api_key()
                .is_some_and(|(_, current)| current == credential)
            && let Some(mut cached) = self.read_catalog(credential)
            && !cached.models.is_empty()
        {
            // Don't claim the stale list is complete on the next non-refresh read.
            cached.models.clear();
            self.write_catalog(&cached);
            self.notify("model.updated");
        }
        result
    }

    async fn catalog(&self, refresh: bool) -> io::Result<Models> {
        let Some((key, credential)) = self.api_key() else {
            return Ok(Models::default());
        };
        Ok(self.listed(&self.current_catalog(&key, &credential, refresh).await?))
    }

    /// The kept list, where there's one this version can use.
    fn kept_catalog(&self, credential: &str) -> Option<CachedCatalog> {
        self.read_catalog(credential).filter(|cat| cat.version == CATALOG_VERSION && !cat.models.is_empty())
    }

    /// The kept list, or Cursor's own when there's none this version can use.
    async fn current_catalog(&self, key: &str, credential: &str, refresh: bool) -> io::Result<CachedCatalog> {
        let _guard = self.catalog_refresh.lock().await;
        if !refresh
            && let Some(cat) = self.kept_catalog(credential)
        {
            return Ok(cat);
        }
        let raw = self.inspect(key, credential).await;
        self.catalog_result(credential, raw)
    }

    /// Cursor's list as its service answers now. No answer leaves the list kept as it was.
    async fn ask_catalog(&self) -> io::Result<Models> {
        let _guard = self.catalog_refresh.lock().await;
        let (key, credential) =
            self.api_key().ok_or_else(|| io::Error::other("Grok Build isn't signed in here."))?;
        let raw = self.inspect(&key, &credential).await?;
        let cat = self.accept_catalog(&credential, &raw)?;
        crate::catalog::confirmed(&self.catalog_file());
        Ok(self.listed(&cat))
    }

    fn listed(&self, cat: &CachedCatalog) -> Models {
        Models { listed_at: crate::catalog::listed_at(&self.catalog_file()), ..to_models(cat) }
    }

    async fn inspect(&self, key: &str, credential: &str) -> io::Result<Value> {
        let (bun, dir) = self.ensure_runtime().await?;
        worker::call_oneshot(
            bun.executable().to_owned(),
            dir,
            self.environment(),
            "inspect",
            self.catalog_params(key, credential),
            SIDECAR_TIMEOUT,
        )
        .await?
        .map_err(|e| io::Error::other(e.message))
    }

    fn offered<'a>(&self, cat: &'a CachedCatalog, model: &ModelRef) -> io::Result<&'a CachedModel> {
        cat.models
            .iter()
            .find(|m| m.id == model.id)
            .or_else(|| cat.models.iter().find(|m| m.aliases.contains(&model.id)))
            .ok_or_else(|| io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("Grok Build no longer offers {} for this account. Choose one of its available models.", model.id),
            ))
    }

    fn validated_selection(&self, cat: &CachedCatalog, model: &ModelRef) -> io::Result<Value> {
        let offered = self.offered(cat, model)?;
        Ok(offered.allowed.selection(&offered.id, model.variant.as_deref()))
    }

    /// What to say when the picked effort isn't one the account can run the model at any more.
    /// The turn runs at the model's default, so work no one is watching goes on.
    fn withdrawn_effort(&self, cat: &CachedCatalog, model: &ModelRef) -> Option<String> {
        let offered = self.offered(cat, model).ok()?;
        let effort = model.variant.as_deref().filter(|effort| offered.allowed.withdrawn(effort))?;
        let instead = offered.allowed.default_effort().map_or_else(|| "its default".into(), |effort| format!("{effort} effort"));
        Some(format!("Your Grok Build plan doesn't run {} at {effort} effort, so it runs at {instead}.", offered.name))
    }
}

#[derive(Default)]
struct Threads {
    open: HashMap<String, Arc<thread::Conversation>>,
    held: HashMap<String, thread::Recovery>,
}

struct Cursor {
    shared: Arc<Shared>,
    threads: Mutex<Threads>,
}

impl Cursor {
    async fn stop_all(&self) -> io::Result<()> {
        let (open, held) = {
            let mut t = self.threads.lock().await;
            (
                t.open.drain().map(|(_, v)| v).collect::<Vec<_>>(),
                t.held.drain().map(|(_, v)| v).collect::<Vec<_>>(),
            )
        };
        let a = join_all(open.iter().map(|t| t.stop()))
            .await
            .into_iter()
            .filter_map(Result::err);
        let b = join_all(held.into_iter().map(thread::Recovery::stop))
            .await
            .into_iter()
            .filter_map(Result::err);
        a.chain(b).next().map_or(Ok(()), Err)
    }
}

impl Agent for Cursor {
    fn login_mark(&self) -> BoxFuture<'_, Option<String>> {
        Box::pin(async { Some(self.shared.api_key()?.1) })
    }

    fn account_identity(&self) -> BoxFuture<'_, Option<String>> {
        Box::pin(async {
            let (key, credential) = self.shared.api_key()?;
            let identity = self.key_identity(&key).await?;
            // Reject stale evidence if the local credential changed during the read.
            (self.shared.api_key()?.1 == credential).then_some(identity)
        })
    }

    fn key_identity<'a>(&'a self, key: &'a str) -> BoxFuture<'a, Option<String>> {
        Box::pin(async move {
            if key.trim().is_empty() { return None; }
            let (bun, dir) = self.shared.ensure_runtime().await.ok()?;
            let result = worker::call_oneshot(
                bun.executable().to_owned(), dir, self.shared.environment(),
                "identity", json!({"apiKey":key}), Duration::from_secs(10),
            ).await.ok()?.ok()?;
            Some(result["userId"].as_u64().map_or_else(
                || format!("key:{}", fingerprint(key)), |id| format!("cursor:{id}")
            ))
        })
    }

    fn probe_account(&self) -> BoxFuture<'_, Result<AccountStatus, CheckFailure>> {
        Box::pin(async move {
            let from_env = self.shared.env_api_key().is_some();
            let saved = self.shared.key_and_end();
            let expired = saved.as_ref().and_then(|(_, end)| *end).is_some_and(|at| at <= now_ms());
            let Some((key, sign_in_ends_at)) = saved.filter(|_| !expired) else {
                let msg = if self.shared.auth_file().is_file() {
                    "Your Grok Build sign-in expired. Sign in again."
                } else {
                    "Sign in with your Grok Build account. Kuvo downloads Grok Build's agent the first time."
                };
                return Ok(AccountStatus {
                    installed: true,
                    signed_in: false,
                    label: None,
                    identity: None,
                    sign_in_ends_at: None,
                    label_describes_method: false,
                    message: Some(msg.into()),
                    ended: expired,
                    unchecked: false,
                });
            };
            let cred = fingerprint(&key);
            let email = self.shared.read_catalog(&cred).and_then(|c| c.email);
            let label = email.clone().unwrap_or_else(|| {
                if from_env {
                    "Grok Build API key"
                } else {
                    "Grok Build account"
                }
                .into()
            });
            Ok(AccountStatus {
                installed: true,
                signed_in: true,
                label: Some(label),
                identity: Some(cred),
                sign_in_ends_at,
                label_describes_method: email.is_none(),
                message: None,
                ended: false,
                unchecked: false,
            })
        })
    }

    fn models(&self, refresh: bool) -> AdapterCall<'_, Models> {
        Box::pin(self.shared.catalog(refresh))
    }

    fn known_models(&self) -> AdapterCall<'_, Models> {
        Box::pin(async move {
            let kept = self.shared.api_key().and_then(|(_, credential)| self.shared.kept_catalog(&credential));
            Ok(kept.map(|cat| self.shared.listed(&cat)).unwrap_or_default())
        })
    }

    fn ask_models(&self) -> AdapterCall<'_, Models> {
        Box::pin(self.shared.ask_catalog())
    }

    fn can_generate(&self) -> bool {
        true
    }

    fn generate<'a>(
        &'a self,
        prompt: &'a str,
        model: Option<&'a ModelRef>,
    ) -> AdapterCall<'a, crate::generate::OneOff> {
        let (shared, prompt, model) = (self.shared.clone(), prompt.to_owned(), model.cloned());
        Box::pin(crate::generate::stoppable(move |stop| generate::answer(shared, prompt, model, stop)))
    }

    fn open_thread(&self, context: SessionContext) -> AdapterCall<'_, Arc<dyn Thread>> {
        Box::pin(async move {
            let mut t = self.threads.lock().await;
            if let Some(existing) = t.open.get(&context.session_id) {
                return Ok(existing.clone() as Arc<dyn Thread>);
            }
            let session = context.session_id.clone();
            let recovery = t.held.remove(&session);
            let conv = Arc::new(thread::Conversation::spawn(
                self.shared.clone(),
                context,
                recovery,
            ));
            t.open.insert(session, conv.clone());
            Ok(conv as Arc<dyn Thread>)
        })
    }

    fn open_sessions(&self) -> AdapterCall<'_, Vec<String>> {
        Box::pin(async move {
            let threads = self.threads.lock().await;
            Ok(threads
                .open
                .keys()
                .chain(threads.held.keys())
                .cloned()
                .collect())
        })
    }

    fn close_thread(&self, session: &str) -> AdapterCall<'_, ()> {
        let session = session.to_owned();
        Box::pin(async move {
            let (open, held) = {
                let mut t = self.threads.lock().await;
                (t.open.remove(&session), t.held.remove(&session))
            };
            if let Some(h) = held {
                h.stop().await?;
            }
            if let Some(o) = open {
                o.stop().await?;
            }
            Ok(())
        })
    }

    fn compacts(&self) -> bool {
        false
    }
    fn keep_account(&self) -> Duration {
        Duration::from_secs(60)
    }
    fn sign_in_files(&self) -> Vec<PathBuf> {
        vec![self.shared.auth_file()]
    }
    fn remote_sign_in(&self) -> bool {
        true
    }

    fn sign_in(&self, _request: Request) -> AdapterCall<'_, Arc<dyn Attempt>> {
        Box::pin(async move {
            if self.shared.env_api_key().is_some() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "CURSOR_API_KEY is set in your environment: Kuvo uses that key.",
                ));
            }
            let (bun, dir) = self.shared.ensure_runtime().await?;
            let shared = self.shared.clone();
            worker::start_login(
                bun.executable().to_owned(),
                dir,
                self.shared.environment(),
                Box::new(move |c, e, m| shared.save_and_cache(&c, e, m.as_deref())),
            )
            .await
        })
    }

    fn sign_in_with_key(&self, key: String) -> AdapterCall<'_, ()> {
        Box::pin(async move {
            let key = key.trim().to_owned();
            if key.is_empty() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "Enter a Grok Build API key.",
                ));
            }
            let (bun, dir) = self.shared.ensure_runtime().await?;
            let info = worker::call_oneshot(
                bun.executable().to_owned(),
                dir,
                self.shared.environment(),
                "inspect",
                json!({ "apiKey": key }),
                SIDECAR_TIMEOUT,
            )
            .await?
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e.message))?;
            crate::sign_in::keys::saving()?;
            let creds = json!({ "version": 1, "backendUrl": "https://api2.cursor.sh", "apiKey": key, "createdAtMs": now_ms() });
            self.shared.save_and_cache(
                &creds,
                info["userEmail"].as_str().map(str::to_owned),
                info["models"].as_array().map(Vec::as_slice),
            )
        })
    }

    fn sign_out(&self) -> AdapterCall<'_, ()> {
        Box::pin(async move {
            let _ = fs::remove_file(self.shared.auth_file());
            let _ = fs::remove_file(self.shared.catalog_file());
            let _ = self.stop_all().await;
            self.shared.notify("integration.updated");
            self.shared.notify("model.updated");
            if self.shared.env_api_key().is_some() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "Grok Build stays signed in with CURSOR_API_KEY from your shell’s environment. Remove it there to sign out.",
                ));
            }
            Ok(())
        })
    }

    fn remove_credentials(&self) -> AdapterCall<'_, ()> {
        Box::pin(async move {
            if self.shared.managed {
                let _ = fs::remove_file(self.shared.auth_file());
                let _ = fs::remove_file(self.shared.catalog_file());
            }
            Ok(())
        })
    }

    fn prepare_replacement(&self) -> AdapterCall<'_, ()> {
        Box::pin(async move {
            let open: Vec<_> = self.threads.lock().await.open.values().cloned().collect();
            join_all(open.iter().map(|t| t.prepare()))
                .await
                .into_iter()
                .find_map(Result::err)
                .map_or(Ok(()), Err)
        })
    }

    fn shutdown(&self) -> AdapterCall<'_, ()> {
        Box::pin(async move {
            let stopped = self.stop_all().await;
            // Its folder may go next: a worker still ending would make it again.
            if let Err(error) = folders::stop_workers(&self.shared.home, "provider", &self.shared.provider).await {
                eprintln!("Grok Build's account may not have stopped: {error}");
            }
            stopped
        })
    }
}

impl Adoption for Cursor {
    fn accepts(&self, record: &Record, turns: &BTreeMap<String, TurnNote>) -> bool {
        record.kind == HoldKind::JsonRpc
            && record.meta.get("kind").and_then(Value::as_str) == Some("cursor")
            && matches!(
                record.meta.get("sdk").and_then(Value::as_str),
                Some(CURSOR_SDK | PREVIOUS_CURSOR_SDK)
            )
            && record.meta.get("provider").and_then(Value::as_str) == Some(&self.shared.provider)
            && holder_session(record).is_some_and(|s| {
                (turns.is_empty() && record.exited.is_none())
                    || (turns.len() == 1 && turns.values().all(|n| n.session == s))
            })
    }

    fn attach<'a>(
        &'a self,
        _: &'a Account,
        record: Record,
        mut turns: BTreeMap<String, TurnNote>,
        controller: Controller,
    ) -> AdapterCall<'a, ()> {
        Box::pin(async move {
            let session = holder_session(&record)
                .ok_or_else(|| io::Error::other("Grok Build holder has no saved session."))?
                .to_owned();
            let note = turns.pop_first().map(|(_, n)| n);
            let mut t = self.threads.lock().await;
            if t.open.contains_key(&session) || t.held.contains_key(&session) {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "This conversation already has a Grok Build holder.",
                ));
            }
            // The predecessor uses the same sidecar line protocol; finish
            // its current turn, then let a new worker load this release's sidecar and SDK.
            // COMPAT(2027-03-11): Recognize Cursor holders without bounded journals. Goes once no supported old holder can remain or be resumed.
            let legacy_holder = !record.bounded_journal();
            // One that kept its conversation with all others' isn't gone on with: at rest it stops
            // now, so what they shared can go (`folders::retire_shared`).
            let shared_folder = !folders::keeps_own_folders(&record.meta);
            let outdated = legacy_holder
                || record.meta.get("sdk").and_then(Value::as_str) != Some(CURSOR_SDK)
                || record.meta.get("cursorAdapter").and_then(Value::as_u64) != Some(CURSOR_ADAPTER)
                || store::is_outdated_executable(self.shared.home.root(), "bun", &record.program);
            let idle = note.is_none();
            let tools = self.shared.relay.as_ref().map(|relay| relay.resume_held(&session));
            let recovery = thread::Recovery::new(controller, note, record.meta, outdated, tools);
            if (legacy_holder || shared_folder) && idle {
                drop(t);
                recovery.stop().await?;
            } else {
                t.held.insert(session, recovery);
            }
            Ok(())
        })
    }

    fn let_go<'a>(&'a self, turn: &'a TurnNote) -> AdapterCall<'a, ()> {
        Box::pin(async move {
            let (held, open) = {
                let mut t = self.threads.lock().await;
                let h = t
                    .held
                    .get(&turn.session)
                    .is_some_and(|r| r.holds(turn))
                    .then(|| t.held.remove(&turn.session))
                    .flatten();
                (h, t.open.get(&turn.session).cloned())
            };
            if let Some(h) = held {
                return h.stop().await;
            }
            if let Some(o) = open {
                o.let_go(turn.clone()).await?;
            }
            Ok(())
        })
    }
}

fn holder_session(record: &Record) -> Option<&str> {
    let id = record.meta.get("session")?.as_str()?;
    (id.starts_with("ses_")
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-')))
    .then_some(id)
}

fn build_cached_catalog(credential: &str, email: Option<String>, list: &[Value]) -> CachedCatalog {
    let (mut seen, mut models) = (HashSet::new(), Vec::new());
    for info in list {
        let Some(id) = info["id"].as_str().filter(|s| !s.is_empty()) else {
            continue;
        };
        if !seen.insert(id.to_owned()) {
            continue;
        }
        models.push(CachedModel {
            id: id.to_owned(),
            name: info["displayName"].as_str().unwrap_or(id).to_owned(),
            aliases: info["aliases"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect(),
            allowed: settings::Allowed::read(info),
        });
    }
    // Auto is a real SDK model (or alias), not an omitted local model.
    if let Some(pos) = models.iter().position(|m| m.id == "auto").or_else(|| {
        models.iter().position(|m| {
            m.name.eq_ignore_ascii_case("Auto") || m.aliases.iter().any(|a| a == "auto")
        })
    }) {
        let mut auto = models.remove(pos);
        auto.name = "Auto".into();
        for alias in ["auto", "default"] {
            if auto.id != alias
                && !models
                    .iter()
                    .any(|m| m.id == alias || m.aliases.iter().any(|a| a == alias))
                && !auto.aliases.iter().any(|a| a == alias)
            {
                auto.aliases.push(alias.into());
            }
        }
        models.insert(0, auto);
    }
    CachedCatalog {
        credential: credential.to_owned(),
        version: CATALOG_VERSION,
        email,
        models,
    }
}

fn to_models(cat: &CachedCatalog) -> Models {
    Models {
        generation: None,
        complete: true,
        models: cat
            .models
            .iter()
            .map(|m| Model {
                id: m.id.clone(),
                name: m.name.clone(),
                aliases: m.aliases.clone(),
                efforts: m.allowed.efforts.clone(),
                default_effort: m.allowed.default_effort(),
                context: Some(0),
                ..Model::default()
            })
            .collect(),
        ..Default::default()
    }
}

use kuvo_store::now_ms_u64 as now_ms;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_catalog_with_default_first_and_effort_parameters() {
        let raw = vec![
            json!({ "id": "composer-2", "displayName": "Composer 2", "parameters": [{ "id": "reasoning_effort", "values": [{ "value": "low" }, { "value": "high" }] }] }),
            json!({ "id": "default", "displayName": "Auto" }),
            json!({ "id": "composer-2", "displayName": "Duplicate" }),
        ];
        let cat = build_cached_catalog("fp1", Some("user@example.com".into()), &raw);
        assert_eq!(
            (
                cat.models.len(),
                cat.models[0].id.as_str(),
                cat.models[0].name.as_str()
            ),
            (2, "default", "Auto")
        );
        assert_eq!(
            cat.models[1].allowed.selection("composer-2", Some("low")),
            json!({ "id": "composer-2", "params": [{ "id": "reasoning_effort", "value": "low" }] })
        );
        let models = to_models(&cat);
        assert!(models.complete && models.models[1].efforts == vec!["low", "high"]);
    }
}
