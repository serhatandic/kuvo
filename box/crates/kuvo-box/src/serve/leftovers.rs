//! What no part of Kuvo needs any more, let go while the box runs.

use std::{path::Path, time::Duration};

use kuvo_agents::{cursor::folders, session_store::SessionStore};
use kuvo_os::timer_fires::{self, Timer};
use kuvo_store::home::Home;
use tokio::task::JoinHandle;

const FIRST: Duration = Duration::from_secs(20 * 60);
const EVERY: Duration = Duration::from_secs(24 * 60 * 60);

/// Files earlier versions kept that nothing reads: what sessions had lately written to each other,
/// and that macOS was asking something.
const RETIRED: [&str; 2] = ["work/sent.json", ".system-asking"];

/// The retired files and what Grok Build kept of deleted conversations at once, and again with the
/// agents' old temporary files and what grows without an end (`kuvo_store::tidy`) some time after the start and then once a day.
pub(super) fn follow(home: Home, sessions: SessionStore) -> JoinHandle<()> {
    tokio::spawn(async move {
        let run = home.run();
        if let Err(error) = tokio::task::spawn_blocking(move || retire(&run)).await {
            eprintln!("Couldn't remove files nothing uses any more: {error}");
        }
        let_go(&home, &sessions).await;
        let mut wait = FIRST;
        loop {
            timer_fires::sleep(Timer::AgentScratchDaily, wait).await;
            wait = EVERY;
            tidy(&home).await;
            let_go(&home, &sessions).await;
            if let Err(error) = kuvo_agents::scratch::sweep(&home, &sessions).await {
                eprintln!("The agents' old temporary files stay for now: {error}");
            }
        }
    })
}

/// What Grok Build kept of conversations that are gone, and what they all shared before each had a
/// folder of its own. (Just updated, that's too early: it goes with a later pass.)
async fn let_go(home: &Home, sessions: &SessionStore) {
    let run = home.run();
    if let Err(error) = folders::sweep(home, sessions, move || kuvo_peers::moves::keeping(&run)).await {
        eprintln!("What Grok Build kept of deleted conversations stays for now: {error}");
    }
    if let Err(error) = folders::retire_shared(home).await {
        eprintln!("What Grok Build's conversations shared before stays for now: {error}");
    }
}

async fn tidy(home: &Home) {
    let home = home.root().to_owned();
    if let Err(error) = tokio::task::spawn_blocking(move || kuvo_store::tidy::all(&home)).await.map_err(std::io::Error::other).and_then(|done| done) {
        eprintln!("What nothing needs any more stays for now: {error}");
    }
}

fn retire(run: &Path) {
    for name in RETIRED {
        let path = run.join(name);
        // These are obsolete files, with no migration or receipt awaiting their removal.
        if let Err(error) = path.symlink_metadata()
            && error.kind() == std::io::ErrorKind::NotFound
        {
            continue;
        }
        if let Err(error) = kuvo_store::files::remove_file_synced(&path) {
            eprintln!("Couldn't remove {name}, which nothing uses any more: {error}");
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn retired_files_go_and_what_is_beside_them_stays() {
        let run = tempfile::tempdir().unwrap();
        std::fs::create_dir(run.path().join("work")).unwrap();
        for name in ["work/sent.json", "work/told.json", ".system-asking"] {
            std::fs::write(run.path().join(name), "{}").unwrap();
        }
        super::retire(run.path());
        super::retire(run.path());
        assert!(!run.path().join("work/sent.json").exists() && !run.path().join(".system-asking").exists());
        assert!(run.path().join("work/told.json").exists());
    }
}
