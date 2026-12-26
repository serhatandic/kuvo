//! Your sign-ins to MCP servers on the web, made and kept by the box itself: discovery, a client
//! registered, PKCE in your browser, the code exchanged and the tokens refreshed here (`oauth`),
//! kept in the box's store (`store`). The tools relay adds a valid token to each agent's calls, so
//! no agent signs in on its own, and OpenCode isn't started for any of it. The sign-ins OpenCode
//! made before are all taken from Kuvo's old database of it as the first is needed after a start
//! (`opencode`), and once more before that database goes (`opencode::old_store`).
//!
//! A sign-in is named for its server's name and address (`sign_ins::integration_id`), as
//! OpenCode named it, so one set up again at another address is another.

mod oauth;
mod opencode;
pub(crate) use opencode::is_oauth;
pub mod store;

pub use oauth::{sign_in_json, Discovered, OAuthError, Tokens, random, CLIENT_NAME, registration_body};
pub use store::{Client, FileStore, Grant, SignInStore};

use std::{
    collections::HashMap,
    fmt,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, Weak},
    time::{Duration, Instant},
};

use oauth::Asker;

/// How long before it runs out a token is refreshed.
const EARLY_MS: u64 = 60_000;
/// How long after a refresh that couldn't be done it isn't tried again.
const BACK_OFF: Duration = Duration::from_secs(30);
/// Where a sign-in whose client is set up in the settings file returns: OpenCode's address, the one
/// such clients were registered with.
pub const SETTINGS_CLIENT_RETURN: &str = "http://127.0.0.1:19876/mcp/oauth/callback";

use kuvo_store::now_ms_u64 as now_ms;

fn expires_at(seconds: Option<u64>) -> Option<u64> {
    seconds.map(|seconds| now_ms().saturating_add(seconds.saturating_mul(1000)))
}

/// A token for a server's calls, or why there's none.
#[derive(Clone, PartialEq, Eq)]
pub enum Access {
    /// Its access token and when it runs out (ms), where known.
    Token { access: String, expires: Option<u64> },
    /// Never signed in here.
    None,
    /// Signed in, but it was turned down for good (a refresh refused): sign in again.
    Refused,
    /// It needs refreshing, and that couldn't be done just now: tried again later.
    Unreachable,
}

/// Never the token.
impl fmt::Debug for Access {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Token { expires, .. } => f.debug_struct("Token").field("expires", expires).finish_non_exhaustive(),
            Self::None => f.write_str("None"),
            Self::Refused => f.write_str("Refused"),
            Self::Unreachable => f.write_str("Unreachable"),
        }
    }
}

/// A sign-in under way: what's needed to finish it once its page returns.
#[derive(Clone)]
pub struct Pending {
    pub page: String,
    pub state: String,
    pub redirect: String,
    server: String,
    verifier: String,
    client: Client,
    token_endpoint: String,
    resource: Option<String>,
    asker: Asker,
}

/// How a sign-in is set up in the settings file (`oauth: {clientId, clientSecret, scope,
/// redirectUri}`, as OpenCode reads it, or with snake_case names), its `{env:…}` and `{file:…}`
/// filled in.
#[derive(Clone, Debug, Default)]
pub struct Settings {
    pub client_id: Option<String>,
    pub client_secret: Option<String>,
    pub scope: Option<String>,
    pub redirect: Option<String>,
}

impl Settings {
    /// `entry`'s, its references read relative to `folder` (its settings file's).
    pub fn of(entry: &serde_json::Value, folder: &Path) -> Self {
        let text = |names: [&str; 2]| {
            names.iter().find_map(|name| entry["oauth"][*name].as_str()).map(|value| fill(value, folder)).filter(|text| !text.is_empty())
        };
        Self {
            client_id: text(["clientId", "client_id"]),
            client_secret: text(["clientSecret", "client_secret"]),
            scope: text(["scope", "scope"]),
            redirect: text(["redirectUri", "redirect_uri"]),
        }
    }

    /// Where its page returns: as the settings say, else OpenCode's address for a client set up
    /// there; none (the box's own, at any port) otherwise.
    pub fn redirect(&self) -> Option<String> {
        self.redirect.clone().or_else(|| self.client_id.as_ref().map(|_| SETTINGS_CLIENT_RETURN.to_owned()))
    }
}

/// OpenCode's references in a setting: `{env:NAME}` (empty when unset) and `{file:path}` (relative
/// to `folder`, or `~/`), trimmed.
fn fill(value: &str, folder: &Path) -> String {
    let mut out = String::new();
    let mut rest = value;
    while let Some(at) = rest.find("{env:").into_iter().chain(rest.find("{file:")).min() {
        let Some(length) = rest[at..].find('}') else { break };
        out.push_str(&rest[..at]);
        let reference = &rest[at..at + length + 1];
        if let Some(name) = reference.strip_prefix("{env:") {
            out.push_str(&std::env::var(&name[..name.len() - 1]).unwrap_or_default());
        } else {
            let path = &reference[6..reference.len() - 1];
            let path = match path.strip_prefix("~/") {
                Some(rest) => kuvo_os::platform::Account::current()
                    .and_then(|account| {
                        account.home_folder(
                            kuvo_os::platform::Platform::current(),
                            &std::env::vars_os().collect(),
                        )
                    })
                    .ok()
                    .map(|home| home.join(rest)),
                None => Some(folder.join(path)),
            };
            if let Some(path) = path {
                out.push_str(std::fs::read_to_string(path).unwrap_or_default().trim());
            }
        }
        rest = &rest[at + length + 1..];
    }
    out.push_str(rest);
    out.trim().to_owned()
}

/// The box's MCP sign-ins: one for each home, shared by the tools relay and Your Servers so a
/// refresh happens once.
pub struct McpSignIns {
    home: PathBuf,
    store: Arc<dyn SignInStore>,
    /// One change at a time for each sign-in (a refresh token may be good only once), and when
    /// each last couldn't be refreshed.
    turns: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    failed: Mutex<HashMap<String, Instant>>,
    /// Whether OpenCode's old sign-ins were taken in since this started, once that was tried.
    taken: Mutex<Option<bool>>,
}

impl McpSignIns {
    /// The box's, for `home`.
    pub fn for_home(home: &Path) -> Arc<Self> {
        static HOMES: Mutex<Vec<(PathBuf, Weak<McpSignIns>)>> = Mutex::new(Vec::new());
        let home = std::fs::canonicalize(home).unwrap_or_else(|_| home.to_owned());
        let mut homes = HOMES.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        homes.retain(|(_, kept)| kept.strong_count() > 0);
        if let Some(kept) = homes.iter().find(|(at, _)| *at == home).and_then(|(_, kept)| kept.upgrade()) {
            return kept;
        }
        let made = Self::with_store(&home, Arc::new(FileStore::new(&home)));
        homes.push((home, Arc::downgrade(&made)));
        made
    }

    pub fn with_store(home: &Path, store: Arc<dyn SignInStore>) -> Arc<Self> {
        Arc::new(Self { home: home.to_owned(), store, turns: Mutex::default(), failed: Mutex::default(), taken: Mutex::default() })
    }

    fn turn(&self, integration: &str) -> Arc<tokio::sync::Mutex<()>> {
        self.turns.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).entry(integration.to_owned()).or_default().clone()
    }

    /// COMPAT(2027-03-11): Takes every MCP sign-in in OpenCode's old `database` that's newer than the
    /// box's own (or that it has none for) into the box's store: true where each could be read.
    /// Goes when no supported upgrade comes from a release whose OpenCode signed in for it.
    pub(crate) fn take_from(&self, database: &Path) -> std::io::Result<bool> {
        let mut all = true;
        for (integration, theirs) in opencode::sign_ins(database)? {
            let Some(theirs) = theirs else {
                all = false;
                continue;
            };
            if !self.keeps(&integration, i64::try_from(theirs.signed_at).ok()) {
                self.store.put(&integration, &theirs)?;
            }
        }
        Ok(all)
    }

    /// Whether the box's store has `integration`'s sign-in as it was at `updated` (ms) or later. (One
    /// you ended counts: it's not to come back.)
    pub(crate) fn keeps(&self, integration: &str, updated: Option<i64>) -> bool {
        let updated = updated.and_then(|at| u64::try_from(at).ok()).unwrap_or(0);
        self.store.get(integration).ok().flatten().is_some_and(|ours| ours.signed_at.max(ours.from_open_code.unwrap_or(0)) >= updated)
    }

    /// Whether OpenCode's old sign-ins are in the box's store: taken once, as they're first needed.
    fn taken(&self) -> bool {
        let mut taken = self.taken.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if *taken != Some(true) {
            let now = self.take_from(&opencode::database(&self.home));
            if let (None, Err(error)) = (*taken, &now) {
                eprintln!("Kuvo couldn't take over OpenCode's MCP sign-ins: {error}");
            }
            *taken = Some(now.unwrap_or(false));
        }
        *taken == Some(true)
    }

    /// The sign-in kept for `integration`.
    pub fn grant(&self, integration: &str, server: &str) -> Option<Grant> {
        self.taken();
        match self.store.get(integration) {
            // (An old one may not say whose it is.)
            Ok(Some(kept)) if kept.server.is_empty() => Some(Grant { server: server.to_owned(), ..kept }),
            Ok(kept) => kept,
            Err(error) => {
                eprintln!("Kuvo couldn't read its MCP sign-ins: {error}");
                None
            }
        }
    }

    /// Whether this separate local integration might have its own usable account.
    /// Unknown or unreadable credentials count as present: never retire them
    /// automatically in favor of a new shared app.
    /// (An unreadable one in OpenCode's old database counts while that's there. The box never could
    /// use it.)
    pub fn may_have_sign_in(&self, integration: &str) -> bool {
        !self.taken() || self.store.get(integration).map_or(true, |grant| grant.is_some_and(|g| g.usable() || g.refresh.is_some()))
    }

    /// When you last signed in to `integration` (or it was refreshed), where it's signed in.
    pub fn signed_in_at(&self, integration: &str, server: &str) -> Option<u64> {
        self.grant(integration, server).filter(Grant::usable).map(|grant| grant.signed_at)
    }

    async fn read(self: &Arc<Self>, integration: &str, server: &str) -> Option<Grant> {
        let (this, integration, server) = (self.clone(), integration.to_owned(), server.to_owned());
        tokio::task::spawn_blocking(move || this.grant(&integration, &server)).await.ok().flatten()
    }

    async fn write(&self, integration: &str, grant: Option<Grant>) -> Result<(), String> {
        let (store, integration) = (self.store.clone(), integration.to_owned());
        tokio::task::spawn_blocking(move || match grant {
            Some(grant) => store.put(&integration, &grant),
            None => store.remove(&integration),
        })
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())
    }

    fn backing_off(&self, integration: &str) -> bool {
        self.failed.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).get(integration).is_some_and(|at| at.elapsed() < BACK_OFF)
    }

    /// A token for `integration`'s calls: refreshed first where it runs out within a minute
    /// (`force`: whatever its time, as the server turned it down).
    pub async fn access(self: &Arc<Self>, integration: &str, server: &str, force: bool) -> Access {
        let Some(grant) = self.read(integration, server).await else { return Access::None };
        if !grant.usable() {
            return Access::Refused;
        }
        let still_good = |grant: &Grant| grant.expires.is_none_or(|expires| expires > now_ms());
        let due = |grant: &Grant| force || grant.expires.is_some_and(|expires| expires <= now_ms() + EARLY_MS);
        if !due(&grant) {
            return Access::Token { access: grant.access, expires: grant.expires };
        }
        // (One that can't be refreshed is used until it runs out; one refreshed a moment ago
        // without luck isn't tried again yet.)
        let token = |grant: Grant| Access::Token { access: grant.access, expires: grant.expires };
        if grant.refresh.is_none() && !force && still_good(&grant) {
            return token(grant);
        }
        if self.backing_off(integration) {
            return if !force && still_good(&grant) { token(grant) } else { Access::Unreachable };
        }
        let was = grant.access;
        let turn = self.turn(integration);
        let _turn = turn.lock().await;
        // (Refreshed meanwhile, by whoever had the turn.)
        let Some(grant) = self.read(integration, server).await else { return Access::None };
        if !grant.usable() {
            return Access::Refused;
        }
        if grant.access != was || !due(&grant) {
            return token(grant);
        }
        match self.refresh(integration, grant.clone()).await {
            Ok(fresh) => {
                self.failed.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).remove(integration);
                token(fresh)
            }
            Err(OAuthError::Refused(_)) => {
                let turned_down = Grant { access: String::new(), refresh: None, ..grant };
                if let Err(error) = self.write(integration, Some(turned_down)).await {
                    eprintln!("Kuvo couldn't note that an MCP sign-in was refused: {error}");
                }
                Access::Refused
            }
            Err(_) => {
                self.failed.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).insert(integration.to_owned(), Instant::now());
                if !force && still_good(&grant) { token(grant) } else { Access::Unreachable }
            }
        }
    }

    async fn refresh(&self, integration: &str, grant: Grant) -> Result<Grant, OAuthError> {
        let (Some(refresh), Some(client)) = (grant.refresh.clone(), grant.client.clone()) else {
            return Err(OAuthError::Refused("It can't be refreshed.".into()));
        };
        let asker = Asker::for_server(&grant.server);
        let endpoint = match &grant.token_endpoint {
            Some(endpoint) => endpoint.clone(),
            None => oauth::discover(&asker, &grant.server).await.map(|found| found.metadata.token_endpoint).map_err(|error| match error {
                OAuthError::NotAsked => OAuthError::Unreachable("It answered without a sign-in.".into()),
                other => other,
            })?,
        };
        let tokens = oauth::refresh(&asker, &endpoint, &client, &refresh, grant.resource.as_deref()).await?;
        let fresh = Grant {
            access: tokens.access_token,
            refresh: tokens.refresh_token.or(Some(refresh)),
            expires: expires_at(tokens.expires_in),
            scope: tokens.scope.or(grant.scope.clone()),
            token_endpoint: Some(endpoint),
            signed_at: now_ms(),
            ..grant
        };
        self.write(integration, Some(fresh.clone())).await.map_err(OAuthError::Unreachable)?;
        Ok(fresh)
    }

    /// A sign-in started for the server at `server`, returning to `redirect`: its page.
    pub async fn begin(&self, server: &str, redirect: &str, settings: &Settings) -> Result<Pending, OAuthError> {
        let asker = Asker::for_server(server);
        let discovered = oauth::discover(&asker, server).await?;
        let scope = settings.scope.clone().or(discovered.scope.clone());
        let client = match &settings.client_id {
            Some(id) => Client { id: id.clone(), secret: settings.client_secret.clone() },
            None => oauth::register(&asker, &discovered.metadata, redirect, scope.as_deref()).await?,
        };
        let (state, verifier) = (random(24), random(32));
        let page = oauth::page(&asker, &discovered, &client, redirect, &state, &verifier, scope.as_deref())?;
        Ok(Pending {
            page,
            state,
            redirect: redirect.to_owned(),
            server: server.to_owned(),
            verifier,
            client,
            token_endpoint: discovered.metadata.token_endpoint,
            resource: discovered.resource,
            asker,
        })
    }

    /// The code its page returned exchanged, and the sign-in kept.
    pub async fn finish(&self, integration: &str, pending: &Pending, code: &str) -> Result<(), OAuthError> {
        let tokens = oauth::exchange(&pending.asker, &pending.token_endpoint, &pending.client, code, &pending.verifier, &pending.redirect, pending.resource.as_deref()).await?;
        let grant = Grant {
            server: pending.server.clone(),
            access: tokens.access_token,
            refresh: tokens.refresh_token,
            expires: expires_at(tokens.expires_in),
            scope: tokens.scope,
            client: Some(pending.client.clone()),
            token_endpoint: Some(pending.token_endpoint.clone()),
            resource: pending.resource.clone(),
            signed_at: now_ms(),
            from_open_code: None,
        };
        let turn = self.turn(integration);
        let _turn = turn.lock().await;
        self.write(integration, Some(grant)).await.map_err(OAuthError::Unreachable)?;
        self.failed.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).remove(integration);
        Ok(())
    }

    /// Whether the server takes the sign-in just made (its tools listed with it); None where it
    /// couldn't be asked.
    pub async fn takes(self: &Arc<Self>, integration: &str, server: &str) -> Option<bool> {
        let Access::Token { access, .. } = self.access(integration, server, false).await else { return Some(false) };
        oauth::takes(&Asker::for_server(server), server, &access).await
    }

    /// A server's sign-in forgotten (the server removed, or its sign-in turned down): its tokens
    /// gone, and none taken from OpenCode for it again.
    pub async fn forget(self: &Arc<Self>, integration: &str, server: &str) {
        let turn = self.turn(integration);
        let _turn = turn.lock().await;
        let (this, name) = (self.clone(), integration.to_owned());
        let had = tokio::task::spawn_blocking(move || !this.taken() || this.store.get(&name).ok().flatten().is_some()).await.unwrap_or(true);
        let gone = had.then(|| Grant { server: server.to_owned(), signed_at: now_ms(), ..Grant::default() });
        if let Err(error) = self.write(integration, gone).await {
            eprintln!("Kuvo couldn't forget an MCP sign-in: {error}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_client_set_up_in_the_settings_file_is_read_as_opencode_reads_it() {
        let folder = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(folder.path().join("keys")).unwrap();
        std::fs::write(folder.path().join("keys/secret"), " s3cret\n").unwrap();
        let entry = serde_json::json!({"oauth":{"clientId":"abc","clientSecret":"{file:keys/secret}","scope":"read"}});
        let settings = Settings::of(&entry, folder.path());
        assert_eq!((settings.client_id.as_deref(), settings.client_secret.as_deref(), settings.scope.as_deref()), (Some("abc"), Some("s3cret"), Some("read")));
        assert_eq!(settings.redirect().as_deref(), Some(SETTINGS_CLIENT_RETURN));
        let snake = Settings::of(&serde_json::json!({"oauth":{"client_id":"x","redirect_uri":"http://127.0.0.1:5555/cb"}}), folder.path());
        assert_eq!((snake.client_id.as_deref(), snake.redirect().as_deref()), (Some("x"), Some("http://127.0.0.1:5555/cb")));
        assert_eq!(Settings::of(&serde_json::json!({"oauth":{"clientId":"{env:KUVO_TEST_SURELY_UNSET}"}}), folder.path()).client_id, None);
        assert_eq!(Settings::of(&serde_json::json!({}), folder.path()).redirect(), None);
    }

    #[test]
    fn access_never_shows_its_token() {
        let shown = format!("{:?}", Access::Token { access: "secret-token".into(), expires: Some(1) });
        assert!(!shown.contains("secret"), "{shown}");
    }
}
