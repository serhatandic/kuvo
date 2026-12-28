//! What has this computer's sign-ins read again for its other computers.

use kuvo_agents::feed::FeedEvent;
use kuvo_engine::SignInFiles;
use tokio::sync::{broadcast, watch};

/// Tells `due` whenever a sign-in changed. It hears on while they're read, so one read after that
/// is for all that came: a slow one never falls behind the agents' feed, which then lost events
/// and had it read again.
pub(super) async fn tell_changes(
    mut files: SignInFiles,
    mut feed: Option<broadcast::Receiver<FeedEvent>>,
    mut github: watch::Receiver<u64>,
    due: watch::Sender<()>,
) {
    // (Each heard on its own: words streaming through the feed never cut a look at the files short.)
    let told = async {
        while let Some(events) = feed.as_mut() {
            match events.recv().await {
                Ok(event) if !matches!(event.kind.as_str(), "integration.updated" | "kuvo.agent.account.changed") => {}
                Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => drop(due.send_replace(())),
                Err(broadcast::error::RecvError::Closed) => feed = None,
            }
        }
    };
    let saved = async {
        loop {
            files.changed().await;
            due.send_replace(());
        }
    };
    let on_github = async {
        while github.changed().await.is_ok() {
            due.send_replace(());
        }
    };
    tokio::join!(told, saved, on_github);
}

/// The sign-ins read again and again while nobody changed one: a real database of OpenCode's in a
/// home of the test's own, read as the box reads it. OpenCode doesn't run.
#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[tokio::test]
    async fn sign_ins_are_read_once_for_each_that_changed_and_not_for_having_been_read() {
        let home = tempfile::tempdir().unwrap();
        let database = kuvo_store::home::opencode_database(home.path());
        std::fs::create_dir_all(database.parent().unwrap()).unwrap();
        let open = || {
            let db = rusqlite::Connection::open(&database).unwrap();
            db.pragma_update(None, "journal_mode", "wal").unwrap();
            db
        };
        open()
            .execute_batch(
                "CREATE TABLE credential(id TEXT PRIMARY KEY, integration_id TEXT, label TEXT, value TEXT, active INTEGER, time_updated INTEGER);
                 CREATE TABLE kv(key TEXT PRIMARY KEY, value TEXT, time_updated INTEGER);
                 CREATE TABLE message(body TEXT);",
            )
            .unwrap();
        let engine = kuvo_engine::Engine::new(home.path().to_owned(), Default::default()).unwrap();
        let (reads, mut read) = watch::channel(0);
        let files = engine.sign_in_files(Vec::new()).await;
        let (_github, github) = watch::channel(0);
        let (due, mut again) = watch::channel(());
        let follow = async {
            loop {
                engine.opencode_accounts_known().await;
                engine.checked_provider_sign_in().await;
                reads.send_modify(|reads| *reads += 1);
                again.changed().await.unwrap();
            }
        };
        let change = async {
            for change in 1..=5 {
                tokio::time::timeout(Duration::from_secs(20), read.wait_for(|reads| *reads >= change)).await.expect("read").unwrap();
                // OpenCode's database changes with every message, and others read it too.
                open().execute("INSERT INTO message VALUES('words')", []).unwrap();
                for _ in 0..3 {
                    engine.checked_provider_sign_in().await;
                }
                open().execute("INSERT INTO credential VALUES(?1, 'openai', 'mine', 'secret', 1, 1)", [format!("cred_{change}")]).unwrap();
            }
            tokio::time::timeout(Duration::from_secs(20), read.wait_for(|reads| *reads >= 6)).await.expect("read").unwrap();
            // (What the last read did to the files is told by now, and would have been read for.)
            tokio::time::sleep(Duration::from_secs(1)).await;
        };
        tokio::select! {
            () = follow => {}
            () = tell_changes(files, None, github, due) => {}
            () = change => {}
        }
        assert_eq!(*read.borrow(), 6, "once at the start and once for each sign-in");
    }
}
