//! Follows what's saved of OpenCode's sign-ins. Its database changes with every message, and Linux
//! tells of it when it was only read, so a change counts once what's saved of them is another.

use super::kept;
use crate::Engine;
use kuvo_os::{
    timer_fires::{self, Timer},
    watch::{FileSet, WatchHub},
};
use std::{path::PathBuf, time::Duration};

pub struct SignInFiles {
    engine: Engine,
    /// Others whose change is one of the sign-ins too.
    beside: Vec<PathBuf>,
    watched: Vec<PathBuf>,
    files: FileSet,
    saved: Option<kept::Saved>,
    /// What OpenCode says while it runs: a provider in its settings has nothing saved here.
    told: tokio::sync::watch::Receiver<u64>,
    /// They were written since `saved` was read.
    look: bool,
}

impl SignInFiles {
    async fn read(&self) -> Option<kept::Saved> {
        let (home, beside) = (self.engine.home.clone(), self.beside.clone());
        tokio::task::spawn_blocking(move || kept::saved_sign_ins(&home, &beside)).await.ok().flatten()
    }

    fn watch(&mut self) {
        let mut now = kept::provider_sign_in_files(&self.engine.home);
        now.extend(self.beside.iter().cloned());
        if self.watched != now {
            self.watched.clone_from(&now);
            self.files.set_files(now);
        }
    }

    /// Returns once what's saved of the sign-ins isn't what it was when this last returned, or
    /// when it was made, or OpenCode says one changed. Can be dropped before that.
    pub async fn changed(&mut self) {
        loop {
            if !self.look {
                tokio::select! {
                    () = self.files.written() => self.look = true,
                    Ok(()) = self.told.changed() => return,
                }
            }
            // (Once OpenCode's own folder is taken over, its database is another file.)
            self.watch();
            let Some(now) = self.read().await else {
                timer_fires::sleep(Timer::SignInFilesLookAgain, Duration::from_secs(1)).await;
                continue;
            };
            self.look = false;
            if self.saved.as_ref() != Some(&now) {
                self.saved = Some(now);
                return;
            }
        }
    }
}

impl Engine {
    /// What's saved of OpenCode's sign-ins and in the files `beside` them, followed from now on.
    pub async fn sign_in_files(&self, beside: Vec<PathBuf>) -> SignInFiles {
        let mut files = SignInFiles {
            engine: self.clone(),
            beside,
            watched: Vec::new(),
            files: FileSet::new(WatchHub::default()),
            saved: None,
            told: self.catalogs.provider_changes(),
            look: false,
        };
        files.watch();
        files.saved = files.read().await;
        files
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    async fn told(files: &mut SignInFiles, within: Duration) -> bool {
        tokio::time::timeout(within, files.changed()).await.is_ok()
    }

    /// Its own list has providers from its settings, which nothing saved here names.
    #[tokio::test]
    async fn opencode_starting_or_ending_is_a_change_with_nothing_saved_differently() {
        let home = tempfile::tempdir().unwrap();
        let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap();
        let mut files = engine.sign_in_files(Vec::new()).await;
        for kind in ["kuvo.server.started", crate::SERVER_EXITED] {
            engine.catalogs.event(&engine, kind, &Value::Null);
            assert!(told(&mut files, Duration::from_secs(5)).await, "{kind}");
        }
        engine.catalogs.event(&engine, "server.connected", &Value::Null);
        assert!(!told(&mut files, Duration::from_millis(200)).await);
    }

    /// A database another holds for itself says nothing of the sign-ins: neither a change now, nor
    /// a change missed once it's free.
    #[tokio::test]
    async fn a_locked_database_is_read_once_its_free() {
        let home = tempfile::tempdir().unwrap();
        let database = kuvo_store::home::opencode_database(home.path());
        std::fs::create_dir_all(database.parent().unwrap()).unwrap();
        let db = rusqlite::Connection::open(&database).unwrap();
        db.execute_batch("CREATE TABLE credential(id TEXT PRIMARY KEY); CREATE TABLE kv(key TEXT PRIMARY KEY, time_updated INTEGER);").unwrap();
        let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap();
        let mut files = engine.sign_in_files(Vec::new()).await;
        db.execute_batch("INSERT INTO credential VALUES('one'); BEGIN EXCLUSIVE;").unwrap();
        assert!(kept::saved_sign_ins(home.path(), &[]).is_none(), "it can't be read");
        db.execute_batch("COMMIT").unwrap();
        assert!(told(&mut files, Duration::from_secs(20)).await, "it has another sign-in");
    }
}
