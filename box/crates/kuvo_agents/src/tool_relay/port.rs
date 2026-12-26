//! COMPAT(2027-03-26): The local port agents of releases up to beta 104 were told of. It's open only
//! while one of them still runs, answers only the keys they were given, and is never told to anyone
//! again: everyone else comes by the socket (`door`). Goes when no supported predecessor's agent can
//! remain running.

use super::{Inner, ToolRelay, serve};
use std::{collections::{BTreeMap, HashMap}, io, sync::Weak, time::Duration};
use tokio::{net::TcpListener, time::Instant};
use tokio_util::sync::CancellationToken;

/// How soon it's tried again while something else has it, or when nobody could be let in.
const AGAIN: Duration = Duration::from_millis(100);
/// How soon it's tried again when it can't be had for another reason (too many open files, say).
const LATER: Duration = Duration::from_secs(30);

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
    pub(super) fn new(number: u16, until: u64, keys: &BTreeMap<String, String>, stop: &CancellationToken) -> Self {
        let keys = keys.iter().map(|(session, key)| (key.clone(), session.clone())).collect();
        Self { number, until, keys, stop: stop.child_token() }
    }

    /// Answers where it was, from when it can be had there (`first`: whether that's now). What has
    /// it for a moment heard nothing: a connection somewhere else can. Whoever has it for as long as
    /// `taken` may have heard its keys, so they're worth nothing from then on: those agents have
    /// their tools again once they start again.
    pub(super) fn answer(&self, first: io::Result<TcpListener>, taken: Duration, relay: Weak<Inner>) {
        tokio::spawn(answer(relay, self.number, first, taken, self.stop.clone()));
    }
}

pub(super) async fn bind(number: u16) -> io::Result<TcpListener> {
    TcpListener::bind(("127.0.0.1", number)).await
}

/// Whether something else has it. (Windows can call that a refusal.)
fn is_taken(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::AddrInUse || cfg!(windows) && error.kind() == io::ErrorKind::PermissionDenied
}

async fn answer(relay: Weak<Inner>, number: u16, first: io::Result<TcpListener>, taken: Duration, stop: CancellationToken) {
    let (mut bound, mut since, mut said) = (first, None, false);
    let listener = loop {
        let error = match bound {
            Ok(listener) => break listener,
            Err(error) => error,
        };
        let wait = if is_taken(&error) {
            if since.get_or_insert_with(Instant::now).elapsed() >= taken {
                eprintln!("Something else has the port agents from before the update reach their tools by: they have them again once they start again.");
                if let Some(inner) = relay.upgrade() {
                    ToolRelay(inner).lose_port();
                }
                return;
            }
            AGAIN
        } else {
            since = None;
            if !std::mem::replace(&mut said, true) {
                eprintln!("The port agents from before the update reach their tools by isn't open yet: {error}");
            }
            LATER
        };
        tokio::select! {
            () = stop.cancelled() => return,
            () = tokio::time::sleep(wait) => {}
        }
        bound = bind(number).await;
    };
    loop {
        let socket = tokio::select! {
            () = stop.cancelled() => return,
            accepted = listener.accept() => match accepted {
                Ok((socket, _)) => socket,
                // (Too many open files, say: not asked again at once.)
                Err(_) => {
                    tokio::time::sleep(AGAIN).await;
                    continue;
                }
            },
        };
        let Some(inner) = relay.upgrade() else { return };
        serve(ToolRelay(inner), socket, stop.clone(), true);
    }
}
