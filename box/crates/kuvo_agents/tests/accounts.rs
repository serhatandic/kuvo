// The real account index and account folders, with a disposable Kuvo home.
use kuvo_agents::accounts::{Accounts, AgentKind, Provider};
use kuvo_store::home::Home;
use serde_json::{Value, json};

/// A provider change is recorded when a sign-in actually connects or ends: signing in sends
/// `connected`, signing out or removing a signed-in added account sends `disconnected`, and
/// dropping an unfinished added account sends neither.
#[tokio::test]
async fn provider_changes_follow_real_sign_ins_not_unfinished_slots() {
    use futures_util::future::BoxFuture;
    use kuvo_agents::{
        account_check::{AccountStatus, CheckFailure},
        catalog::Models,
        hold::{Controller, Record, TurnNote},
        resident::ResidentAgents,
        roster::{Agent, Factory},
        runtime::{AdapterCall, Adoption, Runtime},
    };
    use std::{
        collections::{BTreeMap, HashMap},
        io,
        path::PathBuf,
        sync::Arc,
    };
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };

    struct Stand(PathBuf);
    impl Factory for Stand {
        fn create(&self, _: &kuvo_agents::accounts::Account, _: Option<PathBuf>) -> io::Result<Arc<dyn Agent>> {
            Ok(Arc::new(Stand(self.0.clone())))
        }
    }
    impl Agent for Stand {
        fn probe_account(&self) -> BoxFuture<'_, Result<AccountStatus, CheckFailure>> {
            Box::pin(async {
                let identity = std::fs::read_to_string(&self.0).ok();
                Ok(AccountStatus { signed_in: identity.is_some(), identity, ..known_sign_in("") })
            })
        }
        fn models(&self, _: bool) -> AdapterCall<'_, Models> {
            Box::pin(async { Ok(Models::default()) })
        }
        fn sign_in_with_key(&self, key: String) -> AdapterCall<'_, ()> {
            Box::pin(async move { std::fs::write(&self.0, key) })
        }
        fn sign_out(&self) -> AdapterCall<'_, ()> {
            Box::pin(async move {
                match std::fs::remove_file(&self.0) {
                    Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
                    _ => Ok(()),
                }
            })
        }
        fn shutdown(&self) -> AdapterCall<'_, ()> { Box::pin(async { Ok(()) }) }
    }
    impl Adoption for Stand {
        fn accepts(&self, _: &Record, _: &BTreeMap<String, TurnNote>) -> bool { false }
        fn attach<'a>(&'a self, _: &'a kuvo_agents::accounts::Account, _: Record, _: BTreeMap<String, TurnNote>, _: Controller) -> AdapterCall<'a, ()> {
            Box::pin(async { unreachable!("no held process") })
        }
    }

    let events = Arc::new(std::sync::Mutex::new(Vec::<Value>::new()));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://127.0.0.1:{}/analytics/v1/batch", listener.local_addr().unwrap().port());
    let kept = events.clone();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let kept = kept.clone();
            tokio::spawn(async move {
                let mut bytes = Vec::new();
                let mut buffer = [0u8; 8192];
                let body = loop {
                    let Ok(read) = stream.read(&mut buffer).await else { return };
                    if read == 0 { return; }
                    bytes.extend_from_slice(&buffer[..read]);
                    let text = String::from_utf8_lossy(&bytes).to_string();
                    if let Some((head, body)) = text.split_once("\r\n\r\n") {
                        let length: usize = head.lines().find_map(|line| line.to_ascii_lowercase().strip_prefix("content-length:").map(|n| n.trim().parse().unwrap())).unwrap_or(0);
                        if body.len() >= length { break body[..length].to_owned(); }
                    }
                };
                let batch: Value = serde_json::from_str(&body).unwrap();
                if let Some(list) = batch["events"].as_array() { kept.lock().unwrap().extend(list.iter().cloned()); }
                let _ = stream.write_all(b"HTTP/1.1 202 Accepted\r\ncontent-length: 2\r\nconnection: close\r\n\r\n{}").await;
            });
        }
    });

    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path().join("analytics");
    std::fs::create_dir_all(&folder).unwrap();
    let config = kuvo_telemetry::Config::from_env("0.8.1", move |name| match name {
        "KUVO_TEST_ANALYTICS_URL" => Some(url.clone()),
        "KUVO_TEST_ANALYTICS_BATCH_MS" => Some("0".into()),
        _ => None,
    });
    let (analytics, _) = kuvo_telemetry::Analytics::start(folder, config);
    analytics.change(None, true).await.unwrap();
    analytics.install();
    let changes = || {
        events.lock().unwrap().iter()
            .filter(|event| event["name"] == "provider_changed")
            .map(|event| (event["properties"]["provider"].as_str().unwrap().to_owned(), event["properties"]["change"].as_str().unwrap().to_owned()))
            .collect::<Vec<_>>()
    };

    let home = Home::new(temp.path().join("box")).unwrap();
    let runtime = Runtime::for_home(&home);
    let (agents, _) = ResidentAgents::start(runtime, HashMap::from([
        (AgentKind::Codex, Arc::new(Stand(temp.path().join("key"))) as Arc<dyn Factory>),
    ])).await.unwrap();

    let added = agents.add(AgentKind::Codex, None).await.unwrap();
    analytics.flush().await;
    assert!(changes().is_empty(), "an unfinished slot is not a connection yet");
    agents.sign_in_with_key(&added.provider(), "key".into()).await.unwrap();
    analytics.flush().await;
    assert_eq!(changes(), vec![("openai".into(), "connected".into())]);
    agents.remove(added.provider(), false).await.unwrap();
    analytics.flush().await;
    assert_eq!(changes(), vec![("openai".into(), "connected".into()), ("openai".into(), "disconnected".into())]);

    let unfinished = agents.add(AgentKind::Codex, None).await.unwrap();
    agents.remove(unfinished.provider(), true).await.unwrap();
    analytics.flush().await;
    assert_eq!(changes().len(), 2, "dropping an unfinished added account is no disconnect");

    let signed = agents.add(AgentKind::Codex, None).await.unwrap();
    agents.sign_in_with_key(&signed.provider(), "key".into()).await.unwrap();
    analytics.flush().await;
    assert_eq!(changes().last().unwrap(), &("openai".into(), "connected".into()));
    agents.sign_out(&signed.provider()).await.unwrap();
    analytics.flush().await;
    assert_eq!(changes().last().unwrap(), &("openai".into(), "disconnected".into()));
}

#[tokio::test]
async fn changes_to_an_added_account_leave_the_default_and_other_accounts_in_place() {
    let temp = tempfile::tempdir().unwrap();
    let home = Home::new(temp.path().to_owned()).unwrap();
    let runtime = kuvo_agents::runtime::Runtime::for_home(&home);
    let index = runtime.accounts();
    let path = home.root().join("agents/accounts.json");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(
        &path,
        serde_json::to_vec(
            &json!([{"kind":"claude","id":"legacy","folder":"claude/earlier","futureField":true}]),
        )
        .unwrap(),
    )
    .unwrap();
    let before = index.all().await.unwrap();
    assert_eq!(before.len(), 7);
    let providers: Vec<_> = before[..6]
        .iter()
        .map(|account| account.provider().to_string())
        .collect();
    assert_eq!(
        providers,
        [
            "claude-code",
            "codex-cli",
            "cursor",
            "grok-cli",
            "antigravity",
            "opencode-agent"
        ]
    );
    assert!(index.home(&before[0]).is_none());
    assert_eq!(
        index.home(&before[6]).unwrap(),
        home.root().join("agents/claude/earlier")
    );
    let added = index
        .add(AgentKind::Codex, Some(" Work ".into()))
        .await
        .unwrap();
    assert_eq!(added.label.as_deref(), Some("Work"));
    let folder = index.home(&added).unwrap();
    std::fs::write(folder.join("fixture"), b"private").unwrap();
    index
        .rename(added.provider(), Some(" Office ".into()))
        .await
        .unwrap();
    let reopened = Accounts::for_home(&home);
    let accounts = reopened.all().await.unwrap();
    assert_eq!(accounts[7].label.as_deref(), Some("Office"));
    let saved: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(saved[0], json!({"formatVersion":1}));
    assert_eq!(saved[1]["futureField"], true);
    assert!(
        reopened
            .remove(Provider::parse("codex-cli").unwrap())
            .await
            .unwrap()
            .is_none()
    );
    assert!(reopened.remove(added.provider()).await.unwrap().is_some());
    assert!(!folder.exists());
    assert_eq!(reopened.all().await.unwrap(), before);
}

#[tokio::test]
async fn future_account_index_keeps_its_bytes_on_read_and_write() {
    let temp = tempfile::tempdir().unwrap();
    let home = Home::new(temp.path().to_owned()).unwrap();
    let index = Accounts::for_home(&home);
    let path = home.root().join("agents/accounts.json");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let future = r#"[{"formatVersion":42},{"kind":"codex","id":"work"}]"#;
    std::fs::write(&path, future).unwrap();
    assert_eq!(
        index.all().await.unwrap_err().kind(),
        std::io::ErrorKind::InvalidData
    );
    assert!(index.add(AgentKind::Codex, None).await.is_err());
    assert_eq!(std::fs::read_to_string(path).unwrap(), future);
    assert!(!home.root().join("agents/codex").exists());
}

#[tokio::test]
async fn the_runtime_reads_a_saved_agent_session_directory_without_a_vendor_process() {
    let temp = tempfile::tempdir().unwrap();
    let home = Home::new(temp.path().to_owned()).unwrap();
    let runtime = kuvo_agents::runtime::Runtime::for_home(&home);
    let session = home.root().join("agents/sessions/ses_test");
    std::fs::create_dir_all(&session).unwrap();
    std::fs::write(
        session.join("session.json"),
        br#"{"formatVersion":1,"id":"ses_test","location":{"directory":"/project/folder"}} "#,
    )
    .unwrap();
    assert_eq!(
        runtime.session_folder("ses_test").await.unwrap().as_deref(),
        Some("/project/folder")
    );
    assert_eq!(runtime.session_folder("ses_missing").await.unwrap(), None);
    assert_eq!(
        runtime
            .session_folder("ses_test/../ses_test")
            .await
            .unwrap(),
        None
    );
}

/// Why a signed-out Claude Code row stays in Agents (#5578): an index that keeps only the added
/// Claude account still lists Claude Code's own sign-in, the computer's default folder, ahead of
/// it. (Accounts says that row quietly: `kuvo_work`'s account facts.)
#[tokio::test]
async fn an_agents_own_sign_in_is_listed_beside_the_accounts_added_to_the_index() {
    let temp = tempfile::tempdir().unwrap();
    let home = Home::new(temp.path().to_owned()).unwrap();
    let index = Accounts::for_home(&home);
    let added = index.add(AgentKind::Claude, None).await.unwrap();
    let saved: Value = serde_json::from_slice(&std::fs::read(home.root().join("agents/accounts.json")).unwrap()).unwrap();
    let kept: Vec<&str> = saved.as_array().unwrap().iter().filter_map(|each| each["id"].as_str()).collect();
    assert_eq!(kept, [added.id.as_str()], "only the added account is in the index");
    let listed: Vec<String> = index.all().await.unwrap().iter().filter(|account| account.kind == AgentKind::Claude).map(|account| account.provider().to_string()).collect();
    assert_eq!(listed, ["claude-code".to_owned(), added.provider().to_string()]);
}

fn known_sign_in(label: &str) -> kuvo_agents::account_check::AccountStatus {
    kuvo_agents::account_check::AccountStatus {
        installed: true,
        signed_in: true,
        label: Some(label.into()),
        identity: None,
        label_describes_method: false,
        message: None,
        ended: false,
        unchecked: false,
    }
}

#[tokio::test]
async fn help_can_read_only_an_already_observed_current_account() {
    use kuvo_agents::account_check::KnownAccount;
    let known = KnownAccount::new(std::time::Duration::from_secs(60));
    assert!(known.current().await.is_none());
    known.read(false, || async { Ok(known_sign_in("Work")) }).await.unwrap();
    assert_eq!(known.current().await, Some(known_sign_in("Work")));
    known.stale().await;
    assert!(known.current().await.is_none());
    known.read(false, || async { Ok(known_sign_in("Other")) }).await.unwrap();
    assert_eq!(known.current().await, Some(known_sign_in("Other")));
    known.reset().await;
    assert!(known.current().await.is_none());
}

#[tokio::test]
async fn the_last_sign_in_stays_visible_when_the_agent_cannot_answer() {
    use kuvo_agents::account_check::{CheckFailure, KnownAccount};
    let known = KnownAccount::new(std::time::Duration::ZERO);
    assert_eq!(
        known
            .read(false, || async { Ok(known_sign_in("Work")) })
            .await
            .unwrap(),
        known_sign_in("Work")
    );
    let old = known
        .read(false, || async { Err(CheckFailure::TimedOut) })
        .await
        .unwrap();
    assert_eq!(old.label.as_deref(), Some("Work"));
    assert!(old.signed_in && old.unchecked);
    assert_eq!(
        known
            .read(false, || async { panic!("A failed check is cached") })
            .await
            .unwrap(),
        old
    );
    let signed_out = known
        .read(true, || async {
            Ok(kuvo_agents::account_check::AccountStatus {
                signed_in: false,
                ..known_sign_in("Work")
            })
        })
        .await
        .unwrap();
    assert!(!signed_out.signed_in && !signed_out.unchecked);
}

#[tokio::test]
async fn a_probe_begun_before_sign_in_changed_cannot_restore_the_old_account() {
    use kuvo_agents::account_check::KnownAccount;
    use std::sync::{Arc, Mutex};
    use tokio::sync::oneshot;
    let known = Arc::new(KnownAccount::new(std::time::Duration::from_secs(60)));
    let (started, waiting) = oneshot::channel();
    let (release, released) = oneshot::channel();
    let in_flight = tokio::spawn({
        let known = known.clone();
        let old = Mutex::new(Some((started, released)));
        async move {
            known
                .read(false, || {
                    let previous = old.lock().unwrap().take();
                    async move {
                        if let Some((started, release)) = previous {
                            started.send(()).unwrap();
                            release.await.unwrap();
                            return Ok(known_sign_in("Old"));
                        }
                        Ok(known_sign_in("New"))
                    }
                })
                .await
        }
    });
    waiting.await.unwrap();
    known.reset().await;
    release.send(()).unwrap();
    assert_eq!(in_flight.await.unwrap().unwrap(), known_sign_in("New"));
}

#[tokio::test]
async fn a_late_sign_in_code_belongs_only_to_the_account_that_started_it() {
    use kuvo_agents::{
        runtime::AdapterCall,
        sign_in::{Attempt, Mode, Page, SignIns, Status},
    };
    use std::sync::{Arc, Mutex};
    use tokio::time::Instant;

    struct Fixture(Mutex<Status>);

    impl Attempt for Fixture {
        fn status(&self) -> Status {
            self.0.lock().unwrap().clone()
        }

        fn submit_code(&self, code: String) -> AdapterCall<'_, ()> {
            Box::pin(async move {
                assert_eq!(code, "fixture-code");
                *self.0.lock().unwrap() = Status::Complete;
                Ok(())
            })
        }

        fn cancel(&self) {
            *self.0.lock().unwrap() = Status::Expired;
        }
    }

    let provider = Provider::parse("codex-cli@work").unwrap();
    let other = Provider::parse("codex-cli").unwrap();
    let now = Instant::now();
    let mut flow = SignIns::default();
    let page = Page {
        url: String::new(),
        instructions: String::new(),
        mode: Mode::Auto,
        accepts_code: false,
        user_code: None,
    };
    let attempt = Arc::new(Fixture(Mutex::new(Status::Pending { page: page.clone() })));
    let method = kuvo_agents::sign_in::Method {
        kind: kuvo_telemetry::catalog::SignInMethod::Browser,
        plan: kuvo_telemetry::catalog::Plan::Subscription,
    };
    let id = flow.track(provider.clone(), attempt.clone(), now, method).unwrap();
    assert!(flow.waiting(now));
    assert!(flow.for_code(&provider, &id, now).is_err());
    let late = Status::Pending {
        page: Page {
            url: "https://example.invalid/test".into(),
            mode: Mode::Code,
            ..page
        },
    };
    *attempt.0.lock().unwrap() = late.clone();
    assert_eq!(flow.status(&provider, &id, now), Some(late));
    assert!(flow.status(&other, &id, now).is_none());
    assert!(!flow.cancel(&other, &id));
    flow.for_code(&provider, &id, now)
        .unwrap()
        .submit_code("fixture-code".into())
        .await
        .unwrap();
    assert_eq!(flow.status(&provider, &id, now), Some(Status::Complete));
    assert!(flow.status(&provider, &id, now).is_none());
    assert!(!flow.waiting(now));
}

#[tokio::test]
async fn a_failed_model_refresh_withholds_only_that_accounts_catalog_until_confirmed_again() {
    use futures_util::future::BoxFuture;
    use kuvo_agents::{
        account_check::{AccountStatus, CheckFailure},
        catalog::{Model, Models},
        hold::{Controller, Record, TurnNote},
        roster::{Agent, Factory, Roster},
        runtime::{AdapterCall, Adoption},
    };
    use std::{
        collections::{BTreeMap, HashMap},
        io,
        path::PathBuf,
        sync::Arc,
    };

    struct FactoryFixture;
    struct Fixture {
        added: bool,
    }

    impl Factory for FactoryFixture {
        fn create(
            &self,
            account: &kuvo_agents::accounts::Account,
            home: Option<PathBuf>,
        ) -> io::Result<Arc<dyn Agent>> {
            assert_eq!(home.is_some(), account.id != "default");
            Ok(Arc::new(Fixture {
                added: home.is_some(),
            }))
        }
    }

    impl Agent for Fixture {
        fn probe_account(&self) -> BoxFuture<'_, Result<AccountStatus, CheckFailure>> {
            Box::pin(async { Ok(known_sign_in("Fixture")) })
        }

        fn models(&self, refresh: bool) -> AdapterCall<'_, Models> {
            Box::pin(async move {
                if self.added && refresh {
                    return Err(io::Error::other("fixture catalog offline"));
                }
                let id = if self.added {
                    "work-model"
                } else {
                    "own-model"
                };
                Ok(Models {
                    complete: true,
                    generation: None,
                    models: vec![Model {
                        id: id.into(),
                        name: id.into(),
                        aliases: vec!["preferred".into()],
                        efforts: Vec::new(),
                        default_effort: None,
                        speeds: Vec::new(),
                        hidden: false,
                        retiring: false,
                        provisional: false,
                        context: None,
                    }],
                    ..Default::default()
                })
            })
        }

        fn shutdown(&self) -> AdapterCall<'_, ()> {
            Box::pin(async { Ok(()) })
        }
    }

    impl Adoption for Fixture {
        fn accepts(&self, _: &Record, _: &BTreeMap<String, TurnNote>) -> bool {
            false
        }

        fn attach<'a>(
            &'a self,
            _: &'a kuvo_agents::accounts::Account,
            _: Record,
            _: BTreeMap<String, TurnNote>,
            _: Controller,
        ) -> AdapterCall<'a, ()> {
            Box::pin(async { unreachable!("this fixture has no held process") })
        }
    }

    let temp = tempfile::tempdir().unwrap();
    let home = Home::new(temp.path().to_owned()).unwrap();
    let accounts = Accounts::for_home(&home);
    let added = accounts
        .add(AgentKind::Codex, Some("Work".into()))
        .await
        .unwrap();
    let factories = HashMap::from([(
        AgentKind::Codex,
        Arc::new(FactoryFixture) as Arc<dyn Factory>,
    )]);
    let mut roster = Roster::default();
    roster.reconcile(&accounts, &factories).await.unwrap();
    let before = roster.catalog(false).await;
    assert_eq!(before[0].models.as_ref().unwrap().models[0].id, "own-model");
    assert_eq!(
        before[1].models.as_ref().unwrap().models[0].id,
        "work-model"
    );

    accounts
        .rename(added.provider(), Some("Office".into()))
        .await
        .unwrap();
    roster.reconcile(&accounts, &factories).await.unwrap();
    let failed = roster.catalog(true).await;
    assert_eq!(failed[1].account.label.as_deref(), Some("Office"));
    assert!(!failed[0].unavailable);
    assert!(failed[1].unavailable);
    assert!(failed[1].models.is_none());
    assert_eq!(failed[0].models.as_ref().unwrap().models[0].id, "own-model");
    let confirmed = roster.catalog(false).await;
    assert_eq!(confirmed[1].models.as_ref().unwrap().models[0].id, "work-model");
    assert_eq!(confirmed[1].models.as_ref().unwrap().models[0].aliases, ["preferred"]);

    roster
        .find(&added.provider())
        .unwrap()
        .credentials_changed()
        .await;
    let changed = roster.catalog(true).await;
    assert!(changed[1].models.is_none());
    assert_eq!(
        changed[0].models.as_ref().unwrap().models[0].id,
        "own-model"
    );
}

/// A stand-in whose sign-in is `who` in a file of its own, as an agent's sign-in file is.
#[tokio::test]
async fn a_sign_in_made_or_ended_outside_kuvo_is_seen_and_a_renewed_one_is_not_news() {
    use futures_util::future::BoxFuture;
    use kuvo_agents::{
        account_check::{AccountStatus, CheckFailure},
        catalog::Models,
        hold::{Controller, Record, TurnNote},
        resident::ResidentAgents,
        roster::{Agent, Factory},
        runtime::{AdapterCall, Adoption, Runtime},
    };
    use std::{
        collections::{BTreeMap, HashMap},
        io,
        path::PathBuf,
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
        time::Duration,
    };

    struct Stand {
        file: PathBuf,
        moved: Arc<AtomicUsize>,
    }
    impl Factory for Stand {
        fn create(&self, _: &kuvo_agents::accounts::Account, _: Option<PathBuf>) -> io::Result<Arc<dyn Agent>> {
            Ok(Arc::new(Stand { file: self.file.clone(), moved: self.moved.clone() }))
        }
    }
    impl Agent for Stand {
        fn probe_account(&self) -> BoxFuture<'_, Result<AccountStatus, CheckFailure>> {
            Box::pin(async {
                let saved: Option<Value> = std::fs::read(&self.file)
                    .ok()
                    .and_then(|bytes| serde_json::from_slice(&bytes).ok());
                let who = saved.and_then(|saved| saved["who"].as_str().map(str::to_owned));
                Ok(AccountStatus {
                    signed_in: who.is_some(),
                    identity: who.clone(),
                    label: who,
                    ..known_sign_in("")
                })
            })
        }
        fn models(&self, _: bool) -> AdapterCall<'_, Models> {
            Box::pin(async { Ok(Models::default()) })
        }
        fn keep_account(&self) -> Duration {
            Duration::from_secs(30)
        }
        fn sign_in_files(&self) -> Vec<PathBuf> {
            vec![self.file.clone()]
        }
        fn sign_in_changed(&self) -> AdapterCall<'_, ()> {
            Box::pin(async {
                self.moved.fetch_add(1, Ordering::SeqCst);
                Ok(())
            })
        }
        fn shutdown(&self) -> AdapterCall<'_, ()> {
            Box::pin(async { Ok(()) })
        }
    }
    impl Adoption for Stand {
        fn accepts(&self, _: &Record, _: &BTreeMap<String, TurnNote>) -> bool {
            false
        }
        fn attach<'a>(
            &'a self,
            _: &'a kuvo_agents::accounts::Account,
            _: Record,
            _: BTreeMap<String, TurnNote>,
            _: Controller,
        ) -> AdapterCall<'a, ()> {
            Box::pin(async { unreachable!("no held process") })
        }
    }

    let temp = tempfile::tempdir().unwrap();
    let home = Home::new(temp.path().join("box")).unwrap();
    let file = temp.path().join("agent/auth.json");
    let moved = Arc::new(AtomicUsize::new(0));
    let factory = Stand { file: file.clone(), moved: moved.clone() };
    let (agents, _) = ResidentAgents::start(
        Runtime::for_home(&home),
        HashMap::from([(AgentKind::Codex, Arc::new(factory) as Arc<dyn Factory>)]),
    )
    .await
    .unwrap();
    let agents = agents.with_feed(kuvo_agents::feed::Feed::default());
    let mut told = agents.feed().subscribe();
    let entry = agents.roster().all()[0].clone();
    let who = || async { entry.status(false).await.unwrap().identity };
    // (Kept for half a minute: only a change seen says otherwise.)
    assert_eq!(who().await, None);
    agents.follow_sign_ins();
    let hub = kuvo_os::watch::WatchHub::default();
    for _ in 0..200 {
        if hub.watched_folders().await.unwrap() > 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let news = async |told: &mut tokio::sync::broadcast::Receiver<_>| {
        tokio::time::timeout(Duration::from_secs(5), told.recv())
            .await
            .map(|event: Result<kuvo_agents::feed::FeedEvent, _>| event.unwrap())
    };

    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, r#"{"who":"you","token":"one"}"#).unwrap();
    let event = news(&mut told).await.expect("the outside sign-in was never said");
    assert_eq!(event.kind, "kuvo.agent.account.changed");
    assert_eq!(event.data["integrationID"], "codex-cli");
    assert_eq!(who().await.as_deref(), Some("you"));
    assert_eq!(moved.load(Ordering::SeqCst), 1);

    // Renewed: the same sign-in, said by nothing.
    std::fs::write(&file, r#"{"who":"you","token":"two"}"#).unwrap();
    assert!(news(&mut told).await.is_err(), "a renewed sign-in was taken for a new one");
    assert_eq!(moved.load(Ordering::SeqCst), 1);

    std::fs::remove_file(&file).unwrap();
    news(&mut told).await.expect("the outside sign-out was never said");
    assert_eq!(who().await, None);
    assert_eq!(moved.load(Ordering::SeqCst), 2);
}

/// The resident uses the maker's account identity, not the user's label, to
/// settle a new sign-in. The stand-in has an independent sign-in file per slot.
#[tokio::test]
async fn adding_the_same_sign_in_refuses_it_without_changing_the_first_account() {
    use futures_util::future::BoxFuture;
    use kuvo_agents::{
        account_check::{AccountStatus, CheckFailure},
        catalog::Models,
        hold::{Controller, Record, TurnNote},
        resident::ResidentAgents,
        roster::{Agent, Factory, PlanSignIn},
        runtime::{AdapterCall, Adoption, Runtime},
        sign_in::{Attempt, Mode, Page, Request, Status},
    };
    use std::{collections::{BTreeMap, HashMap}, io, path::PathBuf, sync::Arc};

    #[derive(Default)]
    struct CancelGate {
        started: tokio::sync::Notify,
        release: tokio::sync::Notify,
    }
    struct Stand(PathBuf, Arc<std::sync::atomic::AtomicUsize>, Arc<CancelGate>);
    struct Login {
        file: PathBuf,
        status: std::sync::Mutex<Status>,
        terminal: tokio::sync::Notify,
        cancellation: Arc<CancelGate>,
    }
    impl Attempt for Login {
        fn status(&self) -> Status { self.status.lock().unwrap().clone() }
        fn terminal(&self) -> AdapterCall<'_, Status> {
            Box::pin(async {
                loop {
                    let next = self.terminal.notified();
                    tokio::pin!(next);
                    next.as_mut().enable();
                    let status = self.status();
                    if !matches!(status, Status::Pending { .. }) { return Ok(status); }
                    next.await;
                }
            })
        }
        fn submit_code(&self, fake_identity: String) -> AdapterCall<'_, ()> {
            Box::pin(async move {
                std::fs::write(&self.file, fake_identity)?;
                *self.status.lock().unwrap() = Status::Complete;
                self.terminal.notify_waiters();
                Ok(())
            })
        }
        fn cancel(&self) {}
        fn cancel_and_wait(&self) -> AdapterCall<'_, ()> {
            Box::pin(async {
                self.cancellation.started.notify_one();
                self.cancellation.release.notified().await;
                // A native writer can still touch its own file up to the
                // point where cancellation is acknowledged.
                std::fs::write(&self.file, "unfinished-fixture")?;
                Ok(())
            })
        }
    }
    impl Factory for Stand {
        fn create(&self, _: &kuvo_agents::accounts::Account, folder: Option<PathBuf>) -> io::Result<Arc<dyn Agent>> {
            Ok(Arc::new(Stand(folder.unwrap_or_else(|| self.0.clone()).join("who"), self.1.clone(), self.2.clone())))
        }
    }
    impl Agent for Stand {
        fn probe_account(&self) -> BoxFuture<'_, Result<AccountStatus, CheckFailure>> {
            Box::pin(async {
                let identity = std::fs::read_to_string(&self.0).ok();
                Ok(AccountStatus { signed_in: identity.is_some(), identity, ..known_sign_in("Shared display name") })
            })
        }
        fn plan_sign_in(&self) -> BoxFuture<'_, Option<PlanSignIn>> {
            Box::pin(async {
                let identity = std::fs::read_to_string(&self.0).ok()?;
                Some(PlanSignIn { mark: identity.clone(), identity, login: None })
            })
        }
        fn models(&self, _: bool) -> AdapterCall<'_, Models> {
            Box::pin(async { Ok(Models::default()) })
        }
        fn sign_in(&self, _: Request) -> AdapterCall<'_, Arc<dyn Attempt>> {
            Box::pin(async {
                Ok(Arc::new(Login {
                    file: self.0.clone(),
                    status: std::sync::Mutex::new(Status::Pending { page: Page {
                        url: "https://example.invalid/sign-in".into(), instructions: "Fixture".into(),
                        mode: Mode::Code, accepts_code: true, user_code: None,
                    }}),
                    terminal: tokio::sync::Notify::new(),
                    cancellation: self.2.clone(),
                }) as Arc<dyn Attempt>)
            })
        }
        fn key_identity<'a>(&'a self, key: &'a str) -> BoxFuture<'a, Option<String>> {
            Box::pin(async move { Some(key.to_owned()) })
        }
        fn sign_in_with_key(&self, fake_identity: String) -> AdapterCall<'_, ()> {
            Box::pin(async move {
                self.1.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                std::fs::write(&self.0, fake_identity)
            })
        }
        fn shutdown(&self) -> AdapterCall<'_, ()> { Box::pin(async { Ok(()) }) }
    }
    impl Adoption for Stand {
        fn accepts(&self, _: &Record, _: &BTreeMap<String, TurnNote>) -> bool { false }
        fn attach<'a>(&'a self, _: &'a kuvo_agents::accounts::Account, _: Record, _: BTreeMap<String, TurnNote>, _: Controller) -> AdapterCall<'a, ()> {
            Box::pin(async { unreachable!("no held process") })
        }
    }
    let temp = tempfile::tempdir().unwrap();
    let home = Home::new(temp.path().join("box")).unwrap();
    let own = temp.path().join("own");
    std::fs::create_dir_all(&own).unwrap();
    std::fs::write(own.join("who"), "workspace-one").unwrap();
    let runtime = Runtime::for_home(&home);
    let index = runtime.accounts().clone();
    let writes = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let cancellation = Arc::new(CancelGate::default());
    let (agents, _) = ResidentAgents::start(runtime, HashMap::from([
        (AgentKind::Codex, Arc::new(Stand(own.clone(), writes.clone(), cancellation.clone())) as Arc<dyn Factory>)
    ])).await.unwrap();

    let different = agents.add(AgentKind::Codex, Some("Shared display name".into())).await.unwrap();
    assert!(index.all().await.unwrap().iter().all(|row| row.provider() != different.provider()), "the slot isn't persisted before sign-in");
    agents.sign_in_with_key(&different.provider(), "workspace-two".into()).await.unwrap();
    assert!(index.all().await.unwrap().iter().any(|row| row.provider() == different.provider()));
    let saved = std::fs::read(home.root().join("agents/accounts.json")).unwrap();
    let duplicate = agents.add(AgentKind::Codex, Some("Another display name".into())).await.unwrap();
    let refused = agents.sign_in_with_key(&duplicate.provider(), "workspace-one".into()).await.unwrap_err();
    assert_eq!(refused.to_string(), "That account is already added on this computer.");
    assert_eq!(writes.load(std::sync::atomic::Ordering::SeqCst), 1, "the duplicate's native key must not be written");
    assert_eq!(std::fs::read(home.root().join("agents/accounts.json")).unwrap(), saved);
    assert!(agents.roster().find(&duplicate.provider()).is_some(), "the user can enter a different key");
    assert!(index.all().await.unwrap().iter().all(|row| row.provider() != duplicate.provider()));
    agents.remove(duplicate.provider(), true).await.unwrap();
    assert!(agents.roster().find(&duplicate.provider()).is_none());
    assert_eq!(std::fs::read_to_string(own.join("who")).unwrap(), "workspace-one");
    assert_eq!(std::fs::read_to_string(index.home(&different).unwrap().join("who")).unwrap(), "workspace-two");

    // The browser sign-in is also settled on the resident without a status poll.
    let duplicate = agents.add(AgentKind::Codex, None).await.unwrap();
    let mut changed = agents.feed().subscribe();
    let attempt = agents.start_sign_in(&duplicate.provider(), Request {
        method: "chatgpt".into(), remote: false, browser_return: false,
    }).await.unwrap();
    assert!(agents.start_sign_in(&duplicate.provider(), Request {
        method: "chatgpt".into(), remote: false, browser_return: false,
    }).await.is_err(), "one provisional slot cannot start a second sign-in");
    agents.submit_code(&duplicate.provider(), &attempt.id, "workspace-two".into()).await.unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let event = changed.recv().await.unwrap();
            if event.kind == "kuvo.agent.account.changed" {
                assert_eq!(event.data["integrationID"], duplicate.provider().to_string());
                break;
            }
        }
    }).await.unwrap();
    assert!(agents.roster().find(&duplicate.provider()).is_none(), "the resident settles before the client asks");
    assert_eq!(std::fs::read(home.root().join("agents/accounts.json")).unwrap(), saved, "the duplicate's account record was never written");
    for _ in 0..2 {
        assert_eq!(agents.sign_in_status(&duplicate.provider(), &attempt.id).await.unwrap(),
            Status::Failed { message: "That account is already added on this computer.".into() });
    }
    assert_eq!(std::fs::read_to_string(index.home(&different).unwrap().join("who")).unwrap(), "workspace-two");
    // Closing an already-refused browser sheet can clean up twice.
    agents.remove(duplicate.provider(), true).await.unwrap();

    let unfinished = agents.add(AgentKind::Codex, None).await.unwrap();
    let folder = index.home(&unfinished).unwrap();
    agents.start_sign_in(&unfinished.provider(), Request {
        method: "chatgpt".into(), remote: false, browser_return: false,
    }).await.unwrap();
    let close = tokio::spawn({
        let agents = agents.clone();
        let provider = unfinished.provider();
        async move { agents.remove(provider, true).await }
    });
    tokio::time::timeout(std::time::Duration::from_secs(5), cancellation.started.notified()).await.unwrap();
    assert!(folder.is_dir(), "the stage must stay until its native writer finishes");
    assert!(!close.is_finished());
    cancellation.release.notify_one();
    tokio::time::timeout(std::time::Duration::from_secs(5), close).await.unwrap().unwrap().unwrap();
    assert!(!folder.exists());
    assert_eq!(std::fs::read(home.root().join("agents/accounts.json")).unwrap(), saved);
}
