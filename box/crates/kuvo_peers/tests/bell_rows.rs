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
    assert_eq!(update["action"], json!({ "id": "update", "title": "Update", "primary": true, "busy": "Updating…", "again": "Try Again" }));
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
