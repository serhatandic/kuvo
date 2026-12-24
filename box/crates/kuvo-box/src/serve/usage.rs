//! Join the agents' turn observation seam to the usage service and the existing notice history.
use kuvo_agents::{
    PlanLimits,
    accounts::{AgentKind, Provider},
    resident::ResidentAgents,
    session::PlanLimitReading,
};
use kuvo_services::usage::{
    limits::{self, Account, Service},
    readings::{IDLE_READ_MS, Milestone, Source, Window},
};
use kuvo_work::notices::{Notice, Notices};
use serde_json::{Value, json};
use std::sync::Arc;

fn account_of(
    entry: &kuvo_agents::roster::Entry,
    provider: &Provider,
    sign_in: kuvo_agents::roster::PlanSignIn,
) -> Account {
    let service = match provider.kind {
        AgentKind::Claude => limits::Provider::Claude,
        AgentKind::Codex => limits::Provider::Codex,
        AgentKind::Antigravity => limits::Provider::Antigravity,
        AgentKind::Cursor => limits::Provider::Cursor,
        // (Its plan's limits are read from its own database: it has no plan sign-in here.)
        AgentKind::OpenCode => limits::Provider::Opencode,
    };
    Account {
        provider: provider.to_string(),
        service,
        account: Some(provider.account.clone()),
        label: entry.account.label.clone(),
        identity: Some(Account::identity_of(&sign_in.identity)),
        notice_card: Account::notice_card_of(&sign_in.identity),
        login: sign_in.login,
        sign_in: sign_in.mark,
    }
}

pub async fn confirm(service: &Service, agents: &ResidentAgents) {
    let roster = agents.roster();
    let mut accounts = vec![];
    for entry in roster.all() {
        if let Some(sign_in) = entry.agent.plan_sign_in().await {
            accounts.push(account_of(entry, &entry.account.provider(), sign_in));
        }
    }
    service.confirm_accounts(&accounts, limits::now());
}

/// Account admission is cheap local work, not a quota refresh. In particular a
/// signed-out CLI can keep all of its transcripts and no longer has live rings.
pub(crate) async fn verify_sign_ins(
    service: &Service,
    agents: Option<&ResidentAgents>,
    standalone: Option<&kuvo_services::usage::standalone::Readers>,
    home: &std::path::Path,
) {
    let native = async {
        if let Some(agents) = agents {
            confirm(service, agents).await;
        } else {
            service.confirm_accounts(&[], limits::now());
        }
    };
    let standalone = async {
        if let Some(readers) = standalone {
            readers.confirm(service).await;
        } else {
            service.confirm_standalone_accounts(&[], &Default::default(), limits::now());
        }
    };
    let engine = async {
        if !service.has_engine_accounts() {
            return;
        }
        // A current engine keeps this evidence in SQLite. The legacy API
        // fallback addresses only an already-running engine; don't let a
        // blocked legacy process delay drawing the rings.
        let current = tokio::time::timeout(
            std::time::Duration::from_millis(250),
            engine_credentials(home.to_owned()),
        )
        .await;
        match current {
            Ok(Ok(Some(credentials))) => {
                if let Some(accounts) =
                    kuvo_services::usage::engine_readers::admitted_accounts(&credentials)
                {
                    service.confirm_engine_sign_ins(&accounts, limits::now());
                }
            }
            Ok(Ok(None)) => service.confirm_engine_sign_ins(&[], limits::now()),
            _ => {} // An unreadable credential source is not a confirmed sign-out.
        }
    };
    tokio::join!(native, standalone, engine);
}

fn windows(reading: PlanLimitReading, at: u64, source: Source) -> Vec<Window> {
    reading
        .windows
        .into_iter()
        .map(|w| Window {
            id: w.id,
            used: w.used,
            minutes: w.minutes,
            resets_at: w.resets_at,
            model: w.model,
            name: None,
            amount: None,
            read: at,
            source,
        })
        .collect()
}
pub async fn refresh(
    service: Service,
    agents: ResidentAgents,
    selected: Option<String>,
    explicit: bool,
) -> bool {
    let roster = agents.roster();
    let reads = roster.all().iter().map(|entry| {
        let service = service.clone();
        let agents = agents.clone();
        let selected = selected.as_deref();
        async move {
            let provider = entry.account.provider();
            // Standalone readers own Grok Build and Antigravity. A native
            // stub must never claim their idle slot.
            if !matches!(provider.kind, AgentKind::Claude | AgentKind::Codex) {
                return false;
            }
            if selected.is_some_and(|id| id != provider.to_string()) {
                return false;
            }
            // The resets left go by their own time: another computer's fresh limits say nothing
            // of them where that one can't read them.
            let resets = entry.agent.read_plan_resets();
            let started = limits::now();
            let deferred = !explicit
                && selected.is_none()
                && service.defer_passive_provider(&provider.to_string(), started, IDLE_READ_MS);
            let count_due = service.count_due(&provider.to_string(), started, resets.is_some());
            if deferred && !count_due {
                return false;
            }
            if !explicit && service.held_provider(&provider.to_string(), started) {
                return false;
            }
            let changed = provider.kind == AgentKind::Codex
                && service.take_codex_change(&provider.to_string());
            // Codex may have stopped its app-server since the last turn.
            let read_now = explicit || changed
                || count_due && resets.is_none()
                || provider.kind == AgentKind::Codex
                    && service.needs_native_refresh(&provider.to_string(), started);
            let mut failed = false;
            let mut refresh_models = changed;
            if !deferred || resets.is_none() {
                let known = service.count_known(&provider.to_string());
                let answer = entry.agent.read_plan_limits(read_now).await;
                let keep = Keep { service: &service, agents: &agents, entry, provider: &provider, started, known };
                failed |= keep.reading(answer, &mut refresh_models).await;
            }
            // Asked after the limits: what those show of a used reset is then in the count too.
            if let Some(resets) = resets
                && service.count_due(&provider.to_string(), limits::now(), true)
            {
                let known = service.count_known(&provider.to_string());
                let started = limits::now();
                // (Said before the answer: another round beside this one doesn't ask too.)
                service.count_tried(&provider.to_string(), started);
                let answer = resets.await;
                let keep = Keep { service: &service, agents: &agents, entry, provider: &provider, started, known };
                failed |= keep.reading(answer, &mut refresh_models).await;
            }
            if refresh_models {
                entry.agent.refresh_plan_models();
            }
            failed
        }
    });
    futures_util::future::join_all(reads)
        .await
        .into_iter()
        .any(|failed| failed)
}

/// Keeps what one agent's maker answered, for the sign-in that asked.
struct Keep<'a> {
    service: &'a Service,
    agents: &'a ResidentAgents,
    entry: &'a kuvo_agents::roster::Entry,
    provider: &'a Provider,
    started: u64,
    /// What was known of its resets before it was asked.
    known: u64,
}
impl Keep<'_> {
    /// Whether it failed.
    async fn reading(
        self,
        answer: std::io::Result<Option<kuvo_agents::session::DirectPlanReading>>,
        refresh_models: &mut bool,
    ) -> bool {
        let Self { service, agents, entry, provider, started, known } = self;
        let mut failed = false;
        match answer {
            Ok(Some(mut reading)) => {
                let Some(sign_in) = entry.agent.plan_sign_in().await else {
                    return false;
                };
                if reading.reading.sign_in.as_deref() != Some(&sign_in.mark) {
                    return false;
                }
                let account = account_of(entry, provider, sign_in);
                // Codex may have restarted for a replacement login during
                // this round, ahead of the sign-in watcher. Admit that
                // current login rather than dropping its first reading.
                if provider.kind == AgentKind::Codex && !service.is_confirmed(&account) {
                    confirm(service, agents).await;
                }
                let at = limits::now();
                // A count asked for in this round is as new as the limits read before it, unless a
                // reset was used meanwhile. One the agent kept from an earlier ask keeps its time.
                if let Some(resets) = reading.resets.as_mut().filter(|r| r.read >= started) {
                    if service.count_known(&provider.to_string()) == known {
                        resets.read = at.max(known);
                    }
                    service.count_tried(&provider.to_string(), started);
                }
                let facts = direct_facts(&reading, at, provider.kind);
                let only_resets = reading.only_resets;
                let windows = windows(reading.reading, at, Source::Usage);
                *refresh_models |= provider.kind == AgentKind::Codex && !only_resets
                    && facts.problem.is_none()
                    && service.codex_plan_changed(&account, facts.plan.as_deref(), &windows);
                let service = service.clone();
                match tokio::task::spawn_blocking(move || {
                    if only_resets {
                        service.observe_reset_facts(account, facts, at)
                    } else {
                        service.observe_confirmed_facts(account, windows, facts, started, at)
                    }
                })
                .await
                {
                    Ok(Ok(())) => {}
                    error => {
                        failed = true;
                        eprintln!("Could not keep plan limits: {error:?}");
                    }
                }
            }
            Ok(None) => {}
            Err(error) => {
                failed = true;
                eprintln!("Could not refresh {provider} limits: {error}");
            }
        }
        failed
    }
}

fn direct_facts(
    direct: &kuvo_agents::session::DirectPlanReading,
    at: u64,
    kind: AgentKind,
) -> kuvo_services::usage::plan_facts::Facts {
    use kuvo_services::usage::plan_facts::{Extra, Facts, Problem, ProblemKind, Unit};
    let mut facts = Facts {
        plan: direct.plan.clone(),
        checked: Some(at),
        next: Some(at + IDLE_READ_MS),
        ..Default::default()
    };
    use kuvo_agents::session::DirectPlanStatus;
    facts.problem = match direct.status {
        DirectPlanStatus::Ready => None,
        DirectPlanStatus::Failed => Some(Problem::failed(
            kuvo_services::usage::plan_facts::ProblemReason::RequestRefused,
            format!(
                "{} didn't answer about its plan. Try again.",
                kind.display_name()
            ),
        )),
        DirectPlanStatus::TimedOut => Some(Problem::failed(
            kuvo_services::usage::plan_facts::ProblemReason::Timeout,
            format!(
                "{} took too long to answer about its plan. Try again.",
                kind.display_name()
            ),
        )),
        DirectPlanStatus::Changed => Some(Problem::changed(kind.display_name())),
        DirectPlanStatus::NoPlan => Some(Problem::new(
            ProblemKind::None,
            "Not signed in to a plan here.",
        )),
    };
    if let Some(spend) = &direct.extra_usage {
        let (id, name) = ("extra_usage".to_owned(), "Extra Usage".to_owned());
        facts.extras.push(if let Some(limit) = spend.limit {
            Extra::Capped {
                id,
                name,
                amount: spend.amount,
                limit,
                unit: Unit::Usd,
                resets_at: spend.resets_at,
            }
        } else {
            Extra::Spent {
                id,
                name,
                amount: spend.amount,
                unit: Unit::Usd,
                resets_at: spend.resets_at,
            }
        });
    }
    if let Some(credits) = direct.credits {
        facts.extras.push(Extra::Left {
            id: "credits".into(),
            name: "Extra Usage".into(),
            amount: credits,
            unit: Unit::Credits,
            resets_at: None,
        });
    }
    if let Some(resets) = &direct.resets {
        facts.extras.push(Extra::Resets {
            id: "resets".into(),
            name: "Rate Limit Resets".into(),
            count: resets.count,
            expiries: resets.display_expiries.clone().unwrap_or_else(|| {
                resets
                    .targets
                    .iter()
                    .filter_map(|t| t.expires_at)
                    .take(50)
                    .collect()
            }),
            refills: resets.refills.clone(),
            usable: resets.count > 0 && !resets.targets.is_empty(),
            read: Some(resets.read),
        });
    } else if let Some(message) = &direct.reset_unreadable {
        facts.extras.push(Extra::Unreadable {
            id: "resets".into(),
            name: "Rate Limit Resets".into(),
            message: message.clone(),
        });
    }
    facts
}

pub(crate) fn engine_reader(
    home: &std::path::Path,
    account: &std::path::Path,
) -> Option<kuvo_services::usage::engine_readers::Reader> {
    use kuvo_services::usage::engine_readers::Reader;
    if std::env::var("KUVO_TEST_PATH_ONLY").as_deref() == Ok("1") {
        return Reader::fixture(std::env::var("KUVO_TEST_USAGE_BASE").ok()?.parse().ok()?).ok();
    }
    if home != account.join(".kuvo-code")
        || std::env::var("KUVO_TEST_PRICE_FEEDS").as_deref() == Ok("off")
    {
        return None;
    }
    Reader::new().ok()
}

async fn engine_credentials(home: std::path::PathBuf) -> Result<Option<Value>, String> {
    // (As OpenCode keeps them: nothing is started to ask it.)
    kuvo_services::usage::engine_readers::kept_credentials(home).await
}

pub(crate) async fn refresh_engine(
    service: Service,
    reader: kuvo_services::usage::engine_readers::Reader,
    home: std::path::PathBuf,
    selected: Option<String>,
    explicit: bool,
) -> bool {
    // Never wake the engine solely to poll quota. A saved reading is usable only
    // when the engine still has the matching active credential.
    if selected
        .as_deref()
        .is_some_and(|p| Provider::parse(p).is_some())
    {
        return false;
    }
    let credentials = match engine_credentials(home.clone()).await {
        Ok(Some(credentials)) => credentials,
        Ok(None) => {
            service.confirm_engine_sign_ins(&[], limits::now());
            return false;
        }
        Err(error) => {
            eprintln!("Could not read engine plan accounts: {error}");
            return true;
        }
    };
    let at = limits::now();
    if let Some(accounts) = kuvo_services::usage::engine_readers::admitted_accounts(&credentials) {
        service.confirm_engine_sign_ins(&accounts, at);
    }
    let mut held = service.held_engine_providers(at);
    if !explicit
        && selected.is_none()
        && let Some(accounts) =
            kuvo_services::usage::engine_readers::admitted_accounts(&credentials)
    {
        for account in accounts {
            if !held.contains(&account.provider)
                && service.defer_passive(&account, at, IDLE_READ_MS)
            {
                held.insert(account.provider);
            }
        }
    }
    let Some(mut batch) = reader
        .read(credentials, at, &held, selected.as_deref())
        .await
    else {
        return true;
    };
    // A maker's reply can arrive after the user has changed or removed a key.
    // The current SQLite credential is authoritative, never the old response.
    match engine_credentials(home).await {
        Ok(Some(credentials)) => {
            let Some(accounts) =
                kuvo_services::usage::engine_readers::admitted_accounts(&credentials)
            else {
                return true;
            };
            service.confirm_engine_sign_ins(&accounts, limits::now());
            batch.plans.retain(|p| {
                accounts
                    .iter()
                    .any(|a| a.provider == p.account.provider && a.sign_in == p.account.sign_in)
            });
            batch
                .providers
                .retain(|p| accounts.iter().any(|a| &a.provider == p));
        }
        Ok(None) => {
            service.confirm_engine_sign_ins(&[], limits::now());
            return false;
        }
        Err(error) => {
            eprintln!("Could not recheck engine plan accounts: {error}");
            return true;
        }
    }
    match tokio::task::spawn_blocking(move || {
        let mut failed = false;
        for plan in batch.plans {
            if plan
                .facts
                .problem
                .as_ref()
                .is_some_and(|p| p.kind == kuvo_services::usage::plan_facts::ProblemKind::Failed)
            {
                failed = true;
            }
            if let Err(error) =
                service.observe_facts(plan.account, plan.windows, Some(plan.facts), at)
            {
                failed = true;
                eprintln!("Could not keep engine plan limits: {error}");
            }
        }
        service.confirm_engine_accounts(&batch.providers, at);
        failed
    })
    .await
    {
        Ok(failed) => failed,
        Err(error) => {
            eprintln!("Could not keep engine plan accounts: {error}");
            true
        }
    }
}

/// Follow each actual OpenCode model step, not the session's selected model (which
/// can change during a turn). Only credit a success to the same sign-in seen at
/// the start and end of that step. A missed or interrupted event is not proof.
pub(crate) fn follow_engine_turns(
    service: Service,
    home: std::path::PathBuf,
    server: &kuvo_agents::opencode::Server,
) -> tokio::task::JoinHandle<()> {
    let mut events = server.events();
    tokio::spawn(async move {
        let mut turns = EngineTurns::default();
        loop {
            match events.recv().await {
                Ok(event) => {
                    turns.hear(&service, &home, &event, limits::now()).await;
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                    turns.started.clear();
                    turns.used.clear();
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
            }
        }
    })
}

#[derive(Default)]
struct EngineTurns {
    // At most one current model step per session.
    started: std::collections::BTreeMap<String, (String, Account)>,
    used: std::collections::BTreeMap<String, std::collections::BTreeSet<String>>,
}

impl EngineTurns {
    async fn hear(
        &mut self,
        service: &Service,
        home: &std::path::Path,
        event: &kuvo_agents::opencode::server::Event,
        at: u64,
    ) {
        use kuvo_agents::opencode::server::Kind;
        // Neither a replacement key nor a new server can inherit an in-flight step.
        if matches!(event.kind, Kind::Reconnected | Kind::Exited)
            || event.name.starts_with("credential.")
            || matches!(
                event.name.as_str(),
                "integration.updated" | "provider.updated" | "global.disposed"
            )
        {
            self.started.clear();
            self.used.clear();
            return;
        }
        let Some(session) = event.data["sessionID"].as_str() else {
            return;
        };
        match event.kind {
            Kind::StepStarted => {
                let Some(message) = event.data["assistantMessageID"].as_str() else {
                    self.started.remove(session);
                    return;
                };
                // A duplicate start must not silently move the step to a new key.
                if self
                    .started
                    .get(session)
                    .is_some_and(|(id, _)| id == message)
                {
                    return;
                }
                self.started.remove(session);
                if let Some(provider) = event.data["model"]["providerID"].as_str()
                    && let Some(account) = engine_turn_account(home, provider).await
                {
                    self.started
                        .insert(session.to_owned(), (message.to_owned(), account));
                }
            }
            Kind::StepEnded => {
                let Some((message, account)) = self.started.remove(session) else {
                    return;
                };
                if event.data["assistantMessageID"].as_str() != Some(message.as_str())
                    || !engine_turn_account(home, &account.provider)
                        .await
                        .is_some_and(|current| current.sign_in == account.sign_in)
                {
                    return;
                }
                self.used
                    .entry(session.to_owned())
                    .or_default()
                    .insert(account.provider.clone());
                let service = service.clone();
                match tokio::task::spawn_blocking(move || service.observe_engine_success(&account, at))
                    .await
                {
                    Ok(Ok(())) => {}
                    Ok(Err(error)) => eprintln!("Could not keep working provider sign-in: {error}"),
                    Err(error) => eprintln!("Could not keep working provider sign-in: {error}"),
                }
            }
            Kind::StepFailed => {
                if let Some((_, account)) = self.started.remove(session) {
                    self.used
                        .entry(session.to_owned())
                        .or_default()
                        .insert(account.provider);
                }
            }
            Kind::Succeeded | Kind::Failed | Kind::Interrupted => {
                if let Some((_, account)) = self.started.remove(session) {
                    self.used
                        .entry(session.to_owned())
                        .or_default()
                        .insert(account.provider);
                }
                for provider in self.used.remove(session).into_iter().flatten() {
                    service.refresh_after_turn(&provider);
                }
            }
            _ => {}
        }
    }
}

async fn engine_turn_account(home: &std::path::Path, provider: &str) -> Option<Account> {
    // Other providers have no plan reader. Don't touch their credentials on each step.
    if !matches!(
        provider,
        "openai" | "xai" | "github-copilot" | "openrouter" | "zai" | "zai-coding-plan" | "opencode-go"
    ) {
        return None;
    }
    let credentials = engine_credentials(home.to_owned()).await.ok()??;
    kuvo_services::usage::engine_readers::admitted_accounts(&credentials)?
        .into_iter()
        .find(|account| account.provider == provider)
}

pub struct Turns {
    service: Service,
    queue: tokio::sync::mpsc::UnboundedSender<(String, PlanLimitReading, u64)>,
}
impl Turns {
    pub async fn follow(
        service: Service,
        agents: ResidentAgents,
        standalone: Option<kuvo_services::usage::standalone::Readers>,
    ) {
        let mut feed = agents.feed().subscribe();

        loop {
            let provider = match feed.recv().await {
                Ok(event) if event.kind == "kuvo.agent.account.changed" => {
                    event.data["integrationID"].as_str().and_then(Provider::parse)
                        .filter(|_| event.data["checkPlan"] == true)
                }
                Ok(_) => continue,
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => None,
                Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
            };
            confirm(&service, &agents).await;
            if let Some(provider) = provider.filter(|p| p.kind == AgentKind::Codex) {
                service.refresh_after_turn(&provider.to_string());
            }
            if let Some(readers) = &standalone {
                readers.confirm(&service).await;
            }
        }
    }

    pub fn start(service: Service, agents: ResidentAgents) -> Arc<Self> {
        let (queue, mut readings) =
            tokio::sync::mpsc::unbounded_channel::<(String, PlanLimitReading, u64)>();
        let turn_service = service.clone();
        tokio::spawn(async move {
            while let Some((account, reading, at)) = readings.recv().await {
                let Some(provider) = Provider::parse(&account) else {
                    continue;
                };
                let Some(sign_in) = reading.sign_in.as_ref() else {
                    continue;
                };
                let roster = agents.roster();
                let Some(entry) = roster.find(&provider) else {
                    continue;
                };
                let Some(current) = entry.agent.plan_sign_in().await else {
                    continue;
                };
                if &current.mark != sign_in {
                    continue;
                }
                let account = account_of(entry, &provider, current);
                let windows = windows(reading, at, Source::Turn);
                let service = service.clone();
                match tokio::task::spawn_blocking(move || service.observe(account, windows, at))
                    .await
                {
                    Ok(Ok(())) => {}
                    Ok(Err(error)) => eprintln!("Could not keep plan limits: {error}"),
                    Err(error) => eprintln!("Could not keep plan limits: {error}"),
                }
            }
        });
        Arc::new(Self {
            queue,
            service: turn_service,
        })
    }
}
impl PlanLimits for Turns {
    fn finished(&self, account: &str) {
        self.service.refresh_after_turn(account);
    }
    fn heard(&self, account: &str, reading: &PlanLimitReading) {
        let _ = self
            .queue
            .send((account.into(), reading.clone(), limits::now()));
    }
}
pub fn notices(service: &Service, notices: Notices) {
    service.attach_notices(Arc::new(move |fact, delivery| {
        let (title, body) = match fact.milestone {
            Milestone::UnderTenPercent => {
                ("Almost Out", "Under 10% usage remaining for this window.")
            }
            Milestone::HealthyToClose | Milestone::CloseToRunningOut => return true,
        };
        let mut data = json!({"notice":fact.id,"row":fact.row,"open":fact.open,"at":fact.at.to_string()});
        if delivery == kuvo_setup::usage_notices::Delivery::InKuvo {
            data["system"] = json!("0");
        }
        if let Some(at) = fact.resets_at {
            data["expires"] = json!(at.to_string());
        }
        let id = fact.id.clone();
        let notice = Notice {
            category: "usage".into(),
            title: title.into(),
            subtitle: Some(format!("{} {}", fact.account_name, fact.window_name)),
            body: Some(body.into()),
            thread: Some(format!("usage:{}", fact.row)),
            data: data.as_object().expect("notice data").clone(),
        };
        notices
            .keep_at(
                notice,
                false,
                i64::try_from(fact.at).unwrap_or(i64::MAX),
                |kept| {
                    kept.iter()
                        .any(|entry| {
                            entry
                                .notice
                                .data
                                .get("notice")
                                .and_then(serde_json::Value::as_str)
                                == Some(id.as_str())
                        })
                        .then(|| "Already told.".into())
                },
            )
            .is_some()
    }));
}

// Peer readings through the limits service and the actual notification history.
// The computer forwarding them has no account of its own.
#[tokio::test]
async fn usage_notices_open_the_account_that_crossed_each_limit() {
    use kuvo_services::usage::{limits_peers::Reading, settings};

    let home = tempfile::tempdir().unwrap();
    let setup = kuvo_setup::SetupRuntime::prepare(home.path(), "Fixture".into(), false, None)
        .await.unwrap().start(None).unwrap();
    let service = Service::new(home.path().to_owned(),
        settings::Service::new(home.path().to_owned(), setup.handle()),
        Default::default(), "Studio".into(), "studio".into());
    let history = Notices::new(home.path());
    notices(&service, history.clone());
    let at = limits::now();
    let scope = Some("set_fixture");
    service.peer_roster(&[("office".into(), "Office".into())].into(), scope, at);
    let milestones = [Milestone::UnderTenPercent, Milestone::HealthyToClose, Milestone::CloseToRunningOut];
    let alerts: Vec<_> = milestones.iter().map(|milestone| json!({
        "id": format!("usage_{milestone:?}"), "row":"claude#abcdefabcdefabcd",
        "service":"claude", "window":"five_hour", "milestone":milestone, "at":at,
        "remaining":0.08, "resetsAt":at+3600000, "forwarder":"studio"
    })).collect();
    let reading = Reading::from(&json!({"at":at, "noticeSetup":scope, "accounts":[{
        "provider":"claude-code@work", "account":"work", "agent":"claude", "service":"claude",
        "identity":"abcdefabcdefabcd", "checked":at, "notices":alerts,
        "windows":[{"id":"five_hour","used":0.92,"minutes":300,"resetsAt":at+3600000,"read":at,"source":"usage"}]
    }]}), at, scope).unwrap();
    service.take_peer("office", "Office", reading, at);

    let kept = history.read();
    assert_eq!(kept.iter().map(|entry| entry.notice.title.as_str()).collect::<Vec<_>>(),
        ["Almost Out"]);
    for entry in kept {
        assert_eq!(entry.notice.data["open"], "usage:claude#abcdefabcdefabcd|office|account-agents-claude-code@work");
    }
}

pub struct ResetPort {
    pub agents: Option<ResidentAgents>,
    pub limits: Service,
    pub engine: Option<(
        kuvo_services::usage::engine_readers::Reader,
        std::path::PathBuf,
    )>,
}
impl ResetPort {
    async fn agent(
        &self,
        account: &Account,
    ) -> Result<(Arc<dyn kuvo_agents::roster::Agent>, String), kuvo_services::usage::resets::Outcome>
    {
        use kuvo_services::usage::resets::Outcome;
        let agents = self.agents.as_ref().ok_or(Outcome::NotNow)?;
        let provider = Provider::parse(&account.provider).ok_or(Outcome::NoReset)?;
        let roster = agents.roster();
        let entry = roster.find(&provider).ok_or(Outcome::NotNow)?;
        let raw = entry
            .agent
            .plan_sign_in()
            .await
            .ok_or(Outcome::NotNow)?
            .identity;
        if account.identity.as_ref() != Some(&Account::identity_of(&raw)) {
            return Err(Outcome::NoReset);
        }
        Ok((entry.agent.clone(), raw))
    }
}
impl kuvo_services::usage::resets::Port for ResetPort {
    fn choose<'a>(
        &'a self,
        account: &'a Account,
    ) -> futures_core::future::BoxFuture<'a, Result<String, kuvo_services::usage::resets::Outcome>>
    {
        use kuvo_services::usage::resets::Outcome;
        Box::pin(async move {
            if account.provider == "openai" && account.account.is_none() {
                let (reader, home) = self.engine.as_ref().ok_or(Outcome::NotNow)?;
                let credentials = engine_credentials(home.clone())
                    .await
                    .map_err(|_| Outcome::NotNow)?
                    .ok_or(Outcome::NotNow)?;
                return reader
                    .choose_reset(credentials, account, limits::now())
                    .await;
            }
            let (agent, _) = self.agent(account).await?;
            let plan = agent
                .read_plan_limits(account.service == kuvo_services::usage::limits::Provider::Codex)
                .await
                .map_err(|_| Outcome::NotNow)?
                .ok_or(Outcome::NotNow)?;
            self.agent(account).await?;
            plan.resets
                .and_then(|r| r.targets.into_iter().next())
                .map(|t| t.id)
                .ok_or(Outcome::NoReset)
        })
    }
    fn consume<'a>(
        &'a self,
        account: &'a Account,
        request: &'a str,
        target: &'a str,
    ) -> futures_core::future::BoxFuture<'a, kuvo_services::usage::resets::Completion> {
        use kuvo_agents::session::ResetOutcome as Native;
        use kuvo_services::usage::resets::{Completion, Outcome};
        Box::pin(async move {
            if account.provider == "openai" && account.account.is_none() {
                let Some((reader, home)) = &self.engine else {
                    return Outcome::NotNow.into();
                };
                let Ok(Some(credentials)) = engine_credentials(home.clone()).await else {
                    return Outcome::NotNow.into();
                };
                return reader
                    .consume_reset(credentials, account, request, target, limits::now())
                    .await;
            }
            let (agent, identity) = match self.agent(account).await {
                Ok(a) => a,
                Err(o) => return o.into(),
            };
            match agent
                .consume_plan_reset(&identity, request, target)
                .await
                .unwrap_or(Native::Unknown)
            {
                Native::Reset => Completion::maker(Outcome::Reset),
                Native::AlreadyRedeemed => Completion {
                    already: true,
                    ..Completion::maker(Outcome::Reset)
                },
                Native::NothingToReset => Completion::maker(Outcome::NothingToReset),
                Native::MakerNoReset => Completion::maker(Outcome::NoReset),
                Native::MakerFailed => Completion::maker(Outcome::Failed),
                Native::MakerNotNow(until) => Completion {
                    until,
                    ..Completion::maker(Outcome::NotNow)
                },
                Native::NoReset => Outcome::NoReset.into(),
                Native::NotNow => Outcome::NotNow.into(),
                Native::Failed => Outcome::Failed.into(),
                Native::Unconfirmed => Completion::maker(Outcome::Unconfirmed),
                Native::Unknown => Completion::maker(Outcome::Unknown),
            }
        })
    }
    fn refresh<'a>(&'a self, provider: &'a str) -> futures_core::future::BoxFuture<'a, ()> {
        Box::pin(async move {
            if provider == "openai" {
                if let Some((reader, home)) = &self.engine {
                    refresh_engine(
                        self.limits.clone(),
                        reader.clone(),
                        home.clone(),
                        Some(provider.into()),
                        true,
                    )
                    .await;
                }
                return;
            }
            if let Some(agents) = self.agents.as_ref() {
                refresh(
                    self.limits.clone(),
                    agents.clone(),
                    Some(provider.into()),
                    true,
                )
                .await;
            }
        })
    }
}

#[cfg(test)]
mod engine_turns_tests {
    // Real engine credential admission, limits persistence and provider-row facts;
    // the external engine's native step events and credential are stand-ins.
    use super::*;
    use kuvo_agents::opencode::server::{Event, Kind};
    use kuvo_services::usage::plan_facts::{Facts, Problem, ProblemKind};

    #[tokio::test]
    async fn a_working_engine_step_clears_an_ended_plan_only_for_the_key_used() {
        let home = tempfile::tempdir().unwrap();
        let data = home.path().join("data/opencode");
        std::fs::create_dir_all(&data).unwrap();
        // Kuvo's own OpenCode store, not yet moved (its database is what the move counts; a
        // credential in auth.json alone is nothing to move), so this computer's own OpenCode
        // store, outside this home, is never read.
        std::fs::write(data.join("opencode.db"), b"").unwrap();
        let credential = |key: &str| {
            std::fs::write(
                data.join("auth.json"),
                json!({"opencode-go":{"type":"api","key":key}}).to_string(),
            )
            .unwrap();
        };
        credential("fixture-first");
        let setup = kuvo_setup::SetupRuntime::prepare(home.path(), "Fixture".into(), false, None)
            .await
            .unwrap()
            .start(None)
            .unwrap();
        let service = Service::new(
            home.path().to_owned(),
            kuvo_services::usage::settings::Service::new(home.path().to_owned(), setup.handle()),
            Default::default(),
            "Fixture".into(),
            "fixture-local".into(),
        );
        let refused = |at| Facts {
            checked: Some(at),
            problem: Some(Problem::new(ProblemKind::Ended, "Subscription ended")),
            ..Default::default()
        };
        let start = Event {
            kind: Kind::StepStarted,
            name: "session.step.started".into(),
            data: json!({"sessionID":"ses_fixture","assistantMessageID":"msg_fixture",
                "model":{"providerID":"opencode-go","id":"deepseek-v4.1-flash"}}),
        };
        let end = Event {
            kind: Kind::StepEnded,
            name: "session.step.ended".into(),
            data: json!({"sessionID":"ses_fixture","assistantMessageID":"msg_fixture","finish":"stop"}),
        };
        let at = limits::now();
        let first = engine_turn_account(home.path(), "opencode-go").await.unwrap();
        service.confirm_engine_sign_ins(std::slice::from_ref(&first), at);
        service.observe_facts(first, vec![], Some(refused(at)), at).unwrap();
        let mut turns = EngineTurns::default();
        turns.hear(&service, home.path(), &start, at + 1).await;

        // The key is replaced while the first request is in flight. Even a successful
        // first request must not clear the second credential's own refusal.
        credential("fixture-second");
        let second = engine_turn_account(home.path(), "opencode-go").await.unwrap();
        service.confirm_engine_sign_ins(std::slice::from_ref(&second), at + 2);
        service.observe_facts(second.clone(), vec![], Some(refused(at + 2)), at + 2).unwrap();
        turns.hear(&service, home.path(), &end, at + 3).await;
        assert_eq!(
            service.ended_engine_subscriptions(home.path().to_owned()).await,
            std::collections::BTreeSet::from(["opencode-go".to_owned()]),
        );

        turns.hear(&service, home.path(), &start, at + 4).await;
        turns.hear(&service, home.path(), &end, at + 5).await;
        assert!(service.ended_engine_subscriptions(home.path().to_owned()).await.is_empty());
        // A quota request sampled before the working step may finish afterward.
        service.observe_facts(second, vec![], Some(refused(at + 4)), at + 4).unwrap();
        assert!(service.ended_engine_subscriptions(home.path().to_owned()).await.is_empty());
    }
}
