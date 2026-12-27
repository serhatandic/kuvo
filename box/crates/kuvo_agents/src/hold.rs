//! One independent process per agent, and a generation-fenced controller.

mod client;
mod evidence;
mod journal;
mod protocol;
mod worker;

pub use client::{
    Controller, ControllerInput, ControllerOutput, Directory, Limits, Replay, RequestId, Start,
    TurnNote,
};
pub(crate) use client::Attachment;
pub use protocol::{Exit, HoldKind, INSTRUCTIONS, Metadata, Output, Record, Welcome, line_digest};
#[cfg(all(test, unix))]
pub(crate) use worker::stand_in;

use kuvo_os::ipc::{Channel, Endpoint};
use std::{
    ffi::OsString,
    io::{self, Read},
    path::{Path, PathBuf},
    time::Duration,
};

const PROTOCOL: &str = "hold/1";
const BOUNDED_JOURNAL: u32 = 1;
const RUST_HOLDER: &str = "kuvo-box/1";
const HANDSHAKE: Duration = Duration::from_secs(10);
const SAFE_INTEGER: u64 = (1 << 53) - 1;

/// The exact processes seen at holder attachment. A broken holder socket by
/// itself says nothing about whether the agent still has a turn under way.
#[derive(Clone, Default)]
pub(crate) struct AgentProcess {
    holder: ProcessEvidence,
    child: ProcessEvidence,
    exited: bool,
}

#[derive(Clone, Default)]
enum ProcessEvidence {
    Known(kuvo_os::process::ProcessIdentity),
    Gone,
    #[default]
    Unknown,
}

impl ProcessEvidence {
    fn capture(pid: Option<u32>) -> Self {
        match pid.map(kuvo_os::process::ProcessIdentity::read) {
            Some(Ok(Some(identity))) => Self::Known(identity),
            Some(Ok(None)) => Self::Gone,
            _ => Self::Unknown,
        }
    }

    fn gone(&self) -> bool {
        match self {
            Self::Known(identity) => identity.state() == kuvo_os::process::ProcessState::Stale,
            Self::Gone => true,
            Self::Unknown => false,
        }
    }

    fn known(&self) -> bool {
        !matches!(self, Self::Unknown)
    }
}

impl AgentProcess {
    pub(crate) fn child(&self) -> Option<kuvo_os::process::ProcessIdentity> {
        match &self.child {
            ProcessEvidence::Known(identity) => Some(identity.clone()),
            _ => None,
        }
    }

    pub(crate) fn capture(welcome: &Welcome) -> Self {
        Self {
            holder: ProcessEvidence::capture(Some(welcome.pid)),
            child: ProcessEvidence::capture(welcome.child),
            exited: welcome.exited.is_some(),
        }
    }

    /// Whether `holder` is the very process captured at attachment. Never true of one that
    /// couldn't be identified then.
    pub(crate) fn is_held_by(&self, holder: &kuvo_os::process::ProcessIdentity) -> bool {
        matches!(&self.holder, ProcessEvidence::Known(known) if known == holder)
    }

    pub(crate) fn gone(&self) -> bool {
        // An actual native exit is sufficient; if only the transport was lost,
        // both processes must be gone, so a live holder cannot keep or replay
        // the old attempt alongside a new one.
        self.exited || (self.holder.gone() && self.child.gone())
    }

    /// The holder and its child may be restarted together; allow a short
    /// grace for the captured identities to become stale after the holder's
    /// connection went. Never signal uncertain processes or wait for an
    /// orphan timeout.
    pub(crate) async fn gone_after_loss(&self) -> bool {
        if self.gone() {
            return true;
        }
        if self.holder.known() && self.child.known() {
            for _ in 0..4 {
                tokio::time::sleep(Duration::from_millis(250)).await;
                if self.gone() {
                    return true;
                }
            }
        }
        false
    }
}

pub fn run(args: &[OsString]) -> io::Result<()> {
    let [folder, id, kind] = args else {
        return Err(invalid("Expected hold <folder> <id> <kind>"));
    };
    let folder = PathBuf::from(folder);
    let id = id
        .to_str()
        .filter(|id| valid_id(id))
        .ok_or_else(|| invalid("Invalid holder ID"))?;
    let kind = kind
        .to_str()
        .ok_or_else(|| invalid("Invalid holder kind"))?
        .parse()?;
    let mut bytes = Vec::new();
    io::stdin().read_to_end(&mut bytes)?;
    let boot: protocol::Launch =
        serde_json::from_slice(&bytes).map_err(|_| invalid("Invalid holder launch details"))?;
    if boot.key.len() < 16 || boot.spec.command.is_empty() || !folder.is_absolute() {
        return Err(invalid(
            "A holder requires its private key, a command and an absolute folder",
        ));
    }
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            #[cfg(all(unix, debug_assertions))]
            let _timer_report = match std::env::var_os("KUVO_HOME") {
                Some(home) if std::path::Path::new(&home).is_absolute() => {
                    kuvo_store::debug_timer_report::start(std::path::Path::new(&home))?
                }
                _ => None,
            };
            worker::run(&folder, id, kind, boot).await
        })
}

fn valid_id(id: &str) -> bool {
    id.len() == 12
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn endpoint(folder: &Path, id: &str) -> io::Result<Endpoint> {
    #[cfg(unix)]
    let key = [0; 32];
    #[cfg(windows)]
    let key = {
        let run = folder
            .parent()
            .and_then(Path::parent)
            .ok_or_else(|| invalid("A holder requires its computer's run folder"))?;
        let text = std::fs::read_to_string(run.join("socket.key"))?;
        let mut key = [0; 32];
        hex::decode_to_slice(text.trim(), &mut key)
            .map_err(|_| invalid("Invalid local socket key"))?;
        key
    };
    Endpoint::new(
        &folder.join(format!("{id}.sock")),
        &key,
        Channel::Holder(id.into()),
    )
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
