use std::{
    ffi::OsStr,
    fs, io,
    io::Read,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU8, AtomicU64, Ordering},
    },
    thread,
    time::{Duration, Instant, SystemTime},
};

use kuvo_os::{
    platform::{Environment, Executable, Platform, env_value},
    process::{Spawn, Stdio},
};
use kuvo_store::home::Home;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{
    account_check::AccountStatus,
    program_updates::{Build, node_platform},
    sign_in::{Attempt, Request, command as sign_in},
};

use super::model::Catalog;

#[derive(Clone)]
pub(super) struct Program {
    pub home: Home,
    pub holder_binary: PathBuf,
    account: String,
    managed: Option<PathBuf>,
    /// Claude turned this sign-in away in a run, though `claude auth status` may still say
    /// signed in: when its credentials had last been written then. Until they're written again,
    /// the account needs a sign-in.
    turned_away: Arc<Mutex<Option<SystemTime>>>,
    /// Signed in with a key, paid by the token (not a Claude plan), as it last said: unknown
    /// until it's asked.
    uses_key: Arc<AtomicU8>,
    /// Counts updates of Claude Code: a conversation's Claude Code started before the last one
    /// starts again at its next message.
    updates: Arc<AtomicU64>,
    identity: Arc<tokio::sync::Mutex<Option<IdentityCache>>>,
    keychain: Arc<kuvo_os::keychain::CredentialDate>,
    login_end: Arc<Mutex<Option<LoginEnd>>>,
}

struct LoginEnd {
    written: SystemTime,
    program: crate::program_updates::FileStamp,
    ends_at: Option<u64>,
}

struct IdentityCache {
    path: PathBuf,
    stamp: (u64, Option<SystemTime>),
    value: Option<(String, String)>,
}

const UNKNOWN: u8 = 0;
const PLAN: u8 = 1;
const KEY: u8 = 2;

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Status {
    logged_in: bool,
    #[serde(default)]
    auth_method: String,
    email: Option<String>,
    api_provider: Option<String>,
    #[serde(skip)]
    local_oauth: bool,
    // A malformed optional date must never fail login confirmation.
    #[serde(default, skip_serializing)]
    login_expires_at: serde_json::Value,
}

// COMPAT(2027-03-11): Read the old Claude Console sign-in record. Goes when supported upgrades, restores and rollbacks no longer need the old records.
#[derive(Deserialize)]
struct Legacy {
    token: String,
}

/// Claude Code's npm package for this computer: one program.
pub(super) fn build() -> Option<Build> {
    let platform = node_platform()?;
    // (Alpine and the like have musl's C library only.)
    let musl = cfg!(target_os = "linux")
        && Path::new(&format!("/lib/ld-musl-{}.so.1", std::env::consts::ARCH)).exists();
    let program = if cfg!(windows) { "claude.exe" } else { "claude" };
    Some(Build {
        package: format!("@anthropic-ai/claude-code-{platform}{}", if musl { "-musl" } else { "" }),
        suffix: String::new(),
        part: format!("package/{program}"),
        entry: program.into(),
    })
}

impl Program {
    pub fn new(
        home: Home,
        holder_binary: PathBuf,
        account: String,
        managed: Option<PathBuf>,
    ) -> Self {
        Self {
            home,
            holder_binary,
            account,
            managed,
            turned_away: Arc::default(),
            uses_key: Arc::default(),
            updates: Arc::default(),
            identity: Arc::default(),
            keychain: Arc::default(),
            login_end: Arc::default(),
        }
    }

    /// Updates of Claude Code so far.
    pub fn updates(&self) -> u64 {
        self.updates.load(Ordering::SeqCst)
    }

    pub fn updated(&self) {
        self.updates.fetch_add(1, Ordering::SeqCst);
    }

    /// Signed in with an API key: what Claude Code says a turn cost is what it costs. Asked
    /// first if it never has been.
    pub(crate) async fn uses_key(&self) -> bool {
        if self.uses_key.load(Ordering::Relaxed) == UNKNOWN {
            let _ = self.probe().await;
        }
        self.uses_key.load(Ordering::Relaxed) == KEY
    }

    /// Claude turned the sign-in away in a run: the account needs one until it's written again.
    pub(crate) fn turn_away(&self) {
        self.keychain.invalidate();
        let written = self.credentials_written();
        *self
            .turned_away
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()) = Some(written);
    }

    /// When the sign-in was last written: signing in, or renewing it. Claude Code keeps it in
    /// `.credentials.json` in its folder, or on a Mac in the Keychain, by the folder's name.
    pub(super) fn credentials_written(&self) -> SystemTime {
        let env: Environment = std::env::vars_os().collect();
        let platform = Platform::current();
        let own = self.managed.clone().or_else(|| {
            env_value(platform, &env, "CLAUDE_CONFIG_DIR")
                .filter(|value| !value.is_empty())
                .map(PathBuf::from)
        });
        let folder = own.clone().or_else(|| {
            kuvo_os::platform::Account::current()
                .and_then(|account| account.home_folder(platform, &env))
                .ok()
                .map(|home| home.join(".claude"))
        });
        let file = folder
            .and_then(|folder| fs::metadata(folder.join(".credentials.json")).ok())
            .and_then(|metadata| metadata.modified().ok())
            .unwrap_or(SystemTime::UNIX_EPOCH);
        // Tests never read the computer's Keychain.
        if !cfg!(target_os = "macos")
            || env_value(platform, &env, "KUVO_TEST_PATH_ONLY") == Some(OsStr::new("1"))
        {
            return file;
        }
        let service = match own {
            Some(own) => {
                let digest = Sha256::digest(own.as_os_str().as_encoded_bytes());
                format!("Claude Code-credentials-{}", &hex::encode(digest)[..8])
            }
            None => "Claude Code-credentials".into(),
        };
        file.max(
            self.keychain
                .written(&service)
                .unwrap_or(SystemTime::UNIX_EPOCH),
        )
    }

    fn token_file(&self) -> PathBuf {
        self.home
            .root()
            .join("agents/claude/tokens")
            .join(format!("{}.json", self.account))
    }

    fn token(&self) -> Option<String> {
        let saved = fs::read(self.token_file()).ok()?;
        let legacy: Legacy = serde_json::from_slice(&saved).ok()?;
        (!legacy.token.is_empty()).then_some(legacy.token)
    }

    fn forget_token(&self) -> io::Result<()> {
        let path = self.token_file();
        match fs::remove_file(&path) {
            Ok(()) => {
                if let Some(folder) = path.parent() {
                    let _ = fs::remove_dir(folder);
                }
                Ok(())
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
        }
    }

    pub fn environment(&self, legacy: bool) -> Environment {
        let mut env: Environment = crate::login_path::agent_environment();
        env.retain(|name, _| !name.eq_ignore_ascii_case("CLAUDE_CODE_OAUTH_TOKEN"));
        if legacy && let Some(token) = self.token() {
            env.insert("CLAUDE_CODE_OAUTH_TOKEN".into(), token.into());
        }
        if let Some(home) = &self.managed {
            env.retain(|name, _| !name.eq_ignore_ascii_case("CLAUDE_CONFIG_DIR"));
            env.insert("CLAUDE_CONFIG_DIR".into(), home.as_os_str().into());
        }
        env.insert(
            "CLAUDE_CODE_TMPDIR".into(),
            self.scratch().join("claude").into(),
        );
        let updates = crate::program_updates::may_update_itself(self.home.root(), "claude");
        if !updates || env.contains_key(OsStr::new("KUVO_AGENTS_REMOTE")) {
            env.insert("DISABLE_AUTOUPDATER".into(), "1".into());
        }
        // It reaches the relay's servers on this computer: never through a proxy.
        crate::tool_relay::unproxied_loopback(&mut env);
        env
    }

    pub(crate) fn config_home(&self, directory: &Path) -> Option<PathBuf> {
        config_home(directory, self.managed.as_deref())
    }

    /// Whether the person set how much of a command's output Claude Code gives its agent, in their
    /// environment or in any of the settings it reads in `directory`: then it's left to that.
    pub(crate) fn own_output_limit(&self, directory: &Path) -> bool {
        const NAME: &str = "BASH_MAX_OUTPUT_LENGTH";
        let env = crate::login_path::agent_environment();
        if env_value(Platform::current(), &env, NAME).is_some_and(|value| !value.is_empty()) {
            return true;
        }
        let managed = if cfg!(target_os = "macos") {
            "/Library/Application Support/ClaudeCode"
        } else if cfg!(windows) {
            r"C:\Program Files\ClaudeCode"
        } else {
            "/etc/claude-code"
        };
        let project = directory.join(".claude");
        [
            self.config_home(directory).map(|folder| folder.join("settings.json")),
            Some(project.join("settings.json")),
            Some(project.join("settings.local.json")),
            Some(Path::new(managed).join("managed-settings.json")),
        ]
        .into_iter()
        .flatten()
        .filter_map(|file| serde_json::from_slice::<serde_json::Value>(&fs::read(file).ok()?).ok())
        .any(|settings| !settings["bashOutputMaxChars"].is_null() || !settings["env"][NAME].is_null())
    }

    /// The files `local_status` reads. (On a Mac the sign-in itself is in the Keychain, and
    /// `.claude.json` says who it is.)
    pub fn sign_in_files(&self) -> Vec<PathBuf> {
        let record = self.record_home().map(|home| home.join(".claude.json"));
        let config = self.config_home(self.home.root()).into_iter().flat_map(|folder| {
            [".credentials.json", "settings.json"].map(|name| folder.join(name))
        });
        record.into_iter().chain(config).collect()
    }

    /// Where Claude Code keeps who's signed in (`.claude.json`): its folder when it's given one,
    /// else your home.
    fn record_home(&self) -> Option<PathBuf> {
        if let Some(managed) = &self.managed {
            return Some(managed.clone());
        }
        let env: Environment = std::env::vars_os().collect();
        let platform = Platform::current();
        if let Some(config) = env_value(platform, &env, "CLAUDE_CONFIG_DIR")
            .filter(|value| !value.to_string_lossy().trim().is_empty())
        {
            return Some(PathBuf::from(config));
        }
        let account = kuvo_os::platform::Account::current().ok()?;
        account.home_folder(platform, &env).ok()
    }

    /// Its sign-in, as a fingerprint of who it is: the same through Claude Code's renewals, which
    /// Kuvo never sees, and nothing of the account in it. None when no one's signed in that way.
    pub(crate) async fn sign_in_mark(&self) -> Option<String> {
        Some(self.plan_sign_in().await?.mark)
    }

    pub async fn plan_sign_in(&self) -> Option<crate::roster::PlanSignIn> {
        self.oauth_sign_in(true).await
    }

    pub async fn account_identity(&self) -> Option<String> {
        self.oauth_sign_in(false).await.map(|sign_in| sign_in.identity)
    }

    /// A replacement login can belong to the same account. Ignore changes
    /// to preferences and rewrites of the same credential in the same file.
    pub(super) async fn login_mark(&self) -> Option<String> {
        let (account, _) = self.record_identity().await?;
        let program = self.clone();
        tokio::task::spawn_blocking(move || {
            let file = program.config_home(program.home.root())?.join(".credentials.json");
            let mut hash = Sha256::new();
            hash.update(account);
            let generation = match fs::File::open(file) {
                Ok(mut login) => {
                    let metadata = login.metadata().ok()?;
                    std::io::copy(&mut login, &mut hash).ok()?;
                    metadata.created().or_else(|_| metadata.modified()).ok()?
                }
                // Keychain-owned credentials stay in the Keychain.
                Err(error) if error.kind() == io::ErrorKind::NotFound => program.credentials_written(),
                Err(_) => return None,
            };
            hash.update(generation.duration_since(SystemTime::UNIX_EPOCH).ok()?.as_nanos().to_le_bytes());
            Some(hex::encode(hash.finalize()))
        }).await.ok()?
    }

    pub(super) async fn record_identity(&self) -> Option<(String, String)> {
        let path = self.record_home()?.join(".claude.json");
        let stamp = tokio::fs::metadata(&path).await.ok()?;
        let stamp = (stamp.len(), stamp.modified().ok());
        {
            let mut cache = self.identity.lock().await;
            if let Some(kept) = cache
                .as_ref()
                .filter(|c| c.path == path && c.stamp == stamp)
            {
                kept.value.clone()
            } else {
                let raw = tokio::fs::read(&path).await.ok()?;
                let parsed = (|| {
                    let record: serde_json::Value = serde_json::from_slice(&raw).ok()?;
                    let account = &record["oauthAccount"];
                    let uuid = account["accountUuid"].as_str()?.trim().to_lowercase();
                    if uuid.is_empty() {
                        return None;
                    }
                    let organization = account["organizationUuid"]
                        .as_str()
                        .map(|id| id.trim().to_lowercase())
                        .unwrap_or_default();
                    let raw = format!("anthropic:{uuid}|{organization}");
                    let mark = hex::encode(&Sha256::digest(&raw)[..8]);
                    Some((mark, raw))
                })();
                if cache
                    .as_ref()
                    .is_none_or(|old| old.path != path || old.value != parsed)
                {
                    self.keychain.invalidate();
                }
                *cache = Some(IdentityCache {
                    path,
                    stamp,
                    value: parsed.clone(),
                });
                parsed
            }
        }
    }

    async fn oauth_sign_in(&self, plan_only: bool) -> Option<crate::roster::PlanSignIn> {
        let identity = self.record_identity().await?;
        // The identity record outlives some sign-outs. Accounts' local status
        // also requires the CLI's actual OAuth credential (file or Keychain).
        let program = self.clone();
        tokio::task::spawn_blocking(move || {
            let status = program.local_status(&program.environment(false)).ok()?;
            if !status.local_oauth || (plan_only && status.auth_method != "claude.ai") {
                return None;
            }
            let turned_away = *program
                .turned_away
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            if turned_away.is_some_and(|at| program.credentials_written() <= at) {
                return None;
            }
            Some(crate::roster::PlanSignIn {
                mark: identity.0,
                identity: identity.1,
                login: status.email,
            })
        })
        .await
        .ok()
        .flatten()
    }

    /// Claude Code's saved OAuth profile describes the organization whose limits
    /// this login uses. The CLI's usage command may still return the older
    /// subscription type (for example Pro after upgrading to Max).
    pub(super) async fn profile_plan(
        &self,
        identity: &str,
        reported_tier: &serde_json::Value,
    ) -> Option<String> {
        let path = self.record_home()?.join(".claude.json");
        let record: serde_json::Value =
            serde_json::from_slice(&tokio::fs::read(path).await.ok()?).ok()?;
        let account = &record["oauthAccount"];
        let uuid = account["accountUuid"].as_str()?.trim().to_lowercase();
        let organization = account["organizationUuid"]
            .as_str()
            .unwrap_or_default()
            .trim()
            .to_lowercase();
        if format!("anthropic:{uuid}|{organization}") != identity {
            return None;
        }
        // The CLI's rate tier in this reading outranks the saved one.
        // Only override the saved organization type with a recognized current
        // tier; a maker profile's own organization type remains authoritative.
        let reported_kind = reported_tier.as_str().map(str::to_ascii_lowercase)
            .and_then(|tier| tier.split("claude_").nth(1).and_then(|s| s.split('_').next())
                .filter(|name| matches!(*name, "free" | "pro" | "max" | "ultra" | "team" | "enterprise"))
                .map(str::to_owned))
            .map(serde_json::Value::String);
        let tier = reported_tier.as_str().filter(|tier| !tier.is_empty())
            .map(|_| reported_tier).unwrap_or(&account["rateLimitTier"]);
        super::plan_name(reported_kind.as_ref().unwrap_or(&account["organizationType"]), tier)
    }

    pub fn scratch(&self) -> PathBuf {
        self.home.run().join("agents/tmp")
    }

    /// The one Kuvo runs: an early version taken here, else the computer's own.
    pub fn executable(&self, env: &Environment) -> Option<Executable> {
        let own = self.own_executable(env)?;
        Some(crate::program_updates::in_use(self.home.root(), "claude", own, env))
    }

    /// The computer's own.
    pub fn own_executable(&self, env: &Environment) -> Option<Executable> {
        let platform = Platform::current();
        let mut folders = Vec::new();
        let user_home = if platform == Platform::Windows {
            "USERPROFILE"
        } else {
            "HOME"
        };
        if let Some(home) = env_value(platform, env, user_home).map(Path::new) {
            folders.push(home.join(".local/bin"));
            folders.push(home.join(".claude/local"));
        }
        if env_value(platform, env, "KUVO_TEST_PATH_ONLY") != Some(OsStr::new("1")) {
            folders.extend(["/opt/homebrew/bin".into(), "/usr/local/bin".into()]);
        }
        crate::program_updates::whole::find("claude", env, &folders)
    }

    pub(crate) fn kept_version(&self) -> Option<String> {
        let env = self.environment(false);
        let executable = self.executable(&env)?;
        crate::program_updates::kept_installed_version(
            executable.path(),
            &self.home.run().join("agents/program-cache"),
        )
    }

    /// Each account keeps its own discovered models across restarts.
    pub fn catalog_file(&self) -> PathBuf {
        self.home
            .run()
            .join("agents/claude/catalogs")
            .join(format!("{}.json", self.account))
    }

    fn local_status(&self, env: &Environment) -> io::Result<Status> {
        let read = |folder: Option<PathBuf>, name: &str| -> io::Result<serde_json::Value> {
            let folder = folder.ok_or_else(|| io::Error::other("Claude Code’s account folder couldn’t be found."))?;
            Ok(crate::account_check::read_record(&folder.join(name))?.unwrap_or_default())
        };
        let record = read(self.record_home(), ".claude.json")?;
        let account = &record["oauthAccount"];
        let settings = read(self.config_home(self.home.root()), "settings.json")?;
        let configured = |name| {
            env_value(Platform::current(), env, name).is_some_and(|value| !value.is_empty())
                || settings["env"][name]
                    .as_str()
                    .is_some_and(|value| !value.is_empty())
        };
        let key = configured("ANTHROPIC_API_KEY")
            || configured("ANTHROPIC_AUTH_TOKEN")
            || settings["apiKeyHelper"]
                .as_str()
                .is_some_and(|helper| !helper.is_empty());
        let cloud = [
            ("CLAUDE_CODE_USE_BEDROCK", "bedrock"),
            ("CLAUDE_CODE_USE_VERTEX", "vertex"),
            ("CLAUDE_CODE_USE_FOUNDRY", "foundry"),
        ]
        .into_iter()
        .find_map(|(name, service)| configured(name).then(|| service.to_owned()));
        let oauth = account.is_object() && self.credentials_written() != SystemTime::UNIX_EPOCH;
        Ok(Status {
            logged_in: key || cloud.is_some() || oauth,
            login_expires_at: Default::default(),
            local_oauth: oauth && !key && cloud.is_none(),
            auth_method: if key || cloud.is_some() || account["organizationType"] == "api" {
                "console_api_key".into()
            } else if oauth {
                "claude.ai".into()
            } else {
                "none".into()
            },
            email: account["emailAddress"].as_str().map(str::to_owned),
            api_provider: cloud,
        })
    }

    pub async fn probe(&self) -> io::Result<(AccountStatus, bool)> {
        let program = self.clone();
        tokio::task::spawn_blocking(move || program.probe_blocking()).await?
    }

    fn probe_blocking(&self) -> io::Result<(AccountStatus, bool)> {
        let env = self.environment(false);
        let mut answer = AccountStatus {
            installed: false,
            signed_in: false,
            label: None,
            identity: None,
            sign_in_ends_at: None,
            label_describes_method: false,
            message: None,
            ended: false,
            unchecked: false,
        };
        if self.executable(&env).is_none() {
            answer.message = Some("Install Claude Code, then sign in here.".into());
            return Ok((answer, false));
        }
        let status = self.local_status(&env)?;
        answer.installed = true;
        answer.signed_in = status.logged_in;
        let key = !status.auth_method.is_empty() && status.auth_method != "claude.ai";
        self.uses_key
            .store(if key { KEY } else { PLAN }, Ordering::Relaxed);
        let legacy = self.token().is_some();
        if status.logged_in {
            let label = status.email.clone().or_else(|| {
                status.api_provider.filter(|provider| provider != "firstParty")
            });
            // Credentials are evidence of who signed in, not their current plan.
            answer.label = label.or_else(|| key.then(|| "Anthropic API key".into()));
            answer.label_describes_method = status.email.is_none();
            answer.identity = status.email;
            if legacy {
                self.forget_token()?;
            }
        } else if legacy {
            answer.signed_in = true;
            answer.label = Some("Claude plan".into());
            answer.label_describes_method = true;
            answer.message = Some("Sign in again to see your plan's usage.".into());
        } else {
            answer.message = Some(
                "Sign in to Claude Code with your Claude plan or an Anthropic Console account."
                    .into(),
            );
        }
        let mut turned_away = self
            .turned_away
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if let Some(written) = *turned_away {
            if self.credentials_written() > written {
                *turned_away = None;
            } else if answer.signed_in {
                answer.signed_in = false;
                answer.ended = true;
                answer.label = None;
                answer.identity = None;
                answer.label_describes_method = false;
                answer.message = Some("Claude ended this sign-in. Sign in again.".into());
            }
        }
        Ok((answer, status.logged_in && legacy))
    }

    /// Only Accounts asks for this detail. Admission and model discovery stay local.
    /// Even "no date" is cached for this credential and executable (older CLIs).
    pub(super) fn login_end(&self, passive: bool) -> Option<u64> {
        let written = self.credentials_written();
        if written == SystemTime::UNIX_EPOCH || self.uses_key.load(Ordering::Relaxed) != PLAN {
            return None;
        }
        let env = self.environment(false);
        let executable = self.executable(&env)?;
        let program = crate::program_updates::file_stamp(executable.path())?;
        let mut cache = if passive {
            self.login_end.try_lock().ok()?
        } else {
            self.login_end.lock().unwrap_or_else(|p| p.into_inner())
        };
        if let Some(last) = &*cache
            && last.written == written && last.program == program
        {
            return last.ends_at;
        }
        if passive { return None; }
        let status = native_status(executable, env, self.home.root()).ok()?;
        self.keychain.invalidate();
        if self.credentials_written() != written { return None; }
        let ends_at = status.end();
        *cache = Some(LoginEnd { written, program, ends_at });
        ends_at
    }

    pub async fn login(
        &self,
        request: Request,
        models: Catalog,
    ) -> io::Result<std::sync::Arc<dyn Attempt>> {
        let method = match request.method.as_str() {
            "claudeai" => "--claudeai",
            "console" => "--console",
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "That isn't a Claude Code sign-in method.",
                ));
            }
        };
        let program = self.clone();
        let confirm = self.clone();
        let home = self.home.root().to_owned();
        let handle = tokio::runtime::Handle::current();
        let options = tokio::task::spawn_blocking(move || {
            let env = program.environment(false);
            let executable = program.executable(&env).ok_or_else(|| {
                io::Error::new(io::ErrorKind::NotFound, "Install Claude Code first.")
            })?;
            if let Some(managed) = &program.managed {
                kuvo_store::files::private_folder(managed)?;
            }
            let mut spawn = Spawn::new(executable.path(), env);
            spawn.executable = executable;
            spawn.cwd = Some(home);
            spawn.args = ["auth", "login", method]
                .into_iter()
                .map(Into::into)
                .collect();
            Ok::<_, io::Error>(sign_in::Options {
                spawn,
                temporary: program.scratch(),
                printed_page: request.remote && !request.browser_return,
                code_prompt: Some("Paste code here if prompted >"),
                instructions: "Finish signing in on Claude’s page.",
                code_instructions: "Sign in on Claude’s page, then paste its code here.",
                user_code: None,
                confirm: Box::new(move || {
                    let env = confirm.environment(false);
                    confirm.executable(&env).is_some_and(|executable| {
                        let program = crate::program_updates::file_stamp(executable.path());
                        let Ok(status) = native_status(executable, env, confirm.home.root()) else { return false };
                        confirm.keychain.invalidate();
                        let written = confirm.credentials_written();
                        *confirm.login_end.lock().unwrap_or_else(|p| p.into_inner()) =
                            program.map(|program| LoginEnd { written, program, ends_at: status.end() });
                        status.logged_in
                    })
                }),
                completed: Box::new(move || {
                    program.keychain.invalidate();
                    let _ = program.forget_token();
                    handle.block_on(models.clear());
                }),
            })
        })
        .await??;
        sign_in::start(options).await
    }

    pub async fn logout(&self) -> io::Result<()> {
        let program = self.clone();
        tokio::task::spawn_blocking(move || {
            program.keychain.invalidate();
            program.forget_token()?;
            let env = program.environment(false);
            if let Some(executable) = program.executable(&env) {
                let (success, _) =
                    command(executable, env, &["auth", "logout"], program.home.root())?;
                if !success {
                    return Err(io::Error::other("Claude Code couldn't sign out."));
                }
            }
            program.keychain.invalidate();
            Ok(())
        })
        .await?
    }
}

impl Status {
    fn end(&self) -> Option<u64> {
        if !self.logged_in || self.auth_method != "claude.ai" { return None; }
        let end = self.login_expires_at.as_str()?.parse::<jiff::Timestamp>().ok()?;
        u64::try_from(end.as_millisecond()).ok().filter(|ms| *ms > 0)
    }
}

fn native_status(executable: Executable, env: Environment, cwd: &Path) -> io::Result<Status> {
    let (_, stdout) = command(executable, env, &["auth", "status", "--json"], cwd)?;
    serde_json::from_slice(&stdout)
        .map_err(|_| io::Error::other("Claude Code couldn't say whether it's signed in."))
}

/// The timeout owns the whole process tree, including descendants holding stdout open.
fn command(
    executable: Executable,
    env: Environment,
    args: &[&str],
    cwd: &Path,
) -> io::Result<(bool, Vec<u8>)> {
    let mut spawn = Spawn::new(executable.path(), env);
    spawn.priority = kuvo_os::process::Priority::Background;
    spawn.executable = executable;
    spawn.args = args.iter().map(Into::into).collect();
    spawn.cwd = Some(cwd.to_owned());
    spawn.stdout = Stdio::Pipe;
    let mut child = spawn.spawn()?;
    let stdout = child.stdout.take().expect("requested stdout pipe");
    let read = thread::Builder::new()
        .name("claude-auth-output".into())
        .spawn(move || {
            let mut bytes = Vec::new();
            stdout.take(1_000_001).read_to_end(&mut bytes)?;
            if bytes.len() > 1_000_000 {
                return Err(io::Error::other(
                    "Claude Code sent too much account output.",
                ));
            }
            Ok(bytes)
        })?;
    let deadline = Instant::now() + Duration::from_secs(20);
    while !child.has_exited()? {
        if Instant::now() >= deadline {
            child.stop(Duration::from_secs(1), |_| {})?;
            let _ = read.join();
            return Err(io::Error::from(io::ErrorKind::TimedOut));
        }
        thread::sleep(Duration::from_millis(20));
    }
    let status = child.wait()?;
    let bytes = read
        .join()
        .map_err(|_| io::Error::other("Claude account reader stopped."))??;
    Ok((status.success(), bytes))
}

/// Resolve the native transcript home exactly as Claude Code is launched.
pub(crate) fn config_home(directory: &Path, managed: Option<&Path>) -> Option<PathBuf> {
    let env: Environment = std::env::vars_os().collect();
    let platform = Platform::current();
    if let Some(managed) = managed {
        return Some(managed.to_owned());
    }
    if let Some(config) =
        env_value(platform, &env, "CLAUDE_CONFIG_DIR").filter(|value| !value.is_empty())
    {
        return Some(directory.join(config));
    }
    let account = kuvo_os::platform::Account::current().ok()?;
    let personal = account.home_folder(platform, &env).ok()?;
    Some(personal.join(".claude"))
}


#[cfg(test)]
mod plan_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_limit_the_person_set_in_any_settings_is_seen() {
        let home = tempfile::tempdir().unwrap();
        let project = home.path().join("project");
        fs::create_dir_all(project.join(".claude")).unwrap();
        let config = home.path().join("config");
        fs::create_dir_all(&config).unwrap();
        let program = Program::new(Home::new(home.path().to_owned()).unwrap(),
            home.path().join("unused"), "default".into(), Some(config.clone()));
        assert!(!program.own_output_limit(&project));
        for file in [config.join("settings.json"), project.join(".claude/settings.json"), project.join(".claude/settings.local.json")] {
            for set in [json!({"bashOutputMaxChars":20000}), json!({"env":{"BASH_MAX_OUTPUT_LENGTH":"20000"}})] {
                fs::write(&file, set.to_string()).unwrap();
                assert!(program.own_output_limit(&project), "{file:?} {set}");
            }
            fs::write(&file, r#"{"env":{"OTHER":"1"}}"#).unwrap();
            assert!(!program.own_output_limit(&project));
        }
    }

    #[test]
    fn sign_in_end_is_only_the_active_plans_login_deadline() {
        for (method, logged_in, end, expected) in [
            ("claude.ai", true, "2030-01-01T00:00:00.123Z", Some(1_893_456_000_123)),
            ("claude.ai", false, "2030-01-01T00:00:00Z", None),
            ("api_key", true, "2030-01-01T00:00:00Z", None),
            ("claude.ai", true, "unknown", None),
        ] {
            let status: super::Status = serde_json::from_value(serde_json::json!({
                "authMethod":method, "loggedIn":logged_in, "expiresAt":1234, "loginExpiresAt":end
            })).unwrap();
            assert_eq!(status.end(), expected);
        }
    }

    #[tokio::test]
    async fn a_new_usage_tier_renames_the_same_saved_claude_account() {
        let home = tempfile::tempdir().unwrap();
        fs::write(home.path().join(".claude.json"), serde_json::to_vec(&json!({
            "oauthAccount": {"accountUuid":"test", "organizationUuid":"org",
                "organizationType":"claude_max", "rateLimitTier":"default_claude_max_5x"}
        })).unwrap()).unwrap();
        let program = Program::new(Home::new(home.path().to_owned()).unwrap(),
            home.path().join("unused"), "default".into(), Some(home.path().to_owned()));
        let who = "anthropic:test|org";
        assert_eq!(program.profile_plan(who, &json!("default_claude_max_5x")).await.as_deref(), Some("Max"));
        assert_eq!(program.profile_plan(who, &json!("default_claude_max_20x")).await.as_deref(), Some("Ultra"));
        assert_eq!(program.profile_plan(who, &json!("default_claude_max_5x")).await.as_deref(), Some("Max"));
        assert_eq!(program.profile_plan(who, &json!("default_claude_pro")).await.as_deref(), Some("Pro"));
    }
}
