//! Looking on after the person leaves. When GitHub takes no more requests for a while, what was
//! pasted is kept with the time it opens again; this computer looks then, and tells the person
//! what it found. It never adds anything by itself.
//!
//! `run/marketplace-waits.json` holds them (`v: 1`), so a restart doesn't forget: this computer's
//! alone, and gone once the person has looked or said to stop.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use kuvo_os::timer_fires::{self, Timer};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::Notify;

/// At most this many are looked for at once: the oldest goes first.
const MOST: usize = 20;
/// One that never answers is let go after this long.
const KEPT_MS: i64 = 3 * 24 * 60 * 60 * 1000;
/// How long to wait after a look that failed for another reason (the network), doubling up to an
/// hour.
const AGAIN_MS: i64 = 5 * 60 * 1000;
const AGAIN_MOST_MS: i64 = 60 * 60 * 1000;
/// Past the time GitHub gave: its own clock has passed it too, and a page still open on it has
/// looked first, so nobody is told what they're looking at.
const PAST_MS: i64 = 30_000;
/// How long one is still being typed.
const TYPING_MS: i64 = 2 * 60 * 1000;
/// A longer text, or one of several lines, is found again from its row in Yours.
const OPENED: usize = 300;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct Wait {
    /// What was pasted: looking at it again is all there is to do.
    pub text: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub picture: Option<String>,
    /// When it's looked at again (Unix ms).
    pub until: i64,
    pub since: i64,
    #[serde(default)]
    pub failed: u32,
    /// What the later look said, once it has: the person decides then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub found: Option<String>,
}

#[derive(Default, Serialize, Deserialize)]
struct Kept { v: u32, waits: Vec<Wait> }

/// How a later look ended.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Outcome {
    /// It leads to something to add, or to nothing. `line` is its row's, and the notice's body.
    Found { title: String, line: String },
    /// GitHub still takes none, until then.
    Until(i64),
    /// It couldn't be looked at.
    Failed,
}

/// What to tell the person, once, and where its notice opens.
#[derive(Clone, Debug, PartialEq)]
pub struct LookedNotice { pub title: String, pub body: String, pub open: String }
/// Tells the box's notice history.
pub type LookedTeller = std::sync::Arc<dyn Fn(LookedNotice) + Send + Sync>;

fn opens(text: &str) -> String {
    if text.len() <= OPENED && !text.contains('\n') { format!("look:{text}") } else { "marketplace-skills".into() }
}

pub(super) struct Waits { file: PathBuf, held: Mutex<Vec<Wait>>, changed: Notify }

/// One's name in the page's rows.
pub(super) fn id_of(text: &str) -> String {
    let hash = Sha256::digest(text.trim().as_bytes());
    format!("wait:{}", hash.iter().take(8).map(|b| format!("{b:02x}")).collect::<String>())
}

impl Waits {
    pub(super) fn new(home: &Path) -> Self {
        let file = home.join("run/marketplace-waits.json");
        // (Another version's file is left alone, and so is one that can't be read.)
        let held = kuvo_store::files::read(&file).ok().flatten().and_then(|bytes| serde_json::from_slice::<Kept>(&bytes).ok()).filter(|kept| kept.v == 1).map(|kept| kept.waits).unwrap_or_default();
        Self { file, held: Mutex::new(held), changed: Notify::new() }
    }

    pub(super) fn all(&self) -> Vec<Wait> { self.held.lock().map(|held| held.clone()).unwrap_or_default() }

    fn change<T>(&self, change: impl FnOnce(&mut Vec<Wait>) -> T) -> Option<T> {
        let mut held = self.held.lock().ok()?;
        let was = held.clone();
        let out = change(&mut held);
        if *held != was {
            let _ = self.file.parent().map(kuvo_store::files::create_private_dirs);
            let bytes = serde_json::to_vec(&Kept { v: 1, waits: held.clone() }).unwrap_or_default();
            let _ = kuvo_store::files::write_atomic(&self.file, &bytes);
            drop(held);
            self.changed.notify_one();
        }
        Some(out)
    }

    /// GitHub said to wait while someone was looking: it's looked at again then.
    pub(super) fn wait(&self, text: &str, title: &str, picture: Option<String>, until: i64, now: i64) {
        self.change(|held| {
            let since = held.iter().position(|w| w.text == text).map_or(now, |at| held.remove(at).since);
            // (A link typed further, or corrected at its end, takes the place of its beginning.)
            held.retain(|w| now - w.since > TYPING_MS || !(text.starts_with(&w.text) || w.text.starts_with(text)));
            held.push(Wait { text: text.to_owned(), title: title.to_owned(), picture, until, since, failed: 0, found: None });
            let over = held.len().saturating_sub(MOST);
            held.drain(..over);
        });
    }

    /// The person saw what it leads to, or said to stop.
    pub(super) fn done(&self, text: &str) -> bool { self.change(|held| { let was = held.len(); held.retain(|w| w.text != text); held.len() != was }).unwrap_or(false) }

    /// The next one to look at, and in how long.
    fn next(&self, now: i64) -> Option<(Wait, i64)> {
        self.all().into_iter().filter(|w| w.found.is_none()).min_by_key(|w| w.until).map(|w| { let left = (w.until + PAST_MS - now).max(0); (w, left) })
    }

    /// Takes a later look's end. What to tell is said once: the row stays till it's opened.
    fn looked(&self, text: &str, outcome: Outcome, now: i64) -> Option<LookedNotice> {
        self.change(|held| {
            let at = held.iter().position(|w| w.text == text)?;
            if now - held[at].since > KEPT_MS && !matches!(outcome, Outcome::Found { .. }) {
                held.remove(at);
                return None;
            }
            let wait = &mut held[at];
            match outcome {
                Outcome::Found { title, line } => {
                    wait.title.clone_from(&title);
                    wait.found = Some(line.clone());
                    return Some(LookedNotice { title, body: line, open: opens(text) });
                }
                Outcome::Until(until) => { wait.until = until.max(now); wait.failed = 0; }
                Outcome::Failed => {
                    wait.until = now + (AGAIN_MS << wait.failed.min(4)).min(AGAIN_MOST_MS);
                    wait.failed += 1;
                }
            }
            None
        })?
    }

    /// Looks at each when its time comes, for as long as the box runs.
    pub(super) async fn run<F: Future<Output = Outcome>>(&self, look: impl Fn(Wait) -> F, tell: impl Fn(LookedNotice)) {
        loop {
            let Some((wait, left)) = self.next(kuvo_store::now_ms()) else { self.changed.notified().await; continue };
            // (The clock may have been asleep with the computer: at most a minute is trusted to it.)
            if left > 0 {
                let nap = std::time::Duration::from_millis(left.min(60_000) as u64);
                tokio::select! { () = timer_fires::sleep(Timer::MarketplaceWaits, nap) => {}, () = self.changed.notified() => {} }
                continue;
            }
            let text = wait.text.clone();
            let outcome = look(wait).await;
            if let Some(notice) = self.looked(&text, outcome, kuvo_store::now_ms()) { tell(notice); }
        }
    }

    /// Their rows in Yours, over the skills that are there. The app puts the time in `{time}`, in
    /// the clock of the person reading.
    pub(super) fn rows(&self) -> Vec<Value> {
        self.all().into_iter().map(|w| {
            let id = id_of(&w.text);
            let mut row = json!({
                "id": id, "kind": "wait", "title": w.title, "icon": "clock", "look": w.text,
                "line": w.found.clone().unwrap_or_else(|| if w.failed > 0 { "Kuvo couldn’t look there yet. It looks again at {time}.".into() } else { "GitHub is busy. Kuvo looks again at {time}.".into() }),
                "action": if w.found.is_some() { json!({ "id": "see", "title": "See It" }) } else { json!({ "id": "stop", "title": "Stop" }) },
                "find": format!("{}\n{}", w.title, w.text).to_lowercase(),
            });
            if let Some(picture) = w.picture {
                row["by"] = json!(picture.rsplit('/').next());
                row["picture"] = json!(picture);
            }
            if w.found.is_none() { row["until"] = json!(w.until); }
            row
        }).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KIT: &str = "https://github.com/acme/kit";
    const MINUTE: i64 = 60_000;

    fn found() -> Outcome { Outcome::Found { title: "Review UI".into(), line: "It’s ready to add.".into() } }

    #[test]
    fn it_looks_again_at_the_time_github_gave_and_tells_once() {
        let home = tempfile::tempdir().unwrap();
        let waits = Waits::new(home.path());
        waits.wait(KIT, "kit", None, 10 * MINUTE, 0);
        assert_eq!(waits.next(0).unwrap().1, 10 * MINUTE + PAST_MS);
        assert_eq!(waits.rows()[0]["line"], "GitHub is busy. Kuvo looks again at {time}.");
        assert_eq!(waits.looked(KIT, Outcome::Until(25 * MINUTE), 11 * MINUTE), None, "still busy: nothing to say");
        assert_eq!(waits.next(11 * MINUTE).unwrap().1, 14 * MINUTE + PAST_MS);
        let notice = waits.looked(KIT, found(), 26 * MINUTE).expect("told");
        assert_eq!((notice.title.as_str(), notice.open.as_str()), ("Review UI", "look:https://github.com/acme/kit"));
        assert!(waits.next(26 * MINUTE).is_none(), "it isn’t looked for any more");
        assert_eq!(waits.rows()[0]["action"]["id"], "see", "and stays till the person has looked");
        assert!(waits.done(KIT) && waits.rows().is_empty());
    }

    #[test]
    fn a_restart_goes_on_waiting_and_stop_ends_it() {
        let home = tempfile::tempdir().unwrap();
        Waits::new(home.path()).wait(KIT, "kit", Some("/makers/acme".into()), 10 * MINUTE, 0);
        let waits = Waits::new(home.path());
        assert_eq!(waits.all().len(), 1);
        assert!(waits.done(KIT));
        assert!(Waits::new(home.path()).all().is_empty());
        assert!(!waits.done(KIT), "stopped already");
    }

    #[test]
    fn a_link_still_being_typed_is_one_wait() {
        let home = tempfile::tempdir().unwrap();
        let waits = Waits::new(home.path());
        waits.wait("https://github.com/acme/ki", "ki", None, 10 * MINUTE, 0);
        waits.wait(KIT, "kit", None, 10 * MINUTE, 1000);
        waits.wait("https://github.com/other/kit", "kit", None, 10 * MINUTE, 2000);
        waits.wait(&format!("{KIT}/tree/main/skills/notes"), "notes", None, 10 * MINUTE, 5 * MINUTE);
        assert_eq!(waits.all().iter().map(|w| w.title.as_str()).collect::<Vec<_>>(), ["kit", "kit", "notes"]);
        assert_eq!(opens(&"a\n".repeat(9)), "marketplace-skills");
    }

    #[test]
    fn a_look_that_keeps_failing_waits_longer_and_is_let_go_in_the_end() {
        let home = tempfile::tempdir().unwrap();
        let waits = Waits::new(home.path());
        waits.wait(KIT, "kit", None, 0, 0);
        let mut waited = Vec::new();
        let mut now = 0;
        for _ in 0..6 {
            waits.looked(KIT, Outcome::Failed, now);
            let until = waits.all()[0].until;
            waited.push((until - now) / MINUTE);
            now = until;
        }
        assert_eq!(waited, [5, 10, 20, 40, 60, 60]);
        waits.looked(KIT, Outcome::Failed, KEPT_MS + MINUTE);
        assert!(waits.all().is_empty());
    }

    #[tokio::test]
    async fn one_whose_time_came_while_the_computer_was_off_is_looked_at_at_once() {
        let home = tempfile::tempdir().unwrap();
        let waits = Waits::new(home.path());
        waits.wait(KIT, "kit", None, 1, 1);
        let (told, mut heard) = tokio::sync::mpsc::unbounded_channel();
        let looked = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            tokio::select! {
                () = waits.run(|wait| async move { assert_eq!(wait.text, KIT); found() }, |notice| told.send(notice).unwrap()) => None,
                notice = heard.recv() => notice,
            }
        }).await.unwrap();
        assert_eq!(looked.unwrap().title, "Review UI");
    }

    #[test]
    fn a_later_kuvos_file_isnt_read_as_this_one() {
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(home.path().join("run")).unwrap();
        std::fs::write(home.path().join("run/marketplace-waits.json"), r#"{"v":2,"waits":[{"text":"a","title":"a","until":1,"since":1}]}"#).unwrap();
        assert!(Waits::new(home.path()).all().is_empty());
    }
}
