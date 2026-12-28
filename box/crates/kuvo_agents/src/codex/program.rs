//! Your own `codex`: where it is, its home (CODEX_HOME), who it's signed in as, and how its
//! app-server starts under a holder.

use std::{
    ffi::{OsStr, OsString},
    fs, io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use base64::Engine as _;
use futures_util::future::{BoxFuture, FutureExt as _, WeakShared};
use kuvo_os::{
    platform::{Account, Environment, Executable, Platform, env_value, which},
    process::Spawn,
};
use kuvo_store::home::Home;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::{
    account_check::CheckFailure,
    hold::{HoldKind, Limits, Metadata, Start},
    program_updates::{Build, node_platform},
    session_view::Compaction,
};

/// Codex's npm package for this computer: a release folder, as its own installer lays one out.
pub(super) fn build() -> Option<Build> {
    let system = match std::env::consts::OS {
        "macos" => "apple-darwin",
        "linux" => "unknown-linux-musl",
        "windows" => "pc-windows-msvc",
        _ => return None,
    };
    Some(Build {
        package: "@openai/codex".into(),
        suffix: format!("-{}", node_platform()?),
        part: format!("package/vendor/{}-{system}", std::env::consts::ARCH),
        entry: if cfg!(windows) { "bin/codex.exe" } else { "bin/codex" }.into(),
    })
}

/// Codex's plugins that drive your computer (ChatGPT's Computer Use), off for every thread here
/// even where your Codex settings turn them on: they click around your Mac with no card to allow it.
const NO_COMPUTER_USE: [&str; 2] = [
    "unified-computer-use@openai-bundled",
    "computer-use@openai-bundled",
];

/// A holder from before we recorded launch settings has no fingerprint.
#[derive(Debug, Default, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct LaunchSettings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    launch_settings_fingerprint: Option<String>,
}

impl LaunchSettings {
    fn for_arguments(arguments: &[String]) -> Self {
        // Include the inherited descriptor-limit policy as well as the command-line overrides, and the
        // hook a Codex that has such hooks is given besides (`with_hook`).
        let settings = json!([kuvo_os::process::OPEN_FILES_WANTED, arguments, super::weigh::arguments()]);
        Self {
            launch_settings_fingerprint: Some(fingerprint(&settings.to_string())),
        }
    }

    pub(super) fn recorded(meta: &Metadata) -> Self {
        serde_json::from_value(Value::Object(meta.clone())).unwrap_or_default()
    }
}

#[derive(Clone)]
pub(super) struct Program {
    pub home: Home,
    pub holder_binary: PathBuf,
    pub provider: String,
    /// An added account's own CODEX_HOME.
    managed: Option<PathBuf>,
    auth: Arc<AuthReads>,
}

/// Its ChatGPT sign-in, as Codex keeps it.
pub(super) struct Credentials {
    pub token: String,
    mark: String,
    pub account: Option<String>,
}

/// Where Codex is on Windows when PATH doesn't say: where its installer links it, the release
/// that link leads to, then the copies its desktop app keeps for itself, the newest first. The app
/// puts each version in a folder of its own and never adds one to PATH.
fn windows_folders(app_data: &Path, home: Option<&Path>) -> Vec<PathBuf> {
    let mut folders = vec![app_data.join("Programs/OpenAI/Codex/bin")];
    folders.extend(home.map(|home| home.join(".codex/packages/standalone/current/bin")));
    let mut copies: Vec<_> = fs::read_dir(app_data.join("OpenAI/Codex/bin"))
        .into_iter()
        .flatten()
        .flatten()
        // (One still being unpacked is a dot folder.)
        .filter(|copy| !copy.file_name().as_encoded_bytes().starts_with(b"."))
        .filter_map(|copy| {
            let program = fs::metadata(copy.path().join("codex.exe")).ok()?;
            Some((program.modified().ok()?, copy.path()))
        })
        .collect();
    copies.sort_by(|one, other| other.cmp(one));
    folders.extend(copies.into_iter().map(|(_, folder)| folder));
    folders
}

impl Program {
    pub fn new(
        home: Home,
        holder_binary: PathBuf,
        provider: String,
        managed: Option<PathBuf>,
    ) -> Self {
        Self {
            home,
            holder_binary,
            provider,
            managed,
            auth: Arc::default(),
        }
    }

    fn user_home(env: &Environment) -> Option<PathBuf> {
        let platform = Platform::current();
        Account::current().ok()?.home_folder(platform, env).ok()
    }

    /// Your own Codex's folder, which an added account's links to.
    pub fn your_codex(&self) -> Option<PathBuf> {
        let env: Environment = std::env::vars_os().collect();
        Self::user_home(&env).map(|home| home.join(".codex"))
    }

    /// Its home (CODEX_HOME): an added account's own, or yours.
    pub fn codex_home(&self) -> Option<PathBuf> {
        codex_home(self.managed.as_deref())
    }

    pub fn added(&self) -> bool {
        self.managed.is_some()
    }

    pub fn environment(&self) -> Environment {
        let mut env: Environment = crate::login_path::agent_environment();
        env.entry("CODEX_INTERNAL_ORIGINATOR_OVERRIDE".into())
            .or_insert_with(|| "kuvo-code".into());
        if let Some(home) = &self.managed {
            env.retain(|name, _| !name.eq_ignore_ascii_case("CODEX_HOME"));
            env.insert("CODEX_HOME".into(), home.as_os_str().into());
        }
        // It reaches the relay's servers on this computer: never through a proxy.
        crate::tool_relay::unproxied_loopback(&mut env);
        env
    }

    /// The one Kuvo runs: an early version taken here, else the computer's own.
    pub fn executable(&self, env: &Environment) -> Option<Executable> {
        let own = self.own_executable(env)?;
        Some(crate::program_updates::in_use(self.home.root(), "codex", own, env))
    }

    /// The computer's own: its maker's installer's places, else your PATH.
    pub fn own_executable(&self, env: &Environment) -> Option<Executable> {
        let platform = Platform::current();
        let mut folders: Vec<PathBuf> = Vec::new();
        if env_value(platform, env, "KUVO_TEST_PATH_ONLY") != Some(OsStr::new("1")) {
            folders.extend(["/opt/homebrew/bin".into(), "/usr/local/bin".into()]);
        }
        let user_home = Self::user_home(env);
        if let Some(home) = &user_home {
            folders.push(home.join(".local/bin"));
            folders.push(home.join(".codex/bin"));
        }
        if platform == Platform::Windows
            && let Some(app_data) = env_value(platform, env, "LOCALAPPDATA")
        {
            folders.extend(windows_folders(Path::new(app_data), user_home.as_deref()));
        }
        crate::program_updates::whole::find("codex", env, &folders)
    }

    pub fn installed(&self) -> bool {
        self.executable(&self.environment()).is_some()
    }

    /// Where its app-server runs outside a session's folder: the box's own scratch folder.
    pub fn scratch(&self) -> PathBuf {
        self.home.run().join("agents/tmp")
    }

    /// The computer's "Summarize long conversations at", as its app-server starts with it.
    pub fn compaction(&self) -> String {
        Compaction::read(self.home.root()).id()
    }

    /// Its app-server, as the holder starts it (`codex app-server`), for all of this account's
    /// conversations. Stages the binary side by side so updating never waits for running turns.
    pub fn launch(
        &self,
        compaction: &str,
    ) -> io::Result<(Start, crate::program_updates::store::Staged, Option<String>)> {
        if let (Some(home), Some(yours)) = (&self.managed, self.your_codex()) {
            shadow_home(home, &yours);
        }
        let env = self.environment();
        // (`prepare` gives the early version instead, where one's in use.)
        let executable = self.own_executable(&env).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                "Install Codex in Settings › Accounts first.",
            )
        })?;
        let staged = crate::program_updates::store::prepare(
            self.home.root(),
            "codex",
            executable.path(),
            Some("@openai/codex"),
        )?;
        let version = staged.known_version(executable.path(), &self.home.run().join("agents/program-cache"));
        let arguments = self.launch_arguments();
        let settings = LaunchSettings::for_arguments(&arguments);
        let mut command = vec![staged.executable.clone()];
        command.extend(arguments.into_iter().map(PathBuf::from));
        let scratch = self.scratch();
        kuvo_store::files::private_folder(&scratch)?;
        let mut meta = json!({
            "provider": self.provider, "kind": "codex", "key": "", "compaction": compaction,
            "fence": "", "fenced": false, "turns": {},
            // (Until it's initialized: one whose resident went before then is of no use to the next.)
            "initialized": false,
        })
        .as_object()
        .cloned()
        .unwrap_or_else(Metadata::new);
        // The holder keeps the settings it actually started with, including across handover.
        if let Value::Object(fields) = serde_json::to_value(settings)? {
            meta.extend(fields);
        }
        Ok((
            Start {
                command,
                cwd: Some(scratch),
                env,
                kind: HoldKind::JsonRpc,
                meta,
                limits: Limits::default(),
                portable_requests: None,
            },
            staged,
            version,
        ))
    }

    /// `launch` with the hook its steps are weighed by, where its Codex has such hooks. (An earlier
    /// one wouldn't start with it.)
    pub async fn with_hook(&self, launch: &mut Start, staged: &crate::program_updates::store::Staged, kept: Option<String>) {
        let read = crate::program_updates::installed_version(&staged.executable);
        let version = match (kept, staged.source_key.as_deref()) {
            (Some(version), _) => Some(version),
            (None, Some(stage)) => crate::program_updates::codex_version(stage, read).await,
            (None, None) => read.await,
        };
        if version.is_some_and(|version| super::weigh::fits(&version)) {
            launch.command.extend(super::weigh::arguments().map(PathBuf::from));
        }
    }

    pub(super) fn launch_settings(&self) -> LaunchSettings {
        LaunchSettings::for_arguments(&self.launch_arguments())
    }

    fn launch_arguments(&self) -> Vec<String> {
        let mut command = vec!["app-server".into()];
        for plugin in NO_COMPUTER_USE {
            command.extend(["-c".into(), format!("plugins.{plugin}.enabled=false")]);
        }
        // A conversation the box lets go of (`thread/unsubscribe`, after it sat quiet) is unloaded
        // at once. Left to Codex's own delay it stays loaded for a long while, with its rollout
        // file, its lock and a `kuvo-box mcp` process, until the shared server runs out of files.
        command.extend(["-c".into(), "thread_unload_delay_secs=0".into()]);
        // Its own updater off, unless you let the agents update themselves.
        if !crate::program_updates::may_update_itself(self.home.root(), "codex") {
            command.extend(["-c".into(), "check_for_update_on_startup=false".into()]);
        }
        command
    }

    async fn saved_auth(&self) -> AuthRead {
        let home = self.codex_home().ok_or_else(|| CheckFailure::Failed("Codex’s account folder couldn’t be found.".into()))?;
        self.auth.read(home, read_auth).await
    }

    /// Native sign-in metadata, without starting Codex or renewing its credentials. The claims
    /// are for display only, never authorization. API keys are not returned from this method.
    pub async fn account_info(&self) -> Result<Option<(Value, Option<String>)>, CheckFailure> {
        let Some(saved) = self.saved_auth().await? else { return Ok(None) };
        if let Some(credentials) = oauth(&saved) {
            let access = claims(&credentials.token).unwrap_or_default();
            let id = saved["tokens"]["id_token"]
                .as_str()
                .and_then(claims)
                .unwrap_or_default();
            let auth = "https://api.openai.com/auth";
            let email = login_claim(&id, &access);
            let plan = id[auth]["chatgpt_plan_type"]
                .as_str()
                .or_else(|| access[auth]["chatgpt_plan_type"].as_str());
            let identity = chatgpt_identity(&credentials.token, credentials.account.as_deref());
            return Ok(Some((
                json!({"type":"chatgpt","email":email,"planType":plan,"signIn":credentials.mark}),
                identity,
            )));
        }
        Ok(saved["OPENAI_API_KEY"].as_str().filter(|key| !key.is_empty())
            .map(|_| (json!({"type":"apiKey"}), None)))
    }

    pub fn catalog_file(&self) -> PathBuf {
        self.home
            .run()
            .join("agents/codex/catalogs")
            .join(format!("{}.json", self.provider))
    }

    /// The usage account's name and identity from a single admitted sign-in. Other credential
    /// users (including app-server selection) need only the identity, not the display claims.
    pub async fn plan_sign_in(&self) -> Option<crate::roster::PlanSignIn> {
        let saved = self.saved_auth().await.ok()??;
        let credentials = oauth(&saved)?;
        let (mark, identity) = plan_proof(&credentials)?;
        let id = saved["tokens"]["id_token"]
            .as_str()
            .and_then(claims)
            .unwrap_or_default();
        let access = claims(&credentials.token).unwrap_or_default();
        let login = login_claim(&id, &access).map(str::to_owned);
        Some(crate::roster::PlanSignIn {
            mark,
            identity,
            login,
        })
    }

    /// The credential evidence for a quota read or reset; no display metadata is needed.
    pub async fn plan_proof(&self) -> Option<(String, String)> {
        plan_proof(&self.credentials().await?)
    }

    /// Its ChatGPT sign-in: `auth.json`, or the Keychain's or keyring's item where its settings
    /// keep it there. Never an API key's, and never renewed here.
    pub async fn credentials(&self) -> Option<Credentials> {
        oauth(&self.saved_auth().await.ok()??)
    }

    /// A server and its models belong to this exact sign-in. The member can
    /// stay the same across a new login, a plan change or a token rotation.
    pub async fn server_sign_in(&self) -> Option<String> {
        let saved = self.saved_auth().await.ok()??;
        if let Some(credentials) = oauth(&saved) {
            return Some(credentials.mark);
        }
        api_key_identity(&saved)
    }

    /// A new login or token gets one new try. A status timestamp alone does not.
    pub async fn login_mark(&self) -> Option<String> {
        let saved = self.saved_auth().await.ok()??;
        oauth(&saved).map(|login| fingerprint(&login.token)).or_else(|| api_key_identity(&saved))
    }

    /// The member identity stays stable through token renewals.
    pub async fn identity(&self) -> Option<String> {
        let saved = self.saved_auth().await.ok()??;
        if let Some(credentials) = oauth(&saved) {
            return chatgpt_identity(&credentials.token, credentials.account.as_deref());
        }
        api_key_identity(&saved)
    }

    /// `codex logout`, for its home: Codex forgets the sign-in tied to it, the Keychain's too.
    pub async fn logout(&self) -> io::Result<()> {
        self.run(&["logout"], "Codex couldn't sign out.").await
    }

    /// The models OpenAI last listed, as Codex keeps them for a ChatGPT sign-in.
    pub fn models_cache(&self) -> Option<PathBuf> {
        Some(self.codex_home()?.join("models_cache.json"))
    }

    /// When Codex's list was last read, by itself or for Kuvo.
    pub fn models_listed_at(&self) -> Option<u64> {
        let own = self.models_cache().and_then(|file| crate::catalog::listed_at(&file));
        own.max(crate::catalog::listed_at(&self.catalog_file()))
    }

    /// Unlike model/list, this asks Codex to refresh its own on-disk catalog.
    pub async fn refresh_catalog(&self) -> io::Result<()> {
        self.run(&["debug", "models"], "Codex couldn't refresh its models.").await
    }

    async fn run(&self, args: &[&str], failure: &'static str) -> io::Result<()> {
        let args = args.iter().map(OsString::from).collect();
        let program = self.clone();
        tokio::task::spawn_blocking(move || {
            let env = program.environment();
            let Some(executable) = program.executable(&env) else {
                return Ok(());
            };
            let mut spawn = Spawn::new(executable.path(), env);
            spawn.priority = kuvo_os::process::Priority::Background;
            spawn.executable = executable;
            spawn.args = args;
            spawn.cwd = Some(program.home.root().to_owned());
            let mut child = spawn.spawn()?;
            let deadline = std::time::Instant::now() + Duration::from_secs(20);
            while !child.has_exited()? {
                if std::time::Instant::now() >= deadline {
                    child.stop(Duration::from_secs(1), |_| {})?;
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        failure,
                    ));
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            if child.wait()?.success() {
                Ok(())
            } else {
                Err(io::Error::other(failure))
            }
        })
        .await?
    }
}

type AuthRead = Result<Option<Value>, CheckFailure>;

/// One native credential lookup at a time, shared by everyone asking while it runs. It can take
/// long (macOS asking you about the Keychain, a slow disk) and can't be stopped, so it stays the
/// one in flight when whoever asked gives up. Once it's done, the next check sees the store again.
#[derive(Default)]
struct AuthReads {
    active: Mutex<Option<(PathBuf, WeakShared<BoxFuture<'static, AuthRead>>)>>,
}
impl AuthReads {
    async fn read(
        &self,
        home: PathBuf,
        load: impl FnOnce(&Path) -> AuthRead + Send + 'static,
    ) -> AuthRead {
        let lookup = {
            let mut active = self.active.lock().expect("Codex auth read");
            let running = active
                .as_ref()
                .filter(|(path, _)| path == &home)
                .and_then(|(_, lookup)| lookup.upgrade())
                .filter(|lookup| lookup.peek().is_none());
            running.unwrap_or_else(|| {
                let path = home.clone();
                let lookup = async move {
                    tokio::task::spawn_blocking(move || load(&path)).await.map_err(io::Error::other)?
                }
                .boxed()
                .shared();
                *active = lookup.downgrade().map(|lookup| (home, lookup));
                tokio::spawn(lookup.clone());
                lookup
            })
        };
        lookup.await
    }
}

fn read_auth(home: &Path) -> AuthRead {
    read_auth_using(home, keychain)
}

fn read_auth_using(home: &Path, lookup: impl FnOnce(&str) -> Option<Value>) -> AuthRead {
    let mode = match fs::read_to_string(home.join("config.toml")) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error.into()),
        Ok(settings) => {
            settings.lines().find_map(|line| {
                let value = line.trim().strip_prefix("cli_auth_credentials_store")?;
                let value = value.trim_start().strip_prefix('=')?.trim();
                let value = value.trim_matches(|quote| quote == '"' || quote == '\'');
                matches!(value, "keyring" | "auto").then(|| value.to_owned())
            })
        }
    };
    if mode.is_some()
        && let Some(saved) = lookup(&keychain_account(home))
    {
        return Ok(Some(saved));
    }
    if mode.as_deref() == Some("keyring") {
        return Ok(None);
    }
    Ok(crate::account_check::read_record(&home.join("auth.json"))?)
}

fn plan_proof(credentials: &Credentials) -> Option<(String, String)> {
    let mark = credentials.mark.clone();
    let identity = chatgpt_identity(&credentials.token, credentials.account.as_deref())?;
    Some((mark, identity))
}

fn login_claim<'a>(id: &'a Value, access: &'a Value) -> Option<&'a str> {
    id["email"]
        .as_str()
        .or_else(|| access["https://api.openai.com/profile"]["email"].as_str())
}

fn api_key_identity(saved: &Value) -> Option<String> {
    saved["OPENAI_API_KEY"]
        .as_str()
        .filter(|key| !key.is_empty())
        .map(|key| format!("api-key:{}", fingerprint(key)))
}

fn oauth(saved: &Value) -> Option<Credentials> {
    let key = saved["OPENAI_API_KEY"]
        .as_str()
        .is_some_and(|key| !key.is_empty());
    if saved["auth_mode"] == "apikey" || (saved["auth_mode"].is_null() && key) {
        return None;
    }
    let tokens = &saved["tokens"];
    let token = tokens["access_token"]
        .as_str()
        .filter(|token| !token.is_empty())?;
    Some(Credentials {
        token: token.to_owned(),
        mark: fingerprint(&saved.to_string()),
        account: tokens["account_id"].as_str().map(str::to_owned),
    })
}

/// The Keychain's (or keyring's) item Codex keeps its sign-in in, by its home.
fn keychain_account(home: &Path) -> String {
    let canonical = fs::canonicalize(home).unwrap_or_else(|_| home.to_owned());
    let digest = Sha256::digest(canonical.as_os_str().as_encoded_bytes());
    format!("cli|{}", &hex::encode(digest)[..16])
}
fn keychain(account: &str) -> Option<Value> {
    let env: Environment = crate::login_path::environment();
    // Tests never read the computer's Keychain.
    if env_value(Platform::current(), &env, "KUVO_TEST_PATH_ONLY") == Some(OsStr::new("1")) {
        return None;
    }
    let output = if cfg!(target_os = "macos") {
        std::process::Command::new("/usr/bin/security")
            .args([
                "find-generic-password",
                "-s",
                "Codex Auth",
                "-a",
                account,
                "-w",
            ])
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output()
            .ok()?
    } else if cfg!(target_os = "linux") {
        let secret = which(OsStr::new("secret-tool"), &env, &[])?;
        std::process::Command::new(secret.path())
            .args([
                "lookup",
                "application",
                "rust-keyring",
                "service",
                "Codex Auth",
                "username",
                account,
                "target",
                "default",
            ])
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output()
            .ok()?
    } else {
        return None;
    };
    output
        .status
        .success()
        .then(|| serde_json::from_slice(&output.stdout).ok())
        .flatten()
        .filter(Value::is_object)
}

/// What a JSON Web Token says of itself, never checked: only to tell who it's for.
fn claims(token: &str) -> Option<Value> {
    let part = token.trim().split('.').nth(1)?;
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(part.trim_end_matches('='))
        .ok()?;
    serde_json::from_slice(&bytes).ok().filter(Value::is_object)
}

pub(super) fn chatgpt_identity(token: &str, account: Option<&str>) -> Option<String> {
    let text = |value: &Value| {
        value
            .as_str()
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_lowercase)
    };
    let auth = claims(token).map(|claims| claims["https://api.openai.com/auth"].clone());
    let auth = auth.as_ref();
    let found = auth
        .and_then(|auth| text(&auth["chatgpt_account_id"]))
        .or_else(|| account.and_then(|id| text(&Value::from(id))))?;
    // (A workspace's members share its account: each one's own limits.)
    let user =
        auth.and_then(|auth| text(&auth["chatgpt_user_id"]).or_else(|| text(&auth["user_id"])));
    Some(match user {
        Some(user) => format!("chatgpt:{found}/{user}"),
        None => format!("chatgpt:{found}"),
    })
}

/// A fingerprint of a value: for sign-ins this records who, never the secret.
pub(crate) fn fingerprint(secret: &str) -> String {
    hex::encode(Sha256::digest(secret.as_bytes()))[..16].to_owned()
}

/// What an added account shares with your own Codex: settings, instructions, skills and the like,
/// your history and conversations (with the locks that guard writing them), and the installed
/// program. Only these, by name: everything else in a Codex folder is that folder's own, above all
/// its databases (`state_5.sqlite` and their `-wal`/`-shm`), sign-ins (its own and MCP servers'),
/// locks, logs, caches, memories and scratch. Codex adds and renumbers those as it goes, so a list
/// of what not to share would miss the next one, and a database next to another's write-ahead log
/// is corrupted.
const SHARED: [&str; 17] = [
    "config.toml",
    "AGENTS.md",
    "AGENTS.override.md",
    "hooks.json",
    "prompts",
    "skills",
    "rules",
    "agents",
    "plugins",
    "themes",
    "history.jsonl",
    "sessions",
    "archived_sessions",
    // The locks for writing a conversation, with the conversations they guard.
    "thread-writer-locks",
    // Images it made, which its conversations name by path.
    "generated_images",
    "packages",
    "bin",
];

/// An added account's Codex folder: links to what it shares with yours (`SHARED`), and its own
/// everything else. Any other link in it goes: one an earlier box made to your databases, their
/// logs, locks or sign-in, or one to what's gone. Its own files are never touched.
fn shadow_home(home: &Path, own: &Path) {
    use kuvo_os::files;
    // A folder that turns out to be yours is left alone: its links are your own.
    if let (Ok(home), Ok(own)) = (fs::canonicalize(home), fs::canonicalize(own))
        && home == own
    {
        return;
    }
    if kuvo_store::files::private_folder(home).is_err() {
        return;
    }
    let wanted: Vec<OsString> = SHARED
        .iter()
        .map(OsString::from)
        .filter(|name| fs::symlink_metadata(own.join(name)).is_ok())
        .collect();
    for name in &wanted {
        let link = home.join(name);
        let target = own.join(name);
        match fs::symlink_metadata(&link) {
            Ok(found) if found.file_type().is_symlink() => {
                if fs::read_link(&link).is_ok_and(|to| to == target) {
                    continue;
                }
                let _ = files::remove_link(&link);
            }
            // Something of its own there already: kept.
            Ok(_) => continue,
            Err(_) => {}
        }
        let _ = files::symlink(&target, &link, target.is_dir());
    }
    // Links to anything else: gone.
    for entry in fs::read_dir(home).into_iter().flatten().flatten() {
        if entry.file_type().is_ok_and(|kind| kind.is_symlink())
            && !wanted.contains(&entry.file_name())
        {
            let _ = files::remove_link(&entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 12-21: a PC with Codex's desktop app was offered Codex to install.
    #[test]
    fn on_windows_codex_is_found_where_its_desktop_app_keeps_it() {
        let pc = tempfile::tempdir().unwrap();
        let copies = pc.path().join("OpenAI/Codex/bin");
        for (folder, days) in [("newer", 1), ("older", 9), (".staging-next", 0)] {
            fs::create_dir_all(copies.join(folder)).unwrap();
            let program = fs::File::create(copies.join(folder).join("codex.exe")).unwrap();
            let written = std::time::SystemTime::now() - std::time::Duration::from_secs(days * 86_400);
            program.set_modified(written).unwrap();
        }
        fs::create_dir_all(copies.join("unfinished")).unwrap();
        let home = pc.path().join("home");
        assert_eq!(
            windows_folders(pc.path(), Some(&home)),
            [
                pc.path().join("Programs/OpenAI/Codex/bin"),
                home.join(".codex/packages/standalone/current/bin"),
                copies.join("newer"),
                copies.join("older"),
            ]
        );
    }

    fn token(claims: Value) -> String {
        let body = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(claims.to_string());
        format!("e30.{body}.sig")
    }

    #[test]
    fn a_chatgpt_sign_in_is_its_account_and_its_member() {
        let auth = "https://api.openai.com/auth";
        let both =
            token(json!({ auth: { "chatgpt_account_id": "Acc", "chatgpt_user_id": "User" } }));
        assert_eq!(
            chatgpt_identity(&both, None).as_deref(),
            Some("chatgpt:acc/user")
        );
        let account = token(json!({}));
        assert_eq!(
            chatgpt_identity(&account, Some("acc")).as_deref(),
            Some("chatgpt:acc")
        );
        assert_eq!(chatgpt_identity("not a token", None), None);
    }

    #[test]
    fn an_api_key_sign_in_has_no_chatgpt_credentials() {
        assert!(oauth(&json!({"auth_mode":"apikey","tokens":{"access_token":"x"}})).is_none());
        assert!(oauth(&json!({"OPENAI_API_KEY":"sk"})).is_none());
        let found = oauth(&json!({"tokens":{"access_token":"x","account_id":"a"}})).unwrap();
        assert_eq!(
            (found.token.as_str(), found.account.as_deref()),
            ("x", Some("a"))
        );
    }

    #[test]
    fn a_keyring_store_uses_the_canonical_folder_and_never_falls_back_to_a_file() {
        let folder = tempfile::tempdir().unwrap();
        fs::write(
            folder.path().join("config.toml"),
            "cli_auth_credentials_store = \"keyring\"\n",
        )
        .unwrap();
        fs::write(
            folder.path().join("auth.json"),
            r#"{"tokens":{"access_token":"file-fixture","account_id":"file"}}"#,
        )
        .unwrap();
        let key = format!(
            "cli|{}",
            &hex::encode(Sha256::digest(
                fs::canonicalize(folder.path())
                    .unwrap()
                    .as_os_str()
                    .as_encoded_bytes()
            ))[..16]
        );
        let saved = read_auth_using(folder.path(), |account| {
            assert_eq!(account, key);
            Some(json!({"tokens":{"access_token":"keyring-fixture","account_id":"keyring"}}))
        })
        .unwrap().unwrap();
        assert_eq!(oauth(&saved).unwrap().account.as_deref(), Some("keyring"));
        assert!(read_auth_using(folder.path(), |_| None).unwrap().is_none());
        fs::write(
            folder.path().join("config.toml"),
            "cli_auth_credentials_store = \"auto\"\n",
        )
        .unwrap();
        assert_eq!(
            oauth(&read_auth_using(folder.path(), |_| Some(saved.clone())).unwrap().unwrap())
                .unwrap()
                .account
                .as_deref(),
            Some("keyring")
        );
        assert_eq!(
            oauth(&read_auth_using(folder.path(), |_| None).unwrap().unwrap())
                .unwrap()
                .account
                .as_deref(),
            Some("file")
        );
    }

    /// A Codex folder as Codex leaves it: settings, instructions and skills next to its
    /// databases, their logs, a lock, logs and a (fixture) sign-in.
    #[cfg(unix)]
    fn your_codex(folder: &Path) {
        fs::create_dir_all(folder.join("skills/review")).unwrap();
        fs::create_dir_all(folder.join("log")).unwrap();
        fs::write(folder.join("config.toml"), "model = \"fixture\"\n").unwrap();
        fs::write(folder.join("AGENTS.md"), "Be brief.\n").unwrap();
        fs::write(folder.join("skills/review/SKILL.md"), "fixture\n").unwrap();
        for name in [
            "state_5.sqlite",
            "state_5.sqlite-wal",
            "state_5.sqlite-shm",
            "logs_2.sqlite",
            ".sqlite-maintenance.lock",
            "auth.json",
            "auth.lock",
            "models_cache.json",
        ] {
            fs::write(folder.join(name), "yours").unwrap();
        }
    }

    #[cfg(unix)]
    fn entries(folder: &Path) -> Vec<(String, Option<PathBuf>)> {
        let mut found: Vec<_> = fs::read_dir(folder)
            .unwrap()
            .flatten()
            .map(|entry| {
                (
                    entry.file_name().to_string_lossy().into_owned(),
                    fs::read_link(entry.path()).ok(),
                )
            })
            .collect();
        found.sort();
        found
    }

    #[cfg(unix)]
    #[test]
    fn an_added_account_links_only_what_it_shares_never_databases_locks_or_its_sign_in() {
        let root = tempfile::tempdir().unwrap();
        let (yours, home) = (root.path().join("codex"), root.path().join("account"));
        your_codex(&yours);

        shadow_home(&home, &yours);

        assert_eq!(
            entries(&home),
            ["AGENTS.md", "config.toml", "skills"]
                .map(|name| (name.to_owned(), Some(yours.join(name))))
        );
    }

    #[cfg(unix)]
    #[test]
    fn an_earlier_accounts_links_to_databases_and_dangling_links_go_but_its_own_files_stay() {
        use std::os::unix::fs::symlink;
        let root = tempfile::tempdir().unwrap();
        let (yours, home) = (root.path().join("codex"), root.path().join("account"));
        your_codex(&yours);
        fs::create_dir_all(&home).unwrap();
        // As a box left it on a Linux server: its own database, the write-ahead log and shared
        // memory of yours beside it (one of them gone), and other links to databases and locks.
        fs::write(home.join("state_5.sqlite"), "its own").unwrap();
        fs::write(home.join("auth.json"), "its own").unwrap();
        for name in [
            "state_5.sqlite-wal",
            "logs_2.sqlite",
            ".sqlite-maintenance.lock",
            "auth.lock",
            "log",
        ] {
            symlink(yours.join(name), home.join(name)).unwrap();
        }
        for name in [
            "goals_1.sqlite-shm",
            "queue_1.sqlite-wal",
            "memories_1.sqlite",
        ] {
            symlink(yours.join(name), home.join(name)).unwrap();
        }
        fs::remove_file(yours.join("state_5.sqlite-shm")).unwrap();
        symlink(
            yours.join("state_5.sqlite-shm"),
            home.join("state_5.sqlite-shm"),
        )
        .unwrap();

        shadow_home(&home, &yours);

        assert_eq!(
            entries(&home),
            [
                ("AGENTS.md", Some(yours.join("AGENTS.md"))),
                ("auth.json", None),
                ("config.toml", Some(yours.join("config.toml"))),
                ("skills", Some(yours.join("skills"))),
                ("state_5.sqlite", None),
            ]
            .map(|(name, link)| (name.to_owned(), link))
        );
        assert_eq!(fs::read(home.join("state_5.sqlite")).unwrap(), b"its own");
        assert_eq!(fs::read(home.join("auth.json")).unwrap(), b"its own");
        // Yours is untouched.
        for name in [
            "state_5.sqlite",
            "state_5.sqlite-wal",
            "logs_2.sqlite",
            "auth.lock",
        ] {
            assert_eq!(fs::read(yours.join(name)).unwrap(), b"yours");
        }
        assert!(yours.join("log").is_dir());
    }

    #[cfg(unix)]
    #[test]
    fn a_link_that_is_still_right_is_kept_and_its_own_settings_win() {
        use std::os::unix::fs::{MetadataExt, symlink};
        let root = tempfile::tempdir().unwrap();
        let (yours, home) = (root.path().join("codex"), root.path().join("account"));
        your_codex(&yours);
        fs::create_dir_all(&home).unwrap();
        symlink(yours.join("skills"), home.join("skills")).unwrap();
        symlink(root.path().join("elsewhere"), home.join("AGENTS.md")).unwrap();
        fs::write(home.join("config.toml"), "its own").unwrap();
        let kept = fs::symlink_metadata(home.join("skills")).unwrap().ino();

        shadow_home(&home, &yours);

        assert_eq!(
            fs::symlink_metadata(home.join("skills")).unwrap().ino(),
            kept
        );
        assert_eq!(
            fs::read_link(home.join("AGENTS.md")).unwrap(),
            yours.join("AGENTS.md")
        );
        assert_eq!(fs::read(home.join("config.toml")).unwrap(), b"its own");
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_that_is_your_own_codex_keeps_its_links() {
        let root = tempfile::tempdir().unwrap();
        let yours = root.path().join("codex");
        your_codex(&yours);
        std::os::unix::fs::symlink(root.path().join("notes"), yours.join("memories")).unwrap();
        let before = entries(&yours);

        shadow_home(&yours, &yours);

        assert_eq!(entries(&yours), before);
    }

    #[tokio::test]
    async fn overlapping_auth_reads_share_one_lookup_but_the_next_read_is_fresh() {
        let reader = AuthReads::default();
        let home = PathBuf::from("fixture");
        let (begun, started) = tokio::sync::oneshot::channel();
        let (release, wait) = std::sync::mpsc::channel();
        let first = reader.read(home.clone(), move |_| {
            begun.send(()).unwrap();
            wait.recv().unwrap();
            Ok(Some(json!({"account":"first"})))
        });
        let second = reader.read(home.clone(), |_| panic!("A pending lookup must be shared"));
        let unlock = async {
            started.await.unwrap();
            release.send(()).unwrap();
        };
        let (first, second, ()) = tokio::join!(first, second, unlock);
        assert_eq!(first, second);
        assert_eq!(first.unwrap().unwrap()["account"], "first");
        assert_eq!(
            reader
                .read(home, |_| Ok(Some(json!({"account":"next"}))))
                .await
                .unwrap().unwrap()["account"],
            "next"
        );
    }

    #[tokio::test]
    async fn a_lookup_whoever_asked_gave_up_on_is_taken_up_by_the_next_ask() {
        let reader = AuthReads::default();
        let home = PathBuf::from("fixture");
        let (begun, started) = tokio::sync::oneshot::channel();
        let (release, wait) = std::sync::mpsc::channel();
        let first = reader.read(home.clone(), move |_| {
            begun.send(()).unwrap();
            wait.recv().unwrap();
            Ok(Some(json!({"account":"first"})))
        });
        // (Dropped here, as a tab's read is once its time is up.)
        tokio::select! {
            _ = first => panic!("The lookup was not held"),
            begun = started => begun.unwrap(),
        }
        let second = reader.read(home.clone(), |_| panic!("The lookup still runs: no second one"));
        let unlock = async { release.send(()).unwrap() };
        let (second, ()) = tokio::join!(second, unlock);
        assert_eq!(second.unwrap().unwrap()["account"], "first");
    }
}

/// Resolve the native transcript home exactly as Codex is launched.
pub(crate) fn codex_home(managed: Option<&Path>) -> Option<PathBuf> {
    if let Some(managed) = managed {
        return Some(managed.to_owned());
    }
    let env: Environment = std::env::vars_os().collect();
    env_value(Platform::current(), &env, "CODEX_HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(|| Program::user_home(&env).map(|home| home.join(".codex")))
}
