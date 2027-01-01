//! Provider changes follow real connections, not unfinished added accounts.
use kuvo_agents::accounts::AgentKind;
use kuvo_store::home::Home;
use serde_json::Value;

fn known_sign_in(label: &str) -> kuvo_agents::account_check::AccountStatus {
    kuvo_agents::account_check::AccountStatus {
        installed: true,
        signed_in: true,
        label: Some(label.into()),
        identity: None,
        sign_in_ends_at: None,
        label_describes_method: false,
        message: None,
        ended: false,
        unchecked: false,
    }
}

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
    agents.sign_in_with_key(&added.provider(), "key".into(), None).await.unwrap();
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
    agents.sign_in_with_key(&signed.provider(), "key".into(), None).await.unwrap();
    analytics.flush().await;
    assert_eq!(changes().last().unwrap(), &("openai".into(), "connected".into()));
    agents.sign_out(&signed.provider()).await.unwrap();
    analytics.flush().await;
    assert_eq!(changes().last().unwrap(), &("openai".into(), "disconnected".into()));
}
