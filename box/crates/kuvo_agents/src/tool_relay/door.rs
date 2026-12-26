//! The socket (on Windows, the named pipe) the programs agents start reach the relay by. Only this
//! account can open it or take its place, so a key and a call never reach anyone else, also while
//! Kuvo restarts. The relay's port stays for agents that speak HTTP themselves, and for those
//! started before.

use super::{Inner, ToolRelay, serve};
use kuvo_os::ipc::{Channel, Endpoint, Listener};
use std::{io, path::{Path, PathBuf}, sync::{Arc, Mutex, OnceLock, PoisonError, Weak}, time::Duration};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

/// How long until it's tried again, when another box still has it.
const AGAIN: Duration = Duration::from_millis(200);

pub(super) struct Door {
    folder: PathBuf,
    endpoint: OnceLock<Endpoint>,
    accepting: OnceLock<JoinHandle<()>>,
    /// Why it can't be opened, while that's so.
    closed: Arc<Mutex<Option<String>>>,
}

impl Door {
    /// The one beside the relay's `record`.
    pub(super) fn beside(record: &Path) -> Option<Self> {
        Some(Self { folder: record.parent()?.to_owned(), endpoint: OnceLock::new(), accepting: OnceLock::new(), closed: Arc::default() })
    }

    pub(super) fn endpoint(&self) -> io::Result<&Endpoint> {
        if let Some(endpoint) = self.endpoint.get() {
            return Ok(endpoint);
        }
        let endpoint = Endpoint::new(&self.folder.join("tools.sock"), &key(&self.folder)?, Channel::Tools)?;
        Ok(self.endpoint.get_or_init(|| endpoint))
    }

    /// Opens it (or has it already: `reserved`), and answers there for `relay` until `stop`. A box that's still going has it a
    /// moment longer: the callers wait too, and nothing is said anywhere else meanwhile.
    pub(super) fn open(&self, reserved: Option<Listener>, relay: Weak<Inner>, stop: CancellationToken) {
        let endpoint = match self.endpoint() {
            Ok(endpoint) => endpoint.clone(),
            Err(error) => return eprintln!("The tools' socket can't be opened: {error}"),
        };
        let closed = self.closed.clone();
        let bind = move || {
            let bound = endpoint.bind();
            // (One another box still has is free in a moment. Windows calls that a refusal.)
            let taken = if cfg!(windows) { io::ErrorKind::PermissionDenied } else { io::ErrorKind::AddrInUse };
            let why = bound.as_ref().err().filter(|error| error.kind() != taken).map(io::Error::to_string);
            *closed.lock().unwrap_or_else(PoisonError::into_inner) = why;
            bound
        };
        // (Tried before anyone is given it.)
        let mut first = Some(reserved.map_or_else(&bind, Ok));
        let accepting = tokio::spawn(async move {
            let mut said = false;
            let mut listener = loop {
                match first.take().unwrap_or_else(&bind) {
                    Ok(listener) => break listener,
                    Err(error) if !said => {
                        eprintln!("The tools' socket isn't open yet: {error}");
                        said = true;
                    }
                    Err(_) => {}
                }
                tokio::select! {
                    () = stop.cancelled() => return,
                    () = tokio::time::sleep(AGAIN) => {}
                }
            };
            loop {
                let stream = tokio::select! {
                    () = stop.cancelled() => return,
                    accepted = listener.accept() => match accepted {
                        Ok(stream) => stream,
                        // (Too many open files, say: not asked again at once.)
                        Err(_) => {
                            tokio::time::sleep(AGAIN).await;
                            continue;
                        }
                    },
                };
                let Some(inner) = relay.upgrade() else { return };
                serve(ToolRelay(inner), stream, stop.clone());
            }
        });
        let _ = self.accepting.set(accepting);
    }

    /// Why nobody can reach the relay by it now, where that's known.
    pub(super) fn problem(&self) -> Option<String> {
        self.closed.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    pub(super) fn is_closed(&self) -> bool {
        self.accepting.get().is_none_or(JoinHandle::is_finished)
    }
}

/// What this computer's pipes are named by: the run folder's, which the resident makes before
/// anything else. A socket's name is its place.
fn key(folder: &Path) -> io::Result<[u8; 32]> {
    #[cfg(unix)]
    {
        let _ = folder;
        Ok([0; 32])
    }
    #[cfg(windows)]
    {
        let invalid = || io::Error::new(io::ErrorKind::InvalidData, "Invalid local socket key");
        let run = folder.parent().ok_or_else(invalid)?;
        let mut key = [0; 32];
        hex::decode_to_slice(std::fs::read_to_string(run.join("socket.key"))?.trim(), &mut key).map_err(|_| invalid())?;
        Ok(key)
    }
}
