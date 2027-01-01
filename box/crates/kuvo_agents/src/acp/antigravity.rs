//! Antigravity: Google's `agy` CLI (`agy acp`), signed in with your Google account (`agy acp
//! --login`, the code its page ends on pasted back), in a home of Kuvo's own (GEMINI_HOME, never
//! your `~/.gemini`). Google's earlier agent, which accounts signed in before `agy` ran on, isn't
//! run any more: `retire_earlier_agent` signs those accounts out and removes Kuvo's install of it.

use std::{
    collections::HashMap,
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex as Plain},
    time::{Duration, SystemTime},
};

use futures_util::future::BoxFuture;
use kuvo_os::{
    platform::Environment,
    process::Spawn,
};
use kuvo_protocol::approval::Asks;
use kuvo_store::home::Home;
use serde_json::{Value, json};

use crate::{
    account_check::{AccountStatus, CheckFailure},
    accounts::AgentKind,
    catalog::Models,
    hold::{Directory, HoldKind, Limits, Metadata, Start},
    program_updates::{Definition, Native},
    rpc::{Failure, Framing, Options, Rpc, RpcError},
    runtime::AdapterCall,
    session::{LimitScope, ToolOutput},
    sign_in::{Attempt, Request, command as sign_in},
};

use super::{
    flavour::{Flavour, Launch, Line, Mode},
    local::{self, Catalog, Listed},
    server::lock,
    tools::{self, Call},
    wire::{Capabilities, Setup, initialize},
};

/// What Antigravity asks before it does it: a change, a page, and a command unless it only looks.
pub(crate) const ASKS_KUVO: Asks = Asks { before: &["shell", "edit", "webfetch"], looks: false };

/// What it says on stdout when it wants you to sign in (not ACP).
const SIGN_IN_LINE: &str = "Open the following link to authenticate the ACP server:";

/// `agy`'s own words asking for a sign-in: a line of its own, never a protocol message (one that
/// only carries the words, as a command's output or a file it shows does, isn't it).
fn asks_sign_in(line: &str) -> bool {
    !line.trim_start().starts_with('{') && line.contains(SIGN_IN_LINE)
}

const METHOD: &str = "oauth-personal";
/// How much a model holds before it says (not all are Gemini's 1M).
const CONTEXT: u64 = 1_000_000;
/// The windows `agy` reports for its models once a turn says; its Claude models hold 1,000,000.
const MODEL_WINDOWS: [(&str, u64); 1] = [("gemini-4-neon", 1_048_576)];

/// A model's window before its first message, from its own known window or 1,000,000.
fn context_window(model: &str) -> u64 {
    let model = model.to_ascii_lowercase();
    MODEL_WINDOWS
        .iter()
        .find(|(id, _)| model == *id || model.starts_with(&format!("{id}-")))
        .map_or(CONTEXT, |(_, window)| *window)
}

/// Your other Google keys and settings, kept from it: it signs in its own way.
const SCRUBBED: [&str; 22] = [
    "GEMINI_API_KEY",
    "GOOGLE_API_KEY",
    "GOOGLE_APPLICATION_CREDENTIALS",
    "GOOGLE_CLOUD_PROJECT",
    "GOOGLE_CLOUD_LOCATION",
    "GOOGLE_CLOUD_QUOTA_PROJECT",
    "GOOGLE_GENAI_USE_VERTEXAI",
    "GCLOUD_PROJECT",
    "CLOUDSDK_CORE_PROJECT",
    "AGY_ACP_CCPA_PROJECT",
    "AGY_ACP_ENABLE_OAUTH",
    "GEMINI_HOME",
    "AGY_ACP_FORCE_FILE_STORAGE",
    "ANTIGRAVITY_HARNESS_PATH",
    "BROWSER",
    "KUVO_URL_FILE",
    "PYTHONUNBUFFERED",
    "ELECTRON_RUN_AS_NODE",
    "AGY_CLI_DISABLE_AUTO_UPDATE",
    "SSH_CONNECTION",
    "KUVO_AGY_PROGRAM",
    "CHROME_CRASHPAD_PIPE_NAME",
];

/// What a held `agy` says it runs, in its record. (Google's earlier agent's said its release.)
const VERSION: &str = "agy";

pub(super) struct Antigravity {
    home: Home,
    provider: String,
    /// An added account's own folder.
    managed: Option<PathBuf>,
    /// The holder its checks run under.
    holder: PathBuf,
    feed: Option<crate::feed::Feed>,
    windows: Plain<HashMap<String, u64>>,
    /// Its sign-in file as it was when Google ended the sign-in: until it's new.
    ended: Plain<Option<Option<SystemTime>>>,
}

impl Antigravity {
    pub fn new(
        home: Home,
        provider: String,
        managed: Option<PathBuf>,
        holder: PathBuf,
        feed: Option<crate::feed::Feed>,
    ) -> Self {
        Self {
            home,
            provider,
            managed,
            holder,
            feed,
            windows: Plain::default(),
            ended: Plain::default(),
        }
    }

    /// Its folder among the agents' (where earlier boxes kept it too).
    fn root(&self) -> PathBuf {
        self.home.root().join("agents").join("antigravity")
    }

    /// Its home (GEMINI_HOME): its sign-in, settings and conversations.
    fn profile(&self) -> PathBuf {
        self.managed
            .as_ref()
            .map_or_else(|| self.root().join("profile"), |home| home.join("profile"))
    }

    fn acp_folder(&self) -> PathBuf {
        acp_folder(&self.profile())
    }

    /// `agy`'s sign-in here, once `agy` itself said it's signed in: an ID of Kuvo's own for it.
    fn sign_in_file(&self) -> PathBuf {
        sign_in_file(&self.profile())
    }

    fn models_file(&self) -> PathBuf {
        models_file(&self.profile())
    }

    fn executable(&self, env: &Environment) -> Option<kuvo_os::platform::Executable> {
        local::program("agy", &[".local/bin"], env).or_else(|| {
            let platform = kuvo_os::platform::Platform::current();
            if platform != kuvo_os::platform::Platform::Windows { return None; }
            let app_data = kuvo_os::platform::env_value(platform, env, "LOCALAPPDATA")?;
            let path = PathBuf::from(app_data).join("agy/bin/agy.exe");
            kuvo_os::platform::which(path.as_os_str(), env, &[]).filter(|found| crate::program_updates::whole::counts("agy", found.path(), env))
        })
    }

    fn agy_sign_in(&self) -> Option<String> {
        let saved: Value =
            serde_json::from_slice(&std::fs::read(self.sign_in_file()).ok()?).ok()?;
        saved["id"]
            .as_str()
            .filter(|id| !id.is_empty())
            .map(str::to_owned)
    }

    fn signed_in_mark(&self) -> Option<SystemTime> {
        std::fs::metadata(self.sign_in_file())
            .and_then(|meta| meta.modified())
            .ok()
    }

    fn told(&self, kind: &str) {
        if let Some(feed) = &self.feed {
            feed.emit(kind, json!({"integrationID": self.provider}));
        }
    }

    /// The model list kept in its home (`kuvo-models.json`, as earlier boxes kept it), for the
    /// sign-in it belongs to.
    fn saved_models(&self) -> Option<Catalog> {
        #[derive(serde::Deserialize)]
        struct Saved {
            credential: String,
            current: Option<String>,
            models: Vec<Model>,
        }
        #[derive(serde::Deserialize)]
        struct Model {
            value: String,
            name: String,
            #[serde(default)]
            efforts: Vec<String>,
            #[serde(default)]
            effort: Option<String>,
        }
        let saved: Saved = serde_json::from_slice(&std::fs::read(self.models_file()).ok()?).ok()?;
        let models = saved.models.into_iter().map(|model| {
            let listed = Listed {
                id: model.value,
                name: model.name,
                efforts: model.efforts,
                effort: model.effort,
            };
            (!listed.id.is_empty()).then_some(listed)
        });
        Some(Catalog {
            credential: Some(saved.credential)
                .filter(|saved| Some(saved) == self.credential().as_ref()),
            current: saved.current,
            models: models.collect::<Option<_>>()?,
        })
        .filter(|catalog| catalog.credential.is_some())
    }

    /// Keeps the models and each model's thinking levels a session offered, for the sign-in it
    /// ran with: whether it listed them.
    fn save_models(&self, setup: &Setup, credential: Option<&str>, fresh: bool) -> bool {
        let (Some(credential), Some(now)) = (credential, self.credential()) else {
            return false;
        };
        if credential != now {
            return false;
        }
        let option = setup.option("model", "model");
        let mut flat: Vec<(String, String)> = Vec::new();
        for entry in option
            .and_then(|option| option["options"].as_array())
            .into_iter()
            .flatten()
        {
            match entry["options"].as_array() {
                Some(inner) => flat.extend(inner.iter().filter_map(|inner| named(inner, "value"))),
                None => flat.extend(named(entry, "value")),
            }
        }
        if flat.is_empty() {
            flat.extend(
                setup.get("models")["availableModels"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|info| named(info, "modelId")),
            );
        }
        let empty = |value: &Value| value.as_array().is_some_and(Vec::is_empty);
        let listed = !flat.is_empty()
            || empty(&setup.get("models")["availableModels"])
            || option.is_some_and(|option| empty(&option["options"]));
        if !listed {
            return false;
        }
        let efforts = model_efforts(setup, &flat);
        // Only a new session tells the default. A resumed session may have a picked level.
        let previous = self.saved_models();
        let current = option.and_then(|option| option["currentValue"].as_str());
        let default = setup.option("thought_level", "thought_level")
            .and_then(|option| option["currentValue"].as_str())
            .filter(|effort| !effort.is_empty());
        let models: Vec<Value> = flat
            .iter()
            .map(|(value, name)| {
                let mut entry = json!({"value": value, "name": name});
                if let Some(levels) = efforts.get(value) {
                    entry["efforts"] = json!(levels);
                }
                let prior = previous.as_ref().and_then(|catalog| catalog.models.iter().find(|model| &model.id == value))
                    .and_then(|model| model.effort.as_deref());
                let effort = if fresh && current == Some(value.as_str()) { default.or(prior) } else { prior };
                if let Some(effort) = effort {
                    entry["effort"] = json!(effort);
                }
                entry
            })
            .collect();
        let saved = json!({"credential": credential, "current": option.map(|option| option["currentValue"].clone()), "models": models});
        let file = self.models_file();
        let changed = std::fs::read(&file)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
            != Some(saved.clone());
        if changed && kuvo_store::files::write_atomic_unflushed(&file, saved.to_string().as_bytes()).is_ok() {
            self.told("model.updated");
        }
        true
    }

    /// How it's started: its own home and temporary folder (it unpacks itself there), none of
    /// your other Google keys, its sign-in kept in a file (it thinks it runs over SSH), and no
    /// updating itself unless agents may.
    fn launch_for(&self) -> io::Result<Launch> {
        let acp = self.acp_folder();
        kuvo_store::files::private_folder(&acp.join("tmp"))?;
        let settings = acp.join("settings.json");
        if !settings.exists() {
            kuvo_store::files::write_atomic(&settings, br#"{"auth":{"type":"oauth-personal"}}"#)?;
        }
        let mut random = [0; 8];
        getrandom::fill(&mut random).map_err(io::Error::other)?;
        let temporary = self
            .home
            .run()
            .join("agents/tmp/antigravity")
            .join(format!("att_{}", hex::encode(random)));
        kuvo_store::files::private_folder(&temporary)?;
        let mut env: Environment = local::environment();
        env.retain(|name, _| {
            !SCRUBBED.contains(&name.to_string_lossy().to_ascii_uppercase().as_str())
        });
        for (name, value) in [
            ("GEMINI_HOME", self.profile()),
            ("TMPDIR", temporary.clone()),
        ] {
            env.insert(name.into(), value.into_os_string());
        }
        let Some(agy) = self.executable(&env) else {
            let _ = std::fs::remove_dir_all(&temporary);
            return Err(not_installed());
        };
        let real = std::fs::canonicalize(agy.path()).unwrap_or_else(|_| agy.path().to_owned());
        env.insert("SSH_CONNECTION".into(), "127.0.0.1 0 127.0.0.1 0".into());
        env.insert("KUVO_AGY_PROGRAM".into(), real.into());
        if !crate::program_updates::notices::agents_update_themselves(self.home.root()) {
            env.insert("AGY_CLI_DISABLE_AUTO_UPDATE".into(), "1".into());
        }
        let command: Vec<PathBuf> = vec![
            agy.path().into(),
            "acp".into(),
            "--gemini-dir".into(),
            self.profile(),
            "--app-data-dir".into(),
            "antigravity-acp".into(),
        ];
        Ok(Launch {
            start: Start {
                command,
                cwd: Some(temporary.clone()),
                env,
                kind: HoldKind::JsonRpc,
                meta: Metadata::new(),
                limits: Limits::default(),
                portable_requests: None,
            },
            temporary: Some(temporary),
            credential: self.credential(),
        })
    }

    /// Asks `agy` to use its sign-in and list this account's models: signed in here only then.
    async fn verify_sign_in(&self) -> io::Result<()> {
        let launch = self.launch_for()?;
        let temporary = launch.temporary.clone();
        let cwd = launch.start.cwd.clone().unwrap_or_default();
        let result = async {
            let controller = Directory::for_home(&self.home)
                .start(&self.holder, launch.start)
                .await?;
            let (rpc, _incoming) = Rpc::over(
                controller,
                Options {
                    framing: Framing::JsonRpc2,
                    first_id: 1,
                    filter: Some(Box::new(|line: &str| !asks_sign_in(line))),
                },
            );
            let checked = async {
                let wait = Some(Duration::from_secs(120));
                rpc.request(
                    "initialize",
                    Some(initialize(true)),
                    wait,
                )
                .await?;
                rpc.request("authenticate", Some(json!({"methodId": METHOD})), wait)
                    .await?;
                rpc.request(
                    "session/new",
                    Some(json!({"cwd": cwd, "mcpServers": []})),
                    wait,
                )
                .await
            }
            .await;
            rpc.stop().await;
            let setup = checked.map_err(|failure| match failure {
                Failure::Refused(error) if error.message.contains("SUBSCRIPTION_REQUIRED") => {
                    io::Error::other("Google says this account needs an Antigravity subscription.")
                }
                Failure::Refused(error) => io::Error::other(format!(
                    "Antigravity didn't take the sign-in: {}",
                    error.message
                )),
                Failure::Closed(said) => {
                    eprintln!("Google's Antigravity agent stopped while signing in:\n{said}");
                    io::Error::other(stopped_words(&said))
                }
                other => io::Error::from(other),
            })?;
            if let Some(session) = setup["sessionId"].as_str() {
                self.remove_session_files(session);
            }
            let mut random = [0; 8];
            getrandom::fill(&mut random).map_err(io::Error::other)?;
            let id = format!("agy_{}", hex::encode(random));
            let saved = json!({"id": id, "at": crate::background::now()});
            kuvo_store::files::write_atomic(&self.sign_in_file(), saved.to_string().as_bytes())?;
            self.save_models(&Setup::read(&setup), Some(&local::fingerprint(&id)), true);
            Ok(())
        }
        .await;
        if let Some(temporary) = temporary {
            let _ = std::fs::remove_dir_all(temporary);
        }
        result
    }

    /// A session made only to check the sign-in leaves nothing behind.
    fn remove_session_files(&self, session: &str) {
        remove_session_files(&self.acp_folder(), session);
    }

    /// `agy` with a conversation open and nothing sent, so its own quota server runs while Kuvo
    /// reads it (#5305); closing it ends `agy` and removes that conversation. Only for a sign-in
    /// of `agy`'s here.
    async fn open_for_usage(&self) -> io::Result<Option<crate::roster::UsageOpen>> {
        let opened = self.open_unsent().await?;
        Ok(opened.map(|(_, close)| crate::roster::UsageOpen::new(close)))
    }

    /// A conversation of `agy`'s that's sent nothing: what it said as it opened, and closing it.
    async fn open_unsent(&self) -> io::Result<Option<(Value, BoxFuture<'static, ()>)>> {
        if self.agy_sign_in().is_none() {
            return Ok(None);
        }
        let mut launch = self.launch_for()?;
        let temporary = launch.temporary.clone();
        let cwd = launch.start.cwd.clone().unwrap_or_default();
        let forget = |temporary: &Option<PathBuf>| {
            if let Some(temporary) = temporary {
                let _ = std::fs::remove_dir_all(temporary);
            }
        };
        let started = async {
            let _staged = match self.program() {
                Some(definition) => local::from_kuvos_copy(&self.home, AgentKind::Antigravity, definition, &mut launch.start).await?,
                None => None,
            };
            Directory::for_home(&self.home).start(&self.holder, launch.start).await
        };
        let controller = match started.await {
            Ok(controller) => controller,
            Err(error) => {
                forget(&temporary);
                return Err(error);
            }
        };
        let (rpc, incoming) = Rpc::over(
            controller,
            Options {
                framing: Framing::JsonRpc2,
                first_id: 1,
                // (Signed out: it asks for a sign-in nobody answers, and the wait below ends.)
                filter: Some(Box::new(|line: &str| !asks_sign_in(line))),
            },
        );
        let wait = Some(Duration::from_secs(45));
        let opened = async {
            rpc.request("initialize", Some(initialize(true)), wait).await?;
            rpc.request("session/new", Some(json!({"cwd": cwd, "mcpServers": []})), wait).await
        }
        .await;
        let session = opened
            .as_ref()
            .ok()
            .and_then(|setup| setup["sessionId"].as_str())
            .map(str::to_owned);
        let acp = self.acp_folder();
        let close = async move {
            if let Some(session) = &session {
                let _ = rpc
                    .request("session/close", Some(json!({"sessionId": session})), Some(Duration::from_secs(10)))
                    .await;
            }
            rpc.stop().await;
            // (Its files go once it's gone, so it can't write them again as it ends.)
            if !rpc.ended(Duration::from_secs(10)).await {
                eprintln!("Antigravity, opened to read its usage, didn't end in time.");
            }
            drop(incoming);
            if let Some(session) = &session {
                remove_session_files(&acp, session);
            }
            forget(&temporary);
        };
        match opened {
            Ok(setup) => Ok(Some((setup, Box::pin(close)))),
            Err(failure) => {
                close.await;
                Err(io::Error::from(failure))
            }
        }
    }

    fn sign_in_options(&self, holder_check: Arc<Self>) -> io::Result<sign_in::Options> {
        let launch = self.launch_for()?;
        let temporary = launch.temporary.clone();
        let mut env = launch.start.env;
        for name in ["DISPLAY", "WAYLAND_DISPLAY"] {
            env.remove(std::ffi::OsStr::new(name));
        }
        // (Found as the conversations' holder finds it: on Windows, how to run its `agy.cmd`.)
        let agy = self.executable(&env).ok_or_else(not_installed)?;
        let mut spawn = Spawn::new(agy.path(), env);
        spawn.executable = agy;
        spawn.args = launch
            .start
            .command
            .into_iter()
            .skip(1)
            .map(PathBuf::into_os_string)
            .chain(["--login".into()])
            .collect();
        spawn.cwd = launch.start.cwd;
        let scratch = self.home.run().join("agents/tmp");
        let handle = tokio::runtime::Handle::current();
        let feed = self.feed.clone();
        let provider = self.provider.clone();
        Ok(sign_in::Options {
            spawn,
            temporary: scratch,
            printed_page: true,
            code_prompt: Some("press Enter:"),
            instructions: "Sign in with Google on its page, then paste the code it gives you here.",
            code_instructions: "Sign in with Google on its page, then paste the code it gives you here.",
            user_code: None,
            confirm: Box::new(move || {
                let verified = handle.block_on(holder_check.verify_sign_in());
                if let Some(temporary) = temporary {
                    let _ = std::fs::remove_dir_all(temporary);
                }
                match verified {
                    Ok(()) => {
                        *lock(&holder_check.ended) = None;
                        true
                    }
                    Err(error) => {
                        eprintln!("Antigravity didn't take the sign-in: {error}");
                        false
                    }
                }
            }),
            completed: Box::new(move || {
                if let Some(feed) = feed {
                    feed.emit("model.updated", json!({}));
                    feed.emit("integration.updated", json!({"integrationID": provider}));
                }
            }),
        })
    }

    /// `agy` forgets its sign-in itself (its ACP `logout`), then what Kuvo kept of it goes.
    async fn forget(&self) {
        if self.agy_sign_in().is_some()
            && self.executable(&local::environment()).is_some()
            && let Ok(launch) = self.launch_for()
        {
            let temporary = launch.temporary.clone();
            if let Ok(controller) = Directory::for_home(&self.home)
                .start(&self.holder, launch.start)
                .await
            {
                let (rpc, _incoming) = Rpc::over(
                    controller,
                    Options {
                        framing: Framing::JsonRpc2,
                        first_id: 1,
                        filter: None,
                    },
                );
                let init = initialize(false);
                if let Ok(init) = rpc
                    .request("initialize", Some(init), Some(Duration::from_secs(60)))
                    .await
                    && Capabilities::read(&init).logout
                    && let Err(failure) = rpc
                        .request("logout", Some(json!({})), Some(Duration::from_secs(90)))
                        .await
                {
                    eprintln!("Antigravity couldn't sign out: {failure}");
                }
                rpc.stop().await;
            }
            if let Some(temporary) = temporary {
                let _ = std::fs::remove_dir_all(temporary);
            }
        }
        for file in [self.sign_in_file(), self.models_file()] {
            let _ = std::fs::remove_file(file);
        }
        self.told("integration.updated");
    }
}

fn named(entry: &Value, key: &str) -> Option<(String, String)> {
    let value = entry[key].as_str().filter(|value| !value.is_empty())?;
    Some((value.into(), entry["name"].as_str().unwrap_or(value).into()))
}

/// Thinking levels a model may have beyond those of the one a session is on.
const LEVELS: [&str; 6] = ["minimal", "low", "medium", "high", "xhigh", "max"];

/// Each model's thinking levels, as a session lists them: a `<model>-<level>` entry in
/// `models.availableModels` for each level a model has (`gemini-4-neon-high`), in the order of its
/// `thought_level` option. Where it lists none, the model it's on has that option's.
fn model_efforts(setup: &Setup, models: &[(String, String)]) -> HashMap<String, Vec<String>> {
    let option = setup.option("thought_level", "thought_level");
    let offered: Vec<&str> = option
        .and_then(|option| option["options"].as_array())
        .into_iter()
        .flatten()
        .filter_map(|entry| entry["value"].as_str().filter(|value| !value.is_empty()))
        .collect();
    let mut levels = offered.clone();
    levels.extend(LEVELS.iter().filter(|level| !offered.contains(level)));
    let listed: Vec<&str> = setup.get("models")["availableModels"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|info| info["modelId"].as_str())
        .collect();
    let mut efforts: HashMap<String, Vec<String>> = models
        .iter()
        .filter_map(|(model, _)| {
            let own: Vec<String> = levels
                .iter()
                .filter(|level| listed.contains(&format!("{model}-{level}").as_str()))
                .map(|level| (*level).to_owned())
                .collect();
            (!own.is_empty()).then(|| (model.clone(), own))
        })
        .collect();
    if efforts.is_empty()
        && !offered.is_empty()
        && let Some(current) = setup
            .option("model", "model")
            .and_then(|model| model["currentValue"].as_str())
    {
        efforts.insert(
            current.to_owned(),
            offered.iter().map(|level| (*level).to_owned()).collect(),
        );
    }
    efforts
}

fn not_installed() -> io::Error {
    io::Error::new(
        io::ErrorKind::NotFound,
        "Install Antigravity in Settings › Accounts, then sign in.",
    )
}

/// Why Google's agent stopped while signing in, in a line (what it said goes to the log).
fn stopped_words(said: &str) -> String {
    let last = said.trim().lines().last().unwrap_or("");
    let refused = [
        "PermissionError",
        "Operation not permitted",
        "Permission denied",
        "EACCES",
        "EPERM",
    ];
    if refused.iter().any(|word| last.contains(word)) {
        "Google's Antigravity agent stopped as it started: it wasn't allowed into a folder it needs.".into()
    } else {
        "Google's Antigravity agent stopped before signing in finished.".into()
    }
}

/// A model's name as the picker shows it: its Claude and GPT models named apart from Claude
/// Code's and Codex's own; Gemini's as they are.
fn model_name(name: &str) -> String {
    if name.to_ascii_lowercase().contains("gemini") || name.ends_with("(Antigravity)") {
        name.into()
    } else {
        format!("{name} (Antigravity)")
    }
}

/// What a conversation `session` keeps in `acp` (its `antigravity-acp` folder): its files and its
/// own folder, removed where it was opened only to check something.
fn remove_session_files(acp: &Path, session: &str) {
    let plain = !session.is_empty()
        && session.len() <= 128
        && session
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
    if !plain {
        return;
    }
    for suffix in [".db", ".db-wal", ".db-shm", ".db-journal", ".meta"] {
        let _ = std::fs::remove_file(acp.join("conversations").join(format!("{session}{suffix}")));
    }
    let _ = std::fs::remove_dir_all(acp.join("brain").join(session));
}

/// Its whole answer is "Usage Limit Reached. You have reached your current quota for this period.
/// Your limit will reset in 6 days, 19 hours.": the plan's limit.
fn limit_reply(text: &str) -> bool {
    let plain: String = text
        .chars()
        .map(|c| if "#*_>`".contains(c) { ' ' } else { c })
        .collect();
    let plain = plain
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase();
    let plain = plain.trim_end_matches('.');
    let Some(rest) = plain.strip_prefix("usage limit reached") else {
        return false;
    };
    let rest = rest.trim_start_matches('.').trim_start();
    let Some(rest) = rest.strip_prefix("you have reached your current quota for this period")
    else {
        return false;
    };
    let rest = rest.trim_start_matches('.').trim_start();
    rest.is_empty()
        || rest
            .strip_prefix("your limit will reset in ")
            .is_some_and(|when| !when.is_empty() && when.len() <= 80 && !when.contains('.'))
}

impl Flavour for Antigravity {
    fn kind(&self) -> AgentKind {
        AgentKind::Antigravity
    }

    fn open_for_usage(&self) -> AdapterCall<'_, Option<crate::roster::UsageOpen>> {
        Box::pin(Antigravity::open_for_usage(self))
    }

    fn name(&self) -> &'static str {
        "Antigravity"
    }

    fn probe(&self) -> BoxFuture<'_, Result<AccountStatus, CheckFailure>> {
        Box::pin(async move {
            let installed = self.executable(&local::environment()).is_some();
            let status = |installed, signed_in, message: Option<&str>| AccountStatus {
                installed,
                signed_in,
                label: signed_in.then(|| "Google account".into()),
                identity: signed_in.then(|| self.credential()).flatten(),
                sign_in_ends_at: None,
                label_describes_method: signed_in,
                message: message.map(str::to_owned),
                ended: false,
                unchecked: false,
            };
            let ended = *lock(&self.ended);
            if let Some(mark) = ended {
                if self.signed_in_mark() == mark {
                    return Ok(AccountStatus {
                        ended: true,
                        ..status(
                            installed,
                            false,
                            Some("Google ended this sign-in. Sign in again."),
                        )
                    });
                }
                *lock(&self.ended) = None;
            }
            Ok(match (installed, self.agy_sign_in().is_some()) {
                (false, _) => status(
                    false,
                    false,
                    Some("Install Antigravity's CLI, then sign in here."),
                ),
                (true, false) => status(true, false, Some("Sign in with your Google account.")),
                (true, true) => status(true, true, None),
            })
        })
    }

    /// As its home keeps them, listed when it was signed in or a session last opened: never by
    /// starting it.
    fn models(&self, _refresh: bool) -> AdapterCall<'_, Models> {
        Box::pin(async move {
            let windows = lock(&self.windows).clone();
            let context = |model: &str| {
                windows
                    .get(model)
                    .copied()
                    .unwrap_or_else(|| context_window(model))
            };
            Ok(match self.saved_models() {
                Some(catalog) => Models {
                    listed_at: crate::catalog::listed_at(&self.models_file()),
                    ..local::models(&catalog, context, model_name)
                },
                None => local::provisional("Antigravity"),
            })
        })
    }

    /// `agy` lists them as a conversation opens: one is opened, sent nothing, and closed.
    fn ask_models(&self) -> AdapterCall<'_, Models> {
        Box::pin(async move {
            let credential = self.credential();
            let Some((setup, close)) = self.open_unsent().await? else {
                return Err(io::Error::other("Antigravity isn't signed in here."));
            };
            let listed = self.save_models(&Setup::read(&setup), credential.as_deref(), true);
            // (It takes a while to end, and its list is here.)
            tokio::spawn(close);
            if !listed {
                return Err(io::Error::other("Antigravity couldn't list its models."));
            }
            crate::catalog::confirmed(&self.models_file());
            self.models(false).await
        })
    }

    fn sign_in(&self, _request: Request) -> AdapterCall<'_, Arc<dyn Attempt>> {
        Box::pin(async move {
            let checker = Arc::new(Self::new(
                self.home.clone(),
                self.provider.clone(),
                self.managed.clone(),
                self.holder.clone(),
                self.feed.clone(),
            ));
            if self.executable(&local::environment()).is_none() {
                return Err(not_installed());
            }
            let options = self.sign_in_options(checker)?;
            sign_in::start(options).await
        })
    }

    fn sign_out(&self) -> AdapterCall<'_, ()> {
        Box::pin(async move {
            self.forget().await;
            Ok(())
        })
    }

    fn remove_credentials(&self) -> AdapterCall<'_, ()> {
        Box::pin(async move {
            self.forget().await;
            Ok(())
        })
    }

    /// Google's own updater (`agy update`).
    fn program(&self) -> Option<Definition> {
        Some(Definition {
            name: "Antigravity's CLI".into(),
            executable: self.executable(&local::environment())?.path().to_owned(),
            npm_package: None,
            native: Some(Native {
                args: vec!["update".into()],
                markers: vec![String::new()],
                dist_tag: None,
            }),
            early: None,
        })
    }

    fn credential(&self) -> Option<String> {
        self.agy_sign_in().map(|id| local::fingerprint(&id))
    }

    fn sign_in_files(&self) -> Vec<PathBuf> {
        vec![self.sign_in_file()]
    }

    fn custom_subagents(
        &self,
        subagents: &crate::custom_subagents::Subagents,
    ) -> io::Result<super::flavour::CustomLaunch> {
        let stamps = subagents.antigravity(&self.profile())?;
        let key = if stamps.is_empty() {
            String::new()
        } else {
            serde_json::to_string(&stamps)?
        };
        Ok(super::flavour::CustomLaunch {
            key,
            plugin: None,
            config: None,
        })
    }

    fn skills(&self, set: &crate::skills::SkillSet) -> io::Result<(Option<PathBuf>, String)> {
        Ok((None, set.antigravity(&self.home, &self.profile())?))
    }

    fn launch_key(&self, mode: &Mode, _directory: &Path, _model: &str) -> io::Result<String> {
        // ("runtime" as earlier releases keyed it, so an `agy` they started is used on.)
        let mut key = json!({"runtime": "Agy", "credential": self.credential()});
        if !mode.custom.key.is_empty() {
            key["subagents"] = json!(mode.custom.key);
        }
        if !mode.skills_key.is_empty() {
            key["skills"] = json!(mode.skills_key);
        }
        Ok(key.to_string())
    }

    fn launch(&self, _mode: &Mode, _directory: &Path, _model: &str) -> io::Result<Launch> {
        if self.executable(&local::environment()).is_none() {
            return Err(not_installed());
        }
        if self.agy_sign_in().is_none() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Sign in to Antigravity in Settings › Accounts first.",
            ));
        }
        self.launch_for()
    }

    fn version(&self) -> Option<String> {
        Some(VERSION.into())
    }

    fn file_system(&self) -> bool {
        true
    }

    fn reads_unsaid(&self) -> bool {
        true
    }

    fn auth_method(&self, _: &Capabilities) -> Option<String> {
        Some(METHOD.into())
    }

    fn authenticates_first(&self) -> bool {
        true
    }

    fn resumes(&self) -> bool {
        true
    }

    /// Google's quotas are each model's own.
    fn limit_scope(&self) -> LimitScope {
        LimitScope::Model
    }

    /// Its access lasts an hour, renewed from the sign-in it keeps: one that asks for a new
    /// sign-in partway is started again, which renews it.
    fn line(&self, line: &str) -> Line {
        if asks_sign_in(line) {
            Line::AsksSignIn
        } else {
            Line::Protocol
        }
    }

    /// `agy` asked to use a sign-in it no longer has.
    fn sign_in_refused(&self, error: &RpcError) -> bool {
        error.code == -32000
            || error.message.contains("No browser is available here")
            || error.message.contains("Authentication required")
    }

    fn sign_in_ended(&self) {
        *lock(&self.ended) = Some(self.signed_in_mark());
        self.told("integration.updated");
    }

    fn limit_reply(&self, text: &str) -> bool {
        limit_reply(text)
    }

    fn select_model<'a>(
        &'a self,
        rpc: &'a Rpc,
        session: &'a str,
        model: &'a str,
        variant: Option<&'a str>,
        setup: &'a mut Setup,
        credential: Option<&'a str>,
    ) -> BoxFuture<'a, io::Result<()>> {
        Box::pin(async move {
            if model != local::DEFAULT_MODEL && setup.get("kuvoModel") != model {
                let params = json!({"sessionId": session, "configId": "model", "value": model});
                let response = rpc.request(
                    "session/set_config_option",
                    Some(params),
                    Some(Duration::from_secs(30)),
                )
                .await?;
                // The chosen model may have a different default. The ACP response tells
                // its current options before Kuvo changes any effort.
                if response["configOptions"].is_array() {
                    setup.set("configOptions", response["configOptions"].clone());
                }
                setup.set("kuvoModel", model);
                self.save_models(setup, credential, setup.get("kuvoFresh") == true);
            }
            // Its thinking level: the one picked, set where it's on another (as the conversation
            // starts, after you pick another, or after a model's own default came with it). Set
            // only then: each change drops what it has cached of the conversation.
            setup.0.remove("kuvoFresh");
            let option = setup.option("thought_level", "thought_level").cloned();
            if let (Some(level), Some(option)) = (variant, option)
                && option["currentValue"].as_str() != Some(level)
            {
                let id = option["id"].clone();
                let params = json!({"sessionId": session, "configId": id, "value": level});
                let response = rpc
                    .request(
                        "session/set_config_option",
                        Some(params),
                        Some(Duration::from_secs(30)),
                    )
                    .await?;
                if response["configOptions"].is_array() {
                    setup.set("configOptions", response["configOptions"].clone());
                } else if let Some(options) = setup.0.get_mut("configOptions").and_then(Value::as_array_mut)
                    && let Some(option) = options.iter_mut().find(|option| option["id"] == id)
                {
                    option["currentValue"] = json!(level);
                }
            }
            Ok(())
        })
    }

    /// Its yolo mode for Approve All, default otherwise (its plan mode only for the box's own
    /// read-only runs). One that can't
    /// be made to ask, while it's in yolo, doesn't start.
    fn select_mode<'a>(
        &'a self,
        rpc: &'a Rpc,
        session: &'a str,
        mode: &'a Mode,
        setup: &'a mut Setup,
    ) -> BoxFuture<'a, io::Result<()>> {
        Box::pin(async move {
            let option = setup.option("mode", "mode").cloned();
            let values: Vec<String> = option
                .as_ref()
                .and_then(|option| option["options"].as_array())
                .into_iter()
                .flatten()
                .filter_map(|entry| entry["value"].as_str().map(str::to_owned))
                .collect();
            let wanted = if mode.read_only && values.iter().any(|value| value == "plan") {
                "plan"
            } else if mode.approve_all {
                "yolo"
            } else {
                "default"
            };
            let current = setup
                .get("kuvoMode")
                .as_str()
                .map(str::to_owned)
                .or_else(|| {
                    option
                        .as_ref()
                        .and_then(|option| option["currentValue"].as_str().map(str::to_owned))
                });
            if current.as_deref() == Some(wanted) {
                return Ok(());
            }
            let cant_ask = || {
                io::Error::other(
                    "Antigravity couldn't be set to ask before it acts, so it didn't start. Try again, or pick Approve All for this session.",
                )
            };
            let Some(option) =
                option.filter(|_| values.is_empty() || values.iter().any(|value| value == wanted))
            else {
                return if wanted != "yolo" && current.as_deref() == Some("yolo") {
                    Err(cant_ask())
                } else {
                    Ok(())
                };
            };
            let params = json!({"sessionId": session, "configId": option["id"], "value": wanted});
            if rpc
                .request(
                    "session/set_config_option",
                    Some(params),
                    Some(Duration::from_secs(30)),
                )
                .await
                .is_err()
            {
                return if wanted != "yolo" {
                    Err(cant_ask())
                } else {
                    Ok(())
                };
            }
            setup.set("kuvoMode", wanted);
            Ok(())
        })
    }

    /// Its start of subagents, which its own record shows.
    fn hides(&self, call: &Call) -> bool {
        let named = format!(
            "{} {}",
            tools::title(call),
            call.get("rawInput")
                .map_or("", |raw| raw["name"].as_str().unwrap_or(""))
        );
        named
            .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .any(|word| word == "start_subagent" || word == "invoke_subagent")
    }

    /// An image it made is saved in its folder for the conversation, not handed back: the newest
    /// by the name it was given, or made since the turn began.
    fn made_files(&self, call: &Call, session: &str, since_ms: u64) -> Vec<ToolOutput> {
        if !tools::title(call)
            .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .any(|word| word == "generate_image")
        {
            return Vec::new();
        }
        let raw = call.get("rawInput").cloned().unwrap_or(Value::Null);
        generated_image(
            &self.acp_folder().join("brain").join(session),
            &raw,
            since_ms,
        )
        .into_iter()
        .collect()
    }

    fn note_context(&self, model: &str, size: u64) {
        if lock(&self.windows).insert(model.into(), size) != Some(size) {
            self.told("model.updated");
        }
    }

    fn note_setup(&self, setup: &Setup, credential: Option<&str>) {
        self.save_models(setup, credential, setup.get("kuvoFresh") == true);
    }

    fn record_brain(&self) -> Option<PathBuf> {
        Some(self.acp_folder().join("brain"))
    }

    /// `agy` does (seen on 1.5.20 and 1.5.27), for a command or a subagent it left running.
    fn prompts_while_left_running(&self) -> bool {
        true
    }

    /// `agy` says in each prompt's answer what it used.
    fn reports_prompt_usage(&self) -> bool {
        true
    }

    /// `agy` lists `/compact` among its commands.
    fn compacts(&self) -> bool {
        true
    }
}

/// The image a generate_image call saved (`<image_name>_<time>.jpg`), the newest; one saved since
/// the turn began when it isn't named.
fn generated_image(folder: &Path, input: &Value, since_ms: u64) -> Option<ToolOutput> {
    let stem = [&input["image_name"], &input["ImageName"]]
        .into_iter()
        .find_map(Value::as_str)
        .map(|stem| serde_json::from_str::<String>(stem).unwrap_or_else(|_| stem.to_owned()))
        .unwrap_or_default();
    let mime = |name: &str| match name.rsplit('.').next()?.to_ascii_lowercase().as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "webp" => Some("image/webp"),
        "gif" => Some("image/gif"),
        _ => None,
    };
    let since = SystemTime::UNIX_EPOCH + Duration::from_millis(since_ms);
    let newest = std::fs::read_dir(folder)
        .ok()?
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            let mime = mime(&name)?;
            if !stem.is_empty()
                && !name.starts_with(&format!("{stem}_"))
                && !name.starts_with(&format!("{stem}."))
            {
                return None;
            }
            let at = entry
                .metadata()
                .and_then(|meta| meta.modified())
                .unwrap_or(SystemTime::UNIX_EPOCH);
            (!stem.is_empty() || at >= since).then_some((at, name, mime))
        })
        .max_by_key(|(at, _, _)| *at)?;
    let (_, name, mime) = newest;
    Some(ToolOutput::File {
        uri: crate::pictures::file_url(&folder.join(&name).to_string_lossy()),
        mime: mime.into(),
        name: Some(name),
    })
}

fn acp_folder(profile: &Path) -> PathBuf {
    profile.join("antigravity-acp")
}

fn sign_in_file(profile: &Path) -> PathBuf {
    acp_folder(profile).join("kuvo-sign-in.json")
}

fn models_file(profile: &Path) -> PathBuf {
    profile.join("kuvo-models.json")
}

/// A held process of Google's earlier agent: an Antigravity holder that doesn't say it runs
/// `agy` (the earlier agent's said its release, or nothing). Never taken up again.
pub(super) fn earlier_holder(record: &crate::hold::Record) -> bool {
    earlier_meta(&record.meta)
}

fn earlier_meta(meta: &Metadata) -> bool {
    let text = |key: &str| meta.get(key).and_then(Value::as_str);
    text("kind") == Some(AgentKind::Antigravity.name()) && text("version") != Some(VERSION)
}

/// Google's earlier agent goes, as a resident starts (a second time finds nothing): what it still
/// runs is stopped, Kuvo's install of it (a release's folder in Antigravity's, `1.3.0` the last)
/// is removed, and each account signed in only on it is signed out: Kuvo's copy of its sign-in
/// (`acp_token.json`) goes, with the model list kept under that sign-in's fingerprint. An account
/// `agy` signed in is left as it is, and nothing outside Kuvo's folder is touched.
pub async fn retire_earlier_agent(home: &Home) {
    let holders = Directory::for_home(home);
    match holders.records().await {
        Ok(records) => {
            for record in records.iter().filter(|record| earlier_holder(record)) {
                if let Err(error) = holders.stop(record) {
                    eprintln!("Google's earlier Antigravity agent couldn't be stopped: {error}");
                }
            }
        }
        Err(error) => eprintln!("Antigravity's holders: {error}"),
    }
    let accounts = crate::accounts::Accounts::for_home(home);
    let root = home.root().join("agents").join("antigravity");
    let profiles: Vec<PathBuf> = accounts
        .available_at_start()
        .await
        .iter()
        .filter(|account| account.kind == AgentKind::Antigravity)
        .map(|account| accounts.home(account).unwrap_or_else(|| root.clone()).join("profile"))
        .collect();
    let retired = tokio::task::spawn_blocking(move || retire(&root, &profiles))
        .await
        .map_err(io::Error::other)
        .and_then(|done| done);
    if let Err(error) = retired {
        eprintln!("Google's earlier Antigravity agent: {error}");
    }
}

/// (What can't go now, as a file the agent just asked to stop still has open, goes as the next
/// resident starts: nothing here is read any more meanwhile.)
fn retire(root: &Path, profiles: &[PathBuf]) -> io::Result<()> {
    for profile in profiles {
        let token = acp_folder(profile).join("acp_token.json");
        if sign_in_file(profile).exists() || !token.exists() {
            continue;
        }
        let signed_out = std::fs::remove_file(&token).and_then(|()| {
            match std::fs::remove_file(models_file(profile)) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
                _ => Ok(()),
            }
        });
        if let Err(error) = signed_out {
            eprintln!("{} isn't signed out yet: {error}", profile.display());
        }
    }
    let release = |name: &str| {
        let (numbers, label) = name.split_once('-').unwrap_or((name, ""));
        let parts: Vec<&str> = numbers.split('.').collect();
        parts.len() == 3
            && parts
                .iter()
                .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
            && (!name.contains('-')
                || !label.is_empty()
                    && label
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || b".-".contains(&byte)))
    };
    let entries = match std::fs::read_dir(root) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        entries => entries?,
    };
    for entry in entries {
        let entry = entry?;
        // (A release, or one an earlier box was still downloading.)
        let is_release = entry
            .file_name()
            .to_str()
            .is_some_and(|name| release(name) || name.starts_with(".install-"));
        if is_release && entry.file_type()?.is_dir() {
            // (One still running where files can't go while it does, on Windows, goes next time.)
            if let Err(error) = std::fs::remove_dir_all(entry.path()) {
                eprintln!("{} isn't removed yet: {error}", entry.path().display());
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cut_model_cache_offers_no_catalog() {
        let folder = tempfile::tempdir().unwrap();
        let home = Home::new(folder.path().to_owned()).unwrap();
        let agent = Antigravity::new(home, "antigravity".into(), None, PathBuf::new(), None);
        let file = agent.models_file();
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        assert!(agent.saved_models().is_none());
        for bytes in ["", r#"{"credential":"one","models":["#] {
            std::fs::write(&file, bytes).unwrap();
            assert!(agent.saved_models().is_none());
        }
    }

    #[test]
    fn an_account_only_on_the_earlier_agent_is_signed_out_and_its_install_goes() {
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path();
        let (earlier, agy) = (root.join("profile"), root.join("accounts/a1/profile"));
        for profile in [&earlier, &agy] {
            std::fs::create_dir_all(acp_folder(profile)).unwrap();
            std::fs::write(acp_folder(profile).join("acp_token.json"), "{}").unwrap();
            std::fs::write(models_file(profile), "{}").unwrap();
        }
        std::fs::write(sign_in_file(&agy), r#"{"id":"agy_1"}"#).unwrap();
        std::fs::create_dir_all(root.join("1.3.0")).unwrap();
        std::fs::write(root.join("1.3.0/program"), "").unwrap();
        std::fs::create_dir_all(root.join(".install-att_1")).unwrap();
        retire(root, &[earlier.clone(), agy.clone()]).unwrap();
        assert!(!root.join(".install-att_1").exists());
        assert!(!acp_folder(&earlier).join("acp_token.json").exists());
        assert!(!models_file(&earlier).exists());
        assert!(!root.join("1.3.0").exists());
        // `agy`'s account, and what isn't a release, stay.
        assert!(acp_folder(&agy).join("acp_token.json").exists() && models_file(&agy).exists());
        assert!(root.join("accounts").exists() && earlier.exists());
        retire(root, &[earlier]).unwrap();
    }

    #[test]
    fn only_a_held_antigravity_that_isnt_agy_is_the_earlier_agents() {
        let meta = |value: Value| value.as_object().cloned().unwrap();
        assert!(!earlier_meta(&meta(json!({"kind": "antigravity", "version": "agy"}))));
        assert!(earlier_meta(&meta(json!({"kind": "antigravity", "version": "1.3.0"}))));
        assert!(earlier_meta(&meta(json!({"kind": "antigravity"}))));
        assert!(!earlier_meta(&meta(json!({"kind": "grok"}))));
        assert!(!earlier_meta(&meta(json!({}))));
        // What a held `agy` records is what it's recognised by.
        assert_eq!(Antigravity::new(Home::new(std::env::temp_dir()).unwrap(), "antigravity".into(), None, PathBuf::new(), None).version().as_deref(), Some(VERSION));
    }

    #[test]
    fn its_whole_answer_saying_its_limit_is_the_limit() {
        assert!(limit_reply(
            "**Usage Limit Reached.** You have reached your current quota for this period. Your limit will reset in 6 days, 19 hours."
        ));
        assert!(limit_reply(
            "Usage limit reached. You have reached your current quota for this period"
        ));
        assert!(!limit_reply(
            "Usage limit reached. You have reached your current quota for this period. Also, here's the code."
        ));
        assert!(!limit_reply("The usage limit reached its peak."));
    }

    #[test]
    fn its_claude_and_gpt_models_are_named_apart() {
        assert_eq!(model_name("Gemini 4 Hydrogen"), "Gemini 4 Hydrogen");
        assert_eq!(
            model_name("Claude Opus 5.5"),
            "Claude Opus 5.5 (Antigravity)"
        );
    }

    #[test]
    fn a_made_image_is_the_newest_by_its_name() {
        let folder = tempfile::tempdir().unwrap();
        std::fs::write(folder.path().join("cat_1.jpg"), b"x").unwrap();
        std::fs::write(folder.path().join("dog_1.png"), b"x").unwrap();
        let found = generated_image(folder.path(), &json!({"image_name": "\"cat\""}), 0);
        assert!(
            matches!(found, Some(ToolOutput::File { name: Some(name), .. }) if name == "cat_1.jpg")
        );
        assert!(generated_image(folder.path(), &json!({}), u64::MAX / 2).is_none());
    }

    #[tokio::test]
    async fn before_its_first_message_each_model_reports_its_real_window() {
        let folder = tempfile::tempdir().unwrap();
        let home = Home::new(folder.path().to_owned()).unwrap();
        let managed = folder.path().join("account");
        let profile = managed.join("profile");
        std::fs::create_dir_all(acp_folder(&profile)).unwrap();
        std::fs::write(
            sign_in_file(&profile),
            r#"{"id":"agy_fixture","at":1}"#,
        )
        .unwrap();
        let credential = local::fingerprint("agy_fixture");
        std::fs::write(
            models_file(&profile),
            json!({
                "credential": credential,
                "current": "claude-opus-5-5",
                "models": [
                    {"value": "gemini-4-neon", "name": "Gemini 4 Neon"},
                    {"value": "claude-opus-5-5", "name": "Claude Opus 5.5"}
                ]
            })
            .to_string(),
        )
        .unwrap();
        let agent = Antigravity::new(
            home,
            "antigravity".into(),
            Some(managed),
            PathBuf::new(),
            None,
        );
        let listed = agent.models(false).await.unwrap();
        let window = |id: &str| {
            listed
                .models
                .iter()
                .find(|model| model.id == id)
                .and_then(|model| model.context)
        };
        assert_eq!(window("gemini-4-neon"), Some(1_048_576));
        assert_eq!(window("claude-opus-5-5"), Some(1_000_000));
    }
}
