#![cfg(unix)]

use kuvo_agents::{
    account_check::{AccountStatus, CheckFailure},
    account_rows::AccountRows,
    accounts::{Account, AgentKind},
    catalog::Models,
    feed::Feed,
    hold::{Controller, Record, TurnNote},
    program_updates::{Definition, notices::UpdateNotices},
    resident::ResidentAgents,
    roster::{Agent, Factory},
    runtime::{AdapterCall, Adoption, Runtime},
};
use std::os::unix::fs::PermissionsExt;
use std::{
    collections::{BTreeMap, HashMap},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

#[derive(Clone)]
struct Stand(Definition);

impl Factory for Stand {
    fn create(&self, _: &Account, _: Option<PathBuf>) -> std::io::Result<Arc<dyn Agent>> {
        Ok(Arc::new(self.clone()))
    }
}
impl Adoption for Stand {
    fn accepts(&self, _: &Record, _: &BTreeMap<String, TurnNote>) -> bool {
        false
    }
    fn attach<'a>(
        &'a self,
        _: &'a Account,
        _: Record,
        _: BTreeMap<String, TurnNote>,
        _: Controller,
    ) -> AdapterCall<'a, ()> {
        Box::pin(async { unreachable!() })
    }
}
impl Agent for Stand {
    fn probe_account(
        &self,
    ) -> futures_util::future::BoxFuture<'_, Result<AccountStatus, CheckFailure>> {
        Box::pin(async { Err(CheckFailure::TimedOut) })
    }
    fn models(&self, _: bool) -> AdapterCall<'_, Models> {
        Box::pin(async { Ok(Models::default()) })
    }
    fn shutdown(&self) -> AdapterCall<'_, ()> {
        Box::pin(async { Ok(()) })
    }
    fn program(&self) -> Option<Definition> {
        Some(self.0.clone())
    }
}

fn script(path: &Path, body: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).unwrap();
}

#[tokio::test]
async fn resident_checks_and_retires_update_notices_without_accounts_page() {
    let temp = tempfile::tempdir().unwrap();
    let prefix = temp.path().canonicalize().unwrap();
    let home = kuvo_store::home::Home::new(prefix.join("box")).unwrap();
    let exe = prefix.join("Cellar/codex/1/bin/codex");
    script(&exe, "echo 1.0.0");
    script(
        &prefix.join("bin/brew"),
        &format!(
            "case \"$1\" in --prefix) echo '{}' ;; info) echo '{{\"formulae\":[{{\"versions\":{{\"stable\":\"2.0.0\"}}}}]}}' ;; *) exit 1 ;; esac",
            prefix.display()
        ),
    );
    let stand = Stand(Definition {
        name: "Codex".into(),
        executable: exe.clone(),
        npm_package: None,
        native: None,
        early: None,
    });
    let (agents, _) = ResidentAgents::start(
        Runtime::for_home(&home),
        HashMap::from([(AgentKind::Codex, Arc::new(stand) as Arc<dyn Factory>)]),
    )
    .await
    .unwrap();
    let agents = agents.with_feed(Feed::default());
    let mut heard = agents.feed().subscribe();
    let _rows = AccountRows::new(home.root().to_owned(), agents);
    let notices = UpdateNotices::new(&home.root().join("agents"));
    let wait =
        async |heard: &mut tokio::sync::broadcast::Receiver<kuvo_agents::feed::FeedEvent>| {
            let mut notices = 0;
            let mut refreshed = 0;
            loop {
                let event = heard.recv().await.unwrap();
                if event.kind == "kuvo.updates.notice" {
                    notices += 1;
                }
                if event.kind == "kuvo.updates.notices.updated" {
                    refreshed += 1;
                }
                if event.kind == "integration.updated" {
                    break (notices, refreshed);
                }
            }
        };
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(10), wait(&mut heard))
            .await
            .unwrap(),
        (1, 1)
    );
    let first = serde_json::to_value(notices.bell_list()).unwrap();
    assert_eq!(first.as_array().unwrap().len(), 1);
    assert_eq!(first[0]["version"], "2.0.0");
    // A different installed version, still behind: the same notice must remain.
    tokio::time::pause();
    for (index, version) in ["1.1.0", "2.0.0"].into_iter().enumerate() {
        script(&exe, &format!("echo {version} # {}", "x".repeat(index + 1)));
        tokio::time::advance(Duration::from_secs(4 * 60 * 60)).await;
        tokio::time::resume();
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(10), wait(&mut heard))
                .await
                .unwrap(),
            (0, 1)
        );
        if version == "1.1.0" {
            let again = serde_json::to_value(notices.bell_list()).unwrap();
            assert_eq!(again.as_array().unwrap().len(), 1);
            assert_eq!(again[0]["id"], first[0]["id"]);
            assert_eq!(again[0]["at"], first[0]["at"]);
        } else {
            assert!(notices.bell_list().is_empty());
        }
        tokio::time::pause();
    }
}

/// An agent whose account reads "not installed" until its program is there, kept as the real ones
/// keep it.
#[derive(Clone)]
struct Kept(Definition);

impl Factory for Kept {
    fn create(&self, _: &Account, _: Option<PathBuf>) -> std::io::Result<Arc<dyn Agent>> {
        Ok(Arc::new(self.clone()))
    }
}
impl Adoption for Kept {
    fn accepts(&self, _: &Record, _: &BTreeMap<String, TurnNote>) -> bool {
        false
    }
    fn attach<'a>(
        &'a self,
        _: &'a Account,
        _: Record,
        _: BTreeMap<String, TurnNote>,
        _: Controller,
    ) -> AdapterCall<'a, ()> {
        Box::pin(async { unreachable!() })
    }
}
impl Agent for Kept {
    fn probe_account(
        &self,
    ) -> futures_util::future::BoxFuture<'_, Result<AccountStatus, CheckFailure>> {
        let installed = self.0.executable.exists();
        Box::pin(async move {
            Ok(AccountStatus {
                installed,
                signed_in: false,
                label: None,
                identity: None,
                label_describes_method: false,
                message: None,
                ended: false,
                unchecked: false,
            })
        })
    }
    fn keep_account(&self) -> Duration {
        Duration::from_secs(30)
    }
    fn models(&self, _: bool) -> AdapterCall<'_, Models> {
        Box::pin(async { Ok(Models::default()) })
    }
    fn shutdown(&self) -> AdapterCall<'_, ()> {
        Box::pin(async { Ok(()) })
    }
    fn program(&self) -> Option<Definition> {
        self.0.executable.exists().then(|| self.0.clone())
    }
}

/// The accounts are listed as "not installed", then the program is there: the next listing says
/// so at once, whichever agent it is, rather than repeat what it read before the install.
#[tokio::test]
async fn an_installed_agent_is_listed_as_installed_at_once() {
    for kind in [AgentKind::Codex, AgentKind::Claude, AgentKind::Antigravity] {
        let temp = tempfile::tempdir().unwrap();
        let prefix = temp.path().canonicalize().unwrap();
        let home = kuvo_store::home::Home::new(prefix.join("box")).unwrap();
        let exe = prefix.join("bin/agent");
        let kept = Kept(Definition {
            name: kind.display_name().into(),
            executable: exe.clone(),
            npm_package: None,
            native: None,
            early: None,
        });
        let (agents, _) = ResidentAgents::start(
            Runtime::for_home(&home),
            HashMap::from([(kind, Arc::new(kept) as Arc<dyn Factory>)]),
        )
        .await
        .unwrap();
        let rows = AccountRows::new(home.root().to_owned(), agents.clone());
        let provider = agents
            .roster()
            .all()
            .iter()
            .find(|entry| entry.account.kind == kind)
            .unwrap()
            .account
            .provider();
        let installed = async || {
            let roster = agents.roster();
            roster.find(&provider).unwrap().status(false).await.unwrap().installed
        };
        assert!(!installed().await);
        // (There already as the install begins, so no maker's installer runs here.)
        script(&exe, "echo 1.0.0");
        assert!(rows.install(&provider).await.map_err(|refused| refused.message).unwrap().installed);
        assert!(installed().await, "{kind:?} still reads as not installed");
    }
}
