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
            .ok_or_else(|| "The engine isn't running.".to_owned())?;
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
        self.discover_own_provider_keys(false).await;
        let mut answer = self.call_started(Method::GET, "api/integration", None, WAIT).await?;
        // In newer OpenCode the listener can be ready before its provider plugins.
        // An empty integration list isn't a useful answer from an installed engine.
        if answer["data"].as_array().is_some_and(Vec::is_empty) {
            let until = tokio::time::Instant::now() + Duration::from_secs(3);
            while answer["data"].as_array().is_some_and(Vec::is_empty) && tokio::time::Instant::now() < until {
                tokio::time::sleep(Duration::from_millis(200)).await;
                answer = self.call_started(Method::GET, "api/integration", None, WAIT).await?;
            }
        }
        match answer["data"].take() {
            Value::Array(accounts) => Ok(accounts),
            _ => Err(Refusal::new(StatusCode::BAD_GATEWAY, "The accounts couldn’t be read. Try again.")),
        }
    }

    /// The engine's JSON answer, started for it where it isn't running: a sign-in to one of its
    /// providers. A refusal keeps its status and words.
    pub async fn call_started(
        &self,
        method: Method,
        path: &str,
        body: Option<&Value>,
        wait: Duration,
    ) -> Result<Value, Refusal> {
        tokio::time::timeout(wait, async {
            let _mutation = if method != Method::GET && path.starts_with("api/integration/") {
                Some(self.turn("provider-credentials").await)
            } else {
                None
            };
            // Let a slow startup finish even if this request reaches its deadline.
            // Retrying can then use the same server instead of cancelling each cold start.
            let engine = self.clone();
            let start = tokio::spawn(async move { engine.opencode(Demand::Start).await });
            let lease = start.await.ok().flatten().ok_or_else(|| {
                Refusal::new(StatusCode::SERVICE_UNAVAILABLE, "OpenCode didn't start: try again.")
            })?;
            let key = method == Method::POST && path.starts_with("api/integration/") && path.ends_with("/connect/key");
            let mut until = None;
            loop {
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
                return answer.map_err(|error| match error {
                    Error::Status(status, message) => Refusal::new(status, message),
                    other => Refusal::new(StatusCode::BAD_GATEWAY, other.to_string()),
                });
            }
        }).await.map_err(|_| Refusal::new(StatusCode::GATEWAY_TIMEOUT, "OpenCode didn't answer in time. Try again."))?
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
            .ok_or_else(|| "The engine isn't running.".to_owned())?;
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
        let mut request = lease.request(method, path)
            .headers(headers)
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

