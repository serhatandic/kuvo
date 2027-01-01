#![cfg(unix)]

#[path = "../../../test/program.rs"]
mod test_program;

use kuvo_agents::{
    account_check::{AccountStatus, CheckFailure},
    account_rows::{AccountRows, Versions},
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
    test_program::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).unwrap();
}

#[tokio::test]
async fn resident_checks_and_retires_update_notices_without_accounts_page() {
    let temp = tempfile::tempdir().unwrap();
    let prefix = temp.path().canonicalize().unwrap();
    let home = kuvo_store::home::Home::new(prefix.join("box")).unwrap();
    let exe = prefix.join("Cellar/codex/1/bin/codex");
    let ran = prefix.join("ran");
    script(&exe, &format!("echo codex >> '{}'; echo 1.0.0", ran.display()));
    script(
        &prefix.join("bin/brew"),
        &format!(
            "echo brew >> '{}'; case \"$1\" in --prefix) echo '{}' ;; info) echo '{{\"formulae\":[{{\"versions\":{{\"stable\":\"2.0.0\"}}}}]}}' ;; *) exit 1 ;; esac",
            ran.display(),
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
    // Starting alone runs nothing, and tells nothing of what isn't known.
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!ran.exists());
    assert!(heard.try_recv().is_err());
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
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(5 * 60)).await;
    tokio::time::resume();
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

/// A program too busy to say its version (its computer just started, say) hasn't said that it's up to
/// date: it's asked again soon, with nobody looking, less often each time it doesn't answer. Once it
/// does, its update is offered, and that answer counts as long as any.
#[tokio::test]
async fn a_program_that_didnt_say_its_version_is_asked_again_soon_and_its_update_offered() {
    const MINUTE: Duration = Duration::from_secs(60);
    let temp = tempfile::tempdir().unwrap();
    let prefix = temp.path().canonicalize().unwrap();
    let home = kuvo_store::home::Home::new(prefix.join("box")).unwrap();
    let exe = prefix.join("Cellar/codex/1/bin/codex");
    let (busy, asked) = (prefix.join("busy"), prefix.join("asked"));
    std::fs::write(&busy, "").unwrap();
    script(&exe, &format!("echo asked >> '{}'; [ ! -e '{}' ] || exit 1; echo 1.0.0", asked.display(), busy.display()));
    script(
        &prefix.join("bin/brew"),
        &format!(
            "case \"$1\" in --prefix) echo '{}' ;; info) echo '{{\"formulae\":[{{\"versions\":{{\"stable\":\"2.0.0\"}}}}]}}' ;; *) exit 1 ;; esac",
            prefix.display()
        ),
    );
    let stand = Stand(Definition { name: "Codex".into(), executable: exe, npm_package: None, native: None, early: None });
    let (agents, _) = ResidentAgents::start(Runtime::for_home(&home), HashMap::from([(AgentKind::Codex, Arc::new(stand) as Arc<dyn Factory>)]))
        .await
        .unwrap();
    let rows = AccountRows::new(home.root().to_owned(), agents.with_feed(Feed::default()));
    let notices = UpdateNotices::new(&home.root().join("agents"));
    let times = || std::fs::read_to_string(&asked).unwrap_or_default().lines().count();
    // What its last check found, `ago` longer ago: the time that passes here passes for it too.
    let checked = |ago: Duration| {
        let file = std::fs::read_dir(home.root().join("run/agents/program-cache")).ok()?.map(|file| file.unwrap().path()).find(|path| path.extension().is_some_and(|kind| kind == "json"))?;
        let check: serde_json::Value = serde_json::from_slice(&std::fs::read(&file).ok()?).ok()?;
        if !ago.is_zero() {
            let mut check = check.clone();
            check["at"] = (check["at"].as_u64().unwrap() - ago.as_millis() as u64).into();
            let moved = prefix.join("moved");
            std::fs::write(&moved, check.to_string()).unwrap();
            std::fs::rename(moved, file).unwrap();
        }
        Some(check)
    };
    // When it's asked again, as time goes by ten seconds at a time, and the version that check found.
    // `asks`: how often it's run for it (the first time also to see that it starts at all). Time
    // stands still from then until the check is kept, so a slow computer changes nothing.
    let asked_again = async |asks: usize| {
        const STEP: Duration = Duration::from_secs(10);
        let (before, began) = (times(), tokio::time::Instant::now());
        while times() == before {
            assert!(began.elapsed() < 60 * MINUTE, "it isn't asked again in {:?}", began.elapsed());
            checked(STEP);
            tokio::time::pause();
            tokio::time::advance(STEP).await;
            tokio::time::resume();
            // (Real time for the asking to start, after each step of the clock.)
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let (at, since) = (tokio::time::Instant::now(), std::time::Instant::now());
        loop {
            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64;
            // (The check before is a step older at least.)
            if times() == before + asks
                && let Some(check) = checked(Duration::ZERO)
                && check["at"].as_u64().unwrap() + STEP.as_millis() as u64 > now
            {
                return (at, check["value"]["installed"].clone());
            }
            assert!(since.elapsed() < Duration::from_secs(20), "asked {} times: {:?}", times() - before, checked(Duration::ZERO));
            // (Looked at again until the check is kept.)
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };

    let (first, version) = asked_again(2).await;
    assert!(version.is_null());
    let (second, version) = asked_again(1).await;
    assert!(version.is_null() && second - first >= MINUTE, "{version} after {:?}", second - first);
    assert!(notices.bell_list().is_empty());
    std::fs::remove_file(&busy).unwrap();
    let (third, version) = asked_again(1).await;
    assert!(version == "1.0.0" && third - second >= 5 * MINUTE, "{version} after {:?}", third - second);
    let since = std::time::Instant::now();
    while notices.bell_list().is_empty() {
        assert!(since.elapsed() < Duration::from_secs(20), "{:?}", checked(Duration::ZERO));
        // (Looked at again until the bell has it.)
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(serde_json::to_value(notices.bell_list()).unwrap()[0]["version"], "2.0.0");
    // Its answer is kept: looking at the accounts doesn't ask it again.
    let said = times();
    assert_eq!(rows.list(false).await[0]["metadata"]["version"], "1.0.0");
    assert_eq!(times(), said);
}

/// Started again, a program is what its last check found, however long ago: it isn't run for that.
#[tokio::test]
async fn a_start_lists_what_the_last_check_found_and_runs_nothing() {
    let temp = tempfile::tempdir().unwrap();
    let prefix = temp.path().canonicalize().unwrap();
    let home = kuvo_store::home::Home::new(prefix.join("box")).unwrap();
    let (exe, ran) = (prefix.join("bin/codex"), prefix.join("ran"));
    script(&exe, &format!("echo codex >> '{}'; echo 1.0.0", ran.display()));
    let start = async || {
        let stand = Stand(Definition { name: "Codex".into(), executable: exe.clone(), npm_package: None, native: None, early: None });
        let factories = HashMap::from([(AgentKind::Codex, Arc::new(stand) as Arc<dyn Factory>)]);
        let (agents, _) = ResidentAgents::start(Runtime::for_home(&home), factories).await.unwrap();
        let agents = agents.with_feed(Feed::default());
        let heard = agents.feed().subscribe();
        (AccountRows::new(home.root().to_owned(), agents), heard)
    };
    let version = async |rows: &AccountRows| rows.list_deferred(Versions::Known).await[0]["metadata"]["version"].clone();

    let (rows, _) = start().await;
    assert!(version(&rows).await.is_null());
    // (Someone opens Accounts, which looks.)
    assert_eq!(rows.list(false).await[0]["metadata"]["version"], "1.0.0");
    assert_eq!(std::fs::read_to_string(&ran).unwrap(), "codex\n");
    drop(rows);
    let checks = home.root().join("run/agents/program-cache");
    for file in std::fs::read_dir(checks).unwrap().map(|file| file.unwrap().path()).filter(|file| file.is_file()) {
        let mut check: serde_json::Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        check["at"] = 1.into();
        std::fs::write(file, check.to_string()).unwrap();
    }

    let (rows, mut heard) = start().await;
    let told = tokio::time::timeout(Duration::from_secs(10), heard.recv()).await.unwrap().unwrap();
    assert_eq!(told.kind, "integration.updated");
    assert_eq!(version(&rows).await, "1.0.0");
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(std::fs::read_to_string(&ran).unwrap(), "codex\n");
    drop(rows);

    // Another program since: what's known of the one before says nothing of it.
    script(&exe, &format!("echo codex >> '{}'; echo 2.0.0 # newer", ran.display()));
    let (rows, _) = start().await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(version(&rows).await.is_null());
    assert_eq!(std::fs::read_to_string(&ran).unwrap(), "codex\n");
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
                sign_in_ends_at: None,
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

/// What the setup's other computers say of this one's agent: listed anew, without starting its
/// program, each time its accounts are told to have changed, and never in between.
struct Elsewhere {
    said: tokio::sync::watch::Receiver<serde_json::Value>,
}

impl Elsewhere {
    fn of(rows: &AccountRows) -> Self {
        let (tell, said) = tokio::sync::watch::channel(serde_json::Value::Null);
        let (rows, mut heard) = (rows.clone(), rows.feed().subscribe());
        tokio::spawn(async move {
            while let Ok(event) = heard.recv().await {
                if event.kind == "integration.updated" {
                    let listed = rows.list_deferred(Versions::Known).await;
                    if tell.send(listed[0]["metadata"].clone()).is_err() { return }
                }
            }
        });
        Self { said }
    }

    async fn says(&mut self, what: &str, so: impl FnMut(&serde_json::Value) -> bool) {
        let heard = tokio::time::timeout(Duration::from_secs(10), self.said.wait_for(so)).await.map(|said| said.is_ok());
        assert!(matches!(heard, Ok(true)), "{what}: {}", *self.said.borrow());
    }
}

/// A newer version is known here a moment after its update ended, or after somebody updated the
/// program in a terminal: the other computers hear of it then, not only of the update.
#[tokio::test]
async fn the_other_computers_hear_what_an_update_came_to() {
    let temp = tempfile::tempdir().unwrap();
    let prefix = temp.path().canonicalize().unwrap();
    let home = kuvo_store::home::Home::new(prefix.join("box")).unwrap();
    let exe = prefix.join("Cellar/codex/1/bin/codex");
    let to = prefix.join("upgrade-to");
    script(&exe, "echo 1.0.0");
    // (The program is in place a while before its installer is done, as an installer's is.)
    script(
        &prefix.join("bin/brew"),
        &format!(
            "case \"$1\" in --prefix) echo '{prefix}' ;; info) echo '{{\"formulae\":[{{\"versions\":{{\"stable\":\"2.0.0\"}}}}]}}' ;; \
             upgrade) [ -f '{to}' ] || exit 1; cp '{to}' '{exe}'; sleep 1 ;; *) exit 1 ;; esac",
            prefix = prefix.display(), to = to.display(), exe = exe.display(),
        ),
    );
    let stand = Stand(Definition { name: "Codex".into(), executable: exe.clone(), npm_package: None, native: None, early: None });
    let (agents, _) = ResidentAgents::start(Runtime::for_home(&home), HashMap::from([(AgentKind::Codex, Arc::new(stand) as Arc<dyn Factory>)]))
        .await
        .unwrap();
    let agents = agents.with_feed(Feed::default());
    let codex = agents.roster().all()[0].account.provider();
    let rows = AccountRows::new(home.root().to_owned(), agents);
    let mut elsewhere = Elsewhere::of(&rows);
    rows.list(false).await;
    elsewhere.says("its first version", |said| said["version"] == "1.0.0" && said["outdated"] == true).await;

    // One that fails leaves it as it was, and says so.
    rows.update(&codex).map_err(|refused| refused.message).unwrap();
    elsewhere.says("an update that failed", |said| said["programUpdate"]["state"] == "failed" && said["version"] == "1.0.0" && said["outdated"] == true).await;

    script(&to, "echo 2.0.0 # updated");
    rows.update(&codex).map_err(|refused| refused.message).unwrap();
    elsewhere.says("an update from Kuvo", |said| said["version"] == "2.0.0" && said["outdated"] != true).await;

    // Changed in a terminal.
    script(&exe, "echo 1.5.0 # by hand");
    elsewhere.says("one made outside Kuvo", |said| said["version"] == "1.5.0" && said["outdated"] == true).await;
}
