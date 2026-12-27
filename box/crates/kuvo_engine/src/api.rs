//! Requests made by the resident to its own engine.

use std::{error::Error as _, fmt, io, time::Duration};

use http::{HeaderMap, Method, StatusCode};
use kuvo_server::Refusal;
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::{
    Engine,
    lifetime::{Demand, Lease},
};

pub(crate) const WAIT: Duration = Duration::from_secs(10);

pub(crate) fn segment(id: &str) -> String {
    const COMPONENT: &AsciiSet = &NON_ALPHANUMERIC
        .remove(b'-')
        .remove(b'_')
        .remove(b'.')
        .remove(b'!')
        .remove(b'~')
        .remove(b'*')
        .remove(b'\'')
        .remove(b'(')
        .remove(b')');
    utf8_percent_encode(id, COMPONENT).to_string()
}

pub(crate) fn folder_header(folder: &str) -> HeaderMap {
    let mut headers = HeaderMap::new();
    if !folder.is_empty() {
        headers.insert(
            "x-opencode-directory",
            segment(folder).parse().expect("encoded folder"),
        );
    }
    headers
}

pub(crate) fn active_ids(data: &Value) -> Option<Vec<&str>> {
    match data {
        Value::Array(ids) => Some(ids.iter().filter_map(Value::as_str).collect()),
        Value::Object(ids) => Some(ids.keys().map(String::as_str).collect()),
        _ => None,
    }
}

#[derive(Debug)]
pub(crate) enum Error {
    Transport(reqwest::Error),
    Status(StatusCode, String),
    Invalid(serde_json::Error),
}

impl Error {
    pub(crate) fn missing(&self) -> bool {
        matches!(self, Self::Status(StatusCode::NOT_FOUND, _))
    }

    pub(crate) fn connection_refused(&self) -> bool {
        let Self::Transport(error) = self else {
            return false;
        };
        let mut source = error.source();
        while let Some(cause) = source {
            if cause
                .downcast_ref::<io::Error>()
                .is_some_and(|io| io.kind() == io::ErrorKind::ConnectionRefused)
            {
                return true;
            }
            source = cause.source();
        }
        false
    }
}

impl fmt::Display for Error {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Transport(error) => write!(out, "Could not reach the engine: {error}"),
            Self::Status(_, message) => out.write_str(message),
            Self::Invalid(error) => write!(out, "Could not read the engine's answer: {error}"),
        }
    }
}
impl std::error::Error for Error {}

/// How often a pending sign-in is asked after while it's held, and for how long at most.
const SIGN_IN_CHECK: Duration = Duration::from_secs(2);
const SIGN_IN_LASTS: Duration = Duration::from_secs(30 * 60);

fn startup_timeout() -> Refusal {
    Refusal::new(StatusCode::GATEWAY_TIMEOUT, "OpenCode didn't answer in time. Try again.")
}

fn refusal(error: Error) -> Refusal {
    match error {
        Error::Status(status, message) => Refusal::new(status, message),
        Error::Transport(error) if error.is_timeout() => startup_timeout(),
        other => Refusal::new(StatusCode::BAD_GATEWAY, other.to_string()),
    }
}

impl Engine {
    /// The engine's JSON answer while it runs, never started for it: what
    /// another part of the box reads of its settings.
    pub async fn call_running(
        &self,
        method: Method,
        path: &str,
        body: Option<&Value>,
        wait: Duration,
    ) -> Result<Value, String> {
        let lease = self
            .opencode(Demand::Existing)
            .await
            .ok_or_else(|| "OpenCode isn't running.".to_owned())?;
        self.call_raw(&lease, method, path, body, wait)
            .await
            .map_err(|error| error.to_string())
    }

    /// OpenCode's answer while it runs, never started for it, for the folder `directory` names
    /// (its own where none): what another part of the box asks of its server, its MCP servers,
    /// sign-ins and skills. Only an explicit provider sign-in may start it; a change holds
    /// it until the request returns.
    pub async fn call_opencode(
        &self,
        method: Method,
        path: &str,
        body: Option<&Value>,
        directory: Option<&str>,
        start_sign_in: bool,
    ) -> Result<Value, String> {
        let demand = if start_sign_in {
            Demand::Start
        } else if method == Method::GET {
            Demand::Passive
        } else {
            Demand::Existing
        };
        let lease = self
            .opencode(demand)
            .await
            .ok_or_else(|| "OpenCode isn't running.".to_owned())?;
        let headers = directory.map(folder_header).unwrap_or_default();
        self.call_with_headers(&lease, method, path, body, WAIT, headers)
            .await
            .map_err(|error| error.to_string())
    }

    /// Whether OpenCode's server is running now (it's never started to say).
    pub async fn opencode_running(&self) -> bool {
        self.opencode(Demand::Passive).await.is_some()
    }

    /// OpenCode's accounts as its server says while it runs, otherwise as kept from its last run:
    /// never started for them.
    pub async fn opencode_accounts_known(&self) -> Vec<Value> {
        if let Some(accounts) = self.live_opencode_accounts().await {
            return accounts;
        }
        self.catalogs
            .kept(self)
            .await
            .map(|raw| raw.accounts)
            .unwrap_or_default()
    }

    /// As `opencode_accounts_known`, for your other computers: none where that isn't known, so they
    /// never take a list nobody could read for one with nothing in it.
    pub async fn opencode_accounts_sure(&self) -> Option<Vec<Value>> {
        // (One that lists nothing at all hasn't answered yet: every OpenCode has integrations.)
        let known = self.opencode_accounts_known().await;
        if !known.is_empty() || !self.opencode_installed() {
            return Some(known);
        }
        let home = self.home.clone();
        let saved = tokio::task::spawn_blocking(move || crate::models::kept::active_credential_ids(&home)).await.ok().flatten();
        saved.is_some_and(|saved| saved.is_empty()).then(Vec::new)
    }

    /// Accounts as listed now, without starting a stopped engine or using a saved copy.
    pub async fn live_opencode_accounts(&self) -> Option<Vec<Value>> {
        let lease = self.opencode(Demand::Passive).await?;
        let mut answer = self.call_raw(&lease, Method::GET, "api/integration", None, WAIT).await.ok()?;
        match answer["data"].take() {
            Value::Array(accounts) => Some(accounts),
            _ => None,
        }
    }

    /// Provider discovery for Accounts: ask OpenCode itself, starting its server if needed.
    /// The kept model list is not a provider catalogue: it can have only the model providers
    /// used here, with no sign-in methods or connections. Even a formerly complete copy can
    /// be stale. Never use it for an Accounts page.
    /// OpenCode is optional: where it isn't installed there are no providers, and it isn't
    /// started for them.
    pub async fn opencode_accounts(&self) -> Result<Vec<Value>, Refusal> {
        if !self.opencode_installed() {
            return Ok(Vec::new());
        }
        // Accounts shares this background read and stops waiting for it after
        // one second. Allow for release handover (15 s) and server readiness
        // (30 s) before starting the normal HTTP deadline. Keep the same
        // lease while provider plugins finish loading.
        let lease = tokio::time::timeout(Duration::from_secs(45), self.start_for_accounts())
            .await.map_err(|_| startup_timeout())??;
        let mut until = None;
        loop {
            let mut answer = self.call_raw(&lease, Method::GET, "api/integration", None, WAIT)
                .await.map_err(refusal)?;
            match answer["data"].take() {
                Value::Array(accounts) if !accounts.is_empty() => return Ok(accounts),
                Value::Array(_) => {
                    let until = *until.get_or_insert_with(|| tokio::time::Instant::now() + Duration::from_secs(3));
                    if tokio::time::Instant::now() >= until { break; }
                    tokio::time::sleep(Duration::from_millis(200)).await;
                }
                _ => break,
            }
        }
        Err(Refusal::new(StatusCode::BAD_GATEWAY, "The accounts couldn’t be read. Try again."))
    }

    /// Let a slow startup finish even if this caller stops waiting. Another
    /// request can then use the same server instead of cancelling each start.
    async fn start_for_accounts(&self) -> Result<Lease, Refusal> {
        let engine = self.clone();
        let start = tokio::spawn(async move { engine.opencode(Demand::Start).await });
        start.await.ok().flatten().ok_or_else(|| {
            Refusal::new(StatusCode::SERVICE_UNAVAILABLE, "OpenCode couldn’t start. Check OpenCode in Settings › Updates and finish any update before signing in.")
        })
    }

    /// COMPAT(2027-03-11): Bring a legacy auth.json key into the computer's own OpenCode. This explicit
    /// action may start its server, but never installs OpenCode. Hold one lease and
    /// serialize the check and write with other provider credential operations.
    /// Goes when all supported peers, clients and rollback releases use the replacement.
    pub async fn import_found_key(&self, provider: &str, key: &Value) -> Result<(), Refusal> {
        if !self.opencode_installed() {
            return Err(Refusal::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "OpenCode isn’t installed on this computer. Install it first.",
            ));
        }
        // Answer before an older client's ten-second request deadline. A slow
        // compatibility check or startup can finish in the background for a retry.
        let wait = Duration::from_secs(8);
        tokio::time::timeout(wait, async {
            let _mutation = self.turn("provider-credentials").await;
            let lease = self.start_for_accounts().await?;
            let unread = || Refusal::new(
                StatusCode::BAD_GATEWAY,
                "OpenCode’s sign-ins couldn’t be read. Try again.",
            );
            let credentials = self.call_raw(&lease, Method::GET, "api/credential", None, wait)
                .await.map_err(|_| unread())?;
            let credentials = credentials["data"].as_array().ok_or_else(unread)?;
            // A second tap (or a key already active in Terminal) needs no write.
            if credentials.iter().any(|row| row["integrationID"] == provider && row["active"] == true) {
                return Ok(());
            }
            // OpenCode activates its first credential even with activate=false.
            // Never replace a credential the terminal activated concurrently.
            let body = serde_json::json!({
                "integrationID": provider, "label": "API key", "value": key, "activate": false,
            });
            self.call_raw(&lease, Method::POST, "api/credential", Some(&body), wait)
                .await.map_err(|_| {
                    Refusal::new(StatusCode::BAD_GATEWAY, "OpenCode didn’t take the key. Try again.")
                })?;
            Ok(())
        }).await.map_err(|_| Refusal::new(
            StatusCode::GATEWAY_TIMEOUT,
            "OpenCode didn’t answer in time. Try again in a moment.",
        ))?
    }

    /// The engine's JSON answer, started for it where it isn't running: a sign-in to one of its
    /// providers. A refusal keeps its status and words. Nothing is sent once `stop` says so.
    pub async fn call_started(
        &self,
        method: Method,
        path: &str,
        body: Option<&Value>,
        wait: Duration,
        stop: &tokio_util::sync::CancellationToken,
    ) -> Result<Value, Refusal> {
        let stopped = || Refusal::new(StatusCode::CONFLICT, "This was given up.");
        tokio::time::timeout(wait, async {
            let _mutation = if method != Method::GET && path.starts_with("api/integration/") {
                Some(self.turn("provider-credentials").await)
            } else {
                None
            };
            let lease = stop.run_until_cancelled(self.start_for_accounts()).await.ok_or_else(stopped)??;
            let key = method == Method::POST && path.starts_with("api/integration/") && path.ends_with("/connect/key");
            let mut until = None;
            loop {
                if stop.is_cancelled() { return Err(stopped()); }
                let answer = self.call_raw(&lease, method.clone(), path, body, wait).await;
                // The sign-in sheet may have been open long enough for OpenCode to stop.
                // Retry only a definite not-found, never an ambiguous credential write.
                if key && matches!(&answer, Err(error) if error.missing()) {
                    let until = *until.get_or_insert_with(|| tokio::time::Instant::now() + Duration::from_secs(3));
                    if tokio::time::Instant::now() < until {
                        tokio::time::sleep(Duration::from_millis(200)).await;
                        continue;
                    }
                }
                return answer.map_err(refusal);
            }
        }).await.map_err(|_| startup_timeout())?
    }

    /// Keeps OpenCode up while a sign-in it started (`path`, its status) is pending, as the sign-in
    /// lives only in its server, which stops once nothing uses it: until it completes, fails,
    /// expires or is cancelled, whether or not a client still follows it. Whether it completed.
    pub async fn hold_sign_in(&self, path: &str) -> bool {
        // (OpenCode's own sign-ins expire well before this.)
        let until = tokio::time::Instant::now() + SIGN_IN_LASTS;
        let Some(lease) = self.opencode(Demand::Existing).await else { return false };
        while tokio::time::Instant::now() < until {
            match self.call_raw(&lease, Method::GET, path, None, Duration::from_secs(10)).await {
                Ok(said) if said["data"]["status"] == "pending" => {}
                Ok(said) => return said["data"]["status"] == "complete",
                // Cancelled, or gone with its server.
                Err(error) if error.missing() || error.connection_refused() => return false,
                // (Not heard this once: it may still be pending.)
                Err(_) => {}
            }
            tokio::time::sleep(SIGN_IN_CHECK).await;
        }
        false
    }

    /// A page may observe an engine without starting it or renewing its idle lifetime.
    pub async fn call_passive(
        &self,
        method: Method,
        path: &str,
        wait: Duration,
    ) -> Result<Value, String> {
        let lease = self
            .opencode(Demand::Passive)
            .await
            .ok_or_else(|| "OpenCode isn't running.".to_owned())?;
        self.call_raw(&lease, method, path, None, wait)
            .await
            .map_err(|error| error.to_string())
    }

    pub(crate) async fn call<T: DeserializeOwned>(
        &self,
        lease: &Lease,
        method: Method,
        path: &str,
        body: Option<&Value>,
    ) -> Result<T, Error> {
        let mut value = self.call_raw(lease, method, path, body, WAIT).await?;
        if let Some(data) = value.get_mut("data").filter(|data| !data.is_null()) {
            value = data.take();
        }
        serde_json::from_value(value).map_err(Error::Invalid)
    }

    /// Some engine routes put cursor metadata next to `data`.
    pub(crate) async fn call_raw(
        &self,
        lease: &Lease,
        method: Method,
        path: &str,
        body: Option<&Value>,
        wait: Duration,
    ) -> Result<Value, Error> {
        self.call_with_headers(lease, method, path, body, wait, HeaderMap::new())
            .await
    }

    pub(crate) async fn call_with_headers(
        &self,
        lease: &Lease,
        method: Method,
        path: &str,
        body: Option<&Value>,
        wait: Duration,
        headers: HeaderMap,
    ) -> Result<Value, Error> {
        let way = lease.way(&method, path, &headers, body).await
            .ok_or_else(|| Error::Status(http::StatusCode::CONFLICT, crate::opening::REFUSED.to_owned()))?;
        let mut request = lease.request(method, &way.path)
            .headers(way.headers)
            .timeout(wait);
        if let Some(body) = body {
            request = request.json(body);
        }
        let response = request.send().await.map_err(Error::Transport)?;
        let status = response.status();
        let bytes = response.bytes().await.map_err(Error::Transport)?;
        let value: Value = if bytes.is_empty() {
            Value::Null
        } else if status.is_success() {
            serde_json::from_slice(&bytes).map_err(Error::Invalid)?
        } else {
            serde_json::from_slice(&bytes).unwrap_or(Value::Null)
        };
        if !status.is_success() {
            let message = value["message"]
                .as_str()
                .filter(|message| !message.is_empty())
                .map_or_else(
                    || format!("It answered {}.", status.as_u16()),
                    str::to_owned,
                );
            return Err(Error::Status(status, message));
        }
        Ok(value)
    }
}

#[cfg(test)]
mod found_key_tests {
    use super::*;
    use crate::{OpenCodeServer, ServerUse};
    use futures_util::future::BoxFuture;
    use std::sync::Arc;
    use tokio::sync::{Notify, mpsc};

    /// The computer has an executable, but its first server launch is still
    /// preparing it. The engine must answer before the client's deadline.
    #[derive(Default)]
    struct Starting {
        entered: Notify,
        release: Notify,
        finished: Notify,
    }

    impl OpenCodeServer for Starting {
        fn installed(&self) -> bool { true }

        fn running(&self) -> BoxFuture<'_, Option<ServerUse>> {
            Box::pin(async { None })
        }

        fn observe(&self) -> BoxFuture<'_, Option<ServerUse>> {
            self.running()
        }

        fn start(&self) -> BoxFuture<'_, io::Result<ServerUse>> {
            Box::pin(async {
                self.entered.notify_one();
                self.release.notified().await;
                self.finished.notify_one();
                Err(io::Error::new(io::ErrorKind::NotFound, "fixture"))
            })
        }

        fn events(&self) -> mpsc::UnboundedReceiver<(String, Value)> {
            mpsc::unbounded_channel().1
        }
    }

    #[tokio::test(start_paused = true)]
    async fn accounts_wait_for_the_cold_start_before_reporting_a_failure() {
        let home = tempfile::tempdir().unwrap();
        let server = Arc::new(Starting::default());
        let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap()
            .with_opencode_server(server.clone());
        let mut read = tokio::spawn(async move { engine.opencode_accounts().await });
        server.entered.notified().await;
        // The server is still within its 30-second readiness window. Accounts
        // should still be reading, even past the normal request deadline.
        assert!(tokio::time::timeout(Duration::from_secs(12), &mut read).await.is_err());
        server.release.notify_one();
        assert_eq!(read.await.unwrap().unwrap_err().status(), StatusCode::SERVICE_UNAVAILABLE);
    }

    #[tokio::test(start_paused = true)]
    async fn a_found_key_waiting_for_startup_gets_a_reply_before_the_client_times_out() {
        let home = tempfile::tempdir().unwrap();
        let server = Arc::new(Starting::default());
        let env = ["HOME", "USERPROFILE"].into_iter()
            .map(|key| (key.into(), home.path().as_os_str().to_owned())).collect();
        let engine = Engine::new(home.path().to_owned(), env).unwrap()
            .with_opencode_server(server.clone());
        let result = tokio::spawn(async move {
            engine.import_found_key("fixture", &serde_json::json!({"type":"key", "key":"fixture"})).await
        });
        tokio::time::timeout(Duration::from_secs(1), server.entered.notified()).await.unwrap();
        let refusal = tokio::time::timeout(Duration::from_secs(9), result).await
            .expect("The older client would have timed out")
            .unwrap().unwrap_err();
        assert_eq!(refusal.status(), StatusCode::GATEWAY_TIMEOUT);
        // A slow startup is not cancelled halfway through; a retry can use it.
        server.release.notify_one();
        tokio::time::timeout(Duration::from_secs(1), server.finished.notified()).await
            .expect("Startup was cancelled");
    }
}
