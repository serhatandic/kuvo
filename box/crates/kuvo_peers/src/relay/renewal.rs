//! The main computer's lease renewed on the open connection (PROTOCOL.md, "The relay"): a few bytes
//! where it would otherwise sign a request of its own. Only on the connection the relay gave the
//! pass for: a later one may be with an earlier relay, which closes on what it doesn't know.

use std::{
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

use kuvo_wire::{
    frames::Pass,
    keys::Address,
};
use tokio::sync::oneshot;

use super::{Command, Error, RelayHandle};

const ANSWERED_WITHIN: Duration = Duration::from_secs(3);

/// One connection to the relay: `number` is no other's while Kuvo runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Connection {
    pub address: Address,
    number: u64,
}

/// What the relay said the lease is now: when it ends by its clock, and in how many milliseconds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Renewed {
    pub expires: u64,
    pub remaining: u32,
}

/// Which connection is open, for whoever has a handle.
#[derive(Clone, Default)]
pub(super) struct Open(Arc<Mutex<(u64, Option<Connection>)>>);

impl Open {
    pub(super) fn opened(&self, address: Address) {
        let mut open = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        open.0 += 1;
        open.1 = Some(Connection { address, number: open.0 });
    }

    pub(super) fn closed(&self) {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).1 = None;
    }

    pub(super) fn now(&self) -> Option<Connection> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).1
    }
}

/// A renewal said, waiting for the relay's answer.
pub(super) struct Said {
    pub at: u64,
    pub answer: oneshot::Sender<Option<Renewed>>,
}

pub(super) struct Renewal {
    pub connection: Connection,
    pub pass: Pass,
    pub at: u64,
    pub answer: oneshot::Sender<Option<Renewed>>,
}

impl RelayHandle {
    pub fn connection(&self) -> Option<Connection> {
        self.open.now()
    }

    /// Renews the lease on `connection`, with `at` (this computer's wall time) to know the answer
    /// by. `None`: the relay doesn't renew it so. An error: the connection is gone or doesn't answer.
    pub async fn renew_lease(&self, connection: Connection, pass: Pass, at: u64) -> Result<Option<Renewed>, Error> {
        let (answer, answered) = oneshot::channel();
        let ask = async {
            self.sender.0.send(Command::Renew(Renewal { connection, pass, at, answer })).await.map_err(|_| Error::Offline)?;
            answered.await.map_err(|_| Error::Offline)
        };
        tokio::time::timeout(ANSWERED_WITHIN, ask).await.map_err(|_| Error::HeartbeatTimeout)?
    }
}
