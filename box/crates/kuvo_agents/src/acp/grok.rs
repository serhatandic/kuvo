//! Grok's CLI: your own `grok`, signed in with `grok login` (SuperGrok, or an xAI key in
//! XAI_API_KEY), its conversations in `grok agent stdio` processes speaking ACP with `x.ai`
//! extensions: its background tasks, its own end of a prompt, its questions and its plan.

use std::{
    collections::HashMap,
    io,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex as Plain,
        atomic::{AtomicU64, Ordering},
    },
};

use futures_util::future::BoxFuture;
use kuvo_os::{platform::Environment, process::Spawn};
use kuvo_protocol::approval::Asks;
use kuvo_store::home::Home;
use serde_json::{Map, Value, json};

use crate::{
    account_check::{AccountStatus, CheckFailure},
    accounts::AgentKind,
    catalog::Models,
    hold::{HoldKind, Limits, Metadata, Start},
    program_updates::{Build, Definition, Early, Native, node_platform},
    rpc::Rpc,
    runtime::AdapterCall,
    session_view::Compaction,
    sign_in::{Attempt, Request, command as sign_in},
};

use super::{
    flavour::{Extension, Flavour, Launch, Mode, OwnAnswer, OwnRequest, Question, Task},
    local::{self, Catalog, Listed},
    server::lock,
    wire::{Capabilities, Setup},
};

/// What Grok asks before it does it: a change, a page, and a command unless it only looks.
pub(crate) const ASKS_KUVO: Asks = Asks { before: &["shell", "edit", "webfetch"], looks: false };

/// A Grok account's sign-in, read without starting Grok.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum GrokSecret {
    /// `XAI_API_KEY` from the environment, which Grok takes first, for every account.
    ApiKey(String),
    /// What `grok login` keeps in its home's `auth.json`.
    SignedIn {
        key: String,
        id_token: Option<String>,
    },
}

impl GrokSecret {
    /// Its name in catalogs and launches: never the secret.
    pub fn credential(&self) -> String {
        match self {
            Self::ApiKey(key) => format!("key:{}", local::fingerprint(key)),
            Self::SignedIn { key, .. } => local::fingerprint(key),
        }
    }
}

/// The sign-in a Grok account runs on (`managed`: an added account's own home), as Accounts reads
/// it.
pub fn grok_secret(managed: Option<&Path>) -> Option<GrokSecret> {
    secret(&local::environment(), managed)
}

/// Whether Grok's CLI is on this computer, as Accounts finds it: it isn't run.
pub fn grok_installed() -> bool {
    executable(&local::environment()).is_some()
}

/// Grok's npm package for this computer: one program, packed small.
fn build() -> Option<Build> {
    let program = if cfg!(windows) { "grok.exe" } else { "grok" };
    Some(Build {
        package: format!("@xai-official/grok-{}", node_platform()?),
        suffix: String::new(),
        part: format!("package/bin/{program}.br"),
        entry: program.into(),
    })
}

/// The computer's own.
fn executable(env: &Environment) -> Option<kuvo_os::platform::Executable> {
    local::program("grok", &[".grok/bin", ".local/bin"], env)
}

/// Its home (GROK_HOME): an added account's own folder, else yours.
pub(crate) fn grok_home(env: &Environment, managed: Option<&Path>) -> Option<PathBuf> {
    if let Some(home) = managed {
        return Some(home.to_owned());
    }
    let user = local::user_home(env);
    match local::variable(env, "GROK_HOME") {
        Some(set) if set == "~" => user,
        Some(set) => match set.strip_prefix("~/") {
            Some(rest) => user.map(|home| home.join(rest)),
            None => Some(set.into()),
        },
        None => user.map(|home| home.join(".grok")),
    }
}

fn api_key(env: &Environment) -> Option<String> {
    local::variable(env, "XAI_API_KEY")
}

/// `XAI_API_KEY`, else the first entry of its home's `auth.json` with a key.
fn secret(env: &Environment, managed: Option<&Path>) -> Option<GrokSecret> {
    if let Some(key) = api_key(env) {
        return Some(GrokSecret::ApiKey(key));
    }
    let bytes = std::fs::read(grok_home(env, managed)?.join("auth.json")).ok()?;
    let entries: Map<String, Value> = serde_json::from_slice(&bytes).ok()?;
    entries.values().find_map(|entry| {
        let key = entry["key"]
            .as_str()
            .map(str::trim)
            .filter(|key| !key.is_empty())?;
        let id_token = entry["id_token"].as_str().map(str::to_owned);
        Some(GrokSecret::SignedIn {
            key: key.to_owned(),
            id_token,
        })
    })
}
/// How much a Grok model holds before it says.
const CONTEXT: u64 = 256_000;
/// The efforts every Grok model has, before a session says.
const EFFORTS: [&str; 3] = ["low", "medium", "high"];

pub(super) struct Grok {
    home: Home,
    provider: String,
    /// An added account's own GROK_HOME.
    managed: Option<PathBuf>,
    /// Kuvo's own program, which its pre-tool-use hook runs.
    holder_binary: PathBuf,
    feed: Option<crate::feed::Feed>,
    prompts: AtomicU64,
    /// How much each model holds, as Grok said in a turn.
    windows: Plain<HashMap<String, u64>>,
}

impl Grok {
    pub fn new(
        home: Home,
        provider: String,
        managed: Option<PathBuf>,
        holder_binary: PathBuf,
        feed: Option<crate::feed::Feed>,
    ) -> Self {
        Self {
            home,
            provider,
            managed,
            holder_binary,
            feed,
            prompts: AtomicU64::new(0),
            windows: Plain::default(),
        }
    }

    fn environment(&self) -> Environment {
        let mut env = local::environment();
        if !crate::program_updates::may_update_itself(self.home.root(), "grok") {
            env.insert("GROK_DISABLE_AUTOUPDATER".into(), "1".into());
        }
        if let Some(home) = &self.managed {
            env.retain(|name, _| !name.eq_ignore_ascii_case("GROK_HOME"));
            env.insert("GROK_HOME".into(), home.as_os_str().into());
        }
        env
    }

    /// The one Kuvo runs: an early version taken here, else the computer's own.
    fn executable(&self, env: &Environment) -> Option<kuvo_os::platform::Executable> {
        Some(crate::program_updates::in_use(self.home.root(), "grok", executable(env)?, env))
    }

    fn secret(&self, env: &Environment) -> Option<GrokSecret> {
        secret(env, self.managed.as_deref())
    }

    fn catalog_file(&self) -> PathBuf {
        Catalog::file(&self.home, "grok", &self.provider)
    }

    fn context(&self, model: &str) -> u64 {
        lock(&self.windows).get(model).copied().unwrap_or(CONTEXT)
    }

    fn told(&self, kind: &str) {
        if let Some(feed) = &self.feed {
            feed.emit(kind, json!({"program": "grok"}));
        }
    }

    /// The share of the model's window Grok summarizes at, from "Summarize long conversations at".
    fn threshold(&self, model: &str, mode: &Mode) -> Option<u64> {
        let Compaction::At(tokens) = Compaction::for_session(self.home.root(), &mode.session, mode.bot) else {
            return None;
        };
        let window = lock(&self.windows).get(model).copied().filter(|w| *w > 0)?;
        Some(crate::session_view::grok_percent(u64::from(tokens), window))
    }

    fn mode_args(mode: &Mode) -> (Vec<&'static str>, Vec<&'static str>) {
        if mode.read_only {
            (vec!["--permission-mode", "plan"], vec![])
        } else if mode.approve_all {
            (vec![], vec!["--always-approve"])
        } else {
            (vec!["--permission-mode", "default"], vec![])
        }
    }

    fn command(&self, request: &Request) -> io::Result<sign_in::Options> {
        self.command_with_environment(request, self.environment())
    }

    fn command_with_environment(
        &self,
        request: &Request,
        env: Environment,
    ) -> io::Result<sign_in::Options> {
        let executable = self.executable(&env).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                "Install Grok in Settings › Accounts first.",
            )
        })?;
        let mut spawn = Spawn::new(executable.path(), env);
        spawn.executable = executable;
        let device = request.remote && !request.browser_return;
        spawn.args = if device {
            vec!["login".into(), "--device-auth".into()]
        } else {
            vec!["login".into()]
        };
        spawn.cwd = Some(self.home.root().to_owned());
        let scratch = self.home.run().join("agents/tmp");
        kuvo_store::files::private_folder(&scratch)?;
        let confirm = Self {
            home: self.home.clone(),
            provider: self.provider.clone(),
            managed: self.managed.clone(),
            holder_binary: self.holder_binary.clone(),
            feed: None,
            prompts: AtomicU64::new(0),
            windows: Plain::default(),
        };
        let feed = self.feed.clone();
        Ok(sign_in::Options {
            spawn,
            temporary: scratch,
            printed_page: device,
            code_prompt: None,
            instructions: if device {
                "Open Grok's page, sign in, and enter the code it shows here."
            } else {
                "Finish signing in to Grok in your browser."
            },
            code_instructions: "Open Grok's page, sign in, and enter the code it shows here.",
            user_code: Some(device_code),
            confirm: Box::new(move || confirm.credential().is_some()),
            completed: Box::new(move || {
                if let Some(feed) = feed {
                    feed.emit("integration.updated", json!({"program": "grok"}));
                }
            }),
        })
    }
}

/// The models `grok models` prints (`* id (default)`, `- id`), each as the answer Grok kept names
/// it. Thinking levels it doesn't say stay as a session last said them.
fn asked_catalog(
    printed: &str,
    answer: &Value,
    credential: String,
    previous: Option<&Catalog>,
) -> Option<Catalog> {
    let mut current = previous.and_then(|catalog| catalog.current.clone());
    let mut models = Vec::new();
    for line in printed.lines() {
        let Some((mark, rest)) = line.trim().split_once(' ') else { continue };
        let Some(id) = rest.split_whitespace().next().filter(|_| matches!(mark, "*" | "-")) else {
            continue;
        };
        let Some(info) = answer["models"].get(id).map(|model| &model["info"]) else { continue };
        if mark == "*" {
            current = Some(id.to_owned());
        }
        let before = previous.and_then(|catalog| catalog.models.iter().find(|model| model.id == id));
        let said: Option<Vec<String>> = info["reasoning_efforts"].as_array().map(|levels| {
            levels
                .iter()
                .filter_map(|level| level.as_str().or_else(|| level["value"].as_str()))
                .map(str::to_owned)
                .collect()
        });
        models.push(Listed {
            id: id.to_owned(),
            name: info["name"].as_str().unwrap_or(id).to_owned(),
            efforts: before
                .map(|model| model.efforts.clone())
                .or(said)
                .unwrap_or_else(|| EFFORTS.map(String::from).to_vec()),
            effort: before.and_then(|model| model.effort.clone()),
        });
    }
    (!models.is_empty()).then_some(Catalog { credential: Some(credential), current, models })
}

/// The code `grok login --device-auth` prints: groups of capitals and digits joined by dashes.
fn device_code(said: &str) -> Option<String> {
    said.split(|c: char| !(c.is_ascii_alphanumeric() || c == '-'))
        .find_map(|word| {
            let groups: Vec<_> = word.split('-').collect();
            let code = groups.len() >= 2
                && groups.iter().all(|group| {
                    group.len() >= 4
                        && group
                            .bytes()
                            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
                });
            code.then(|| word.to_owned())
        })
}

impl Flavour for Grok {
    fn kind(&self) -> AgentKind {
        AgentKind::Grok
    }

    fn name(&self) -> &'static str {
        "Grok"
    }

    /// From what Grok keeps of its sign-in: Grok isn't started.
    fn probe(&self) -> BoxFuture<'_, Result<AccountStatus, CheckFailure>> {
        Box::pin(async move {
            let env = self.environment();
            let installed = self.executable(&env).is_some();
            let secret = self.secret(&env);
            let key = matches!(secret, Some(GrokSecret::ApiKey(_)));
            let signed_in = installed && secret.is_some();
            let message = if !installed {
                Some("Install Grok's CLI, then sign in here.".into())
            } else if !signed_in {
                Some("Sign in to Grok with your SuperGrok plan.".into())
            } else {
                None
            };
            Ok(AccountStatus {
                installed,
                signed_in,
                label: signed_in.then(|| if key { "xAI API key" } else { "grok.com" }.into()),
                identity: self.credential(),
                label_describes_method: signed_in,
                message,
                ended: false,
                unchecked: false,
            })
        })
    }

    /// As a conversation's turn last listed them: Grok isn't started to list them.
    fn models(&self, _refresh: bool) -> AdapterCall<'_, Models> {
        Box::pin(async move {
            let credential = self.credential();
            let file = self.catalog_file();
            let catalog =
                tokio::task::spawn_blocking(move || Catalog::read(&file, credential.as_deref()))
                    .await
                    .map_err(io::Error::other)?;
            Ok(match catalog {
                Some(catalog) => Models {
                    listed_at: crate::catalog::listed_at(&self.catalog_file()),
                    ..local::models(&catalog, |model| self.context(model), str::to_owned)
                },
                None => {
                    let mut models = local::provisional("Grok");
                    for model in &mut models.models {
                        model.efforts = EFFORTS.map(String::from).to_vec();
                        model.context = Some(CONTEXT);
                    }
                    models
                }
            })
        })
    }

    /// `grok models` asks xAI again without a session. It keeps the answer in its home, and names
    /// the models built into it when there's none: only a kept answer counts.
    fn ask_models(&self) -> AdapterCall<'_, Models> {
        Box::pin(async move {
            let env = self.environment();
            let unanswered = || io::Error::other("Grok couldn't list its models.");
            let executable = self.executable(&env).ok_or_else(unanswered)?;
            let credential = self.credential().ok_or_else(unanswered)?;
            let kept = grok_home(&env, self.managed.as_deref())
                .ok_or_else(unanswered)?
                .join("models_cache.json");
            let ran = crate::program_updates::run_in(
                executable.path(),
                &["models".into()],
                env,
                Some(self.home.root()),
                std::time::Duration::from_secs(30),
            )
            .await
            .filter(|ran| ran.success)
            .ok_or_else(unanswered)?;
            crate::catalog::maker_answered(&kept)?;
            let answer: Value = serde_json::from_slice(&tokio::fs::read(&kept).await?)?;
            if self.credential().as_deref() != Some(credential.as_str()) {
                return Err(unanswered());
            }
            let file = self.catalog_file();
            let previous = Catalog::read(&file, Some(&credential));
            let catalog = asked_catalog(&ran.stdout, &answer, credential, previous.as_ref())
                .ok_or_else(unanswered)?;
            if catalog.write(&file) {
                self.told("model.updated");
            } else {
                crate::catalog::confirmed(&file);
            }
            self.models(false).await
        })
    }

    fn sign_in(&self, request: Request) -> AdapterCall<'_, Arc<dyn Attempt>> {
        Box::pin(async move {
            let options = self.command(&request)?;
            sign_in::start(options).await
        })
    }

    /// `grok logout`. A key from your shell's environment keeps it signed in: said so.
    fn sign_out(&self) -> AdapterCall<'_, ()> {
        Box::pin(async move {
            let env = self.environment();
            let key = api_key(&env).is_some();
            if let Some(executable) = self.executable(&env) {
                let cwd = self.home.root().to_owned();
                let done = tokio::task::spawn_blocking(move || {
                    local::run(executable, env, &["logout"], &cwd)
                })
                .await
                .map_err(io::Error::other)?;
                if !key && !done.unwrap_or(false) {
                    return Err(io::Error::other("Grok couldn't sign out."));
                }
            }
            self.told("integration.updated");
            if key {
                return Err(io::Error::other(
                    "Grok stays signed in with XAI_API_KEY from your shell’s environment. Remove it there to sign out.",
                ));
            }
            Ok(())
        })
    }

    /// An added account signs out as it goes, before its folder goes.
    fn remove_credentials(&self) -> AdapterCall<'_, ()> {
        Box::pin(async move {
            let env = self.environment();
            if self.managed.is_some()
                && let Some(executable) = self.executable(&env)
            {
                let cwd = self.home.root().to_owned();
                let _ = tokio::task::spawn_blocking(move || {
                    local::run(executable, env, &["logout"], &cwd)
                })
                .await;
            }
            Ok(())
        })
    }

    /// Its own installer puts it in `~/.grok`: `grok update`; npm's otherwise.
    fn program(&self) -> Option<Definition> {
        let env = self.environment();
        Some(Definition {
            name: "Grok's CLI".into(),
            executable: executable(&env)?.path().to_owned(),
            npm_package: Some("@xai-official/grok".into()),
            native: Some(Native {
                args: vec!["update".into()],
                markers: vec!["/.grok/".into()],
                dist_tag: None,
            }),
            early: Early::here(self.home.root(), AgentKind::Grok, &["alpha"], build()),
        })
    }

    fn inherited_identity(&self) -> Option<String> {
        match self.secret(&self.environment())? {
            GrokSecret::ApiKey(key) => Some(format!("key:{}", local::fingerprint(&key))),
            _ => None,
        }
    }

    fn account_identity(&self) -> Option<String> {
        let secret = self.secret(&self.environment())?;
        match secret {
            GrokSecret::ApiKey(key) => Some(format!("key:{}", local::fingerprint(&key))),
            GrokSecret::SignedIn { key, id_token } => local::jwt_subject(&key)
                .or_else(|| id_token.as_deref().and_then(local::jwt_subject))
                .map(|id| format!("xai:{id}")),
        }
    }

    fn credential(&self) -> Option<String> {
        let env = self.environment();
        self.secret(&env).map(|secret| secret.credential())
    }

    fn sign_in_files(&self) -> Vec<PathBuf> {
        let env = self.environment();
        grok_home(&env, self.managed.as_deref())
            .map(|home| home.join("auth.json"))
            .into_iter()
            .collect()
    }

    fn custom_subagents(
        &self,
        subagents: &crate::custom_subagents::Subagents,
    ) -> io::Result<super::flavour::CustomLaunch> {
        let plugin = subagents.grok(self.home.root(), Some(&self.holder_binary))?;
        let key = plugin
            .as_ref()
            .map(|path| path.to_string_lossy().into_owned())
            .unwrap_or_default();
        Ok(super::flavour::CustomLaunch {
            key,
            plugin,
            config: None,
        })
    }

    fn skills(&self, set: &crate::skills::SkillSet) -> io::Result<(Option<PathBuf>, String)> {
        let plugin = set.grok_plugin(&self.home)?;
        let key = plugin
            .as_ref()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        Ok((plugin, key))
    }

    fn launch_key(&self, mode: &Mode, _directory: &Path, model: &str) -> io::Result<String> {
        let mut key = json!({"mode": Self::mode_args(mode), "credential": self.credential(), "threshold": self.threshold(model, mode)});
        if !mode.custom.key.is_empty() {
            key["subagents"] = json!(mode.custom.key);
        }
        if !mode.skills_key.is_empty() {
            key["skills"] = json!(mode.skills_key);
        }
        if mode.bot {
            key["bot"] = json!(true);
        }
        Ok(key.to_string())
    }

    fn launch(&self, mode: &Mode, _directory: &Path, model: &str) -> io::Result<Launch> {
        let mut env = self.environment();
        // (The server's `prepare` gives the early version instead, where one's in use.)
        let executable = executable(&env).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                "Install Grok in Settings › Accounts first.",
            )
        })?;
        if let Some(percent) = self.threshold(model, mode) {
            env.insert(
                "GROK_AUTO_COMPACT_THRESHOLD_PERCENT".into(),
                percent.to_string().into(),
            );
        }
        let (before, after) = Self::mode_args(mode);
        let mut command: Vec<PathBuf> = vec![executable.path().into()];
        command.extend(before.into_iter().map(Into::into));
        // A bot has one memory, Kuvo Code's: Grok's own cross-session memory is off for its
        // process (bots get one of their own), and only for bots.
        if mode.bot {
            command.push("--no-memory".into());
        }
        command.push("agent".into());
        if let Some(plugin) = &mode.skills {
            command.extend(["--plugin-dir".into(), plugin.clone()]);
        }
        if let Some(plugin) = &mode.custom.plugin {
            command.extend(["--plugin-dir".into(), plugin.clone()]);
        }
        command.extend(after.into_iter().map(Into::into));
        command.push("stdio".into());
        let scratch = self.home.run().join("agents/tmp");
        kuvo_store::files::private_folder(&scratch)?;
        let mut meta = Metadata::new();
        if let Some(plugin) = &mode.skills {
            meta.insert("kuvoSkillSets".into(), json!([plugin]));
        }
        Ok(Launch {
            start: Start {
                command,
                cwd: Some(scratch),
                env,
                kind: HoldKind::JsonRpc,
                meta,
                limits: Limits::default(),
                portable_requests: None,
            },
            temporary: None,
            credential: self.credential(),
        })
    }

    fn initialize_meta(&self) -> Option<Value> {
        Some(json!({"clientType": "extension"}))
    }

    fn auth_method(&self, _: &Capabilities) -> Option<String> {
        Some(
            if api_key(&self.environment()).is_some() {
                "xai.api_key"
            } else {
                "cached_token"
            }
            .into(),
        )
    }

    /// It summarizes when sent `/compact`.
    fn compacts(&self) -> bool {
        true
    }

    /// It can't go on after a stop.
    fn restarts_after_stop(&self) -> bool {
        true
    }

    /// `grok agent stdio` takes `_x.ai/interject` into a running turn, delivered at its next
    /// safe point.
    fn steers_mid_turn(&self) -> bool {
        true
    }

    fn select_model<'a>(
        &'a self,
        rpc: &'a Rpc,
        session: &'a str,
        model: &'a str,
        variant: Option<&'a str>,
        setup: &'a mut Setup,
        _credential: Option<&'a str>,
    ) -> BoxFuture<'a, io::Result<()>> {
        Box::pin(async move {
            if model != local::DEFAULT_MODEL && setup.get("models")["currentModelId"] != model {
                rpc.request(
                    "session/set_model",
                    Some(json!({"sessionId": session, "modelId": model})),
                    Some(std::time::Duration::from_secs(30)),
                )
                .await?;
                if let Some(models) = setup.0.get_mut("models").and_then(Value::as_object_mut) {
                    models.insert("currentModelId".into(), model.into());
                }
            }
            // Its reasoning effort: the one you picked, or (after one was) the model's own.
            let Some(option) = setup.option("reasoning_effort", "thought_level").cloned() else {
                return Ok(());
            };
            let described = setup.get("models")["availableModels"]
                .as_array()
                .and_then(|models| models.iter().find(|info| info["modelId"] == model))
                .and_then(|info| info["_meta"]["reasoningEffort"].as_str())
                .map(str::to_owned);
            let chosen = setup.get("kuvoEffort").as_str().map(str::to_owned);
            let wanted = match variant {
                Some(variant) => Some(variant.to_owned()),
                None if chosen.is_some() => {
                    described.or_else(|| setup.get("kuvoEffortBefore").as_str().map(str::to_owned))
                }
                None => None,
            };
            let key = format!("{model}:{}", variant.unwrap_or(""));
            let Some(wanted) = wanted else { return Ok(()) };
            if chosen.as_deref() == Some(key.as_str()) {
                return Ok(());
            }
            if chosen.is_none() && setup.get("kuvoEffortBefore").is_null() {
                setup.set("kuvoEffortBefore", option["currentValue"].clone());
            }
            let params = json!({"sessionId": session, "configId": option["id"], "value": wanted});
            rpc.request(
                "session/set_config_option",
                Some(params),
                Some(std::time::Duration::from_secs(30)),
            )
            .await?;
            if variant.is_some() {
                setup.set("kuvoEffort", key);
            } else {
                setup.0.remove("kuvoEffort");
            }
            Ok(())
        })
    }

    fn prompt_meta(&self) -> Option<Value> {
        let id = format!(
            "kuvo-prompt-{}",
            self.prompts.fetch_add(1, Ordering::Relaxed) + 1
        );
        Some(json!({"promptId": id, "requestId": id}))
    }

    fn extension(&self, method: &str, params: &Value) -> Option<Extension> {
        match method.trim_start_matches('_') {
            "x.ai/session/update" if params["update"]["sessionUpdate"] == "background_tasks" => {
                let tasks = params["update"]["tasks"].as_array()?;
                let text = |task: &Value, key: &str| task[key].as_str().map(str::to_owned);
                let tasks = tasks
                    .iter()
                    .filter(|task| task["task_id"].is_string() && task["status"] == "running")
                    .map(|task| Task {
                        id: text(task, "task_id").unwrap_or_default(),
                        command: text(task, "command"),
                        description: text(task, "description"),
                        kind: text(task, "kind"),
                        started: task["started_at"]
                            .as_str()
                            .and_then(|at| at.parse::<jiff::Timestamp>().ok())
                            .map(|at| at.as_millisecond().max(0) as u64),
                        output_file: text(task, "output_file"),
                    })
                    .collect();
                Some(Extension::Background {
                    session: params["sessionId"].as_str().map(str::to_owned),
                    tasks,
                    replayed: params["_meta"]["isReplay"] == true,
                })
            }
            "x.ai/session/prompt_complete" => {
                let prompt = params["promptId"].as_str().map(str::to_owned);
                let stop = params["stopReason"]
                    .as_str()
                    .unwrap_or("end_turn")
                    .to_owned();
                let error = match stop.as_str() {
                    "rate_limit" => Some("You've reached your Grok usage limit for now.".into()),
                    "error" => Some(
                        params["agentResult"]
                            .as_str()
                            .unwrap_or("Grok stopped with an error.")
                            .into(),
                    ),
                    _ => None,
                };
                let own = prompt
                    .as_deref()
                    .is_some_and(|prompt| prompt.starts_with("task-completed-"));
                Some(Extension::PromptComplete {
                    own,
                    stop,
                    error,
                    prompt,
                })
            }
            _ => None,
        }
    }

    fn own_request(&self, method: &str, params: &Value) -> Option<OwnRequest> {
        let call = if params["params"].is_object() {
            &params["params"]
        } else {
            params
        };
        match method.trim_start_matches('_') {
            "x.ai/ask_user_question" => Some(OwnRequest::Questions {
                tool_call: call["toolCallId"].as_str().map(str::to_owned),
                questions: call["questions"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .enumerate()
                    .map(|(index, question)| Question {
                        id: question["id"]
                            .as_str()
                            .map_or_else(|| format!("q{index}"), str::to_owned),
                        question: question["question"].as_str().unwrap_or("").into(),
                        header: question["header"]
                            .as_str()
                            .map(str::to_owned)
                            .or_else(|| Some(format!("Question {}", index + 1))),
                        options: question["options"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(|option| {
                                Some((
                                    option["label"].as_str()?.to_owned(),
                                    option["description"].as_str().map(str::to_owned),
                                ))
                            })
                            .collect(),
                        multiple: question["multiSelect"] == true,
                    })
                    .collect(),
            }),
            "x.ai/exit_plan_mode" => Some(OwnRequest::ExitPlan {
                plan: ["plan", "planText", "content"].iter().find_map(|key| {
                    call[*key]
                        .as_str()
                        .filter(|plan| !plan.trim().is_empty())
                        .map(str::to_owned)
                }),
            }),
            _ => None,
        }
    }

    fn answer_own(&self, request: &OwnRequest, answer: OwnAnswer) -> Value {
        match request {
            OwnRequest::Questions { questions, .. } => {
                let (values, words) = match answer {
                    OwnAnswer::Answered(values) => (values, None),
                    OwnAnswer::Declined(None) => return json!({"outcome": "cancelled"}),
                    // (Turned down by its box with words: that's what it hears.)
                    OwnAnswer::Declined(words) => (Map::new(), words),
                };
                let answers: Map<String, Value> = questions
                    .iter()
                    .map(|question| {
                        let said = match values.get(&question.id) {
                            Some(Value::Array(list)) => list
                                .iter()
                                .map(|value| {
                                    value
                                        .as_str()
                                        .map_or_else(|| value.to_string(), str::to_owned)
                                })
                                .collect(),
                            Some(Value::Null) | None => words.clone().into_iter().collect(),
                            Some(value) => vec![
                                value
                                    .as_str()
                                    .map_or_else(|| value.to_string(), str::to_owned),
                            ],
                        };
                        (question.question.clone(), json!(said))
                    })
                    .collect();
                json!({"outcome": "accepted", "answers": answers})
            }
            OwnRequest::ExitPlan { .. } => {
                json!({"outcome": "abandoned", "feedback": "The plan is shown to the user. Stop here and wait: they'll switch out of plan mode and ask you to build it when they're ready."})
            }
        }
    }

    fn note_context(&self, model: &str, size: u64) {
        let changed = lock(&self.windows).insert(model.into(), size) != Some(size);
        if changed {
            self.told("model.updated");
        }
    }

    /// Keeps the models (and their efforts) a session listed, for the picker.
    fn note_setup(&self, setup: &Setup, credential: Option<&str>) {
        let models = setup.get("models");
        let previous = Catalog::read(&self.catalog_file(), credential);
        let current = models["currentModelId"].as_str();
        let fresh = setup.get("kuvoFresh") == true;
        let current_effort = setup.option("reasoning_effort", "thought_level")
            .and_then(|option| option["currentValue"].as_str())
            .filter(|effort| !effort.is_empty());
        let listed: Vec<Listed> = models["availableModels"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|info| {
                let id = info["modelId"].as_str()?.to_owned();
                let levels = info["_meta"]["reasoningEfforts"].as_array();
                let efforts = levels.map_or_else(
                    || EFFORTS.map(String::from).to_vec(),
                    |levels| {
                        levels
                            .iter()
                            .filter_map(|level| level["value"].as_str().map(str::to_owned))
                            .collect()
                    },
                );
                let effort = levels
                    .and_then(|levels| levels.iter().find(|level| level["default"] == true))
                    .and_then(|level| level["value"].as_str())
                    .or_else(|| info["_meta"]["reasoningEffort"].as_str())
                    // A newly opened native session can say its default even where the
                    // catalog doesn't mark it. Never take a resumed session's picked effort.
                    .or_else(|| if fresh && current == Some(id.as_str()) { current_effort } else { None })
                    .or_else(|| previous.as_ref()?.models.iter().find(|model| model.id == id)?.effort.as_deref())
                    .map(str::to_owned);
                Some(Listed {
                    name: info["name"].as_str().unwrap_or(&id).to_owned(),
                    id,
                    efforts,
                    effort,
                })
            })
            .collect();
        if listed.is_empty() {
            return;
        }
        let catalog = Catalog {
            credential: credential.map(str::to_owned),
            current: models["currentModelId"].as_str().map(str::to_owned),
            models: listed,
        };
        if catalog.write(&self.catalog_file()) {
            self.told("model.updated");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // The stand-in CLI distinguishes the two real `login` invocations. Only a shell is
    // stubbed, never Grok's actual sign-in or its credentials; this fixture is Unix-specific.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_remote_browser_return_uses_groks_native_browser_sign_in() {
        use std::os::unix::fs::PermissionsExt;
        let scratch = tempfile::tempdir().unwrap();
        let executable = scratch.path().join("grok");
        std::fs::write(&executable, b"#!/bin/sh\nif [ \"$2\" = --device-auth ]; then\n  printf 'https://auth.example.test/device\nABCD-1234\n'\nelse\n  \"$BROWSER\" 'https://auth.example.test/oauth?redirect_uri=http%3A%2F%2F127.0.0.1%3A54545%2Fcallback&state=fixture'\nfi\nread line\n").unwrap();
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
        let home = Home::new(scratch.path().join("home")).unwrap();
        let managed = scratch.path().join("grok-home");
        let grok = Grok::new(
            home,
            "grok-fixture".into(),
            Some(managed.clone()),
            PathBuf::from("kuvo-box"),
            None,
        );
        let env = Environment::from([
            ("HOME".into(), scratch.path().as_os_str().into()),
            ("PATH".into(), scratch.path().as_os_str().into()),
            ("GROK_HOME".into(), managed.as_os_str().into()),
            ("KUVO_TEST_PATH_ONLY".into(), "1".into()),
        ]);
        let request = Request {
            method: "oauth".into(),
            remote: true,
            browser_return: true,
        };
        let login = sign_in::start(grok.command_with_environment(&request, env).unwrap())
            .await
            .unwrap();
        let page = login.status();
        login.cancel();
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while matches!(login.status(), crate::sign_in::Status::Pending { .. }) {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("stand-in stops when its sign-in is cancelled");
        let crate::sign_in::Status::Pending { page } = page else {
            panic!("stand-in must be waiting for browser sign-in")
        };
        assert_eq!(
            page.url,
            "https://auth.example.test/oauth?redirect_uri=http%3A%2F%2F127.0.0.1%3A54545%2Fcallback&state=fixture"
        );
        assert_eq!(page.user_code, None);
    }

    #[test]
    fn its_sign_in_is_the_environment_s_key_else_what_its_home_keeps() {
        let home = tempfile::tempdir().unwrap();
        let managed = Some(home.path());
        let none: Environment =
            std::iter::empty::<(std::ffi::OsString, std::ffi::OsString)>().collect();
        assert_eq!(secret(&none, managed), None);
        std::fs::write(
            home.path().join("auth.json"),
            r#"{"a":{"key":" "},"b":{"key":"tok","id_token":"jwt"}}"#,
        )
        .unwrap();
        let kept = secret(&none, managed).unwrap();
        assert_eq!(
            kept,
            GrokSecret::SignedIn {
                key: "tok".into(),
                id_token: Some("jwt".into())
            }
        );
        assert_eq!(kept.credential(), local::fingerprint("tok"));
        let keyed: Environment = [("XAI_API_KEY".into(), "xai".into())].into_iter().collect();
        let key = secret(&keyed, managed).unwrap();
        assert_eq!(key, GrokSecret::ApiKey("xai".into()));
        assert!(key.credential().starts_with("key:"));
    }

    #[test]
    fn reads_the_device_code_it_prints() {
        assert_eq!(
            device_code("Enter the code ABCD-1234 at https://x.ai/device"),
            Some("ABCD-1234".into())
        );
        assert_eq!(device_code("no code here, just-words"), None);
    }

    #[test]
    fn its_mode_is_in_its_command() {
        assert_eq!(
            Grok::mode_args(&Mode {
                approve_all: true,
                read_only: false,
                ..Mode::default()
            }),
            (vec![], vec!["--always-approve"])
        );
        assert_eq!(
            Grok::mode_args(&Mode {
                approve_all: true,
                read_only: true,
                ..Mode::default()
            })
            .0,
            vec!["--permission-mode", "plan"]
        );
        assert_eq!(
            Grok::mode_args(&Mode::default()).0,
            vec!["--permission-mode", "default"]
        );
    }
}
