//! Claude Code's command line and stream-json protocol.

pub(crate) mod diagnostic;
mod generate;
mod grants;
mod model;
mod owned_paths;
mod permissions;
pub(crate) use permissions::ASKS_KUVO;
mod program;
pub(crate) use program::config_home;
pub(crate) mod projection;
mod results;
mod tasks;
mod thread;
mod title;
pub(crate) use thread::is_uuid;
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
    program_updates::{Definition, Early, Native},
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

    /// `relay`: the resident's, for Kuvo's tools and the computer's MCP servers.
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

struct PlanUsage {
    windows: Vec<crate::session::LimitWindow>,
    extra_usage: Option<crate::session::PlanSpend>,
    no_plan: bool,
}

fn usage_number(value: &Value) -> Option<f64> {
    value
        .as_f64()
        .or_else(|| value.as_str()?.trim().parse::<f64>().ok())
        .filter(|v| v.is_finite())
}

fn usage_timestamp(value: &Value) -> Option<u64> {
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
}

fn scope_model(scope: &Value) -> Option<&str> {
    scope["scope"]["model"]["display_name"]
        .as_str()
        .or_else(|| scope["display_name"].as_str())
        .or_else(|| scope["scope"]["display_name"].as_str())
        .map(str::trim)
        .filter(|name| !name.is_empty())
}

fn add_scoped_usage(add: &mut impl FnMut(&str, &Value, u32, Option<String>), scope: &Value) {
    let Some(model) = scope_model(scope) else {
        return;
    };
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

/// Reads Claude Code's `get_usage` reply. A window object may be present with a null meter
/// (`utilization` is nullable, and newer versions add `utilization_precise`); that window is
/// unknown, not a malformed answer. The unified `limits` rows and a flat usage body are read
/// too. None means the reply could not be read at all.
fn parse_plan_usage(answer: &Value) -> Option<PlanUsage> {
    use crate::session::{LimitWindow, PlanSpend};
    let available = answer["rate_limits_available"] != false;
    let has_usage_fields = |value: &Value| {
        [
            "five_hour",
            "seven_day",
            "seven_day_sonnet",
            "seven_day_opus",
            "seven_day_oauth_apps",
            "seven_day_cowork",
            "seven_day_omelette",
            "limits",
            "model_scoped",
            "extra_usage",
        ]
        .iter()
        .any(|name| value.get(*name).is_some())
    };
    let nested = &answer["rate_limits"];
    let rate = if nested.is_object() {
        nested
    } else if nested.is_null() && has_usage_fields(answer) {
        answer
    } else {
        nested
    };
    if !rate.is_object() && available {
        return None;
    }
    let mut windows = Vec::new();
    let mut malformed = false;
    let mut add = |id: &str, v: &Value, minutes: u32, model: Option<String>| {
        if v.is_null() {
            return;
        }
        if !v.is_object() {
            malformed = true;
            return;
        }
        let mut known = false;
        let mut used = None;
        for key in [
            "utilization",
            "utilization_precise",
            "percent",
            "used_percentage",
        ] {
            let Some(value) = v.get(key) else {
                continue;
            };
            known = true;
            if value.is_null() {
                continue;
            }
            match usage_number(value) {
                Some(value) => {
                    if used.is_none() {
                        used = Some(value);
                    }
                }
                None => {
                    malformed = true;
                    return;
                }
            }
        }
        if !known {
            malformed = true;
            return;
        }
        let Some(used) = used else {
            return;
        };
        if windows.iter().any(|w: &LimitWindow| w.id == id) {
            return;
        }
        let reset = if v["resets_at"].is_null() {
            &v["resetsAt"]
        } else {
            &v["resets_at"]
        };
        let resets_at = usage_timestamp(reset);
        if !reset.is_null() && resets_at.is_none() {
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
    };
    add("five_hour", &rate["five_hour"], 300, None);
    add("seven_day", &rate["seven_day"], 10080, None);
    if let Some(rows) = rate["limits"].as_array() {
        for row in rows {
            match row["kind"].as_str() {
                Some("session") => add("five_hour", row, 300, None),
                Some("weekly_all") => add("seven_day", row, 10080, None),
                Some("weekly_scoped") => add_scoped_usage(&mut add, row),
                _ => {}
            }
        }
    }
    if let Some(rows) = rate["model_scoped"].as_array() {
        for row in rows {
            add_scoped_usage(&mut add, row);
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
    let invalid_scopes = ["limits", "model_scoped"]
        .into_iter()
        .any(|name| !rate[name].is_null() && !rate[name].is_array());
    let extra = [&rate["extra_usage"], &answer["extra_usage"]]
        .into_iter()
        .find(|value| value.is_object())
        .unwrap_or(&rate["extra_usage"]);
    let mut extra_usage = None;
    if extra["is_enabled"] == true
        && extra["currency"].as_str().is_none_or(|code| code == "USD")
    {
        let divisor = 10f64.powf(
            usage_number(&extra["decimal_places"])
                .unwrap_or(2.0)
                .clamp(0., 8.),
        );
        extra_usage = Some(PlanSpend {
            amount: usage_number(&extra["used_credits"])
                .unwrap_or(0.)
                .max(0.0)
                .round()
                / divisor,
            limit: usage_number(&extra["monthly_limit"])
                .filter(|n| *n > 0.0)
                .map(|n| n.round() / divisor),
            resets_at: usage_timestamp(&extra["resets_at"]),
        });
    }
    if available
        && (malformed || invalid_scopes || windows.is_empty() && extra["is_enabled"] != true)
    {
        return None;
    }
    Some(PlanUsage {
        windows,
        extra_usage,
        no_plan: !available,
    })
}

impl Claude {
    /// The resets left and nothing of the limits, which only Claude Code itself reads. Asked of
    /// the maker at most hourly unless `anew`.
    async fn resets_only(&self, anew: bool) -> Option<crate::session::DirectPlanReading> {
        use crate::session::{DirectPlanReading, PlanLimitReading};
        let before = self.plan_sign_in().await?;
        let resets = self.grants.limits(&self.program, anew).await?;
        let after = self.plan_sign_in().await?;
        if after.mark != before.mark || after.identity != before.identity {
            return None;
        }
        let mut direct = DirectPlanReading::windows(PlanLimitReading {
            windows: vec![],
            sign_in: Some(before.mark),
        });
        direct.only_resets = true;
        direct.resets = Some(resets);
        Some(direct)
    }
}

impl Agent for Claude {
    fn conversation_title<'a>(&'a self, store: &'a crate::session_store::SessionStore,
        session: &'a str, provider: &'a str, directory: &'a std::path::Path) -> BoxFuture<'a, Option<String>> {
        Box::pin(async move {
            let home = self.program.config_home(directory)?;
            let state = store.saved_state(session, provider).await.ok()??;
            let native = state.get("claudeSession")?.as_str()?.to_owned();
            let directory = directory.to_owned();
            // The CLI starts its title alongside the first answer. It may append it after
            // sending the result, without a stream notification. Give that write one chance.
            let read = || {
                let (home, directory, native) = (home.clone(), directory.clone(), native.clone());
                tokio::task::spawn_blocking(move || title::read(&home, &directory, &native))
            };
            if let Some(title) = read().await.ok()? {
                return Some(title);
            }
            tokio::time::sleep(Duration::from_secs(5)).await;
            read().await.ok()?
        })
    }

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
        crate::native_carry::claude_memory(&self.program.config_home(directory)?, directory, metadata)
    }

    fn can_generate(&self) -> bool {
        true
    }

    fn generate<'a>(
        &'a self,
        prompt: &'a str,
        model: Option<&'a crate::session::ModelRef>,
    ) -> AdapterCall<'a, crate::generate::OneOff> {
        let (program, prompt, model) = (self.program.clone(), prompt.to_owned(), model.cloned());
        Box::pin(crate::generate::stoppable(move |stop| generate::answer(program, prompt, model, stop)))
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
                identity,
                login,
                ..
            }) = self.plan_sign_in().await
            else {
                return Ok(None);
            };
            // A reset-only check never starts a Claude process. The resident
            // requests a complete read when a connected client needs one.
            // File-owned grants can be refreshed at their hourly maker limit.
            if !explicit {
                return Ok(self.resets_only(false).await);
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
            use crate::session::{DirectPlanReading, DirectPlanStatus, PlanLimitReading};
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
            let Some(PlanUsage {
                windows,
                extra_usage,
                no_plan,
            }) = parse_plan_usage(&answer)
            else {
                return Ok(Some(DirectPlanReading::failed(mark, DirectPlanStatus::Changed)));
            };
            let mut direct = DirectPlanReading::windows(PlanLimitReading {
                windows,
                sign_in: Some(mark.clone()),
            });
            if no_plan {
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
            direct.extra_usage = extra_usage;
            direct.resets = self.grants.limits(&self.program, false).await;
            if direct.resets.is_none() && cfg!(target_os = "macos") {
                direct.reset_unreadable=Some("Claude Code keeps this Mac's sign-in in the Keychain, so its resets show only from a Linux computer of yours signed in to Claude Code with the same account.".into());
            }
            Ok(Some(direct))
        })
    }
    fn read_plan_resets(
        &self,
    ) -> Option<AdapterCall<'_, Option<crate::session::DirectPlanReading>>> {
        Some(Box::pin(async { Ok(self.resets_only(true).await) }))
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
            let (status, replaced) = self.program.probe().await?;
            if replaced {
                self.models.invalidate().await;
            }
            Ok(status)
        })
    }

    fn sign_in_end<'a>(&'a self, _: &'a AccountStatus, passive: bool) -> BoxFuture<'a, Option<u64>> {
        let program = self.program.clone();
        Box::pin(async move {
            // A slow optional date must not turn the whole account into "unchecked".
            // Finish once off the page and use the existing account-change feed.
            let mut read = tokio::task::spawn_blocking(move || program.login_end(passive));
            if let Ok(answer) = tokio::time::timeout(Duration::from_millis(500), &mut read).await {
                return answer.ok().flatten();
            }
            if !passive && let Some(feed) = self.feed.clone() {
                let id = self.provider.clone();
                tokio::spawn(async move {
                    if let Ok(Some(_)) = read.await {
                        feed.emit("integration.updated", serde_json::json!({"integrationID": id}));
                    }
                });
            }
            None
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

    /// Its own list, as Claude Code gives it before any prompt.
    fn ask_models(&self) -> AdapterCall<'_, Models> {
        Box::pin(self.models.ask(self.program.clone()))
    }

    fn keep_account(&self) -> Duration {
        Duration::from_secs(30)
    }

    fn login_identity(&self) -> BoxFuture<'_, Option<String>> {
        Box::pin(async { self.program.record_identity().await.map(|(account, _)| account) })
    }

    fn login_mark(&self) -> BoxFuture<'_, Option<String>> {
        Box::pin(self.program.login_mark())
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
            executable: self.program.own_executable(&env)?.path().to_owned(),
            npm_package: Some("@anthropic-ai/claude-code".into()),
            native: Some(Native {
                args: vec!["update".into()],
                markers: vec!["/.local/share/claude/".into(), "/.claude/local/".into()],
                dist_tag: Some(update_channel(&env).into()),
            }),
            // (Someone's own channel can be the slower `stable`.)
            early: Early::here(self.program.home.root(), crate::accounts::AgentKind::Claude, &["latest", "next"], program::build()),
        })
    }

    /// COMPAT(2027-03-11): Its models are asked of the new Claude Code; idle holders on older versions stop right
    /// away, and busy ones finish their turn before stopping.
    /// Goes when all supported peers, clients and rollback releases use the replacement.
    fn program_updated(&self) -> AdapterCall<'_, ()> {
        Box::pin(async {
            self.program.updated();
            self.models.invalidate().await;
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
            let tools = self.relay.as_ref().map(|relay| relay.resume_held(session));
            let recovery = thread::Recovery::new(controller, note, program, tools);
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const RECORDED_USAGE_2_1_348: &str =
        include_str!("../tests/fixtures/claude-usage-2.1.348.jsonl");

    fn millis(at: &str) -> u64 {
        at.parse::<jiff::Timestamp>()
            .expect("fixture timestamp")
            .as_millisecond()
            .try_into()
            .expect("positive timestamp")
    }

    #[test]
    fn claude_usage_2_1_348_with_null_meters_and_precise_percentages_is_read() {
        let frame: Value =
            serde_json::from_str(RECORDED_USAGE_2_1_348.trim()).expect("fixture is one reply");
        assert_eq!(frame["type"], "control_response");
        let answer = &frame["response"]["response"];
        let usage = parse_plan_usage(answer).expect("the recorded 2.1.348 reply is readable");
        assert!(!usage.no_plan);
        let windows: Vec<_> = usage
            .windows
            .iter()
            .map(|window| (window.id.as_str(), window.used, window.minutes, window.model.as_deref()))
            .collect();
        assert_eq!(
            windows,
            [
                ("five_hour", 0.34, Some(300), None),
                ("seven_day_opus", 0.11, Some(10080), Some("Opus")),
            ]
        );
        assert_eq!(
            usage.windows[0].resets_at,
            Some(millis("2026-12-16T18:00:00Z"))
        );
        assert_eq!(
            usage.windows[1].resets_at,
            Some(millis("2026-12-21T00:00:00Z"))
        );
        assert!(usage.extra_usage.is_none());
    }

    #[test]
    fn claude_usage_reads_unified_limit_rows_and_precise_percentage() {
        let answer = json!({
            "rate_limits_available": true,
            "rate_limits": {
                "limits": [
                    {"kind":"session","utilization":null,"utilization_precise":33.5,"resets_at":1_700_000_000u64},
                    {"kind":"weekly_all","percent":12,"resets_at":"2026-12-20T00:00:00Z"},
                    {"kind":"weekly_scoped","scope":{"model":{"display_name":"Fable"}},"percent":7,"resets_at":1_700_003_600u64}
                ],
                "extra_usage": {"is_enabled": false}
            }
        });
        let usage = parse_plan_usage(&answer).expect("unified limit rows are readable");
        let windows: Vec<_> = usage
            .windows
            .iter()
            .map(|window| (window.id.as_str(), window.used, window.resets_at))
            .collect();
        assert_eq!(
            windows,
            [
                ("five_hour", 0.335, Some(1_700_000_000_000)),
                ("seven_day", 0.12, Some(millis("2026-12-20T00:00:00Z"))),
                ("seven_day_fable", 0.07, Some(1_700_003_600_000)),
            ]
        );
        assert_eq!(usage.windows[2].model.as_deref(), Some("Fable"));
    }

    #[test]
    fn claude_usage_rejects_a_truly_unreadable_answer() {
        let answer = json!({
            "rate_limits_available": true,
            "rate_limits": {
                "five_hour": {"utilization": 34, "resets_at": "2026-12-16T18:00:00Z"},
                "seven_day": {"utilization": "malformed", "resets_at": "2026-12-21T00:00:00Z"}
            }
        });
        assert!(parse_plan_usage(&answer).is_none());
    }
}
