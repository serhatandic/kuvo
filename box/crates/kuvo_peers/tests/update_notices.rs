//! The real update decision store and the notice publisher, with a synthetic program version
//! (no coding agent is installed or signed in). A client connects long after the decision.
use std::sync::Arc;

use kuvo_agents::program_updates::{
    Maintenance,
    notices::{ProgramNow, UpdateNotices},
};
use kuvo_peers::{directory::Roster, setup_lists::ResidentPeers};

#[tokio::test]
async fn an_agent_update_stays_after_seen_and_goes_when_its_version_arrives() {
    let home = tempfile::tempdir().unwrap();
    let agents = home.path().join("agents");
    let updates = UpdateNotices::new(&agents);
    let program = ProgramNow {
        program: "codex".into(),
        name: "Codex".into(),
        provider: "codex-cli".into(),
        maintenance: Maintenance {
            installed: Some("1.0.0".into()),
            latest: Some("2.0.0".into()),
            ..Maintenance::default()
        },
        updates: true,
    };
    let notice = updates.note(program.clone(), false).told.unwrap();
    let later = notice.at as i64 + 24 * 60 * 60_000;
    let roster = Roster {
        here: Some([42; 32]),
        name: "Office".into(),
        main: None,
        members: vec![],
    };
    let start = || {
        ResidentPeers::start(
            home.path(),
            roster.clone(),
            None,
            None,
            true,
            Arc::new(move || later),
        )
    };
    // First app connection, well after the ordinary news expires, even after a box restart.
    let peers = start().await.unwrap();
    let got = serde_json::to_value(peers.reader().view().merged_notices(later)).unwrap();
    let notices = got["notices"].as_array().unwrap();
    assert_eq!(notices.len(), 1, "{got}");
    let row = &notices[0];
    assert_eq!(
        row["computer"],
        serde_json::to_value(roster.local()).unwrap()
    );
    assert_eq!(row["notice"]["subtitle"], "Office");
    assert_eq!(row["notice"]["title"], "Codex 2.0.0 is available");
    assert_eq!(row["notice"]["data"]["pending"], "1");
    assert_eq!(row["notice"]["data"]["notice"], notice.id);
    assert_eq!(row["notice"]["data"]["action"], "update");
    assert_eq!(row["notice"]["data"]["provider"], "codex-cli");
    let id = row["id"].clone();
    drop(peers);
    let peers = start().await.unwrap();
    let again = serde_json::to_value(peers.reader().view().merged_notices(later)).unwrap();
    assert_eq!(again["notices"][0]["id"], id);
    // The existing update-notice acknowledgement backs the bell, too.
    assert!(updates.seen(&notice.id).unwrap());
    assert!(updates.note(program.clone(), false).told.is_none());
    let mut reader = peers.reader();
    peers.refresh_notices().await;
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let frame = serde_json::to_value(reader.view().merged_notices(later)).unwrap();
            let row = &frame["notices"][0];
            assert_eq!(row["id"], id, "Seen must not remove the notice: {frame}");
            if row["notice"]["data"]["seen"] == "1" {
                break;
            }
            reader.changed().await.unwrap();
        }
    })
    .await
    .unwrap();
    drop(peers);
    let peers = start().await.unwrap();
    let after = serde_json::to_value(peers.reader().view().merged_notices(later)).unwrap();
    assert_eq!(after["notices"][0]["notice"]["data"]["seen"], "1");
    assert_eq!(after["notices"][0]["notice"]["data"]["action"], "update");

    let mut newer = program.clone();
    newer.maintenance.installed = Some("2.0.0".into());
    assert!(updates.note(newer, false).told.is_none());
    drop(peers);
    let peers = start().await.unwrap();
    assert!(
        peers
            .reader()
            .view()
            .merged_notices(later)
            .notices
            .is_empty()
    );
    assert!(updates.note(program, false).told.is_none());
}
