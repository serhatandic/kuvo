//! The bell's own rows (#5619): the real notice history and update store, read by the resident
//! peers as a client's line reads them. A client lists `bell` as given and draws its counts; the
//! conversation news that is for system notifications alone stays out of it.
use std::sync::Arc;

use kuvo_agents::program_updates::{
    Maintenance,
    notices::{ProgramNow, UpdateNotices},
};
use kuvo_peers::{directory::Roster, notices::Hidden, setup_lists::ResidentPeers};
use serde_json::{Value, json};

async fn bell(hide: Option<&str>) -> Value {
    // (The news just before the update is told, so the update is the newest.)
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64;
    let home = tempfile::tempdir().unwrap();
    let updates = UpdateNotices::new(&home.path().join("agents"));
    updates.note(ProgramNow {
        program: "codex".into(),
        name: "Codex".into(),
        provider: "codex-cli".into(),
        maintenance: Maintenance { installed: Some("1.0.0".into()), latest: Some("2.0.0".into()), ..Maintenance::default() },
        updates: true,
    }, false).told.unwrap();
    let news = json!([
        { "id": "ntc_done", "at": now - 3000, "notice": { "category": "finished", "title": "Signup form", "body": "Done.", "data": { "session": "ses_signup" } } },
        { "id": "ntc_ask", "at": now - 2000, "notice": { "category": "question", "title": "Fixer asks", "subtitle": "Signup form", "body": "Which one?", "data": { "session": "ses_fixer" } } },
        { "id": "ntc_usage", "at": now - 1000, "notice": { "category": "usage", "title": "Codex is at 90%", "body": "Resets at 08:00." } },
    ]);
    let told = home.path().join("run/notices/told.json");
    std::fs::create_dir_all(told.parent().unwrap()).unwrap();
    std::fs::write(&told, news.to_string()).unwrap();
    let roster = Roster { here: Some([42; 32]), name: "Office".into(), main: None, members: vec![] };
    let peers = ResidentPeers::start(home.path(), roster, None, None, Arc::new(move || now)).await.unwrap();
    serde_json::to_value(peers.reader().view().merged_notices_hiding(now, &Hidden::of(hide))).unwrap()
}

#[tokio::test]
async fn the_bell_lists_its_own_rows_newest_first_each_worded_with_where_it_opens() {
    let frame = bell(None).await;
    assert_eq!(frame["origins"][0]["computer"]["name"], "Office");
    assert_eq!(frame["origins"][0]["telling"], true);
    // (The conversation's news is still in `notices`, for a system notification.)
    assert!(frame["notices"].as_array().unwrap().iter().any(|row| row["id"] == "ntc_done"), "{frame}");
    let rows = frame["bell"].as_array().unwrap();
    let ids: Vec<&str> = rows.iter().map(|row| row["id"].as_str().unwrap()).collect();
    assert_eq!(ids.len(), 3, "{frame}");
    assert_eq!(&ids[1..], ["ntc_usage", "ntc_ask"], "newest first, the update (told now) on top");
    assert_eq!((frame["bellCount"].as_u64(), frame["unseenCount"].as_u64()), (Some(3), Some(3)));
    // An agent's update: its computer first on its second line, and Update, as the box words them.
    let update = &rows[0];
    assert_eq!(update["title"], "Codex 2.0.0 is available");
    assert!(update["detail"].as_str().unwrap().starts_with("Office"), "{update}");
    assert_eq!(update["service"], "codex");
    assert_eq!(update["provider"], "codex-cli");
    // (Outlined like every row's: only Update All, over the rows, is the main action.)
    assert_eq!(update["action"], json!({ "id": "update", "title": "Update", "primary": false, "busy": "Updating…", "again": "Try Again" }));
    assert_eq!(update["seen"], false);
    // A question names its conversation after its title, and opens it.
    let ask = &rows[2];
    assert_eq!((ask["title"].as_str(), ask["detail"].as_str()), (Some("Fixer asks · Signup form"), Some("Which one?")));
    assert_eq!(ask["session"], "ses_fixer");
    assert_eq!(ask["action"], json!({ "id": "open", "title": "Open" }));
    assert!(ask.get("provider").is_none() && ask.get("progress").is_none(), "{ask}");
}

#[tokio::test]
async fn what_a_device_hides_is_left_out_of_its_bell_and_its_counts_but_updates_and_usage_never_are() {
    let frame = bell(Some("needsYou,finished,bots,nonsense")).await;
    let ids: Vec<&str> = frame["bell"].as_array().unwrap().iter().map(|row| row["id"].as_str().unwrap()).collect();
    assert_eq!(ids[1..], ["ntc_usage"], "{frame}");
    assert_eq!((frame["bellCount"].as_u64(), frame["unseenCount"].as_u64()), (Some(2), Some(2)));
    // (Its notices stay whole: this device still decides its own system notifications.)
    assert_eq!(frame["notices"].as_array().unwrap().len(), 4);
}

#[tokio::test]
async fn a_skill_updates_notice_is_bell_news_that_opens_marketplace_skills() {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64;
    let home = tempfile::tempdir().unwrap();
    let told = home.path().join("run/notices/told.json");
    std::fs::create_dir_all(told.parent().unwrap()).unwrap();
    std::fs::write(&told, json!([
        { "id": "ntc_skills", "at": now - 1000, "notice": {
            "category": "skill-updates", "title": "Updates for 2 skills", "body": "pr-checklist and second-skill",
            "data": { "open": "marketplace-skills" }
        } }
    ]).to_string()).unwrap();
    let roster = Roster { here: Some([42; 32]), name: "Office".into(), main: None, members: vec![] };
    let peers = ResidentPeers::start(home.path(), roster, None, None, Arc::new(move || now)).await.unwrap();
    let frame = |hide: Option<&str>| serde_json::to_value(peers.reader().view().merged_notices_hiding(now, &Hidden::of(hide))).unwrap();
    let shown = frame(None);
    let row = &shown["bell"][0];
    assert_eq!(row["title"], "Updates for 2 skills");
    assert_eq!(row["detail"], "pr-checklist and second-skill");
    assert_eq!(row["open"], "marketplace-skills");
    assert_eq!(row["action"], json!({ "id": "open", "title": "Open" }));
    assert!(frame(Some("skillUpdates"))["bell"].as_array().unwrap().is_empty(), "a device that shows skill updates nowhere leaves them out of its bell");
}

/// Each row says when it came, in the words every list says times in, and the bell offers Update
/// All for the updates that can be started, naming their computers. Clear All takes away what's
/// finished or only news: an ask stays until it's answered, an update still at work until it ends.
#[tokio::test]
async fn clear_all_keeps_the_asks_and_the_updates_still_at_work_and_update_all_offers_the_rest() {
    let now: i64 = 1_800_000_000_000;
    let (minute, hour) = (60_000, 3_600_000);
    let home = tempfile::tempdir().unwrap();
    let agents = home.path().join("agents");
    std::fs::create_dir_all(&agents).unwrap();
    let update = |program: &str, name: &str, kind: &str, (version, from): (&str, &str), at: i64, progress: Option<&str>| {
        let mut notice = json!({ "id": format!("{program}-{kind}-{version}"), "program": program, "name": name, "kind": kind,
            "version": version, "from": from, "at": at, "provider": format!("{program}-cli"), "updates": true });
        if let Some(state) = progress {
            notice["progress"] = json!({ "state": state });
        }
        notice
    };
    std::fs::write(agents.join("update-notices.json"), json!({
        "versions": { "codex": "0.174.0", "claude": "2.1.336", "opencode": "2.4.2", "grok": "1.0.106" },
        "notices": [
            update("claude", "Claude Code", "available", ("2.1.340", "2.1.336"), now - 3 * hour, None),
            update("opencode", "OpenCode", "available", ("2.5.0", "2.4.2"), now - 13 * minute, None),
            update("codex", "Codex", "available", ("0.175.0", "0.174.0"), now - 2 * minute, Some("updating")),
            update("grok", "Grok", "updated", ("1.0.106", "1.0.104"), now - minute, Some("updated")),
        ],
    }).to_string()).unwrap();
    let news = json!([
        { "id": "ntc_ask", "at": now - 2000, "notice": { "category": "question", "title": "Fixer asks", "body": "Which one?", "data": { "session": "ses_fixer", "request": "q_1" } } },
        { "id": "ntc_usage", "at": now - 1000, "notice": { "category": "usage", "title": "Codex is at 90%", "body": "Resets at 08:00." } },
    ]);
    let told = home.path().join("run/notices/told.json");
    std::fs::create_dir_all(told.parent().unwrap()).unwrap();
    std::fs::write(&told, news.to_string()).unwrap();
    let roster = Roster { here: Some([42; 32]), name: "Office".into(), main: None, members: vec![] };
    let peers = ResidentPeers::start(home.path(), roster, None, None, Arc::new(move || now)).await.unwrap();
    let frame = |peers: &ResidentPeers| serde_json::to_value(peers.reader().view().merged_notices(now)).unwrap();
    let titled = |frame: &Value| -> Vec<(String, String)> {
        frame["bell"].as_array().unwrap().iter().map(|row| (row["title"].as_str().unwrap().to_owned(), row["atWords"].as_str().unwrap_or("").to_owned())).collect()
    };

    let before = frame(&peers);
    let pairs = |rows: &[(&str, &str)]| rows.iter().map(|(title, at)| (title.to_string(), at.to_string())).collect::<Vec<_>>();
    assert_eq!(titled(&before), pairs(&[
        ("Codex is at 90%", "just now"),
        ("Fixer asks", "just now"),
        ("Grok updated to 1.0.106", "1m ago"),
        ("Codex 0.175.0 is available", "2m ago"),
        ("OpenCode 2.5.0 is available", "13m ago"),
        ("Claude Code 2.1.340 is available", "3h ago"),
    ]), "{before}");
    assert_eq!(before["bell"][3]["atShort"], "2m");
    // (The usage warning, the finished update and the two that can be started.)
    assert_eq!(before["clearable"], 4, "{before}");
    let ids = |frame: &Value, titles: &[&str]| -> Vec<Value> {
        titles.iter().map(|title| frame["bell"].as_array().unwrap().iter().find(|row| row["title"] == *title).unwrap()["id"].clone()).collect()
    };
    assert_eq!(before["updateAll"], json!({
        "title": "2 updates available", "detail": "On Office", "button": "Update All",
        "ids": ids(&before, &["OpenCode 2.5.0 is available", "Claude Code 2.1.340 is available"]),
    }));
    // An update's second line is its computer alone: no "You have 0.174.0." waiting, no "It was
    // 1.0.104." once it's done; the new version is in its title.
    let detail = |title: &str| before["bell"].as_array().unwrap().iter().find(|row| row["title"] == title).unwrap()["detail"].clone();
    for title in ["Grok updated to 1.0.106", "Codex 0.175.0 is available", "OpenCode 2.5.0 is available", "Claude Code 2.1.340 is available"] {
        assert_eq!(detail(title), "Office", "{title}");
    }

    let mut registry = kuvo_server::Registry::new();
    peers.register_bell(&mut registry);
    let dispatcher = registry.build(kuvo_server::LineTiming::default());
    let reply = dispatcher.dispatch(kuvo_server::DispatchRequest {
        method: http::Method::POST,
        path: "kuvo/setup/notices/clear".into(),
        headers: http::HeaderMap::new(),
        body: "{}".into(),
        caller: kuvo_server::Caller::Local(kuvo_server::Transport::Http { origin: kuvo_server::LocalOrigin::App, internal: false }),
    }, tokio_util::sync::CancellationToken::new()).await;
    assert_eq!(reply.status, http::StatusCode::OK);

    let after = frame(&peers);
    assert_eq!(titled(&after), pairs(&[("Fixer asks", "just now"), ("Codex 0.175.0 is available", "2m ago")]), "{after}");
    assert_eq!(after["clearable"], 0);
    assert!(after.get("updateAll").is_none_or(Value::is_null), "{after}");
}
