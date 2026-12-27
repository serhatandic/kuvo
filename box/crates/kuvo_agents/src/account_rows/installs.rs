//! An agent's program being installed. The install is the box's, whoever asked for it: it goes on
//! when they stop waiting for its answer, every client reads it on the agent's row, asking again
//! joins it, and only a cancel ends it early. A box that starts again in the middle stops what the
//! one before left running and asks for it once more (`run/agents/installs`).

use super::*;
use crate::{program_updates::{Told, whole}, why::Why};
use futures_util::future::{BoxFuture, FutureExt, Shared};
use kuvo_os::process::{AdoptedProcess, ProcessIdentity};
use serde::Deserialize;
use std::{path::Path, sync::atomic::{AtomicBool, Ordering}};
use tokio_util::sync::CancellationToken;

/// How long a cancelled install has to stop what it runs.
const STOPS_WITHIN: Duration = Duration::from_secs(5);

type Going = Shared<BoxFuture<'static, Result<InstallResult, Refused>>>;

#[derive(Default)]
pub(super) struct Installs(Plain<HashMap<AgentKind, Install>>);

enum Install {
    /// `again`: its first try got stuck or lost the connection, and it's on its second.
    Going { going: Going, cancel: CancellationToken, again: Arc<AtomicBool> },
    /// Why the last one came to nothing, until the program is there or it's tried again.
    Failed { message: String, reason: Option<Why>, details: Option<String> },
}

/// An install under way, for the box that starts after this one.
#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Marker {
    v: u8,
    /// Its installer, once it runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    installer: Option<ProcessIdentity>,
    /// Asked for again after a start already: never a third time by itself.
    #[serde(default)]
    resumed: bool,
}

impl Marker {
    fn keep(&self, file: &Path) {
        if file.parent().is_some_and(|folder| kuvo_store::files::create_private_dirs(folder).is_ok())
            && let Ok(bytes) = serde_json::to_vec(self)
        {
            let _ = kuvo_store::files::write_atomic(file, &bytes);
        }
    }
}

impl Installs {
    /// How an install of `kind` stands, for its row (`installed`: its program is there).
    pub(super) fn standing(&self, kind: AgentKind, installed: bool) -> Option<Value> {
        match lock(&self.0).get(&kind)? {
            Install::Going { again, .. } => Some(match again.load(Ordering::Relaxed) {
                true => json!({ "state": "installing", "step": "again" }),
                false => json!({ "state": "installing" }),
            }),
            Install::Failed { message, reason, details } => (!installed).then(|| {
                let mut said = json!({ "state": "failed", "message": message });
                if let Some(reason) = reason { said["reason"] = json!(reason); }
                if let Some(details) = details { said["details"] = details.as_str().into(); }
                said
            }),
        }
    }

    pub(super) fn is_going(&self, kind: AgentKind) -> bool {
        self.going(kind).is_some()
    }

    fn going(&self, kind: AgentKind) -> Option<(Going, CancellationToken)> {
        match lock(&self.0).get(&kind)? {
            Install::Going { going, cancel, .. } => Some((going.clone(), cancel.clone())),
            Install::Failed { .. } => None,
        }
    }
}

/// An installer the box before this one left running, stopped: two at once would write the same files.
async fn stop_left(left: Option<ProcessIdentity>) {
    let Some(left) = left else { return };
    let _ = tokio::task::spawn_blocking(move || {
        if let Ok(Some(mut left)) = AdoptedProcess::open(left.pid, Some(&left.start_identity), |_| true, None) {
            let _ = left.stop_group(Duration::from_secs(3));
        }
    }).await;
}

impl AccountRows {
    fn kind_of(&self, provider: &Provider) -> Result<AgentKind, Refused> {
        self.0.agents.roster().find(provider).map(|entry| entry.account.kind).ok_or_else(|| Refused {
            status: 404,
            message: format!("No agent {provider}."),
        })
    }

    /// Its program installed with its maker's installer, or the install under way joined; then what
    /// it came to.
    pub async fn install(&self, provider: &Provider) -> Result<InstallResult, Refused> {
        self.begin_install(self.kind_of(provider)?, None).await
    }

    fn marker(&self, kind: AgentKind) -> PathBuf {
        self.0.home.join("run/agents/installs").join(format!("{}.json", kind.name()))
    }

    /// The installs the box before this one was in the middle of.
    pub(super) fn resume_installs(&self) {
        for kind in AgentKind::ALL {
            let file = self.marker(kind);
            let Ok(bytes) = std::fs::read(&file) else { continue };
            let Some(marker) = serde_json::from_slice::<Marker>(&bytes).ok().filter(|marker| marker.v == 1) else { continue };
            let _ = std::fs::remove_file(&file);
            // (What that one left isn't known to be whole.)
            let written = whole::written(kind);
            if marker.resumed {
                lock(&self.0.installs.0).insert(kind, Install::Failed {
                    message: format!("Kuvo started over while {} was installing. Try again.", kind.display_name()), reason: None, details: None,
                });
                let rows = self.clone();
                tokio::spawn(async move {
                    stop_left(marker.installer).await;
                    rows.look_at_left(kind).await;
                    drop(written);
                    tell(rows.feed(), &rows.0.agents, kind.name());
                });
            } else {
                let rows = self.clone();
                tokio::spawn(async move { rows.begin_install(kind, Some((marker, written))).await });
            }
        }
    }

    /// What an install that was cut off left of its program, looked at.
    async fn look_at_left(&self, kind: AgentKind) {
        let agent = self.0.agents.roster().all().iter().find(|each| each.account.kind == kind).map(|each| each.agent.clone());
        if let Some(there) = whole::halves_too(|| Some(agent?.program()?.executable)) {
            whole::unsettle(&self.0.home, &there);
            whole::version(&self.0.home, &there, None).await;
        }
    }

    /// `left`: what the box before this one was in the middle of, its program not known to be whole.
    async fn begin_install(&self, kind: AgentKind, left: Option<(Marker, whole::Written)>) -> Result<InstallResult, Refused> {
        let going = {
            let mut installs = lock(&self.0.installs.0);
            match installs.get(&kind) {
                Some(Install::Going { going, .. }) => going.clone(),
                _ => {
                    let cancel = CancellationToken::new();
                    let again = Arc::new(AtomicBool::new(false));
                    let (rows, stop, tried) = (self.clone(), cancel.clone(), again.clone());
                    let going = async move {
                        let running = rows.clone();
                        let marker = rows.marker(kind);
                        let resumed = left.is_some();
                        let (left, written) = left.map(|(left, written)| (left.installer, written)).unzip();
                        let left = left.flatten();
                        Marker { v: 1, installer: left.clone(), resumed }.keep(&marker);
                        stop_left(left).await;
                        let result = tokio::spawn(kuvo_os::process::while_someone_waits(async move { running.run_install(kind, written, stop, tried).await })).await.unwrap_or_else(|_| {
                            Err(Refused { status: 503, message: format!("Couldn’t install {}. Try again.", kind.display_name()) })
                        });
                        let _ = std::fs::remove_file(marker);
                        rows.install_ended(kind, &result);
                        result
                    }
                    .boxed()
                    .shared();
                    installs.insert(kind, Install::Going { going: going.clone(), cancel, again });
                    drop(installs);
                    tell(self.feed(), &self.0.agents, kind.name());
                    tokio::spawn(going.clone());
                    going
                }
            }
        };
        going.await
    }

    /// What the install under way comes to, or came to where it has ended: never starts one.
    pub async fn await_install(&self, provider: &Provider) -> Result<InstallResult, Refused> {
        let kind = self.kind_of(provider)?;
        if let Some((going, _)) = self.0.installs.going(kind) {
            return going.await;
        }
        let installed = self.0.agents.roster().find(provider).is_some_and(|entry| entry.agent.program().is_some());
        Ok(match lock(&self.0.installs.0).get(&kind) {
            Some(Install::Failed { message, reason, details }) if !installed =>
                InstallResult { installed, message: Some(message.clone()), reason: *reason, details: details.clone(), ..InstallResult::default() },
            _ => InstallResult { installed, ..InstallResult::default() },
        })
    }

    /// The install under way stopped, answered once it has. Nothing where none is.
    pub async fn cancel_install(&self, provider: &Provider) -> Result<(), Refused> {
        let kind = self.kind_of(provider)?;
        if let Some((going, cancel)) = self.0.installs.going(kind) {
            cancel.cancel();
            let _ = going.await;
        }
        Ok(())
    }

    fn install_ended(&self, kind: AgentKind, result: &Result<InstallResult, Refused>) {
        let failed = match result {
            Ok(result) if result.installed || result.cancelled => None,
            Ok(result) => Some(Install::Failed {
                message: result.message.clone().unwrap_or_else(|| Why::Installer.install_words(kind.display_name())),
                reason: result.reason,
                details: result.details.clone(),
            }),
            Err(refused) => Some(Install::Failed { message: refused.message.clone(), reason: None, details: None }),
        };
        {
            let mut installs = lock(&self.0.installs.0);
            match failed {
                Some(failed) => installs.insert(kind, failed),
                None => installs.remove(&kind),
            };
        }
        tell(self.feed(), &self.0.agents, kind.name());
    }

    async fn run_install(&self, kind: AgentKind, left: Option<whole::Written>, cancel: CancellationToken, again: Arc<AtomicBool>) -> Result<InstallResult, Refused> {
        // Added back where it was removed ("Add a Coding Agent"): installed again where it isn't.
        let removed = self.0.agents.removed().has(kind);
        let add_back = || {
            self.0.agents.add_back(kind).map_err(|error| Refused {
                status: 503,
                message: format!("{} couldn’t be added back: {error}", kind.display_name()),
            })
        };
        let Some(installer) = Installer::here(kind) else {
            if removed {
                add_back()?;
                return Ok(InstallResult { installed: true, ..InstallResult::default() });
            }
            return Err(Refused {
                status: 400,
                message: format!("Install {} the way its maker says.", kind.display_name()),
            });
        };
        let agent = self.0.agents.roster().all().iter().find(|each| each.account.kind == kind).map(|each| each.agent.clone());
        let (marker, resumed) = (self.marker(kind), left.is_some());
        let told = Told {
            again: &|| {
                again.store(true, Ordering::Relaxed);
                tell(self.feed(), &self.0.agents, kind.name());
            },
            started: Arc::new(move |installer| {
                Marker { v: 1, installer: Some(installer.clone()), resumed }.keep(&marker);
            }),
        };
        let installing = async {
            if kind == AgentKind::OpenCode {
                crate::program_updates::install_computer_opencode(&self.0.home, &cancel, &told).await
            } else {
                install(kind, installer, &self.0.temporary, &self.0.home, &cancel, &told, || {
                    agent.as_ref()?.program().map(|definition| definition.executable)
                }).await
            }
        };
        let result = tokio::select! {
            result = installing => result,
            () = async { cancel.cancelled().await; tokio::time::sleep(STOPS_WITHIN).await } => InstallResult::default(),
        };
        // What's there is settled: whoever looks from here on finds it.
        drop(left);
        if !result.installed && cancel.is_cancelled() {
            return Ok(InstallResult { cancelled: true, ..InstallResult::default() });
        }
        if result.installed {
            if removed {
                add_back()?;
            }
            // How an update went before is no longer news.
            self.0.updates.forget(kind.name(), None);
            for each in self.0.agents.roster().all().iter().filter(|each| each.account.kind == kind) {
                // (What was read of it before the install, that it isn't here, is over at once.)
                each.credentials_changed().await;
                Program::updated(each).await;
            }
            self.feed().emit("model.updated", json!({ "program": kind.name() }));
        }
        Ok(result)
    }
}
