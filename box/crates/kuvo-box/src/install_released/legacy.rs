//! A released Linux machine's own workers (0.7.2's engine, link and agents bridge; beta.1's keeper
//! loop with them), found by that home's records and stopped by their exact PIDs before the signed
//! update installs. A recorded process belongs to the home when its executable or one of its
//! arguments is inside it (never just its working folder: a reused PID's process may only be
//! standing there); any other live recorded process refuses the update and is left alone, and
//! nothing is ever found by its name.

use std::{
    fs, io,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
    time::Duration,
};

use kuvo_os::process::{AdoptedProcess, ProcessIdentity, ProcessState};
use kuvo_store::home::Home;

use crate::install_checks::{process_pid, running};

/// How long each worker has to stop on its own before it's stopped.
const GRACE: Duration = Duration::from_secs(3);

pub(super) struct Workers {
    keeper: Option<AdoptedProcess>,
    supervisor: Option<AdoptedProcess>,
    bridge: Option<AdoptedProcess>,
    link: Option<AdoptedProcess>,
    engine: Option<AdoptedProcess>,
}

impl Workers {
    pub(super) fn inspect(home: &Home) -> io::Result<Self> {
        // A Rust resident is never a released worker.
        if let Some(pid) = process_pid(home, "serve.json")?
            && ProcessIdentity::read(pid)?.is_some()
        {
            return Err(running());
        }
        let root = home.root().canonicalize()?;
        let keeper = recorded(&root, home, "box.pid")?;
        let supervisor = recorded(&root, home, "agents.pid")?;
        let link = recorded(&root, home, "link.pid")?;
        let bridge = recorded(&root, home, "bridge.json")?;
        let engine = recorded(&root, home, "engine.json")?;
        // A supervisor can be starting its child. Wait for the child's own
        // record instead of stopping a shell while an unrecorded writer starts.
        if supervisor.is_some() && bridge.is_none() {
            return Err(running());
        }
        Ok(Self {
            keeper,
            supervisor,
            bridge,
            link,
            engine,
        })
    }

    pub(super) fn stop(self, home: &Home) -> io::Result<()> {
        let engine_pid = process_pid(home, "engine.json")?;
        let stop = |worker: Option<AdoptedProcess>| -> io::Result<()> {
            if let Some(mut worker) = worker {
                worker.stop(GRACE)?;
            }
            Ok(())
        };
        // The keeper first: it would start the engine and bridge again.
        stop(self.keeper)?;
        stop(self.supervisor)?;
        stop(self.bridge)?;
        // Once nothing can restart it, check the bridge's record again in case
        // its predecessor exited during inspection.
        let root = home.root().canonicalize()?;
        stop(recorded(&root, home, "bridge.json")?)?;
        stop(self.link)?;
        stop(self.engine)?;
        // The earlier watchdog checks this record after its sleep. Withdraw
        // the stopped engine's address before moving the live folders.
        if let Some(pid) = engine_pid
            && process_pid(home, "engine.json")? == Some(pid)
            && ProcessIdentity::read(pid)?.is_none()
        {
            kuvo_store::files::remove_file_synced(&home.run().join("engine.json"))?;
        }
        Ok(())
    }
}

/// The live process a record names, when it belongs to this home; none when the record names no
/// live process. A live one that doesn't belong refuses the update.
fn recorded(root: &Path, home: &Home, file: &str) -> io::Result<Option<AdoptedProcess>> {
    let Some(pid) = process_pid(home, file)? else {
        return Ok(None);
    };
    let Some(identity) = ProcessIdentity::read(pid)? else {
        return Ok(None);
    };
    let args = match fs::read(format!("/proc/{pid}/cmdline")) {
        Ok(args) => args,
        Err(_) if identity.state() == ProcessState::Stale => return Ok(None),
        Err(error) => return Err(error),
    };
    let inside = |path: &Path| path.starts_with(root);
    let names_home = args
        .split(|byte| *byte == 0)
        .filter(|arg| !arg.is_empty())
        .any(|arg| inside(&resolved(Path::new(std::ffi::OsStr::from_bytes(arg)))));
    let worker = AdoptedProcess::open(
        pid,
        Some(&identity.start_identity),
        |executable| inside(executable) || names_home,
        None,
    )?;
    if worker.is_none() && identity.state() != ProcessState::Stale {
        return Err(running());
    }
    Ok(worker)
}

/// A path as the system finds it (through `bin`'s link, say), else as written.
fn resolved(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_owned())
}
