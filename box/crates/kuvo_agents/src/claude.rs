//! Claude Code's command line and stream-json protocol.

pub(crate) mod diagnostic;
mod generate;
mod grants;
mod model;
mod owned_paths;
mod permissions;
mod program;
pub(crate) use program::config_home;
pub(crate) mod projection;
mod results;
mod tasks;
pub(crate) use tasks::file_end;
mod thread;
mod tools;
mod wire;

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
    program_updates::{Definition, Native},
    roster::{Agent, Factory},
    runtime::{AdapterCall, Adoption},
    session::{SessionContext, Thread},
    sign_in::{Attempt, Request},
    tool_relay::ToolRelay,
};

#[derive(Clone)]
pub struct ClaudeFactory {
    home: Home,
    holder_binary: PathBuf,
    feed: Option<crate::feed::Feed>,
    relay: Option<ToolRelay>,
}

impl ClaudeFactory {
    pub fn new(home: Home, holder_binary: PathBuf) -> Self {
        Self {
            home,
            holder_binary,
            feed: None,
            relay: None,
        }
    }

    /// `relay`: the resident's, for Kuvo Code's tools and the computer's MCP servers.
    pub fn with_relay(mut self, relay: ToolRelay) -> Self {
        self.relay = Some(relay);
        self
    }

    pub fn with_feed(mut self, feed: crate::feed::Feed) -> Self {
        self.feed = Some(feed);
        self
    }
}

/// COMPAT(2027-03-11): Older Macs ran Claude Console in Kuvo's own folder. Its native sign-in belongs to
/// that exact path, so register the folder without copying its contents.
/// Goes when all supported peers, clients and rollback releases use the replacement.
pub async fn adopt_console_folder(home: &Home) -> io::Result<()> {
    if !cfg!(target_os = "macos") {
        return Ok(());
    }
    const FOLDER: &str = "claude/console";
    let agents = home.root().join("agents");
    let directory = agents.join(FOLDER);
    let used = tokio::task::spawn_blocking(move || {
        if directory.ancestors().take(3).any(|folder| {
            !std::fs::symlink_metadata(folder).is_ok_and(|metadata| metadata.is_dir())
        }) {
            return false;
        }
        if directory.join(".claude.json").exists() || directory.join("projects").exists() {
            return true;
        }
        // Preserve any unrecognized files left by the old CLI.
        let _ = std::fs::remove_dir(directory);
        false
    })
    .await?;
    if used {
        crate::accounts::Accounts::for_home(home)
            .adopt_home(
                crate::accounts::AgentKind::Claude,
                FOLDER.into(),
                Some("Anthropic Console".into()),
            )
            .await?;
    }
    Ok(())
}

impl Factory for ClaudeFactory {
    fn create(&self, account: &Account, home: Option<PathBuf>) -> io::Result<Arc<dyn Agent>> {
        let program = program::Program::new(
            self.home.clone(),
            self.holder_binary.clone(),
            account.id.clone(),
            home,
        );
        let models = model::Catalog::new(program.catalog_file(), self.feed.clone())?;
        Ok(Arc::new(Claude {
            program,
            provider: account.provider().to_string(),
            threads: Mutex::new(Threads::default()),
            grants: grants::Reader::default(),
            feed: self.feed.clone(),
            relay: self.relay.clone(),
            models,
        }))
    }
}

/// Where Claude Code keeps your own settings and projects, as it's started for your own account
/// (`~/.claude`, or where `CLAUDE_CONFIG_DIR` says).
pub(crate) fn personal_config_home(directory: &std::path::Path) -> Option<PathBuf> {
    program::config_home(directory, None)
}

/// The channel Claude Code's own updater follows, as its settings say.
fn update_channel(env: &kuvo_os::platform::Environment) -> &'static str {
    use kuvo_os::platform::{Platform, env_value};
    let platform = Platform::current();
    let user = if platform == Platform::Windows {
        "USERPROFILE"
    } else {
        "HOME"
    };
    let folder = env_value(platform, env, "CLAUDE_CONFIG_DIR")
        .map(PathBuf::from)
        .or_else(|| env_value(platform, env, user).map(|home| PathBuf::from(home).join(".claude")));
    let stable = folder
        .and_then(|folder| std::fs::read(folder.join("settings.json")).ok())
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
        .is_some_and(|settings| settings["autoUpdatesChannel"] == "stable");
    if stable { "stable" } else { "latest" }
}

struct Claude {
    program: program::Program,
    models: model::Catalog,
    provider: String,
    threads: Mutex<Threads>,
    grants: grants::Reader,
    feed: Option<crate::feed::Feed>,
    relay: Option<ToolRelay>,
}

#[derive(Default)]
struct Threads {
    open: HashMap<String, Arc<thread::Conversation>>,
    held: HashMap<String, thread::Recovery>,
}

impl Claude {
    async fn stop_threads(&self, shutdown: bool) -> io::Result<()> {
        let (open, held) = {
            let mut threads = self.threads.lock().await;
            let open: Vec<_> = if shutdown {
                threads.open.drain().map(|(_, thread)| thread).collect()
            } else {
                threads.open.values().cloned().collect()
            };
            (open, std::mem::take(&mut threads.held))
        };
        let mut failures = join_all(open.iter().map(|thread| thread.stop(shutdown)))
            .await
            .into_iter()
            .filter_map(Result::err);
        let held = join_all(held.into_values().map(thread::Recovery::stop)).await;
        failures
            .next()
            .or_else(|| held.into_iter().find_map(Result::err))
            .map_or(Ok(()), Err)
    }
}

/// Anthropic calls Max 5x "Max" and Max 20x "Ultra". As in OpenUsage,
/// the organization's own plan is authoritative, not the CLI's older cached
/// subscription_type. A non-Max tier may carry its own multiplier.
fn plan_name(kind: &Value, tier: &Value) -> Option<String> {
    let kind = kind.as_str().unwrap_or_default().trim().to_ascii_lowercase();
    let kind = kind.strip_prefix("claude_").unwrap_or(&kind);
    let tier = tier.as_str().unwrap_or_default().to_ascii_lowercase();
    if kind.is_empty() || kind == "api" || kind == "unknown" {
        return None;
    }
    if kind == "ultra" || kind == "max" && (tier.contains("ultra") || tier.contains("20x")) {
        return Some("Ultra".into());
    }
    if kind == "max" {
        return Some("Max".into());
    }
    let mut title = kind
        .split_whitespace()
        .map(|word| {
            let mut chars = word.chars();
            chars.next().map_or(String::new(), |first| {
                format!("{}{}", first.to_uppercase(), chars.as_str())
            })
        })
        .collect::<Vec<_>>()
        .join(" ");
    if let Some(multiplier) = tier
        .split(|c: char| !c.is_ascii_alphanumeric())
        .find(|part| {
            part.strip_suffix('x').is_some_and(|digits| {
                !digits.is_empty() && digits.bytes().all(|c| c.is_ascii_digit())
            })
        })
    {
        title.push(' ');
        title.push_str(multiplier);
    }
    Some(title)
}

impl Agent for Claude {
    fn conversation_files(
        &self,
        directory: &std::path::Path,
        metadata: &serde_json::Value,
        state: &crate::session::VendorState,
    ) -> crate::native_carry::Inventory {
        self.program
            .config_home(directory)
            .map_or(crate::native_carry::Inventory::Missing, |home| {
                crate::native_carry::claude_files(&home, directory, metadata, state)
            })
    }
    fn conversation_item(
        &self,
        directory: &std::path::Path,
        _: &serde_json::Value,
        state: &crate::session::VendorState,
        name: &str,
    ) -> Option<std::path::PathBuf> {
        let native = state.get("claudeSession")?.as_str()?;
        if name.strip_suffix(".jsonl").unwrap_or(name) != native {
            return None;
        }
        crate::native_carry::claude_place(&self.program.config_home(directory)?, directory, name)
    }
    fn conversation_roots(&self, directory: &std::path::Path) -> Vec<std::path::PathBuf> {
        self.program
            .config_home(directory)
            .into_iter()
            .map(|home| home.join("projects"))
            .collect()
    }
    fn conversation_memory(
        &self,
        directory: &std::path::Path,
        metadata: &serde_json::Value,
        _: &crate::session::VendorState,
    ) -> Option<(std::path::PathBuf, bool)> {
        Some(crate::native_carry::claude_memory(
            &self.program.config_home(directory)?,
            directory,
            metadata,
        ))
    }

    fn can_generate(&self) -> bool {
        true
    }

    fn generate<'a>(
        &'a self,
        prompt: &'a str,
        model: Option<&'a crate::session::ModelRef>,
    ) -> AdapterCall<'a, String> {
        Box::pin(generate::answer(
            self.program.clone(),
            prompt.to_owned(),
            model.cloned(),
        ))
    }

    fn account_identity(&self) -> BoxFuture<'_, Option<String>> {
        Box::pin(self.program.account_identity())
    }

    fn plan_sign_in(&self) -> BoxFuture<'_, Option<crate::roster::PlanSignIn>> {
        Box::pin(self.program.plan_sign_in())
    }

    fn read_plan_limits(
        &self,
        explicit: bool,
    ) -> AdapterCall<'_, Option<crate::session::DirectPlanReading>> {
        Box::pin(async move {
            let Some(crate::roster::PlanSignIn {
                mark: before,
                identity,
                login,
            }) = self.plan_sign_in().await
            else {
                return Ok(None);
            };
            // A reset-only check never starts a Claude process. The resident
            // requests a complete read when a connected client needs one.
            // File-owned grants can be refreshed at their hourly maker limit.
            if !explicit {
                let Some(resets) = self.grants.limits(&self.program).await else {
                    return Ok(None);
                };
                if self
                    .plan_sign_in()
                    .await
                    .as_ref()
                    .is_none_or(|sign_in| sign_in.mark != before || sign_in.identity != identity)
                {
                    return Ok(None);
                }
                let mut direct =
                    crate::session::DirectPlanReading::windows(crate::session::PlanLimitReading {
                        windows: vec![],
                        sign_in: Some(before),
                    });
                direct.only_resets = true;
                direct.resets = Some(resets);
                return Ok(Some(direct));
            }
            let result = model::usage(self.program.clone(), login, identity.clone()).await;
            let Some(crate::roster::PlanSignIn {
                mark,
                identity: current,
                ..
            }) = self.plan_sign_in().await
            else {
                return Ok(None);
            };
            if identity != current {
                return Ok(None);
            }
            use crate::session::{
                DirectPlanReading, DirectPlanStatus, LimitWindow, PlanLimitReading, PlanSpend,
            };
            // A failed read is still an observation of this confirmed account.
            // The previous windows and extras remain useful until a fresh answer.
            let answer = match result {
                Ok(answer) => answer,
                Err(error) => {
                    eprintln!("Could not refresh Claude Code limits: {error}");
                    let status = if error.kind() == io::ErrorKind::TimedOut {
                        DirectPlanStatus::TimedOut
                    } else {
                        DirectPlanStatus::Failed
                    };
                    return Ok(Some(DirectPlanReading::failed(mark, status)));
                }
            };
            let rate = &answer["rate_limits"];
            if !rate.is_object() && answer["rate_limits_available"] != false {
                return Ok(Some(DirectPlanReading::failed(
                    mark,
                    DirectPlanStatus::Changed,
                )));
            }
            if answer["rate_limits_available"] != false
                && ![
                    "five_hour",
                    "seven_day",
                    "seven_day_sonnet",
                    "seven_day_opus",
                    "limits",
                    "model_scoped",
                    "extra_usage",
                ]
                .iter()
                .any(|name| rate.get(*name).is_some())
            {
                return Ok(Some(DirectPlanReading::failed(
                    mark,
                    DirectPlanStatus::Changed,
                )));
            }
            let mut windows = vec![];
            let timestamp = |value: &Value| {
                value
                    .as_str()
                    .and_then(|at| at.parse::<jiff::Timestamp>().ok())
                    .and_then(|at| at.as_millisecond().try_into().ok())
                    .or_else(|| {
                        let n = value
                            .as_f64()
                            .or_else(|| value.as_str()?.trim().parse().ok())?;
                        (n.is_finite() && n > 0.).then_some(if n < 1e10 {
                            (n * 1000.).round() as u64
                        } else {
                            n.round() as u64
                        })
                    })
            };
            let number = |value: &Value| {
                value
                    .as_f64()
                    .or_else(|| value.as_str()?.trim().parse::<f64>().ok())
                    .filter(|v| v.is_finite())
            };
            let mut malformed = false;
            let mut add = |id: &str, v: &Value, minutes: u32, model: Option<String>| {
                if v.is_null() {
                    return;
                }
                if let Some(used) = number(&v["utilization"]).or_else(|| number(&v["percent"])) {
                    if windows.iter().any(|w: &LimitWindow| w.id == id) {
                        return;
                    }
                    let resets_at = timestamp(&v["resets_at"]);
                    if !v["resets_at"].is_null() && resets_at.is_none() {
                        malformed = true;
                        return;
                    }
                    windows.push(LimitWindow {
                        id: id.into(),
                        used: used / 100.0,
                        minutes: Some(minutes),
                        resets_at,
                        model,
                    });
                } else {
                    malformed = true;
                }
            };
            add("five_hour", &rate["five_hour"], 300, None);
            add("seven_day", &rate["seven_day"], 10080, None);
            // The raw OAuth usage endpoint reports model weekly meters in
            // limits[]. Native get_usage may instead flatten them to model_scoped[].
            // Prefer the current scoped shape if both are present.
            let scoped = rate["limits"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|scope| scope["kind"] == "weekly_scoped");
            for scope in scoped.chain(rate["model_scoped"].as_array().into_iter().flatten()) {
                if let Some(model) = scope["scope"]["model"]["display_name"]
                    .as_str()
                    .or_else(|| scope["display_name"].as_str())
                    .filter(|name| !name.is_empty())
                {
                    let id = format!(
                        "seven_day_{}",
                        model
                            .to_ascii_lowercase()
                            .chars()
                            .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
                            .collect::<String>()
                    );
                    add(&id, scope, 10080, Some(model.into()));
                }
            }
            add(
                "seven_day_sonnet",
                &rate["seven_day_sonnet"],
                10080,
                Some("Sonnet".into()),
            );
            add(
                "seven_day_opus",
                &rate["seven_day_opus"],
                10080,
                Some("Opus".into()),
            );
            let invalid_scopes = ["limits", "model_scoped"].into_iter().any(|name| {
                !rate[name].is_null() && !rate[name].is_array()
            });
            if answer["rate_limits_available"] != false
                && (malformed || invalid_scopes || windows.is_empty() && rate["extra_usage"]["is_enabled"] != true)
            {
                return Ok(Some(DirectPlanReading::failed(mark, DirectPlanStatus::Changed)));
            }
            let mut direct = DirectPlanReading::windows(PlanLimitReading {
                windows,
                sign_in: Some(mark.clone()),
            });
            if answer["rate_limits_available"] == false {
                direct.status = DirectPlanStatus::NoPlan;
            }
            let live_plan = match self.grants.profile_plan(&self.program, &current).await {
                Ok(plan) => plan,
                Err(()) => {
                    return Ok(Some(DirectPlanReading::failed(
                        mark.clone(),
                        DirectPlanStatus::Changed,
                    )));
                }
            };
            direct.plan = live_plan
                .or(self
                    .program
                    .profile_plan(&current, &answer["rate_limit_tier"])
                    .await)
                .or_else(|| plan_name(&answer["subscription_type"], &answer["rate_limit_tier"]));
            let extra = &rate["extra_usage"];
            if extra["is_enabled"] == true
                && extra["currency"].as_str().is_none_or(|code| code == "USD")
            {
                let divisor = 10f64.powf(
                    number(&extra["decimal_places"])
                        .unwrap_or(2.0)
                        .clamp(0., 8.),
                );
                direct.extra_usage = Some(PlanSpend {
                    amount: number(&extra["used_credits"])
                        .unwrap_or(0.)
                        .max(0.0)
                        .round()
                        / divisor,
                    limit: number(&extra["monthly_limit"])
                        .filter(|n| *n > 0.0)
                        .map(|n| n.round() / divisor),
                    resets_at: timestamp(&extra["resets_at"]),
                });
            }
            direct.resets = self.grants.limits(&self.program).await;
            if direct.resets.is_none() && cfg!(target_os = "macos") {
                direct.reset_unreadable=Some("Claude Code keeps this Mac's sign-in in the Keychain, so its resets show only from a Linux computer of yours signed in to Claude Code with the same account.".into());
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
            Ok(self
                .grants
                .consume(&self.program, identity, request, target)
                .await)
        })
    }
    fn probe_account(&self) -> BoxFuture<'_, Result<AccountStatus, CheckFailure>> {
        Box::pin(async {
            let (status, replaced) =
                self.program
                    .probe()
                    .await
                    .map_err(|error| match error.kind() {
                        io::ErrorKind::TimedOut => CheckFailure::TimedOut,
                        _ => CheckFailure::Failed(error.to_string()),
                    })?;
            if replaced {
                self.models.clear().await;
            }
            Ok(status)
        })
    }

    fn concrete_model<'a>(&'a self, model: &'a str) -> AdapterCall<'a, Option<String>> {
        Box::pin(async move {
            if model != "default" {
                return Ok(None);
            }
            let models = self.models.refresh(self.program.clone()).await?;
            if models.models.iter().any(|candidate| candidate.id == model) {
                return Ok(None);
            }
            Ok(models
                .models
                .into_iter()
                .find(|candidate| {
                    !candidate.provisional && candidate.aliases.iter().any(|alias| alias == model)
                })
                .map(|candidate| candidate.id))
        })
    }

    fn models(&self, refresh: bool) -> AdapterCall<'_, Models> {
        Box::pin(self.models.read(self.program.clone(), refresh))
    }

    fn keep_account(&self) -> Duration {
        Duration::from_secs(30)
    }

    fn sign_in_files(&self) -> Vec<PathBuf> {
        self.program.sign_in_files()
    }

    fn remote_sign_in(&self) -> bool {
        true
    }

    fn compacts(&self) -> bool {
        true
    }

    fn sign_in(&self, request: Request) -> AdapterCall<'_, Arc<dyn Attempt>> {
        Box::pin(self.program.login(request, self.models.clone()))
    }

    fn discover_signed_in_models(&self) -> BoxFuture<'_, ()> {
        Box::pin(self.models.discover(self.program.clone()))
    }

    fn sign_out(&self) -> AdapterCall<'_, ()> {
        Box::pin(async {
            self.stop_threads(false).await?;
            self.models.clear().await;
            self.program.logout().await?;
            Ok(())
        })
    }

    fn remove_credentials(&self) -> AdapterCall<'_, ()> {
        Box::pin(async {
            self.stop_threads(false).await?;
            self.models.clear().await;
            self.program.logout().await?;
            Ok(())
        })
    }

    fn shutdown(&self) -> AdapterCall<'_, ()> {
        Box::pin(async {
            let stopped = self.stop_threads(true).await;
            self.models.stop_pending().await;
            stopped
        })
    }

    /// Its own installer puts it in `~/.local/share/claude` (or `~/.claude/local`): `claude
    /// update`, on the channel its settings follow. Otherwise npm's.
    fn program(&self) -> Option<Definition> {
        let env = self.program.environment(false);
        Some(Definition {
            name: "Claude Code".into(),
            executable: self.program.executable(&env)?.path().to_owned(),
            npm_package: Some("@anthropic-ai/claude-code".into()),
            native: Some(Native {
                args: vec!["update".into()],
                markers: vec!["/.local/share/claude/".into(), "/.claude/local/".into()],
                dist_tag: Some(update_channel(&env).into()),
            }),
        })
    }

    /// COMPAT(2027-03-11): Its models are asked of the new Claude Code; idle holders on older versions stop right
    /// away, and busy ones finish their turn before stopping.
    /// Goes when all supported peers, clients and rollback releases use the replacement.
    fn program_updated(&self) -> AdapterCall<'_, ()> {
        Box::pin(async {
            self.program.updated();
            self.models.clear().await;
            let (open, idle_held) = {
                let mut threads = self.threads.lock().await;
                let open: Vec<_> = threads.open.values().cloned().collect();
                let idle_keys: Vec<_> = threads
                    .held
                    .iter()
                    .filter(|(_, recovery)| recovery.is_idle())
                    .map(|(session, _)| session.clone())
                    .collect();
                let idle_held: Vec<_> = idle_keys
                    .into_iter()
                    .filter_map(|session| threads.held.remove(&session))
                    .collect();
                (open, idle_held)
            };
            let _ = join_all(open.iter().map(|thread| thread.retire_if_quiet())).await;
            let _ = join_all(idle_held.into_iter().map(thread::Recovery::stop)).await;
            Ok(())
        })
    }

    fn prepare_replacement(&self) -> AdapterCall<'_, ()> {
        Box::pin(async {
            let threads: Vec<_> = self.threads.lock().await.open.values().cloned().collect();
            let prepared = join_all(threads.iter().map(|thread| thread.prepare()))
                .await
                .into_iter()
                .find_map(Result::err)
                .map_or(Ok(()), Err);
            self.models.stop_pending().await;
            prepared
        })
    }

    fn open_thread(&self, context: SessionContext) -> AdapterCall<'_, Arc<dyn Thread>> {
        Box::pin(async move {
            let mut threads = self.threads.lock().await;
            if let Some(thread) = threads.open.get(&context.session_id) {
                return Ok(thread.clone() as Arc<dyn Thread>);
            }
            let session = context.session_id.clone();
            let recovery = threads.held.remove(&session);
            let thread = Arc::new(thread::Conversation::spawn(
                self.program.clone(),
                self.models.clone(),
                self.provider.clone(),
                self.relay.clone(),
                context,
                recovery,
            ));
            threads.open.insert(session, thread.clone());
            Ok(thread as Arc<dyn Thread>)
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

    fn keeps_working(&self, session: &str) -> AdapterCall<'_, bool> {
        let session = session.to_owned();
        Box::pin(async move {
            let threads = self.threads.lock().await;
            Ok(threads
                .open
                .get(&session)
                .is_some_and(|thread| thread.keeps_working())
                || threads
                    .held
                    .get(&session)
                    .is_some_and(|held| !held.is_idle()))
        })
    }

    fn close_thread(&self, session: &str) -> AdapterCall<'_, ()> {
        let session = session.to_owned();
        Box::pin(async move {
            let (open, held) = {
                let mut threads = self.threads.lock().await;
                (threads.open.remove(&session), threads.held.remove(&session))
            };
            if let Some(held) = held {
                held.stop().await?;
            }
            match open {
                Some(thread) => thread.stop(false).await,
                None => Ok(()),
            }
        })
    }

    fn rewind_state(
        &self,
        session: &str,
        directory: &std::path::Path,
        mut state: crate::session::VendorState,
        removed: &[Value],
    ) -> Option<crate::session::VendorState> {
        if state.contains_key("claudeResumeAt") {
            // The source is still the old branch, not the latest cut. Without a
            // resolved fork we cannot be sure a second cut selects the current history.
            return None;
        }
        let config = self.program.config_home(directory)?;
        let cut = removed.first()?.get("id")?.as_str()?;
        let at = thread::rewind_at(&config, session, &state, cut)?;
        state.insert("claudeResumeAt".into(), at.into());
        state.remove("claudeCost");
        state.remove("claudeTold");
        state.remove("claudeSubagents");
        Some(state)
    }
}

impl Adoption for Claude {
    fn accepts(&self, record: &Record, turns: &BTreeMap<String, TurnNote>) -> bool {
        record.kind == HoldKind::ControlJson
            && record
                .meta
                .get("claudeAdapter")
                .and_then(serde_json::Value::as_u64)
                == Some(1)
            && record
                .meta
                .get("provider")
                .and_then(serde_json::Value::as_str)
                == Some(&self.provider)
            && record.meta.get("claudeReconnect") == Some(&serde_json::Value::Bool(true))
            && holder_session(record).is_some_and(|session| {
                (turns.is_empty() && record.exited.is_none())
                    || turns.len() == 1
                        && turns
                            .get("main")
                            .is_some_and(|note| note.session == session)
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
                .ok_or_else(|| io::Error::other("Claude Code holder has no saved session."))?;
            let note = turns.remove("main");
            let mut threads = self.threads.lock().await;
            if threads.open.contains_key(session) || threads.held.contains_key(session) {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "This conversation already has a Claude Code holder.",
                ));
            }
            let legacy_holder = !record.bounded_journal();
            let outdated = legacy_holder
                || crate::program_updates::store::is_outdated_executable(
                    self.program.home.root(),
                    "claude",
                    &record.program,
                );
            let program = (!outdated).then_some(self.program.updates());
            let recovery = thread::Recovery::new(controller, note, program);
            if legacy_holder && recovery.is_idle() {
                drop(threads);
                recovery.stop().await?;
            } else {
                threads.held.insert(session.into(), recovery);
            }
            Ok(())
        })
    }

    fn background_replay(&self, record: &Record) -> Option<u64> {
        thread::child_checkpoints(&record.meta)
            .iter()
            .map(|child| child.from)
            .chain(
                record
                    .meta
                    .get("claudeTasks")
                    .and_then(tasks::completion_replay),
            )
            .chain(
                record
                    .meta
                    .get("pendingReplay")
                    .and_then(|pending| pending["claudeOwn"].as_u64()),
            )
            .min()
    }

    fn restore_idle<'a>(
        &'a self,
        store: &'a crate::session_store::SessionStore,
        record: &'a Record,
    ) -> AdapterCall<'a, ()> {
        Box::pin(async move {
            let Some(session) = holder_session(record) else {
                return Ok(());
            };
            let children = !thread::child_checkpoints(&record.meta).is_empty();
            if children {
                let mut threads = self.threads.lock().await;
                if let Some(recovery) = threads.held.get_mut(session) {
                    recovery
                        .restore_children(store, self.feed.clone(), session)
                        .await?;
                }
            }
            if record.turns()?.is_empty()
                && (children
                    || record
                        .meta
                        .get("claudeTasks")
                        .is_some_and(|tasks| !tasks.is_null()))
                && let Some(context) = store.context(session, &self.provider).await?
            {
                self.open_thread(context).await?;
            }
            Ok(())
        })
    }

    /// A turn the resident won't take up (its end was written as the last resident went): the
    /// Claude Code left in it goes, so the conversation's next message starts one that resumes it.
    fn let_go<'a>(&'a self, turn: &'a TurnNote) -> AdapterCall<'a, ()> {
        Box::pin(async move {
            let (held, open) = {
                let mut threads = self.threads.lock().await;
                let held = threads
                    .held
                    .get(&turn.session)
                    .is_some_and(|held| held.holds(turn))
                    .then(|| threads.held.remove(&turn.session))
                    .flatten();
                (held, threads.open.get(&turn.session).cloned())
            };
            if let Some(held) = held {
                return held.stop().await;
            }
            if let Some(thread) = open {
                thread.let_go(turn.clone()).await?;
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
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-')))
    .then_some(id)
}
