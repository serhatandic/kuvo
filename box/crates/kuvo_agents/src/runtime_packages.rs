//! The agents' SDKs from npm, installed the first time one is needed: each
//! agent's in a folder of its own (`runtime/<agent>`), by the engine's Bun,
//! at the version this box was written for. Bun's download cache is the
//! box's own and is emptied after an install.
//!
//! An install is staged beside the agent's folder and published by a rename,
//! and an old folder is renamed aside before it is deleted, so an interrupted
//! install or reset never leaves a folder that only looks complete.

use kuvo_os::{
    platform::Environment,
    process::{Spawn, Stdio},
};
use serde_json::{Map, Value, json};
use std::{
    collections::HashMap,
    ffi::OsString,
    fs,
    io::{self, Read, Seek},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

/// How long an install may take. A download that stalls would otherwise hold the agent's install
/// turn (and its thread) for good; a slow one still has plenty of time.
const INSTALL_LIMIT: Duration = Duration::from_secs(15 * 60);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Package {
    pub name: String,
    pub version: String,
}

/// The program that installs: the engine's Bun (`BUN_BE_BUN=1`).
#[derive(Clone, Debug)]
pub struct Installer {
    /// The complete dependency tree shipped with this release.
    pub lock: &'static [u8],
    pub program: PathBuf,
    /// Arguments before Bun's own (none for Bun itself).
    pub leading: Vec<OsString>,
    /// The environment it runs with, before the cache settings.
    pub env: Environment,
}

#[derive(Clone)]
pub struct RuntimePackages {
    root: PathBuf,
    cache: PathBuf,
    installer: Installer,
    /// One install at a time per agent.
    agents: Arc<Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>>,
    running: Arc<AtomicUsize>,
    limit: Duration,
}

impl RuntimePackages {
    pub fn new(root: PathBuf, cache: PathBuf, installer: Installer) -> Self {
        Self {
            root,
            cache,
            installer,
            agents: Arc::default(),
            running: Arc::default(),
            limit: INSTALL_LIMIT,
        }
    }

    /// The same, with a shorter (or longer) limit on one install.
    pub fn with_install_limit(mut self, limit: Duration) -> Self {
        self.limit = limit;
        self
    }

    pub fn folder(&self, agent: &str) -> PathBuf {
        self.root.join(agent)
    }

    /// Whether an agent's packages are installed at their versions.
    pub fn has(&self, agent: &str, packages: &[Package]) -> bool {
        let folder = self.folder(agent);
        // Earlier installs only checked the top-level version. Upgrade them on first use.
        fs::read(folder.join("bun.lock")).as_deref().ok() == Some(self.installer.lock)
            && has_versions(&folder, packages)
    }

    /// Install an agent's packages unless they are already there. Answers
    /// the agent's folder.
    pub async fn ensure(
        &self,
        agent: &str,
        packages: &[Package],
        optional: bool,
    ) -> io::Result<PathBuf> {
        let folder = self.folder(agent);
        if self.has(agent, packages) {
            return Ok(folder);
        }
        let turn = {
            let mut agents = self.agents.lock().expect("the install table is never poisoned");
            agents.entry(agent.to_owned()).or_default().clone()
        };
        let _turn = turn.lock().await;
        // Installed while this one waited for its turn.
        if self.has(agent, packages) {
            return Ok(folder);
        }
        kuvo_os::process::wait_for_background_memory().await;
        self.running.fetch_add(1, Ordering::SeqCst);
        let packages_owned = packages.to_vec();
        let this = self.clone();
        let name = agent.to_owned();
        // A thread of its own, not the capped blocking pool: an install can take minutes.
        let installed = kuvo_os::threads::own_thread("kuvo-install", move || {
            this.install(&name, &packages_owned, optional)
        })
        .await
        .and_then(|result| result);
        // The download cache goes once nothing else installs from it: it holds
        // what the install left out and would grow with every update.
        if self.running.fetch_sub(1, Ordering::SeqCst) == 1 {
            let _ = fs::remove_dir_all(self.cache.join("install"));
        }
        // A previous release may have left a working tree without a lockfile.
        // A failed refresh must not retire it or mark the refresh complete.
        if installed.is_err() && matches!(folder.join("bun.lock").try_exists(), Ok(false))
            && has_versions(&folder, packages)
        {
            return Ok(folder);
        }
        installed.map(|()| folder)
    }

    /// An agent's install, gone, to install again.
    pub fn reset(&self, agent: &str) -> io::Result<()> {
        retire(&self.root, &self.folder(agent))
    }

    fn install(&self, agent: &str, packages: &[Package], optional: bool) -> io::Result<()> {
        fs::create_dir_all(&self.root)?;
        sweep(&self.root, agent);
        let staging = tempfile::Builder::new()
            .prefix(&format!(".{agent}-installing-"))
            .tempdir_in(&self.root)?;
        let dependencies = packages
            .iter()
            .map(|package| (package.name.clone(), Value::from(package.version.clone())))
            .collect::<Map<_, _>>();
        let manifest = json!({
            "name": "kuvo-agents-runtime",
            "private": true,
            "dependencies": dependencies,
        });
        fs::write(
            staging.path().join("package.json"),
            serde_json::to_string_pretty(&manifest)?,
        )?;
        fs::write(staging.path().join("bun.lock"), self.installer.lock)?;
        let mut env = self.installer.env.clone();
        env.insert("BUN_BE_BUN".into(), "1".into());
        env.insert("BUN_INSTALL".into(), self.cache.clone().into_os_string());
        env.insert(
            "BUN_INSTALL_CACHE_DIR".into(),
            self.cache.join("install").into_os_string(),
        );
        let mut spawn = Spawn::new(self.installer.program.clone(), env);
        spawn.priority = kuvo_os::process::Priority::Background;
        spawn.args = self.installer.leading.clone();
        spawn
            .args
            .extend(["install", "--frozen-lockfile", "--no-progress", "--silent"].map(OsString::from));
        if !optional {
            spawn.args.extend(["--omit", "optional"].map(OsString::from));
        }
        spawn.cwd = Some(staging.path().to_owned());
        // What it says goes to a file of its own (gone when closed), read once it ends: no
        // second thread, and nothing it leaves running can keep the read open.
        let mut said = tempfile::tempfile_in(&self.root)?;
        spawn.stderr = Stdio::File(said.try_clone()?);
        let mut child = spawn.spawn()?;
        let names = packages
            .iter()
            .map(|package| package.name.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        let deadline = Instant::now() + self.limit;
        while !child.has_exited()? {
            if Instant::now() >= deadline {
                let _ = child.stop(Duration::from_secs(2), |_| {});
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!("Downloading what the agent needs ({names}) took too long. Try again."),
                ));
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let status = child.wait()?;
        let mut bytes = Vec::new();
        said.seek(io::SeekFrom::Start(0))?;
        let _ = said.read_to_end(&mut bytes);
        let stderr = String::from_utf8_lossy(&bytes).into_owned();
        if !status.success() {
            let said = stderr.trim();
            let tail = crate::output_tail::last_chars(said, 400);
            return Err(io::Error::other(format!(
                "Couldn't download what the agent needs ({names}): {tail}"
            )));
        }
        let folder = self.folder(agent);
        retire(&self.root, &folder)?;
        fs::rename(staging.keep(), &folder)
    }
}

fn has_versions(folder: &Path, packages: &[Package]) -> bool {
    packages.iter().all(|package| installed_version(folder, &package.name).as_deref() == Some(&package.version))
}

fn installed_version(folder: &Path, name: &str) -> Option<String> {
    let file = folder.join("node_modules").join(name).join("package.json");
    let bytes = fs::read(file).ok()?;
    let manifest: Value = serde_json::from_slice(&bytes).ok()?;
    manifest["version"].as_str().map(str::to_owned)
}

/// Move a folder aside, then delete it.
/// Every install of `agent`'s packages under `root` gone (`cursor`, `cursor-<version>`): installed
/// again the next time it's needed.
pub fn forget_agent(root: &Path, agent: &str) -> io::Result<()> {
    for name in kuvo_store::files::list_checked(root)? {
        let Some(name) = name.to_str() else { continue };
        if name == agent || name.starts_with(&format!("{agent}-")) {
            retire(root, &root.join(name))?;
        }
    }
    Ok(())
}

fn retire(root: &Path, folder: &Path) -> io::Result<()> {
    let name = folder
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("agent");
    let aside = match tempfile::Builder::new()
        .prefix(&format!(".{name}-retired-"))
        .tempdir_in(root)
    {
        Ok(aside) => aside.keep(),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    let target = aside.join(name);
    match fs::rename(folder, &target) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let _ = fs::remove_dir(&aside);
            return Ok(());
        }
        Err(error) => {
            let _ = fs::remove_dir(&aside);
            return Err(error);
        }
    }
    fs::remove_dir_all(aside)
}

/// What an interrupted install or reset of `agent` left behind.
fn sweep(root: &Path, agent: &str) {
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if name.starts_with(&format!(".{agent}-installing-"))
            || name.starts_with(&format!(".{agent}-retired-"))
        {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}
