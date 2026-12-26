//! COMPAT(2027-03-26): The local port agents of releases up to beta 104 were told of. It's open only
//! while one of them still runs, answers only the keys they were given, and is never told to anyone
//! again: everyone else comes by the socket (`door`). Goes when no supported predecessor's agent can
//! remain running.

use super::{Inner, ToolRelay, serve};
use std::{collections::{BTreeMap, HashMap}, io, sync::Weak, time::Duration};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

/// How often a port that's taken is tried, and how long between: one just let go of is free in a moment.
const TRIES: usize = 5;
const AGAIN: Duration = Duration::from_millis(100);

pub(super) struct OldPort {
    pub number: u16,
    /// When it was told of the last time.
    pub until: u64,
    /// Each key, and its conversation.
    pub keys: HashMap<String, String>,
    stop: CancellationToken,
}

impl Drop for OldPort {
    fn drop(&mut self) { self.stop.cancel(); }
}

impl OldPort {
    /// Has it where it was; `answer` answers there. Whoever else has it may have heard its keys while
    /// Kuvo was away, so they're worth nothing from then on: those agents have their tools again
    /// once they start again.
    pub(super) async fn open(number: u16, until: u64, keys: &BTreeMap<String, String>, reserved: Option<TcpListener>, stop: &CancellationToken) -> Option<(Self, TcpListener)> {
        let listener = match reserved.filter(|listener| listener.local_addr().is_ok_and(|at| at.port() == number)) {
            Some(listener) => listener,
            None => match bind(number).await {
                Ok(listener) => listener,
                Err(error) => {
                    eprintln!("The port agents from before the update reach their tools by can't be had ({error}): they have them again once they start again.");
                    return None;
                }
            },
        };
        let keys = keys.iter().map(|(session, key)| (key.clone(), session.clone())).collect();
        Some((Self { number, until, keys, stop: stop.child_token() }, listener))
    }

    pub(super) fn answer(&self, listener: TcpListener, relay: Weak<Inner>) {
        tokio::spawn(accept(relay, listener, self.stop.clone()));
    }
}

async fn bind(port: u16) -> io::Result<TcpListener> {
    for _ in 1..TRIES {
        match TcpListener::bind(("127.0.0.1", port)).await {
            Err(error) if error.kind() == io::ErrorKind::AddrInUse => tokio::time::sleep(AGAIN).await,
            bound => return bound,
        }
    }
    TcpListener::bind(("127.0.0.1", port)).await
}

async fn accept(relay: Weak<Inner>, listener: TcpListener, stop: CancellationToken) {
    loop {
        let socket = tokio::select! {
            () = stop.cancelled() => return,
            accepted = listener.accept() => match accepted {
                Ok((socket, _)) => socket,
                Err(_) => continue,
            },
        };
        let Some(inner) = relay.upgrade() else { return };
        serve(ToolRelay(inner), socket, stop.clone(), true);
    }
}
