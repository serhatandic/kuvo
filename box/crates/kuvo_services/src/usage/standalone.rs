//! Plan readers for the agents whose full conversation adapters are separate
//! from this usage service. Each source is the account Kuvo owns, never a
//! browser or another desktop application's sign-in.
use super::{
    engine_readers::{claims, date, fingerprint, grok, number, title, window},
    grok_native,
    limits::{Account, Provider, Service, now},
    plan_facts::{
        Amount, Balance, Extra, Facts, Problem, ProblemKind, ProblemReason, Unit, free_plan,
    },
    readings::Window,
};
use kuvo_agents::accounts::{Account as AgentAccount, Accounts, AgentKind};
use kuvo_os::platform::{Environment, Platform, env_value};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsStr,
    path::{Path, PathBuf},
    sync::Arc,
};
use tokio::sync::Mutex;

#[path = "antigravity_refusals.rs"]
mod antigravity_refusals;
#[path = "cursor_history_reader.rs"]
mod cursor_history;
use antigravity_refusals::{Kind as RefusalKind, Refusals};
#[path = "standalone_cursor.rs"]
mod cursor;
#[path = "standalone_google.rs"]
mod google;
#[cfg(test)]
use google::antigravity_legacy;
#[cfg(test)]
use google::antigravity_summary;
#[cfg(test)]
#[path = "standalone_tests.rs"]
mod tests;

type Plan = (Vec<Window>, Facts, Option<String>);
const MINUTE: u64 = 60_000;
const DAY: u64 = 24 * 60 * MINUTE;
fn str_at(v: &Value) -> Option<&str> {
    v.as_str().map(str::trim).filter(|s| !s.is_empty())
}
fn identity(prefix: &str, id: &str) -> String {
    Account::identity_of(&format!("{prefix}:{}", id.to_ascii_lowercase()))
}
fn jwt_subject(token: &str) -> Option<String> {
    str_at(&claims(Some(token))?["sub"]).map(str::to_owned)
}
fn problem(kind: ProblemKind, words: impl Into<String>) -> Problem {
    Problem::new(kind, words)
}
fn positive(v: &Value) -> Option<f64> {
    number(v).filter(|n| *n > 0.0)
}
fn iso(v: &Value) -> Option<u64> {
    date(v).or_else(|| {
        let raw = v.as_str()?.trim();
        let civil = raw
            .strip_suffix(" UTC")
            .unwrap_or(raw)
            .parse::<jiff::civil::DateTime>()
            .ok()?;
        civil
            .to_zoned(jiff::tz::TimeZone::UTC)
            .ok()?
            .timestamp()
            .as_millisecond()
            .try_into()
            .ok()
    })
}
fn usd(n: f64) -> f64 {
    n.round() / 100.0
}
fn sign_mark(secret: &str) -> String {
    fingerprint(secret)
}

#[derive(Clone)]
pub struct Readers {
    /// Kuvo's folder.
    kuvo: PathBuf,
    /// The agents' folder in it.
    root: PathBuf,
    personal: PathBuf,
    accounts: Accounts,
    env: Environment,
    client: reqwest::Client,
    fixture: Option<url::Url>,
    isolated: bool,
    cursor: Arc<Mutex<BTreeMap<String, Arc<Mutex<CursorSignIn>>>>>,
    antigravity: Arc<Mutex<BTreeMap<String, Arc<Mutex<GoogleSignIn>>>>>,
    /// The coding agents here, once they're up: an agent that says its usage only while it runs
    /// (Antigravity) is opened for a ↻ (`Agent::open_for_usage`).
    agents: Arc<std::sync::OnceLock<kuvo_agents::resident::ResidentAgents>>,
}
#[derive(Clone, Default)]
struct CursorSignIn {
    // Limit and history calls share the same maker-side pause and request lane.
    read_gate: Arc<Mutex<()>>,
    mark: String,
    access: Option<String>,
    until: u64,
    refused: bool,
    held: u64,
}
#[derive(Default)]
struct GoogleSignIn {
    mark: String,
    login: Option<String>,
    refusals: Refusals,
    held: BTreeMap<String, u64>,
}
impl GoogleSignIn {
    fn hold(&mut self, url: &str, until: u64) {
        self.held.insert(url.into(), until);
    }
    fn waiting(&mut self, url: &str, at: u64) -> Option<u64> {
        self.held.retain(|_, until| *until > at);
        self.held.get(url).copied()
    }
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CursorKey {
    api_key: String,
    api_key_expires_at_ms: Option<u64>,
}
#[derive(Clone)]
enum Credential {
    Grok {
        home: PathBuf,
        api_key: bool,
        key: String,
    },
    Cursor {
        key: String,
        expires_at: Option<u64>,
    },
    Antigravity {
        profile: PathBuf,
    },
}
struct Candidate {
    record: AgentAccount,
    account: Account,
    credential: Credential,
}

fn read_json(path: &Path) -> std::io::Result<Option<Value>> {
    kuvo_store::files::read(path)?
        .map(|bytes| serde_json::from_slice(&bytes).map_err(std::io::Error::other))
        .transpose()
}
fn cursor_key(
    folder: &Path,
    own: bool,
    env: &Environment,
    _at: u64,
) -> std::io::Result<Option<CursorKey>> {
    if own
        && let Some(value) = env_value(Platform::current(), env, "CURSOR_API_KEY")
            .and_then(OsStr::to_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    {
        return Ok(Some(CursorKey {
            api_key: value.into(),
            api_key_expires_at_ms: None,
        }));
    }
    let Some(bytes) = kuvo_store::files::read(&folder.join("auth.json"))? else {
        return Ok(None);
    };
    let mut saved: CursorKey = serde_json::from_slice(&bytes)?;
    saved.api_key = saved.api_key.trim().to_owned();
    Ok((!saved.api_key.is_empty()).then_some(saved))
}
async fn watch_credential(
    path: PathBuf,
    hub: kuvo_os::watch::WatchHub,
    changed: tokio::sync::watch::Sender<u64>,
) {
    use kuvo_os::watch::{Notice, Options};
    loop {
        // Missing provider folders are never created merely to watch a login.
        let Some(folder) = path
            .ancestors()
            .skip(1)
            .find(|p| p.is_dir())
            .map(Path::to_owned)
        else {
            return;
        };
        let Some(next) = path
            .strip_prefix(&folder)
            .ok()
            .and_then(|p| p.iter().next())
            .map(ToOwned::to_owned)
        else {
            return;
        };
        let Ok(mut watch) = hub.subscribe(&folder, Options::default()).await else {
            return;
        };
        loop {
            let Some(notice) = watch.recv().await else {
                return;
            };
            let relevant = match notice {
                Notice::Changed { paths } => paths
                    .iter()
                    .any(|p| p.as_os_str().is_empty() || p.iter().next() == Some(next.as_os_str())),
                Notice::Rescan => true,
                Notice::Failed(_) => {
                    changed.send_modify(|n| *n = n.wrapping_add(1));
                    if !folder.is_dir() {
                        break;
                    }
                    return;
                }
            };
            if !relevant {
                continue;
            }
            changed.send_modify(|n| *n = n.wrapping_add(1));
            // Move down as the provider creates its folder, or back up on removal.
            if !folder.is_dir()
                || path.ancestors().skip(1).find(|p| p.is_dir()) != Some(folder.as_path())
            {
                break;
            }
        }
    }
}

impl Readers {
    pub fn for_home(home: &Path, personal: &Path) -> Option<Self> {
        let isolated = std::env::var("KUVO_TEST_PATH_ONLY").as_deref() == Ok("1");
        let fixture = std::env::var("KUVO_TEST_USAGE_BASE")
            .ok()
            .and_then(|v| v.parse::<url::Url>().ok())
            .filter(|u| u.scheme() == "http" && matches!(u.host_str(), Some("127.0.0.1" | "::1")));
        // An isolated test can launch its admitted CLI stand-in; HTTP is only
        // enabled if its explicit endpoint fixture is loopback.
        if !isolated
            && (home != personal.join(".kuvo-code")
                || std::env::var("KUVO_TEST_PRICE_FEEDS").as_deref() == Ok("off"))
        {
            return None;
        }
        let store = kuvo_store::home::Home::new(home.to_owned()).ok()?;
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(std::time::Duration::from_secs(15))
            .build()
            .ok()?;
        Some(Self {
            kuvo: home.to_owned(),
            root: home.join("agents"),
            personal: personal.to_owned(),
            accounts: Accounts::for_home(&store),
            env: std::env::vars_os().collect(),
            client,
            fixture: if isolated { fixture } else { None },
            isolated,
            cursor: Default::default(),
            antigravity: Default::default(),
            agents: Default::default(),
        })
    }
    /// The coding agents a ↻ may open to read what they say only while they run.
    pub fn use_agents(&self, agents: kuvo_agents::resident::ResidentAgents) {
        let _ = self.agents.set(agents);
    }
    /// Antigravity's usage on a ↻ where `agy` isn't running: `agy` opened with a conversation and
    /// nothing sent, its own server read as it comes up, then closed, its conversation removed.
    async fn google_read_opened(
        &self,
        record: &AgentAccount,
        account: &Account,
        profile: &Path,
        at: u64,
    ) -> Result<Plan, Problem> {
        let agent = self.agents.get().and_then(|agents| {
            agents.roster().find(&record.provider()).map(|entry| entry.agent.clone())
        });
        let open = || async move {
            match agent {
                Some(agent) => agent.open_for_usage().await,
                None => Ok(None),
            }
        };
        self.google_read_opening(open, account, profile, at).await
    }
    /// `google_read_opened`, `open` opening agy where nothing runs to read.
    async fn google_read_opening<F, Fut>(
        &self,
        open: F,
        account: &Account,
        profile: &Path,
        at: u64,
    ) -> Result<Plan, Problem>
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = std::io::Result<Option<kuvo_agents::roster::UsageOpen>>>,
    {
        let first = self.google_read(account, profile, at).await;
        if !matches!(&first, Err(problem) if problem.reason == Some(ProblemReason::NoSource)) {
            return first;
        }
        let opened = match open().await {
            Ok(Some(opened)) => opened,
            Ok(None) => return first,
            Err(error) => {
                eprintln!("Couldn't open Antigravity to read its usage: {error}");
                return first;
            }
        };
        // (Its server comes up as the conversation opens: looked for a little while.)
        let mut read = first;
        for _ in 0..40 {
            read = self.google_read(account, profile, now()).await;
            if !matches!(&read, Err(problem) if problem.reason == Some(ProblemReason::NoSource)) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        }
        opened.close().await;
        read
    }
    /// Antigravity's account is read in production; an isolated test only
    /// reads its own loopback stand-in.
    fn reads_google(&self, service: &Service) -> bool {
        // (Only its own local server is ever asked: an isolated test finds it only in its fixture.)
        service.reads(&Provider::Antigravity)
    }
    /// An account whose plan can be read; Antigravity's only `with_google` (`reads_google`).
    fn candidate(
        &self,
        record: AgentAccount,
        with_google: bool,
        at: u64,
    ) -> std::io::Result<Option<Candidate>> {
        let managed = self.accounts.home(&record);
        let provider = record.provider().to_string();
        let (service, sign_in, who, login, credential) = match record.kind {
            AgentKind::Grok => {
                use kuvo_agents::acp::{GrokSecret, grok_installed, grok_secret};
                // Exactly the credential and installed check Accounts uses. The
                // transcript index does not participate in sign-in admission.
                let Some(secret) = grok_secret(managed.as_deref()) else {
                    return Ok(None);
                };
                if !grok_installed() {
                    return Ok(None);
                }
                let mark = secret.credential();
                let (who, login, api_key, key) = match secret {
                    GrokSecret::ApiKey(key) => (None, None, true, key),
                    GrokSecret::SignedIn { key, id_token } => (
                        jwt_subject(&key)
                            .or_else(|| id_token.as_deref().and_then(jwt_subject))
                            .map(|id| identity("xai", &id)),
                        claims(id_token.as_deref())
                            .or_else(|| claims(Some(&key)))
                            .and_then(|v| str_at(&v["email"]).map(str::to_owned)),
                        false,
                        key,
                    ),
                };
                let home = grok_native::folder(managed, &self.env, &self.personal);
                (
                    Provider::Grok,
                    mark,
                    who,
                    login,
                    Credential::Grok { home, api_key, key },
                )
            }
            AgentKind::Cursor if !self.isolated || self.fixture.is_some() => {
                let own = managed.is_none();
                let folder = managed.unwrap_or_else(|| self.root.join("cursor"));
                let Some(key) = cursor_key(&folder, own, &self.env, at)? else {
                    return Ok(None);
                };
                (
                    Provider::Cursor,
                    sign_mark(&key.api_key),
                    None,
                    None,
                    Credential::Cursor {
                        key: key.api_key,
                        expires_at: key.api_key_expires_at_ms,
                    },
                )
            }
            AgentKind::Antigravity if with_google => {
                let folder = managed.unwrap_or_else(|| self.root.join("antigravity"));
                let profile = folder.join("profile");
                let acp = profile.join("antigravity-acp");
                // agy's sign-in, as Kuvo noted it once agy said it's signed in (never the sign-in
                // itself, #5778); none, signed out. Read only from agy's own local server, while
                // it runs.
                let Some(raw) = read_json(&acp.join("kuvo-sign-in.json"))? else {
                    return Ok(None);
                };
                let Some(id) = str_at(&raw["id"]) else {
                    return Ok(None);
                };
                let mark = sign_mark(id);
                (
                    Provider::Antigravity,
                    mark,
                    None,
                    None,
                    Credential::Antigravity { profile },
                )
            }
            _ => return Ok(None),
        };
        Ok(Some(Candidate {
            record: record.clone(),
            account: Account {
                provider,
                service,
                account: Some(record.id),
                label: record.label,
                identity: who,
                sign_in,
                login,
                notice_card: None,
            },
            credential,
        }))
    }
    async fn candidates(
        &self,
        service: &Service,
        at: u64,
    ) -> std::io::Result<(Vec<Candidate>, BTreeSet<String>)> {
        let list = self.accounts.all().await?;
        let readers = self.clone();
        let with_google = self.reads_google(service);
        tokio::task::spawn_blocking(move || {
            let mut found = vec![];
            let mut unreadable = BTreeSet::new();
            for record in list {
                let id = record.provider().to_string();
                match readers.candidate(record, with_google, at) {
                    Ok(Some(c)) => found.push(c),
                    Ok(None) => {}
                    Err(error) => {
                        unreadable.insert(id.clone());
                        eprintln!("Could not read {id}'s plan sign-in: {error}");
                    }
                }
            }
            Ok((found, unreadable))
        })
        .await?
    }
    async fn prune_google(
        &self,
        service: &Service,
        found: &[Candidate],
        unreadable: &BTreeSet<String>,
    ) {
        if !self.reads_google(service) {
            return;
        }
        let ids = found
            .iter()
            .filter(|c| c.account.service == Provider::Antigravity)
            .map(|c| c.account.account.clone().unwrap_or("default".into()))
            .chain(unreadable.iter().filter_map(|id| {
                if id == "antigravity" {
                    Some("default".into())
                } else {
                    id.strip_prefix("antigravity@").map(str::to_owned)
                }
            }))
            .collect::<BTreeSet<_>>();
        self.antigravity.lock().await.retain(|provider, _| {
            provider
                .strip_prefix("antigravity@")
                .map_or_else(|| ids.contains("default"), |id| ids.contains(id))
        });
        let root = self.root.clone();
        let _ = tokio::task::spawn_blocking(move || {
            let folder = root.join("usage/antigravity");
            let Ok(entries) = std::fs::read_dir(folder) else {
                return;
            };
            for entry in entries.flatten() {
                let Ok(id) = entry.file_name().into_string() else {
                    continue;
                };
                if !ids.contains(&id)
                    && let Err(error) = Refusals::default().clear(&root, &id)
                {
                    eprintln!("Couldn't prune Antigravity's refusal record: {error}");
                }
            }
        })
        .await;
    }
    /// Watch credentials, not transcripts. A CLI sign-out on an otherwise idle
    /// computer must withdraw its peer row even before a local client opens Usage.
    pub fn follow_sign_ins(
        &self,
        hub: kuvo_os::watch::WatchHub,
        service: Service,
    ) -> tokio::task::JoinHandle<()> {
        use kuvo_os::watch::{Notice, Options};
        let readers = self.clone();
        tokio::spawn(async move {
            let Ok(mut roster) = hub
                .subscribe(
                    &readers.root,
                    Options {
                        recursive: false,
                        create: true,
                    },
                )
                .await
            else {
                return;
            };
            let (changed, mut changes) = tokio::sync::watch::channel(0u64);
            struct Watches(BTreeMap<PathBuf, tokio::task::JoinHandle<()>>);
            impl Drop for Watches {
                fn drop(&mut self) {
                    for task in self.0.values() {
                        task.abort();
                    }
                }
            }
            let mut watches = Watches(BTreeMap::new());
            loop {
                tokio::select! {
                    notice=roster.recv()=>{
                        let Some(notice)=notice else {return;};
                        if matches!(&notice,Notice::Changed{paths} if !paths.iter().any(|p|p==Path::new("accounts.json"))) {continue;}
                        let Ok(records)=readers.accounts.all().await else{continue;};
                        let with_google=readers.reads_google(&service);
                        let mut wanted=BTreeSet::new();
                        for record in records {
                            let managed=readers.accounts.home(&record);
                            match record.kind {
                                AgentKind::Grok=>{wanted.insert(grok_native::folder(managed,&readers.env,&readers.personal).join("auth.json"));},
                                AgentKind::Cursor if !readers.isolated||readers.fixture.is_some()=>{wanted.insert(managed.unwrap_or_else(||readers.root.join("cursor")).join("auth.json"));},
                                AgentKind::Antigravity if with_google=>{
                                    let folder=managed.unwrap_or_else(||readers.root.join("antigravity")).join("profile/antigravity-acp");
                                    wanted.insert(folder.join("kuvo-sign-in.json"));
                                },
                                _=>{},
                            }
                        }
                        watches.0.retain(|path,task|{let keep=wanted.contains(path)&&!task.is_finished();if !keep{task.abort();}keep});
                        for path in wanted {
                            watches.0.entry(path.clone()).or_insert_with(||tokio::spawn(watch_credential(path,hub.clone(),changed.clone())));
                        }
                        readers.confirm(&service).await;
                    },
                    result=changes.changed()=>{
                        if result.is_err(){return;}
                        readers.confirm(&service).await;
                    },
                }
            }
        })
    }

    pub async fn confirm(&self, service: &Service) {
        if let Ok((found, unreadable)) = self.candidates(service, now()).await {
            self.prune_google(service, &found, &unreadable).await;
            service.confirm_standalone_accounts(
                &found.into_iter().map(|c| c.account).collect::<Vec<_>>(),
                &unreadable,
                now(),
            );
        }
    }
    pub async fn refresh(&self, service: Service, selected: Option<&str>, explicit: bool) -> bool {
        let at = now();
        let (found, unreadable) = match self.candidates(&service, at).await {
            Ok(c) => c,
            Err(error) => {
                eprintln!("Could not read standalone plan accounts: {error}");
                return true;
            }
        };
        let failed = !unreadable.is_empty();
        self.prune_google(&service, &found, &unreadable).await;
        // Preserve held/unreadable rows, remove only ones known signed out.
        service.confirm_standalone_accounts(
            &found.iter().map(|c| c.account.clone()).collect::<Vec<_>>(),
            &unreadable,
            at,
        );
        let with_google = self.reads_google(&service);
        let reads = found.into_iter().map(|mut source| {
            let service = service.clone();
            async move {
                let at = now();
                if selected.is_some_and(|id| id != source.account.provider) {
                    return false;
                }
                if service.held(&source.account, at) {
                    return false;
                }
                if !explicit
                    && selected.is_none()
                    && service.defer_passive(&source.account, at, super::readings::IDLE_READ_MS)
                {
                    return false;
                }
                let mut failed = false;
                let result = match &source.credential {
                    Credential::Grok { key, api_key, .. } if !explicit => {
                        self.grok_direct(key, *api_key, at).await
                    }
                    Credential::Grok { home, api_key, .. } => {
                        // Unlike the conversation-driven Codex reader, Grok's plan is
                        // read here even before a first window exists. A paid plan can
                        // appear on the same sign-in after an ended or free reading.
                        // The shared demand schedule above already limits these reads.
                        match grok_native::read(self.kuvo.clone(), home.clone(), self.isolated, *api_key).await {
                            Ok(grok_native::Answer::Billing(body)) => grok(&body, at),
                            Ok(grok_native::Answer::Expired) => Err(problem(
                                ProblemKind::Expired,
                                "Grok isn't signed in here now. Sign in again.",
                            )),
                            Err(error) if error.kind() == std::io::ErrorKind::TimedOut => {
                                Err(Problem::failed(
                                    ProblemReason::Timeout,
                                    "Grok took too long to answer about its plan. Try again.",
                                ))
                            }
                            _ => Err(Problem::failed(
                                ProblemReason::RequestRefused,
                                "Grok didn't answer about its plan. Try again.",
                            )),
                        }
                    }
                    Credential::Cursor { key, expires_at } => {
                        if expires_at.is_some_and(|end| end <= at) {
                            Err(problem(
                                ProblemKind::Expired,
                                "Cursor's sign-in expired. Sign in again.",
                            ))
                        } else {
                            self.cursor_read(&source.account, key, at, explicit).await
                        }
                    }
                    Credential::Antigravity { profile } if explicit => {
                        self.google_read_opened(&source.record, &source.account, profile, at)
                            .await
                    }
                    Credential::Antigravity { profile } => {
                        self.google_read(&source.account, profile, at).await
                    }
                };
                let (mut windows, mut facts) = match result {
                    Ok((windows, facts, who)) => {
                        if let Some(who) = who {
                            source.account.identity = Some(who);
                        }
                        (windows, facts)
                    }
                    Err(problem) => {
                        if source.account.service == Provider::Cursor {
                            let sign = self
                                .cursor
                                .lock()
                                .await
                                .get(&source.account.provider)
                                .cloned();
                            if let Some(sign) = sign {
                                let sign = sign.lock().await;
                                if sign.mark == source.account.sign_in {
                                    source.account.identity =
                                        sign.access.as_deref().and_then(jwt_subject).map(
                                            |subject| {
                                                identity(
                                                    "cursor",
                                                    subject.split('|').nth(1).unwrap_or(&subject),
                                                )
                                            },
                                        );
                                }
                            }
                        }
                        // (Nothing to ask, as Antigravity when it isn't running, isn't a failed read.)
                        failed |= problem.kind == ProblemKind::Failed
                            && problem.reason != Some(ProblemReason::NoSource);
                        (
                            vec![],
                            Facts {
                                problem: Some(problem),
                                ..Default::default()
                            },
                        )
                    }
                };
                if source.account.service == Provider::Cursor {
                    let sign = self
                        .cursor
                        .lock()
                        .await
                        .get(&source.account.provider)
                        .cloned();
                    if let Some(sign) = sign {
                        let sign = sign.lock().await;
                        if sign.mark == source.account.sign_in
                            && sign.held > at
                            && facts.problem.is_none()
                        {
                            facts.hold_until = Some(sign.held);
                            facts.partial = true;
                        }
                    }
                }
                if source.account.service == Provider::Antigravity {
                    let sign = self.antigravity.lock().await.get(&source.account.provider).cloned();
                    if let Some(sign) = sign {
                        let sign = sign.lock().await;
                        if sign.mark == source.account.sign_in {
                            source.account.login = sign.login.clone();
                        }
                    }
                } else if source.account.service == Provider::Cursor {
                    let sign = self.cursor.lock().await.get(&source.account.provider).cloned();
                    if let Some(sign) = sign {
                        let sign = sign.lock().await;
                        if sign.mark == source.account.sign_in {
                            source.account.login = claims(sign.access.as_deref())
                                .and_then(|claims| str_at(&claims["email"]).map(str::to_owned));
                        }
                    }
                    if source.account.login.is_none()
                        && let Some(agents) = self.agents.get()
                        && let Some(entry) = agents.roster().find(&source.record.provider()).cloned()
                        && let Some(status) = entry.known_status().await
                        && !status.label_describes_method
                        && status.identity.as_deref() == Some(source.account.sign_in.as_str())
                    {
                        source.account.login = status.label;
                    }
                }
                let completed = now();
                for window in &mut windows {
                    window.read = completed;
                }
                facts.checked = Some(completed);
                facts.next = Some(
                    facts
                        .hold_until
                        .or_else(|| facts.problem.as_ref().and_then(|p| p.until))
                        .unwrap_or(at + super::readings::IDLE_READ_MS),
                );
                // Recheck the admitted sign-in after the maker answered; old responses
                // must never become the new account's reading.
                let admitted = self.accounts.all().await.ok().is_some_and(|list| {
                    list.iter()
                        .any(|r| r.provider() == source.record.provider())
                });
                if !admitted {
                    return false;
                }
                let readers = self.clone();
                let record = source.record.clone();
                let live = tokio::task::spawn_blocking(move || {
                    readers.candidate(record, with_google, now())
                })
                .await
                .ok()
                .and_then(Result::ok)
                .flatten();
                let Some(live) = live else {
                    return false;
                };
                if live.account.sign_in != source.account.sign_in {
                    if live.account.identity.is_none()
                        || live.account.identity != source.account.identity
                    {
                        return false;
                    }
                    source.account.sign_in = live.account.sign_in;
                }
                let service = service.clone();
                let kept = tokio::task::spawn_blocking(move || {
                    service.observe_confirmed_facts(source.account, windows, facts, at, completed)
                })
                .await;
                if !matches!(kept, Ok(Ok(()))) {
                    failed = true;
                    eprintln!("Couldn't keep standalone plan: {kept:?}");
                }
                failed
            }
        });
        let results = futures_util::future::join_all(reads).await;
        failed || results.into_iter().any(|failed| failed)
    }
    /// The same maker billing endpoint used by OpenCode's Grok plan reader.
    /// Passive checks never launch the CLI to renew an expired token.
    async fn grok_direct(&self, key: &str, api_key: bool, at: u64) -> Result<Plan, Problem> {
        if self.isolated && self.fixture.is_none() {
            return Err(Problem::failed(ProblemReason::NoSource, "No fixture billing endpoint."));
        }
        if !api_key
            && claims(Some(key))
                .and_then(|claims| number(&claims["exp"]))
                .is_some_and(|expiry| expiry * 1000.0 <= at as f64)
        {
            return Err(problem(
                ProblemKind::Expired,
                "Grok's sign-in expired. Sign in again.",
            ));
        }
        let (status, body, retry) = self
            .send(
                self.client
                    .get(self.endpoint(
                        "grok",
                        "https://cli-chat-proxy.grok.com/v1/billing?format=credits",
                    ))
                    .bearer_auth(key)
                    .header("X-XAI-Token-Auth", "xai-grok-cli"),
                "Grok",
                at,
            )
            .await?;
        match status {
            200..=299 => grok(&body, at),
            401 | 403 if !api_key => Err(problem(
                ProblemKind::Expired,
                "Grok's sign-in expired. Sign in again.",
            )),
            412 if body["error"].as_str().is_some_and(|text| text.to_ascii_lowercase().contains("no personal team")) => Ok((
                vec![],
                Facts { no_allowance: Some(true), ..Default::default() },
                None,
            )),
            429 => Err(Problem {
                until: retry,
                ..problem(
                    ProblemKind::RateLimited,
                    "Grok is turning reads away for now.",
                )
            }),
            _ => Err(Problem::refused("Grok", status)),
        }
    }
    fn endpoint(&self, fixture: &str, official: &str) -> String {
        self.fixture
            .as_ref()
            .and_then(|b| b.join(fixture).ok())
            .map_or_else(|| official.into(), |u| u.into())
    }
    async fn send(
        &self,
        request: reqwest::RequestBuilder,
        maker: &str,
        at: u64,
    ) -> Result<(u16, Value, Option<u64>), Problem> {
        let response = request
            .send()
            .await
            .map_err(|error| Problem::transport(maker, &error))?;
        let status = response.status().as_u16();
        let retry = response
            .headers()
            .get("retry-after")
            .and_then(|h| h.to_str().ok())
            .and_then(|s| super::plan_facts::retry_at(s, at));
        let body = response.json().await;
        let body = if (200..300).contains(&status) {
            body.map_err(|error| Problem::transport(maker, &error))?
        } else {
            body.unwrap_or(Value::Null)
        };
        Ok((status, body, retry))
    }
}
fn cycle(start: Option<u64>, end: Option<u64>, fallback: u32) -> (Option<u32>, Option<u64>) {
    (
        Some(
            start
                .zip(end)
                .filter(|(s, e)| e > s)
                .map_or(fallback, |(s, e)| {
                    ((e - s) as f64 / MINUTE as f64).round() as u32
                }),
        ),
        end,
    )
}
fn percent(
    id: &str,
    label: &str,
    used: f64,
    minutes: Option<u32>,
    reset: Option<u64>,
    at: u64,
) -> Window {
    window(
        id,
        used / 100.0,
        minutes,
        reset,
        Some(label),
        None,
        None,
        at,
    )
}
#[allow(clippy::too_many_arguments)]
fn meter(
    id: &str,
    label: &str,
    used: f64,
    limit: f64,
    unit: Unit,
    minutes: Option<u32>,
    reset: Option<u64>,
    at: u64,
) -> Window {
    window(
        id,
        if limit > 0.0 { used / limit } else { 0.0 },
        minutes,
        reset,
        Some(label),
        None,
        Some(Amount { used, limit, unit }),
        at,
    )
}
fn dollar_meter(value: &Value) -> Option<(f64, f64)> {
    if value["enabled"] == false {
        return None;
    }
    let limit = positive(&value["limit"])?;
    let used = positive(&value["used"])
        .unwrap_or((limit - number(&value["remaining"]).unwrap_or(limit)).max(0.0));
    Some((usd(used), usd(limit)))
}
fn summary_on_demand(
    summary: &Value,
    windows: &mut Vec<Window>,
    facts: &mut Facts,
    minutes: Option<u32>,
    reset: Option<u64>,
    at: u64,
) {
    for bucket in [
        &summary["individualUsage"]["onDemand"],
        &summary["teamUsage"]["onDemand"],
    ] {
        if bucket["enabled"] == false {
            continue;
        }
        if let Some((used, limit)) = dollar_meter(bucket) {
            windows.push(meter(
                "on_demand",
                "On-demand",
                used,
                limit,
                Unit::Usd,
                minutes,
                reset,
                at,
            ));
            break;
        }
        if let Some(used) = positive(&bucket["used"]) {
            facts.extras.push(Extra::Spent {
                id: "on_demand".into(),
                name: "On-demand".into(),
                amount: usd(used),
                unit: Unit::Usd,
                resets_at: reset,
            });
            break;
        }
    }
}
