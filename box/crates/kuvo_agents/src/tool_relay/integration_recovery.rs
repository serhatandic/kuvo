//! An integration that couldn't list its tools just now is asked again until it does, less often
//! each time. The conversations whose list went without it are then told to read theirs again.

use super::{ComputerServer, Inner, RelayTiming, ToolRelay, integrations::is_current};
use serde_json::Value;
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, Weak},
    time::Duration,
};
use tokio::time::Instant;
use tokio_util::sync::{CancellationToken, DropGuard};

/// The integrations being asked again, by name.
#[derive(Default)]
pub(super) struct Recoveries(HashMap<String, Recovery>);

struct Recovery {
    server: ComputerServer,
    /// The conversations whose list went without it, each with the folder its scope is read for.
    waiting: HashMap<String, PathBuf>,
    /// How long until it's asked again.
    wait: Duration,
    /// When it last answered and they were told. Kept until a list has it: one that fails them
    /// again goes on from `wait`, so the two can't chase each other.
    told: Option<Instant>,
    /// Asking again, until this is dropped.
    asking: Option<DropGuard>,
}

impl Recoveries {
    /// The recovery of `server` as it's set up now.
    fn of(&mut self, server: &ComputerServer) -> Option<&mut Recovery> {
        self.0.get_mut(&server.name).filter(|recovery| recovery.server == *server)
    }

    /// `session` no longer waits for `server`: its list has its tools, or it isn't given it now.
    pub(super) fn settled(&mut self, session: &str, server: &ComputerServer) {
        let Some(recovery) = self.of(server) else { return };
        recovery.waiting.remove(session);
        if recovery.waiting.is_empty() {
            self.0.remove(&server.name);
        }
    }

    /// `session`'s list went without `server`'s tools. Answers the token to ask again under, where
    /// it isn't being asked already.
    fn missed(
        &mut self,
        session: &str,
        directory: PathBuf,
        server: &ComputerServer,
        timing: &RelayTiming,
        stop: &CancellationToken,
    ) -> Option<CancellationToken> {
        if self.of(server).is_none() {
            self.0.insert(server.name.clone(), Recovery {
                server: server.clone(),
                waiting: HashMap::new(),
                wait: timing.list_again,
                told: None,
                asking: None,
            });
        }
        let recovery = self.of(server)?;
        recovery.waiting.insert(session.to_owned(), directory);
        if recovery.asking.is_some() {
            return None;
        }
        if let Some(told) = recovery.told.take() {
            recovery.wait = match told.elapsed() < timing.check_at_most {
                true => (recovery.wait * 2).min(timing.check_at_most),
                false => timing.list_again,
            };
        }
        let asking = stop.child_token();
        recovery.asking = Some(asking.clone().drop_guard());
        Some(asking)
    }

    pub(super) fn forget(&mut self, session: &str) {
        self.0.retain(|_, recovery| {
            let waited = recovery.waiting.remove(session).is_some();
            !(waited && recovery.waiting.is_empty())
        });
    }

    pub(super) fn clear(&mut self) {
        self.0.clear();
    }

    pub(super) fn retain_current(&mut self, current: &Value) {
        self.0.retain(|_, recovery| is_current(&recovery.server, current));
    }
}

impl ToolRelay {
    /// `session`'s list, for `directory`, went without `server`'s tools: it's asked again, and the
    /// conversation told once it answers.
    pub(super) fn list_again(&self, session: &str, directory: PathBuf, server: &ComputerServer) {
        let asking = {
            let mut state = self.state();
            // (Its agent may have gone while the list was read.)
            if !state.keys.contains_key(session) {
                return;
            }
            let timing = state.timing;
            state.integrations.recoveries.missed(session, directory, server, &timing, &self.0.stop)
        };
        let Some(asking) = asking else { return };
        let relay = Arc::downgrade(&self.0);
        let server = server.clone();
        tokio::spawn(async move {
            tokio::select! {
                () = asking.cancelled() => {}
                () = ask_until_listed(relay, &server) => {}
            }
        });
    }

    /// Ask `server` for its tools once more, for the conversations still waiting. Whether to go on.
    async fn ask_again(&self, server: &ComputerServer) -> bool {
        if !self.still_waited_for(server).await {
            return false;
        }
        // (On a connection of its own: a conversation's is free for its calls meanwhile.)
        let listed = self.list_tools(&mut None, server).await.is_some();
        if !listed {
            let mut state = self.state();
            let at_most = state.timing.check_at_most;
            let Some(recovery) = state.integrations.recoveries.of(server) else { return false };
            recovery.wait = (recovery.wait * 2).min(at_most);
            return true;
        }
        // It may have been disconnected, or taken from a conversation, while it answered.
        if !self.still_waited_for(server).await {
            return false;
        }
        let told = {
            let mut state = self.state();
            let Some(recovery) = state.integrations.recoveries.of(server) else { return false };
            recovery.told = Some(Instant::now());
            recovery.asking = None;
            std::mem::take(&mut recovery.waiting)
        };
        self.0.tools_changed.send_modify(|changes| changes.tell(told.into_keys()));
        false
    }

    /// Whether a conversation still waits for `server`: those that have gone, or are no longer
    /// given it, are dropped.
    async fn still_waited_for(&self, server: &ComputerServer) -> bool {
        let waiting = match self.state().integrations.recoveries.of(server) {
            Some(recovery) => recovery.waiting.clone(),
            None => return false,
        };
        for (session, directory) in waiting {
            let given = self.0.host.integrations(&directory).await.servers.contains(server);
            let mut state = self.state();
            if !given || !state.keys.contains_key(&session) {
                state.integrations.recoveries.settled(&session, server);
            }
        }
        self.state().integrations.recoveries.of(server).is_some()
    }
}

async fn ask_until_listed(relay: Weak<Inner>, server: &ComputerServer) {
    loop {
        let wait = {
            let Some(inner) = relay.upgrade() else { return };
            let wait = ToolRelay(inner).state().integrations.recoveries.of(server).map(|recovery| recovery.wait);
            wait
        };
        let Some(wait) = wait else { return };
        tokio::time::sleep(wait).await;
        let Some(inner) = relay.upgrade() else { return };
        if !ToolRelay(inner).ask_again(server).await {
            return;
        }
    }
}
