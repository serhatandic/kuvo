//! OpenCode's one server, the OpenCode agent's: where the box reads OpenCode's models and signs in
//! to its providers. Where it's set, every lease is a use of it (never a process of the engine's
//! own): one OpenCode per computer.

use std::{any::Any, io, sync::Arc};

use futures_util::future::BoxFuture;
use tokio::sync::mpsc;

use crate::{Engine, launch::Record, lifetime::Lease};

/// A use of the server: where it listens, held until dropped.
pub struct ServerUse {
    pub pid: u32,
    pub port: u16,
    pub password: String,
    pub held: Box<dyn Any + Send + Sync>,
}

pub trait OpenCodeServer: Send + Sync {
    /// Used while it runs, never started for it.
    fn running(&self) -> BoxFuture<'_, Option<ServerUse>>;
    /// Used, started first where it isn't running (a sign-in, or a list nothing is kept of).
    fn start(&self) -> BoxFuture<'_, io::Result<ServerUse>>;
    /// Its events (`type`, `data`), for as long as the box runs.
    fn events(&self) -> mpsc::UnboundedReceiver<(String, serde_json::Value)>;
}

impl Engine {
    pub fn with_opencode_server(mut self, server: Arc<dyn OpenCodeServer>) -> Self {
        // (What it says of its sign-ins and models, its lists read again for.)
        let mut events = server.events();
        let catalogs = self.catalogs.clone();
        tokio::spawn(async move {
            while let Some((kind, data)) = events.recv().await {
                catalogs.event(&kind, &data);
            }
        });
        self.opencode_server = Some(server);
        self
    }

    /// A lease of the agent's server, where it's the one.
    pub(crate) async fn server_lease(&self, start: bool) -> Option<Option<Lease>> {
        let server = self.opencode_server.as_ref()?;
        let used = match start {
            true => server
                .start()
                .await
                // (Not set up here: nothing to say.)
                .inspect_err(|error| {
                    if error.kind() != io::ErrorKind::NotFound {
                        eprintln!("Starting OpenCode: {error}")
                    }
                })
                .ok(),
            false => server.running().await,
        };
        Some(used.map(|used| {
            Lease::held(
                Record::of_server(used.pid, used.port, used.password, &self.version),
                used.held,
            )
        }))
    }
}
