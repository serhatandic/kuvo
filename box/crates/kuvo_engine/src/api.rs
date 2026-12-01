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

/// OpenCode's one server, started where it isn't running.
pub(crate) async fn start(engine: &Engine) -> Result<Lease, Refusal> {
    engine
        .opencode(Demand::Start)
        .await
        .ok_or_else(|| Refusal::new(StatusCode::SERVICE_UNAVAILABLE, "The engine isn't running."))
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
    /// sign-ins and skills. `start` starts it first, for a change you asked for.
    pub async fn call_opencode(
        &self,
        method: Method,
        path: &str,
        body: Option<&Value>,
        directory: Option<&str>,
        start: bool,
    ) -> Result<Value, String> {
        let demand = if start { Demand::Start } else { Demand::Existing };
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
        self.opencode(Demand::Existing).await.is_some()
    }

    /// OpenCode's accounts as its server says while it runs, otherwise as kept from its last run:
    /// never started for them.
    pub async fn opencode_accounts_known(&self) -> Vec<Value> {
        if let Some(accounts) = self.live_opencode_accounts().await {
            return accounts;
        }
        let home = self.home.clone();
        tokio::task::spawn_blocking(move || crate::models::kept::read(&home).map(|(_, raw)| raw.accounts))
            .await
            .ok()
            .flatten()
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

    /// OpenCode's accounts, each with its ways in and its sign-ins: read live while its server runs,
    /// else as last kept; started for them only where it never ran here and none are kept (as the
    /// picker's list is).
    pub async fn opencode_accounts(&self) -> Result<Vec<Value>, Refusal> {
        let listed = |mut answer: Value| match answer["data"].take() {
            Value::Array(accounts) => Ok(accounts),
            _ => Err(Refusal::new(StatusCode::BAD_GATEWAY, "The accounts couldn’t be read. Try again.")),
        };
        if let Some(lease) = self.opencode(Demand::Passive).await
            && let Ok(answer) = self.call_raw(&lease, Method::GET, "api/integration", None, WAIT).await
        {
            return listed(answer);
        }
        let home = self.home.clone();
        let (kept, ran) = tokio::task::spawn_blocking(move || {
            let kept = crate::models::kept::read(&home).map(|(_, raw)| raw.accounts);
            (kept, crate::models::kept::known(&home))
        })
        .await
        .map_err(|_| Refusal::new(StatusCode::INTERNAL_SERVER_ERROR, "The accounts couldn’t be read. Try again."))?;
        match (kept, ran) {
            (Some(accounts), _) => Ok(accounts),
            // (Never ran here: started for its list.)
            (None, false) if self.opencode_installed() => listed(self.call_started(Method::GET, "api/integration", None, WAIT).await?),
            (None, false) => Ok(Vec::new()),
            (None, true) => Ok(Vec::new()),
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
        let lease = self.opencode(Demand::Start).await.ok_or_else(|| {
            Refusal::new(StatusCode::SERVICE_UNAVAILABLE, "OpenCode didn't start: try again.")
        })?;
        self.call_raw(&lease, method, path, body, wait)
            .await
            .map_err(|error| match error {
                Error::Status(status, message) => Refusal::new(status, message),
                other => Refusal::new(StatusCode::BAD_GATEWAY, other.to_string()),
            })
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

