//! Settings › Accounts' rows (`kuvo/agents/api/integration`): each coding-agent account here, with
//! its sign-in as last said, its program's version and the newest, how its update stands and
//! whether Update All updates it, and its ways in. The box's to say, so every client shows the
//! same. Its program's update notices are decided as its program is read.

mod installs;
pub mod look;

use kuvo_os::{
    timer_fires::{self, Timer},
    watch::{FileSet, WatchHub},
};
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, Mutex as Plain},
    time::Duration,
};

use serde::Serialize;
use serde_json::{Value, json};

use crate::{
    account_check::{AccountStatus, CheckFailure},
    accounts::{AgentKind, Provider, short_account_name},
    feed::Feed,
    program_updates::{
        Accounts, CHECKED_FOR, Changed, Definition, FileStamp, InstallResult, Maintenance, Program, ProgramUpdates, UpdateResult,
        Installer, Newest, Target, file_stamp,
        install,
        notices::{ProgramNow, Served, UpdateNotices, agent_updates, agents_update_themselves},
        store,
    },
    removed::EarlyVersions,
    resident::ResidentAgents,
    roster::Entry,
};

/// A way to sign in to an account.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Method {
    #[serde(rename = "type")]
    pub kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<&'static str>,
    pub label: &'static str,
}

const fn oauth(id: &'static str, label: &'static str) -> Method {
    Method {
        kind: "oauth",
        id: Some(id),
        label,
    }
}

const fn key(label: &'static str) -> Method {
    Method {
        kind: "key",
        id: None,
        label,
    }
}

/// What every account of an agent shows, whatever runs it here.
#[derive(Clone, Debug, PartialEq)]
pub struct Facts {
    pub methods: Vec<Method>,
    /// Its maker's installer, as you'd run it in Terminal.
    pub install: Option<&'static str>,
    pub signs_out: bool,
    /// Signing out signs it out in Terminal too (its own sign-in is yours).
    pub sign_out_shared: bool,
    /// Signing out stops a turn running on it.
    pub sign_out_stops: bool,
    /// Its sign-in can finish on another device.
    pub remote_sign_in: bool,
    /// Its list is every model it runs once it's listed them (otherwise always).
    pub lists_when_listed: bool,
    /// Kuvo reads its program's version and updates it.
    pub program: bool,
}

/// An agent's facts, for its own sign-in (`own`) or an account added to it.
pub fn facts(kind: AgentKind, own: bool) -> Facts {
    let facts = |methods, signs_out, shared, stops, listed| Facts {
        methods,
        install: Installer::here(kind).map(Installer::command),
        signs_out,
        sign_out_shared: shared,
        sign_out_stops: stops,
        remote_sign_in: true,
        lists_when_listed: listed,
        program: kind != AgentKind::Cursor,
    };
    match kind {
        AgentKind::Claude => facts(
            vec![
                oauth("claudeai", "Sign in with your Claude plan"),
                oauth("console", "Sign in with Anthropic Console"),
            ],
            own,
            own,
            false,
            true,
        ),
        AgentKind::Codex => facts(
            vec![
                oauth("chatgpt", "Sign in with ChatGPT"),
                key("Use an OpenAI API key"),
            ],
            own,
            own,
            true,
            true,
        ),
        AgentKind::Cursor => facts(
            vec![
                oauth("browser", "Sign in with Grok Build"),
                key("Use a Grok Build API key"),
            ],
            true,
            false,
            false,
            false,
        ),
        AgentKind::Antigravity => facts(
            vec![oauth("oauth-personal", "Sign in with Google")],
            true,
            false,
            false,
            true,
        ),
        // Its sign-ins are its providers', in their own rows.
        AgentKind::OpenCode => facts(Vec::new(), false, false, false, false),
    }
}

/// How a row's account read: as its agent said, or why it couldn't.
struct Account {
    installed: bool,
    signed_in: bool,
    sign_in_ends_at: Option<u64>,
    what: bool,
    message: Option<String>,
    ended: bool,
    unchecked: bool,
}

impl Account {
    fn unchecked() -> Self {
        Self {
            installed: true,
            signed_in: false,
            sign_in_ends_at: None,
            what: false,
            message: None,
            ended: false,
            unchecked: true,
        }
    }
}

impl From<Result<AccountStatus, CheckFailure>> for Account {
    fn from(read: Result<AccountStatus, CheckFailure>) -> Self {
        match read {
            Ok(status) => Self {
                installed: status.installed,
                signed_in: status.signed_in,
                sign_in_ends_at: status.sign_in_ends_at,
                what: status.label_describes_method,
                message: status.message,
                ended: status.ended,
                unchecked: status.unchecked,
            },
            // A check that fails is its program's: it's there, and says why.
            Err(CheckFailure::Failed(message)) => Self {
                installed: true,
                signed_in: false,
                sign_in_ends_at: None,
                what: false,
                message: Some(message),
                ended: false,
                unchecked: false,
            },
            Err(CheckFailure::TimedOut) => Self::unchecked(),
        }
    }
}

/// Why an update or install was refused.
#[derive(Clone)]
pub struct Refused {
    pub status: u16,
    pub message: String,
}

/// An object without its fields that say nothing.
fn without_nones(mut value: Value) -> Value {
    if let Value::Object(fields) = &mut value {
        fields.retain(|_, field| !field.is_null());
    }
    value
}

/// An account's name, and its plan where it's read, by its provider and the sign-in it had then.
pub type PlanNames = Box<dyn Fn(&str, &str) -> Option<(String, Option<String>)> + Send + Sync>;

/// The accounts' names for one list: read for all of them, once the first is looked up.
struct Names {
    source: Option<Arc<dyn Fn() -> PlanNames + Send + Sync>>,
    read: std::sync::OnceLock<PlanNames>,
}

impl Names {
    async fn of(&self, entry: &Entry, status: Option<&AccountStatus>) -> (String, Option<String>) {
        if let Some(status) = status
            && let Some(mark) = entry.display_mark(status).await
            && let Some(source) = &self.source
            && let Some(name) = self.read.get_or_init(|| source())(&entry.account.provider().to_string(), &mark)
        {
            return name;
        }
        (entry.account.display_name(status), None)
    }
}

/// When two local slots hold the same account and have the same label,
/// keep the sign-in slot distinguishable in the account list.
fn distinguish_rows(mut rows: Vec<Value>) -> Vec<Value> {
    let mut counts = HashMap::new();
    for row in &rows {
        if let Some(name) = row["metadata"]["accountName"].as_str() {
            *counts.entry(name.to_owned()).or_insert(0usize) += 1;
        }
    }
    for row in &mut rows {
        let Some(name) = row["metadata"]["accountName"].as_str() else { continue };
        if counts.get(name).copied().unwrap_or_default() < 2 { continue; }
        let slot = row["metadata"]["accountID"].as_str().unwrap_or_default();
        let name = format!("{name} · {slot}");
        row["metadata"]["accountShortName"] = json!(short_account_name(&name));
        row["metadata"]["accountName"] = json!(name);
        if row["metadata"]["account"].is_string() {
            row["metadata"]["account"] = json!(name);
        }
        if let Some(connections) = row["connections"].as_array_mut() {
            for connection in connections {
                connection["label"] = json!(name);
                if connection["status"]["message"] != "Couldn't check the sign-in just now" {
                    connection["status"]["message"] = json!(name);
                }
            }
        }
    }
    rows
}

fn lock<T>(plain: &Plain<T>) -> std::sync::MutexGuard<'_, T> {
    plain.lock().unwrap_or_else(|error| error.into_inner())
}

struct Inner {
    agents: ResidentAgents,
    updates: ProgramUpdates,
    notices: UpdateNotices,
    home: PathBuf,
    temporary: PathBuf,
    /// Each program's version and the newest, as last known, by program.
    maintained: Plain<HashMap<String, Maintenance>>,
    deferred: Plain<HashMap<String, std::time::Instant>>,
    /// The programs that didn't say their version, each to be asked again.
    asked_again: Plain<HashMap<AgentKind, tokio::task::AbortHandle>>,
    /// When the accounts were last read with a program found wanting.
    looked_again: Plain<Option<std::time::Instant>>,
    // Automatic attempts are at most once per observed version per day (including failures).
    automatic_attempts: Plain<HashMap<String, (String, std::time::Instant)>>,
    opencode_staged: Plain<Option<FileStamp>>,
    installs: installs::Installs,
    looks: look::Looks,
    plan_names: std::sync::OnceLock<Arc<dyn Fn() -> PlanNames + Send + Sync>>,
}

#[derive(Clone)]
pub struct AccountRows(Arc<Inner>);

fn accounts_of(agents: &ResidentAgents) -> Vec<Arc<dyn Program>> {
    agents
        .roster()
        .all()
        .iter()
        // (One removed here isn't updated, nor said to need it.)
        .filter(|entry| !agents.removed().has(entry.account.kind))
        .map(|entry| Arc::new(entry.clone()) as Arc<dyn Program>)
        .collect()
}

/// Every account with `program` told it changed: each one's row says how it stands.
fn tell(feed: &Feed, agents: &ResidentAgents, program: &str) {
    for entry in agents.roster().all() {
        if entry.account.kind.name() == program {
            feed.emit(
                "integration.updated",
                json!({ "integrationID": entry.account.provider().to_string() }),
            );
        }
    }
}

/// The agents' versions in their accounts' rows.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Versions {
    /// Checked for the rows, if they come soon.
    Now,
    /// Checked after the rows are answered.
    Later,
    /// As last checked: no agent's program is started for it.
    Known,
}

impl AccountRows {
    /// The rows of `agents`' accounts, for a box at `home`.
    pub fn new(home: PathBuf, agents: ResidentAgents) -> Self {
        let listed = agents.clone();
        let accounts: Accounts = Arc::new(move || accounts_of(&listed));
        // (Ended, what the program is now is noted before anyone's told; then that its models
        // changed.)
        let cell: Arc<std::sync::OnceLock<std::sync::Weak<Inner>>> = Arc::default();
        let (feed, told, noting) = (agents.feed().clone(), agents.clone(), cell.clone());
        let changed: Changed = Arc::new(move |program: &str, ended: Option<&UpdateResult>| {
            if let Some(inner) = noting.get().and_then(std::sync::Weak::upgrade) {
                if inner.notices.progress(program, ended) {
                    feed.emit("kuvo.updates.notices.updated", json!({}));
                }
                if let Some(result) = ended {
                    let rows = AccountRows(inner);
                    rows.look_after_update(program, result);
                    rows.ended(program, result);
                }
            }
            tell(&feed, &told, program);
        });
        let updates = ProgramUpdates::at(&home, accounts, changed);
        let rows = Self(Arc::new(Inner {
            notices: UpdateNotices::new(&home.join("agents")),
            temporary: home.join("tmp"),
            agents,
            updates,
            home,
            maintained: Plain::default(),
            deferred: Plain::default(),
            asked_again: Plain::default(),
            looked_again: Plain::default(),
            automatic_attempts: Plain::default(),
            opencode_staged: Plain::default(),
            installs: Default::default(),
            looks: Default::default(),
            plan_names: Default::default(),
        }));
        let _ = cell.set(Arc::downgrade(&rows.0));
        let migrated = rows.0.notices.computer_opencode();
        if rows.0.notices.recover_interrupted() || migrated {
            rows.feed().emit("kuvo.updates.notices.updated", json!({}));
        }
        crate::program_updates::whole::recall(&rows.0.home);
        rows.check_programs();
        rows.follow_programs();
        rows.resume_installs();
        rows
    }

    /// `names` makes them for every account at once: it's asked once for each list.
    pub fn use_plan_names(&self, names: impl Fn() -> PlanNames + Send + Sync + 'static) {
        let _ = self.0.plan_names.set(Arc::new(names));
    }

    fn names(&self) -> Names {
        Names { source: self.0.plan_names.get().cloned(), read: Default::default() }
    }

    /// What the agents tell their clients.
    pub fn feed(&self) -> &Feed {
        self.0.agents.feed()
    }

    /// Checks all installed programs a while after a start and every four hours, without a client.
    /// From the start, what the last check found counts: starting alone runs none of them, but one
    /// whose update the last stop cut short.
    /// The shared maintenance cache limits ordinary remote checks to the same interval;
    /// locally replaced executables invalidate cached readings and retire their notices.
    fn check_programs(&self) {
        let (rows, home) = (Arc::downgrade(&self.0), self.0.home.clone());
        tokio::spawn(async move {
            // (How they're updated: chosen anew, it counts at once.)
            let mut choice = kuvo_store::settings_store::changes(&home, &[kuvo_store::settings_store::AGENT_UPDATES]);
            let mut chosen;
            {
                let Some(inner) = rows.upgrade() else { return };
                let rows = AccountRows(inner);
                chosen = agent_updates(&rows.0.home);
                rows.0.agents.look_again(None).await;
                for entry in rows.programs() {
                    rows.remember_program(&entry).await;
                }
            }
            let mut due = tokio::time::Instant::now() + crate::program_updates::first_check();
            loop {
                let newest = tokio::select! {
                    () = timer_fires::sleep_until(Timer::AgentProgramCheck, due) => Newest::Kept,
                    _ = choice.changed() => Newest::Read,
                };
                let Some(inner) = rows.upgrade() else { return };
                let rows = AccountRows(inner);
                let before = std::mem::replace(&mut chosen, agent_updates(&rows.0.home));
                if newest == Newest::Read && before == chosen {
                    continue;
                }
                due = tokio::time::Instant::now() + CHECKED_FOR;
                crate::login_path::refresh(&rows.0.home).await;
                for entry in rows.programs() {
                    if let Some(value) = rows.read_program(&entry, newest, true).await {
                        rows.provision(&entry, &value);
                    }
                }
            }
        });
    }

    /// An account of each program here, but of those removed.
    fn programs(&self) -> Vec<Entry> {
        let mut programs: Vec<Entry> = Vec::new();
        for entry in self.0.agents.roster().all() {
            if !self.0.agents.removed().has(entry.account.kind) && !programs.iter().any(|each| each.account.kind == entry.account.kind) {
                programs.push(entry.clone());
            }
        }
        programs
    }

    /// A program as its last check left it, for the rows until the next one.
    async fn remember_program(&self, entry: &Entry) {
        let known = match entry.agent.program() {
            Some(definition) => self.0.updates.known(&definition).await,
            None => None,
        };
        if let Some(value) = &known {
            // (Someone may have looked meanwhile, which counts more.)
            let mut maintained = lock(&self.0.maintained);
            if let std::collections::hash_map::Entry::Vacant(place) = maintained.entry(entry.account.kind.name().into()) {
                place.insert(value.clone());
                drop(maintained);
                tell(self.feed(), &self.0.agents, entry.account.kind.name());
            }
        }
        // (An update cut short by the last stop: its notice waits for what came of it.)
        if self.0.notices.interrupted(entry.account.kind.name()) {
            if let Some(value) = self.read_program(entry, Newest::Kept, true).await {
                self.provision(entry, &value);
            }
            return;
        }
        if entry.account.kind != AgentKind::OpenCode {
            return;
        }
        // A sandbox comes with its OpenCode, so it's needed from the start. Elsewhere, only that it's
        // gone is noted, which runs nothing.
        let sandbox = kuvo_os::rental::rented(&self.0.home);
        let value = match known {
            Some(value) => value,
            None if sandbox || entry.agent.program().is_none() => {
                let Some(value) = self.read_program(entry, Newest::Kept, true).await else { return };
                value
            }
            None => return,
        };
        self.provision(entry, &value);
    }

    /// Provision an admitted rental even with automatic upgrades off. An Accounts refresh never
    /// reinstalls a removed agent.
    fn provision(&self, entry: &Entry, value: &Maintenance) {
        if entry.account.kind == AgentKind::OpenCode && kuvo_os::rental::rented(&self.0.home)
            && crate::program_updates::rental::needs_install(&self.0.home, value.installed.as_deref())
            && !self.0.agents.removed().has(AgentKind::OpenCode)
        {
            drop(self.0.updates.update_by_itself(Arc::new(entry.clone())));
        }
    }

    /// A program replaced outside Kuvo (updated in Terminal) is read as soon as its file changes,
    /// so its accounts run the new version, and list its models, from then on.
    fn follow_programs(&self) {
        /// An installer writes several files: read once they're written.
        const SETTLE: Duration = Duration::from_millis(300);
        let rows = Arc::downgrade(&self.0);
        let mut roster = self.0.agents.roster_changes();
        tokio::spawn(async move {
            let mut watched = FileSet::new(WatchHub::default());
            let mut seen: HashMap<AgentKind, Option<FileStamp>> = HashMap::new();
            loop {
                let Some(inner) = rows.upgrade() else { return };
                let here = AccountRows(inner);
                let mut programs: Vec<(Entry, PathBuf)> = Vec::new();
                for entry in roster.borrow_and_update().all() {
                    if !programs.iter().any(|(one, _)| one.account.kind == entry.account.kind)
                        && !here.0.agents.removed().has(entry.account.kind)
                        && let Some(definition) = entry.agent.program()
                    {
                        programs.push((entry.clone(), definition.executable));
                    }
                }
                // (The name on PATH, and the file a link leads to: an installer moves either.)
                watched.set_files(programs.iter().map(|(_, path)| path.clone()).collect());
                for (entry, path) in programs {
                    let kind = entry.account.kind;
                    let stamp = file_stamp(&path);
                    let before = seen.insert(kind, stamp.clone());
                    // (Its first reading is `check_programs`'; an update of Kuvo's own reads it too.)
                    if before.is_some_and(|before| before != stamp) && stamp.is_some() && !here.0.updates.is_updating(kind.name()) {
                        here.read_program(&entry, Newest::Kept, false).await;
                    }
                }
                drop(here);
                tokio::select! {
                    () = watched.changed() => timer_fires::sleep(Timer::AgentProgramSettle, SETTLE).await,
                    changed = roster.changed() => if changed.is_err() { return },
                }
            }
        });
    }

    /// What `entry`'s program is now, as just read: its notices decided, and whoever lists its
    /// accounts told where that's news. A version that moved on (updated in Terminal) runs anew in each account with it.
    fn noted(&self, entry: &Entry, definition: &Definition, stamp: Option<FileStamp>, mut value: Maintenance, allow_automatic_update: bool) -> Option<()> {
        // (What this reading did, not what's so: the next one is no different from it.)
        let left_early = std::mem::take(&mut value.left_early);
        let on_early = value.on_early.then_some(&value.installed);
        let current = || entry.agent.program().is_some_and(|now| {
            let early = now.early.and_then(|early| store::early(&early.home, early.kind.name())).map(|(version, _)| Some(version));
            now.executable == definition.executable && file_stamp(&now.executable) == stamp && early.as_ref() == on_early
        });
        if !current() { return None; }
        let kind = entry.account.kind;
        let program = kind.name();
        let roster = self.0.agents.roster();
        let own = roster
            .all()
            .iter()
            .find(|each| each.account.kind == kind && each.account.id == "default")
            .unwrap_or(entry);
        // Some agents update themselves as they run, some only when they're started in a terminal
        // (Codex): each that its installer can update is updated from here too.
        let automatic = agents_update_themselves(&self.0.home);
        let can_update = self.0.updates.can_update(program, &value);
        if allow_automatic_update && automatic && value.is_outdated() && can_update
            && let Some(latest) = &value.latest
        {
            let mut attempts = lock(&self.0.automatic_attempts);
            if !self.0.updates.is_updating(program) && attempts.get(program).is_none_or(|(version, at)| {
                version != latest || at.elapsed() >= Duration::from_secs(24 * 60 * 60)
            }) {
                attempts.insert(program.to_owned(), (latest.clone(), std::time::Instant::now()));
                drop(attempts);
                drop(self.0.updates.update_by_itself(Arc::new(own.clone())));
            }
        }
        let (decided, before) = self.0.updates.with_running(program, |running| {
            // An asynchronous version read of a replaced executable must not retire the
            // result just published by the updater. The callback shares this observation gate.
            if !current() { return None; }
            let decided = self.0.notices.note_running(
                ProgramNow {
                    program: program.into(),
                    name: kind.display_name().into(),
                    provider: own.account.provider().to_string(),
                    maintenance: value.clone(),
                    updates: can_update,
                },
                automatic,
                running,
            );
            let before = lock(&self.0.maintained).insert(program.into(), value.clone());
            Some((decided, before))
        })?;
        if let Some(notice) = decided.told {
            self.feed()
                .emit("kuvo.updates.notice", json!({ "notice": notice }));
        }
        if decided.changed {
            self.feed().emit("kuvo.updates.notices.updated", json!({}));
        }
        if left_early || before.as_ref().is_some_and(|before| before.installed != value.installed) {
            let definition = own.agent.program();
            let home = self.0.home.clone();
            let name = program.to_owned();
            let matching: Vec<_> = roster
                .all()
                .iter()
                .filter(|each| each.account.kind == kind)
                .cloned()
                .collect();
            tokio::spawn(async move {
                if let Some(definition) = definition.filter(|_| kind != AgentKind::OpenCode) {
                    let _ = tokio::task::spawn_blocking(move || {
                        store::stage_current(
                            &home,
                            &name,
                            &definition.executable,
                            definition.npm_package.as_deref(),
                        )
                    })
                    .await;
                }
                for each in matching {
                    Program::updated(&each).await;
                }
            });
            self.feed()
                .emit("model.updated", json!({ "program": program }));
        }
        // (Also where what asked for this reading has it: others list what's known, and read nothing.)
        if before.as_ref() != Some(&value) {
            tell(self.feed(), &self.0.agents, program);
        }
        Some(())
    }

    /// Reads what `entry`'s program is now. What's news in it is told here, for every reader.
    async fn read_program(&self, entry: &Entry, newest: Newest, allow_automatic_update: bool) -> Option<Maintenance> {
        let Some(definition) = entry.agent.program() else {
            if entry.account.kind == AgentKind::OpenCode {
                let (value, removed, notices) = self.0.updates.with_running("opencode", |running| {
                    if running || entry.agent.program().is_some() {
                        let before = lock(&self.0.maintained).get("opencode").cloned();
                        return (before.unwrap_or_default(), false, false);
                    }
                    *lock(&self.0.opencode_staged) = None;
                    let notices = self.0.notices.absent("opencode");
                    let removed = lock(&self.0.maintained).remove("opencode").is_some();
                    (Maintenance::default(), removed, notices)
                });
                if notices {
                    self.feed().emit("kuvo.updates.notices.updated", json!({}));
                }
                if removed {
                    tell(self.feed(), &self.0.agents, "opencode");
                }
                return Some(value);
            }
            return None;
        };
        let stamp = file_stamp(&definition.executable);
        let mut value = self.0.updates.maintenance(&definition, newest).await;
        // (Half a program, whoever's installer left it: not installed, and offered to be.)
        if value.installed.is_none() && stamp.is_some() && !crate::program_updates::whole::look(&self.0.home, &definition.executable).await {
            for each in self.0.agents.roster().all().iter().filter(|each| each.account.kind == entry.account.kind) {
                // (What was read of it before, that it's here, is over.)
                each.credentials_changed().await;
            }
            tell(self.feed(), &self.0.agents, entry.account.kind.name());
            return None;
        }
        if value.installed.is_none() && stamp.is_some() {
            self.ask_again(entry, &definition);
        }
        if entry.account.kind == AgentKind::OpenCode
            && value.compatibility.is_none() && value.installed.is_some()
            && *lock(&self.0.opencode_staged) != stamp
            && entry.agent.program().is_some_and(|now| now.executable == definition.executable)
        {
            let home = self.0.home.clone();
            let found = definition.clone();
            let expected = stamp.clone()?;
            let staged = tokio::task::spawn_blocking(move || store::stage_checked(&home, "opencode", &found.executable, found.npm_package.as_deref(), &expected)).await;
            if matches!(staged, Ok(Ok(_))) && file_stamp(&definition.executable) == stamp {
                *lock(&self.0.opencode_staged) = stamp.clone();
            } else {
                value.compatibility = Some("OpenCode couldn't be prepared just now. The computer will try again.".into());
            }
        }
        self.noted(entry, &definition, stamp, value.clone(), allow_automatic_update)?;
        Some(value)
    }

    /// Asks a program that didn't say its version again, with nobody looking: until it does, no newer
    /// one of it is offered.
    fn ask_again(&self, entry: &Entry, definition: &Definition) {
        let (rows, kind) = (Arc::downgrade(&self.0), entry.account.kind);
        let pause = self.0.updates.again_in(definition);
        let asks = tokio::spawn(async move {
            timer_fires::sleep(Timer::AgentProgramCheck, pause).await;
            let Some(inner) = rows.upgrade() else { return };
            let rows = AccountRows(inner);
            lock(&rows.0.asked_again).remove(&kind);
            if let Some(entry) = rows.programs().into_iter().find(|entry| entry.account.kind == kind) {
                rows.read_program(&entry, Newest::Kept, true).await;
            }
        });
        if let Some(before) = lock(&self.0.asked_again).insert(kind, asks.abort_handle()) {
            before.abort();
        }
    }

    /// An update of `program` ended: what it is now is noted (its accounts run it anew if its
    /// version moved), and, updated, that its models changed.
    fn ended(&self, program: &str, result: &UpdateResult) {
        let updated = result.updated;
        // Back from an early version is known here and now, also where npm can't be asked.
        if updated
            && let Some(value) = lock(&self.0.maintained).get_mut(program)
            && value.on_early
            && store::early(&self.0.home, program).is_none()
        {
            (value.installed, value.normal, value.on_early) = (result.version.clone(), None, false);
            if std::mem::take(&mut value.takes_early) { value.latest = None; }
        }
        let roster = self.0.agents.roster();
        let Some(entry) = roster
            .all()
            .iter()
            .find(|each| each.account.kind.name() == program)
            .cloned()
        else {
            return;
        };
        let (rows, program) = (self.clone(), program.to_owned());
        tokio::spawn(async move {
            // (Read afresh by the update: what its accounts list from here.)
            rows.read_program(&entry, Newest::Kept, true).await;
            if updated {
                rows.feed()
                    .emit("model.updated", json!({ "program": program }));
            }
        });
    }

    /// Its version and the newest, if they come soon (checking may ask Homebrew or npm): what was
    /// known before otherwise, and its row is said again once they come.
    async fn maintained_soon(&self, entry: &Entry, fresh: bool) -> Option<Maintenance> {
        if entry.account.kind != AgentKind::OpenCode {
            entry.agent.program()?;
        }
        let (rows, account) = (self.clone(), entry.clone());
        let asked = tokio::spawn(async move {
            rows.read_program(&account, if fresh { Newest::Read } else { Newest::Kept }, true).await
        });
        match tokio::time::timeout(Duration::from_secs(2), asked).await {
            Ok(Ok(Some(value))) => Some(value),
            _ => lock(&self.0.maintained)
                .get(entry.account.kind.name())
                .cloned(),
        }
    }

    /// Every account's row (`fresh`: asked anew).
    pub async fn list(&self, fresh: bool) -> Vec<Value> {
        if fresh {
            self.0.agents.look_again(None).await;
        } else {
            self.look_again_beside();
        }
        let (roster, names) = (self.0.agents.roster(), self.names());
        // (A removed agent is one row, its own, to add back: accounts you added wait with it.)
        let removed = self.0.agents.removed();
        let listed = roster.all().iter().filter(|entry| entry.account.id == "default" || !removed.has(entry.account.kind));
        distinguish_rows(futures_util::future::join_all(listed.map(|entry| self.row(entry, fresh, Versions::Now, &names))).await)
    }

    /// Someone looks at the accounts, so the programs found wanting are looked at again: not waited
    /// for, as a row that changes is told. One look serves the reads of the next half a minute.
    fn look_again_beside(&self) {
        const SERVES: Duration = Duration::from_secs(30);
        if !crate::program_updates::whole::any() {
            return;
        }
        let mut looked = lock(&self.0.looked_again);
        if looked.is_none_or(|at| at.elapsed() >= crate::moving::or_for_tests("KUVO_TEST_LOOKS_AGAIN_MS", SERVES)) {
            *looked = Some(std::time::Instant::now());
            let agents = self.0.agents.clone();
            tokio::spawn(async move { agents.look_again(None).await });
        }
    }

    /// Settings reads ordinary account facts while program maintenance fills in later. `versions`:
    /// whether it's checked for this, or only what's known is listed.
    pub async fn list_deferred(&self, versions: Versions) -> Vec<Value> {
        if versions != Versions::Known {
            self.look_again_beside();
        }
        let (roster, names) = (self.0.agents.roster(), self.names());
        let removed = self.0.agents.removed();
        let listed = roster.all().iter().filter(|entry| entry.account.id == "default" || !removed.has(entry.account.kind));
        distinguish_rows(futures_util::future::join_all(listed.map(|entry| self.row(entry, false, versions, &names))).await)
    }

    fn maintained_later(&self, entry: &Entry) -> Option<Maintenance> {
        if entry.account.kind != AgentKind::OpenCode { entry.agent.program()?; }
        let program = entry.account.kind.name();
        let mut pending = lock(&self.0.deferred);
        if pending.get(program).is_none_or(|at| at.elapsed() >= Duration::from_secs(30)) {
            pending.insert(program.to_owned(), std::time::Instant::now());
            let (rows, entry) = (self.clone(), entry.clone());
            tokio::spawn(async move {
                rows.read_program(&entry, Newest::Kept, true).await;
            });
        }
        lock(&self.0.maintained).get(program).cloned()
    }

    /// Help reads only already-observed account state. No program version
    /// check, vendor process, account update or sign-in observation is started.
    pub async fn list_passive(&self) -> Vec<Value> {
        let (roster, names) = (self.0.agents.roster(), self.names());
        let mut rows = Vec::new();
        for entry in roster.all() {
            let kind = entry.account.kind;
            let status = entry.known_status().await;
            let end = match &status {
                Some(s) if s.signed_in && !s.ended => entry.agent.sign_in_end(s, true).await,
                _ => None,
            };
            let facts = facts(kind, entry.account.id == "default");
            let (name, plan) = names.of(entry, status.as_ref()).await;
            let connections = if kind != AgentKind::OpenCode
                && status.as_ref().is_some_and(|status| status.signed_in)
            {
                vec![json!({"type":"agent", "method":"oauth", "label":name, "status":{"status":"connected","message":name}})]
            } else {
                Vec::new()
            };
            rows.push(json!({
                "id": entry.account.provider().to_string(),
                "name": kind.display_name(),
                "methods": facts.methods,
                "connections": connections,
                "metadata": without_nones(json!({
                    "source":"agent", "agent":kind.name(),
                    "accountID":entry.account.id,
                    "accountName":name,
                    "accountShortName":short_account_name(&name),
                    "plan":plan,
                    "programOnly":kind == AgentKind::OpenCode,
                    "installed":if kind == AgentKind::OpenCode {
                        Some(entry.agent.program().is_some())
                    } else { status.as_ref().map(|status|status.installed) },
                    "install":facts.install,
                    "signInEndsAt":end,
                    "signInEnded":status.as_ref().is_some_and(|status|status.ended),
                    "unchecked":status.is_none(),
                    "removed":self.0.agents.removed().has(kind).then_some(true),
                }))
            }));
        }
        distinguish_rows(rows)
    }

    /// One account's row, asked anew.
    pub async fn one(&self, provider: &Provider) -> Option<Value> {
        let roster = self.0.agents.roster();
        let entry = roster.find(provider)?;
        self.0.agents.look_again(Some(entry.account.kind)).await;
        Some(self.row(entry, true, Versions::Now, &self.names()).await)
    }

    async fn read_account(&self, entry: &Entry, fresh: bool, deferred: bool, names: &Names) -> (Account, String, Option<String>) {
        async fn checked(entry: &Entry, fresh: bool) -> Result<AccountStatus, CheckFailure> {
            let mut status = entry.status(fresh).await?;
            status.sign_in_ends_at = if status.signed_in && !status.unchecked && !status.ended {
                entry.agent.sign_in_end(&status, false).await
            } else {
                None
            };
            Ok(status)
        }
        if !deferred {
            let status = checked(entry, fresh).await;
            let (name, plan) = names.of(entry, status.as_ref().ok()).await;
            return (Account::from(status), name, plan);
        }

        // The plan lookup can read the same local sign-in files again. Give
        // both reads one deadline so a slow account cannot stall the catalog.
        // Let an unfinished probe fill the cache for the next tab read.
        let checking = entry.clone();
        let task = tokio::spawn(async move { checked(&checking, false).await });
        let checked = async {
            let status = task.await.ok()?.ok()?;
            if status.unchecked {
                return None;
            }
            let (name, plan) = names.of(entry, Some(&status)).await;
            Some((Account::from(Ok(status)), name, plan))
        };
        match tokio::time::timeout(Duration::from_millis(850), checked).await {
            Ok(Some(answer)) => answer,
            _ => (Account::unchecked(), entry.account.display_name(None), None),
        }
    }

    async fn row(&self, entry: &Entry, fresh: bool, versions: Versions, names: &Names) -> Value {
        let defer_versions = versions != Versions::Now;
        // (One removed here isn't read for its version or update.)
        let removed = self.0.agents.removed().has(entry.account.kind);
        let going = self.0.installs.is_going(entry.account.kind);
        let (reading, maintained) = tokio::join!(
            self.read_account(entry, fresh, defer_versions, names),
            async {
                if removed { return None; }
                match versions {
                    Versions::Now => self.maintained_soon(entry, fresh).await,
                    Versions::Later => self.maintained_later(entry),
                    Versions::Known => lock(&self.0.maintained).get(entry.account.kind.name()).cloned(),
                }
            }
        );
        let (mut account, name, plan) = reading;
        let last_name = if defer_versions && account.unchecked && !removed {
            entry.last_account_name().await
        } else {
            None
        };
        let kind = entry.account.kind;
        let provider = entry.account.provider().to_string();
        let own = entry.account.id == "default";
        let facts = facts(kind, own);
        // The terminal program's status is independent of the private server's runtime
        // status. Do not use this observation to change what models can run.
        if kind == AgentKind::OpenCode {
            account.installed = entry.agent.program().is_some() || self.0.updates.is_updating("opencode");
            account.message = maintained.as_ref().and_then(|value| value.compatibility.clone());
            account.unchecked = account.installed && maintained.is_none() && !defer_versions;
        }
        let label = account.signed_in.then(|| name.clone());
        let program = kind.name();
        let updates = own && facts.program;
        let outdated = own && maintained.as_ref().is_some_and(Maintenance::needs_update);
        let command = maintained.as_ref().is_some_and(|value| self.0.updates.can_update(program, value));
        let lists_every_model = !facts.lists_when_listed || if defer_versions { tokio::time::timeout(Duration::from_millis(50), entry.lists_every_model()).await.unwrap_or(false) } else { entry.lists_every_model().await };
        let connections = if account.signed_in && kind != AgentKind::OpenCode {
            let message = if account.unchecked {
                "Couldn't check the sign-in just now".into()
            } else {
                name.clone()
            };
            let mut connection = json!({ "type": "agent", "label": label, "method": "oauth", "status": { "status": "connected", "message": message } });
            if account.what && label.is_some() {
                connection["what"] = json!(true);
            }
            vec![without_nones(connection)]
        } else {
            Vec::new()
        };
        // Removed here: off Accounts until it's added back. Its own row says where its program is,
        // which Remove leaves where it is.
        let found = own
            .then(|| entry.agent.program().map(|found| found.executable).filter(|path| path.symlink_metadata().is_ok()))
            .flatten()
            .map(|path| json!({ "path": crate::removed::shown(&path) }));
        let mut row = json!({
            "id": provider,
            "name": kind.display_name(),
            "metadata": {
                "source": "agent",
                "agent": program,
                "addedAccounts": kind != AgentKind::OpenCode,
                "programOnly": (kind == AgentKind::OpenCode).then_some(true),
                "accountID": entry.account.id,
                "accountLabel": entry.account.label,
                "lastAccountName": last_name,
                "accountName": name,
                "accountShortName": short_account_name(&name),
                "plan": plan,
                "installed": account.installed,
                "message": account.message,
                "signInEnded": account.ended,
                "unchecked": account.unchecked,
                "account": label,
                "install": facts.install,
                "signsOut": facts.signs_out,
                "signOutShared": facts.signs_out && facts.sign_out_shared,
                "signOutStops": facts.signs_out && facts.sign_out_stops,
                "version": maintained.as_ref().and_then(|value| value.installed.clone()),
                "versionChecked": (defer_versions && facts.program).then_some(maintained.is_some()),
                "settingsDeferred": defer_versions.then_some(true),
                "latestVersion": own.then(|| maintained.as_ref().and_then(|value| value.latest.clone())).flatten(),
                "outdated": outdated,
                "compatibility": maintained.as_ref().and_then(|value| value.compatibility.clone()),
                "updateCommand": own.then(|| maintained.as_ref().and_then(|value| value.shown.clone())).flatten(),
                "updates": updates && command,
                "programUpdate": own.then(|| self.0.updates.update_of(program, maintained.as_ref().and_then(|value| value.installed.as_deref()))).flatten(),
                "early": maintained.as_ref().is_some_and(|value| own && value.on_early).then_some(true),
                "earlyVersions": own.then(|| entry.agent.program()?.early.map(|early| early.on)).flatten(),
                "goBack": own.then(|| maintained.as_ref()?.normal.clone()).flatten().filter(|_| !self.0.updates.is_updating(program)),
                "updateCheck": own.then(|| self.checked(program)).flatten(),
                "updateAll": updates && command && outdated && !self.0.updates.is_updating(program),
                "remoteSignIn": facts.remote_sign_in,
                "modelsComplete": lists_every_model,
                "removable": own.then_some(true),
                "removed": removed.then_some(true),
                "program": found,
            },
            "methods": facts.methods,
            "connections": connections,
        });
        if let Some(end) = account.sign_in_ends_at {
            row["metadata"]["signInEndsAt"] = end.into();
        }
        row["metadata"]["programInstall"] = json!(own.then(|| {
            // (One that ended while this was read, as not there yet: what it came to is told right after.)
            self.0.installs.standing(kind, account.installed)
                .or_else(|| (going && !account.installed).then(|| json!({ "state": "installing" })))
        }).flatten());
        // (What it doesn't know it leaves out, as the reference does.)
        row["metadata"] = without_nones(row["metadata"].take());
        row
    }

    /// Update All: the programs it started.
    pub async fn update_all(&self) -> Vec<String> {
        self.0.updates.update_all(|program| self.pressed(program)).await
    }

    /// The early version `provider`'s agent is on, and the normal one to go back to, as last read.
    pub fn early_version(&self, provider: &str) -> Option<(String, Option<String>)> {
        let program = Provider::parse(provider)?.kind.name();
        let maintained = lock(&self.0.maintained);
        let value = maintained.get(program).filter(|value| value.on_early)?;
        Some((value.installed.clone()?, value.normal.clone()))
    }

    /// That account's agent taken to its newest early version, or back to the computer's own
    /// program, where it stays also while the agents get early versions. Answered as it starts.
    pub fn move_to(&self, provider: &Provider, target: Target) -> Result<Vec<String>, Refused> {
        let entry = self.with_early_versions(provider)?;
        let program = entry.account.kind.name();
        // (An update under way would be joined, and this forgotten.)
        if self.0.updates.is_updating(program) {
            return Err(Refused { status: 409, message: format!("{} is updating. Try again when it’s done.", entry.account.kind.display_name()) });
        }
        EarlyVersions::of(&self.0.home).keep_from(entry.account.kind, target == Target::Normal)
            .map_err(|error| Refused { status: 500, message: format!("Kuvo couldn’t save that: {error}") })?;
        self.pressed(program);
        drop(self.0.updates.update_to(Arc::new(entry), target));
        Ok(vec![program.into()])
    }

    fn with_early_versions(&self, provider: &Provider) -> Result<Entry, Refused> {
        let roster = self.0.agents.roster();
        let entry = roster.find(provider).filter(|entry| entry.agent.program().is_some_and(|program| program.early.is_some()));
        entry.cloned().ok_or_else(|| Refused { status: 404, message: "It has no early versions here.".into() })
    }

    /// That account's program updated, answered as it starts.
    pub fn update(&self, provider: &Provider) -> Result<Vec<String>, Refused> {
        let roster = self.0.agents.roster();
        let entry = roster.find(provider).ok_or_else(|| Refused {
            status: 404,
            message: format!("No agent {provider}."),
        })?;
        if !facts(entry.account.kind, true).program {
            return Err(Refused {
                status: 400,
                message: format!(
                    "Update {} the way you installed it.",
                    entry.account.kind.display_name()
                ),
            });
        }
        self.pressed(entry.account.kind.name());
        drop(self.0.updates.update(Arc::new(entry.clone())));
        Ok(vec![entry.account.kind.name().into()])
    }

    /// How that account's program's update went, seen (`at`: that one), for every client.
    pub fn forget(&self, provider: &Provider, at: Option<u64>) -> Result<(), Refused> {
        let roster = self.0.agents.roster();
        let entry = roster.find(provider).ok_or_else(|| Refused {
            status: 404,
            message: format!("No agent {provider}."),
        })?;
        let program = entry.account.kind.name();
        if self.0.updates.forget(program, at) {
            tell(self.feed(), &self.0.agents, program);
        }
        Ok(())
    }

    /// The update notices served now, newest first.
    pub fn notices(&self) -> Vec<Served> {
        self.0.notices.list()
    }

    /// One seen, for every client.
    pub fn seen(&self, id: &str) -> std::io::Result<()> {
        if self.0.notices.seen(id)? {
            self.feed().emit("kuvo.updates.notices.updated", json!({}));
        }
        Ok(())
    }
}
