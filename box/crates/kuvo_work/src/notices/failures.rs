//! Each conversation's failure last told you, until a turn of it ends well: the same failure again
//! isn't news, after a restart too. Kept in `run/notices/failures.json` as a digest of its words,
//! never the words themselves.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

const MOST: usize = 500;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Told {
    /// Which failure it was (`mark`).
    failure: String,
    at: i64,
}

#[derive(Clone)]
pub struct Failures {
    file: PathBuf,
    /// By conversation; none until first read.
    kept: Arc<Mutex<Option<BTreeMap<String, Told>>>>,
}

/// Which failure `words` are in `session`, for telling whether it's the same one again.
fn mark(session: &str, words: &str) -> String {
    hex::encode(Sha256::new().chain_update(session).chain_update([0]).chain_update(words).finalize())
}

impl Failures {
    pub fn new(home: &Path) -> Self {
        Self { file: home.join("run/notices/failures.json"), kept: Arc::default() }
    }

    fn with<T>(&self, change: impl FnOnce(&mut BTreeMap<String, Told>) -> T) -> T {
        let mut kept = self.kept.lock().expect("failures told");
        change(kept.get_or_insert_with(|| {
            kuvo_store::files::text_of(&self.file).and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default()
        }))
    }

    fn save(&self, kept: &mut BTreeMap<String, Told>) {
        while kept.len() > MOST
            && let Some(oldest) = kept.iter().min_by_key(|(_, told)| told.at).map(|(session, _)| session.clone())
        {
            kept.remove(&oldest);
        }
        let saved = self.file.parent().map_or(Ok(()), kuvo_store::files::create_private_dirs)
            .and_then(|()| kuvo_store::files::write_secret(&self.file, &serde_json::to_vec(&*kept)?));
        if let Err(error) = saved {
            eprintln!("Kuvo couldn't keep which failures it told: {error}");
        }
    }

    /// A turn of `session` failed, saying `words`: its mark, to tell now, or none where that's the
    /// failure last told (or being told).
    pub fn claim(&self, session: &str, words: &str) -> Option<String> {
        let failure = mark(session, words);
        self.with(|kept| {
            if kept.get(session).is_some_and(|told| told.failure == failure) {
                return None;
            }
            kept.insert(session.to_owned(), Told { failure: failure.clone(), at: super::now() });
            Some(failure)
        })
    }

    /// The failure claimed was told, and is kept; or it wasn't, and the next one like it is news.
    pub fn told(&self, session: &str, failure: &str, told: bool) {
        self.with(|kept| {
            // (Another failure, or a turn that ended well, came meanwhile: that stands.)
            if kept.get(session).is_none_or(|last| last.failure != failure) {
                return;
            }
            if !told {
                kept.remove(session);
            }
            self.save(kept);
        });
    }

    /// A turn of `session` ended well, or it was deleted: its next failure is news.
    pub fn over(&self, session: &str) {
        self.with(|kept| {
            if kept.remove(session).is_some() {
                self.save(kept);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tell(failures: &Failures, session: &str, words: &str) -> bool {
        let Some(failure) = failures.claim(session, words) else { return false };
        failures.told(session, &failure, true);
        true
    }

    // Each `Failures` on the same home is the box after a restart.
    #[test]
    fn the_same_failure_is_told_once_across_restarts_and_a_different_one_is_told() {
        let home = tempfile::tempdir().unwrap();
        let words = "Request refused for key sk-private-1234";
        assert!(tell(&Failures::new(home.path()), "ses_a", words));
        assert!(!tell(&Failures::new(home.path()), "ses_a", words), "told again after a restart");
        assert!(tell(&Failures::new(home.path()), "ses_b", words), "another conversation's is its own");
        assert!(tell(&Failures::new(home.path()), "ses_a", "The network is down."), "a different failure wasn't told");
        assert!(tell(&Failures::new(home.path()), "ses_a", words), "only the last told counts");
        // A turn ends well, and the box restarts: the same failure is news again.
        Failures::new(home.path()).over("ses_a");
        assert!(tell(&Failures::new(home.path()), "ses_a", words));
        let saved = std::fs::read_to_string(home.path().join("run/notices/failures.json")).unwrap();
        assert!(!saved.contains("sk-private") && !saved.contains("refused"), "{saved}");
    }

    #[test]
    fn a_failure_that_could_not_be_told_is_news_the_next_time() {
        let home = tempfile::tempdir().unwrap();
        let failures = Failures::new(home.path());
        let failure = failures.claim("ses_a", "It broke.").unwrap();
        assert!(failures.claim("ses_a", "It broke.").is_none(), "one being told isn't told twice");
        failures.told("ses_a", &failure, false);
        assert!(tell(&failures, "ses_a", "It broke."));
    }
}
