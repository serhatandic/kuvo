//! A bot's Seen route uses the real conversation store and list. Delay the list's notification
//! of a finished answer by keeping the fixture store outside the list's watched directory.

use super::sessions::Inventory;
use http::{HeaderMap, Method, StatusCode};
use http_body_util::BodyExt;
use kuvo_agents::session_store::SessionStore;
use kuvo_engine::Engine;
use kuvo_peers::{
    directory::Roster,
    setup_lists::{ResidentPeers, system_clock},
};
use kuvo_server::{Caller, DispatchRequest, LineTiming, LocalOrigin, Registry, Transport};
use kuvo_work::{
    bots::{Bots, Setting, setup::NoSetup},
    wakes::Wakes,
};
use serde_json::json;
use std::{sync::Arc, time::Duration};
use tokio_util::sync::CancellationToken;

#[tokio::test]
async fn seeing_a_bot_reads_the_answer_even_before_the_list_hears_it_ended() {
    let scratch = tempfile::tempdir().unwrap();
    let home = scratch.path();
    let folder = home.join("bots/bot_scout");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(
        folder.join("bot.json"),
        json!({
            "kuvo": 1, "id": "bot_scout", "name": "Scout"
        })
        .to_string(),
    )
    .unwrap();
    std::fs::write(folder.join("session"), "ses_scout").unwrap();
    std::fs::write(folder.join("via"), "bridge").unwrap();

    let store_path = home.join("fixture-sessions");
    let store = SessionStore::new(store_path.clone());
    let header = json!({
        "id": "ses_scout", "title": "Scout", "location": {"directory": folder},
        "time": {"created": 100, "updated": 200, "idle": 200},
        "metadata": {"kuvo": {"bot": "bot_scout"}}
    });
    store
        .create(header.as_object().unwrap().clone())
        .await
        .unwrap();
    let engine = Engine::new(home.to_owned(), Default::default())
        .unwrap()
        .with_agent_sessions(Arc::new(Inventory {
            store: store.clone(),
            running: None,
            home: home.to_owned(),
            agents: None,
            opencode: None,
            events: Default::default(),
        }));
    let mut registry = Registry::new();
    let mut list = engine.register(&mut registry);
    let peers = ResidentPeers::start(
        home,
        Roster {
            here: None,
            name: "Fixture".into(),
            main: None,
            members: Vec::new(),
        },
        None,
        None,
        false,
        Arc::new(system_clock),
    )
    .await
    .unwrap();
    let bots = Bots::new(
        Setting {
            home: home.to_owned(),
            account: home.to_owned(),
            name: "Fixture".into(),
            is_mac: false,
        },
        Wakes::new(home, engine.clone()),
        peers.reader(),
        list.clone(),
        engine,
        Arc::new(NoSetup),
    );
    bots.register(&mut registry);
    let dispatcher = registry.build(LineTiming::default());

    // Wait for the list to learn the previous unread point, then let the next answer end before
    // delivering the directory change. The list stays at 200 while the conversation is at 300.
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if list
                .catalog()
                .row("ses_scout")
                .and_then(|row| row.fact("unread"))
                == Some(&json!(200))
            {
                break;
            }
            assert!(list.changed().await);
        }
    })
    .await
    .unwrap();
    let file = store_path.join("ses_scout/session.json");
    let mut saved: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    saved["time"]["idle"] = json!(300);
    saved["time"]["updated"] = json!(300);
    kuvo_store::files::write_atomic(&file, saved.to_string().as_bytes()).unwrap();
    assert_eq!(
        list.catalog().row("ses_scout").unwrap().fact("unread"),
        Some(&json!(200))
    );

    let answer = dispatcher
        .dispatch(
            DispatchRequest {
                method: Method::POST,
                path: "kuvo/bots/bot_scout/seen".into(),
                headers: HeaderMap::new(),
                body: "{}".into(),
                caller: Caller::Local(Transport::Http {
                    origin: LocalOrigin::App,
                    internal: false,
                }),
            },
            CancellationToken::new(),
        )
        .await;
    let status = answer.status;
    let bytes = answer.body.collect().await.unwrap().to_bytes();
    assert_eq!(
        status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&bytes)
    );
    let saved = store
        .read("ses_scout")
        .await
        .unwrap()
        .unwrap()
        .into_fields();
    assert_eq!(
        saved["time"]["viewed"], 300,
        "Seen must read the answer that has already ended"
    );

    // Seen itself also refreshes the list: the dot clears without waiting for a delayed watch.
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if list
                .catalog()
                .row("ses_scout")
                .is_some_and(|row| row.fact("unread").is_none())
            {
                break;
            }
            assert!(list.changed().await);
        }
    })
    .await
    .unwrap();
}
