//! An agent's program being installed. The install is the box's, whoever asked for it: it goes on
//! when they stop waiting for its answer, every client reads it on the agent's row, asking again
//! joins it, and only a cancel ends it early.

use super::*;
use futures_util::future::{BoxFuture, FutureExt, Shared};
use tokio_util::sync::CancellationToken;

/// How long a cancelled install has to stop what it runs.
const STOPS_WITHIN: Duration = Duration::from_secs(5);

type Going = Shared<BoxFuture<'static, Result<InstallResult, Refused>>>;

#[derive(Default)]
pub(super) struct Installs(Plain<HashMap<AgentKind, Install>>);

enum Install {
    Going { going: Going, cancel: CancellationToken },
    /// Why the last one came to nothing, until the program is there or it's tried again.
    Failed(String),
}

impl Installs {
    /// How an install of `kind` stands, for its row (`installed`: its program is there).
    pub(super) fn standing(&self, kind: AgentKind, installed: bool) -> Option<Value> {
        match lock(&self.0).get(&kind)? {
            Install::Going { .. } => Some(json!({ "state": "installing" })),
            Install::Failed(message) => (!installed).then(|| json!({ "state": "failed", "message": message })),
        }
    }

    fn going(&self, kind: AgentKind) -> Option<(Going, CancellationToken)> {
        match lock(&self.0).get(&kind)? {
            Install::Going { going, cancel } => Some((going.clone(), cancel.clone())),
            Install::Failed(_) => None,
        }
    }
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
        let kind = self.kind_of(provider)?;
        let going = {
            let mut installs = lock(&self.0.installs.0);
            match installs.get(&kind) {
                Some(Install::Going { going, .. }) => going.clone(),
                _ => {
                    let cancel = CancellationToken::new();
                    let (rows, stop) = (self.clone(), cancel.clone());
                    let going = async move {
                        let running = rows.clone();
                        let result = tokio::spawn(async move { running.run_install(kind, stop).await }).await.unwrap_or_else(|_| {
                            Err(Refused { status: 503, message: format!("Couldn’t install {}. Try again.", kind.display_name()) })
                        });
                        rows.install_ended(kind, &result);
                        result
                    }
                    .boxed()
                    .shared();
                    installs.insert(kind, Install::Going { going: going.clone(), cancel });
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
        let message = self.0.installs.standing(kind, installed).and_then(|said| said["message"].as_str().map(str::to_owned));
        Ok(InstallResult { installed, message, ..InstallResult::default() })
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
            Ok(result) => Some(result.message.clone().unwrap_or_else(|| format!("Couldn’t install {}.", kind.display_name()))),
            Err(refused) => Some(refused.message.clone()),
        };
        {
            let mut installs = lock(&self.0.installs.0);
            match failed {
                Some(why) => installs.insert(kind, Install::Failed(why)),
                None => installs.remove(&kind),
            };
        }
        tell(self.feed(), &self.0.agents, kind.name());
    }

    async fn run_install(&self, kind: AgentKind, cancel: CancellationToken) -> Result<InstallResult, Refused> {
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
        let installing = async {
            if kind == AgentKind::OpenCode {
                crate::program_updates::install_computer_opencode(&self.0.home, &cancel).await
            } else {
                install(kind, installer, &self.0.temporary, &self.0.home, &cancel, || {
                    agent.as_ref()?.program().map(|definition| definition.executable)
                }).await
            }
        };
        let result = tokio::select! {
            result = installing => result,
            () = async { cancel.cancelled().await; tokio::time::sleep(STOPS_WITHIN).await } => InstallResult::default(),
        };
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
