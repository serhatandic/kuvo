//! OpenCode's one server, the OpenCode agent's: where the box reads OpenCode's models and signs in
//! to its providers. Where it's set, every lease is a use of it (never a process of the engine's
//! own): one OpenCode per computer.

use std::{any::Any, io, sync::Arc, time::Duration};

use futures_util::future::BoxFuture;
use http::{HeaderMap, Method};
use serde::de::DeserializeOwned;
use tokio::sync::mpsc;

use crate::{Engine, State, lifetime::Demand};

/// Requests to its routes, made as it makes every one (its address and password).
pub type Requests = Arc<dyn Fn(Method, &str) -> reqwest::RequestBuilder + Send + Sync>;

/// Whether a folder may be opened on it, for a conversation or for none: not a project whose own
/// things wait for the person's yes (`kuvo_agents::project_starts`), which it would start.
pub type Opens = Arc<dyn Fn(String, Option<String>) -> BoxFuture<'static, bool> + Send + Sync>;

/// A use of the server: which run of it, its requests, held until dropped.
pub struct ServerUse {
    pub pid: u32,
    pub port: u16,
    pub version: String,
    pub requests: Requests,
    pub opens: Opens,
    pub held: Box<dyn Any + Send + Sync>,
}

/// Which run of the server a use is of: what's kept per run (its catalog) goes with it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Run {
    pub pid: u32,
    pub port: u16,
}

/// The engine's use of the server, let go when dropped.
pub(crate) struct Lease {
    pub(crate) run: Run,
    requests: Requests,
    opens: Opens,
    _held: Box<dyn Any + Send + Sync>,
}

impl Lease {
    pub(crate) fn request(&self, method: Method, path: &str) -> reqwest::RequestBuilder {
        (self.requests)(method, path)
    }

    /// Whether the folder `headers` name may be opened on it (or they name none).
    pub(crate) async fn opens(&self, headers: &HeaderMap) -> bool {
        let folder = headers.get(crate::proxy::DIRECTORY).and_then(|value| value.to_str().ok()).unwrap_or_default();
        folder.is_empty() || self.opens_folder(percent_encoding::percent_decode_str(folder).decode_utf8_lossy().into_owned(), None).await
    }

    pub(crate) async fn opens_folder(&self, folder: String, session: Option<String>) -> bool {
        (self.opens)(folder, session).await
    }

    /// The same without a folder that mustn't be opened: OpenCode's own answers for it.
    pub(crate) async fn placed(&self, mut headers: HeaderMap) -> HeaderMap {
        if !self.opens(&headers).await {
            headers.remove(crate::proxy::DIRECTORY);
        }
        headers
    }

    /// One of its routes' answers, its `data`, for the folder `headers` name.
    pub(crate) async fn get_data<T: DeserializeOwned>(
        &self,
        path: &str,
        headers: &HeaderMap,
        timeout: Duration,
    ) -> Result<T, reqwest::Error> {
        #[derive(serde::Deserialize)]
        struct Envelope<T> {
            data: T,
        }
        let mut request = self.request(Method::GET, path).timeout(timeout);
        if let Some(directory) = self.placed(headers.clone()).await.get(crate::proxy::DIRECTORY) {
            request = request.header(crate::proxy::DIRECTORY, directory);
        }
        let answer: Envelope<T> = request.send().await?.error_for_status()?.json().await?;
        Ok(answer.data)
    }
}

pub trait OpenCodeServer: Send + Sync {
    /// The computer has the agent installed (without starting it).
    fn installed(&self) -> bool { false }
    /// Only the native server has a v1 credential file.
    fn legacy_auth(&self) -> io::Result<Option<std::path::PathBuf>> { Ok(None) }
    /// Used while it runs, never started for it.
    fn running(&self) -> BoxFuture<'_, Option<ServerUse>>;
    /// Observed without holding it open or renewing its idle deadline.
    fn observe(&self) -> BoxFuture<'_, Option<ServerUse>>;
    /// Used, started first where it isn't running (a sign-in, or a list nothing is kept of).
    fn start(&self) -> BoxFuture<'_, io::Result<ServerUse>>;
    /// Its events (`type`, `data`), for as long as the box runs; [`SERVER_EXITED`] as it ends.
    fn events(&self) -> mpsc::UnboundedReceiver<(String, serde_json::Value)>;
}

/// The event the server's end is told as.
pub const SERVER_EXITED: &str = "kuvo.server.exited";

impl Engine {
    pub fn with_opencode_server(mut self, server: Arc<dyn OpenCodeServer>) -> Self {
        let mut events = server.events();
        self.opencode_server = Some(server);
        // (What it says of its sign-ins and models, its lists read again for; and its work ending,
        // which a Refresh Models waits for.)
        let engine = self.clone();
        let sign_ins = crate::ended_sign_ins::watch(self.clone());
        let (refresh, _refreshing) = crate::model_refresh::watch(self.clone());
        let state = self.state.clone();
        tokio::spawn(async move {
            while let Some((kind, data)) = events.recv().await {
                // (Running as it's heard from, until it ends; a stop you asked for stays.)
                let running = kind != SERVER_EXITED;
                state.send_if_modified(|now| match (running, &*now) {
                    (_, State::Stopped) => false,
                    (true, State::Running { .. }) if kind != "kuvo.server.started" => false,
                    (true, _) => {
                        *now = State::Running {
                            version: data["version"].as_str().map(str::to_owned),
                            started: None,
                        };
                        true
                    }
                    (false, State::Running { .. }) => {
                        *now = State::Idle;
                        true
                    }
                    (false, _) => false,
                });
                engine.catalogs.event(&engine, &kind, &data);
                sign_ins.hear(&kind, &data);
                // A replacement server can leave a deferred refresh from the
                // previous one. Check its identity as soon as this server is
                // heard, not only after an unrelated turn finishes.
                if kind == "server.connected" || crate::model_refresh::work_ended(&kind) {
                    let _ = refresh.try_send(());
                }
            }
        });
        self
    }

    /// What OpenCode's server says from now on (`type`, `data`), where it's the one: none where
    /// it isn't.
    pub fn opencode_events(&self) -> Option<mpsc::UnboundedReceiver<(String, serde_json::Value)>> {
        self.opencode_server.as_ref().map(|server| server.events())
    }

    /// A lease of the agent's server, where it's the one.
    pub(crate) async fn server_lease(&self, demand: Demand) -> Option<Option<Lease>> {
        let server = self.opencode_server.as_ref()?;
        let used = match demand {
            Demand::Start => server
                .start()
                .await
                // (Not set up here: nothing to say.)
                .inspect_err(|error| {
                    if error.kind() != io::ErrorKind::NotFound {
                        eprintln!("Starting OpenCode: {error}")
                    }
                })
                .ok(),
            Demand::Existing => server.running().await,
            Demand::Passive => server.observe().await,
        };
        if demand != Demand::Passive && let Some(used) = &used {
            self.state.send_if_modified(|now| {
                if matches!(now, State::Stopped) { return false; }
                let next = State::Running { version: Some(used.version.clone()), started: None };
                if *now == next { return false; }
                *now = next;
                true
            });
        }
        Some(used.map(|used| Lease {
            run: Run {
                pid: used.pid,
                port: used.port,
            },
            requests: used.requests,
            opens: used.opens,
            _held: used.held,
        }))
    }
}
