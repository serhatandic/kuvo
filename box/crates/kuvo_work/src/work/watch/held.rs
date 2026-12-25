//! A report waiting on an unread turn or a wake-up scheduled as part of the request.

use std::{path::Path, time::Duration};

use serde_json::Value;

use super::{
    Watcher,
    background::{AT_WORK_LIMIT, WorkOrder},
    due::UNREAD,
    is_archived, started_by,
    told::{ENGINE, Waited},
    turns,
};
use crate::wakes::{
    folder::{WakeName, names},
    inbox,
};

/// How often a finish that waits looks whether that's over, in case its end wasn't heard.
pub const WAITING_LOOK: Duration = Duration::from_secs(10 * 60);
/// The first of those looks, sooner: the turn may have just become readable.
pub const FIRST_LOOK: Duration = Duration::from_secs(60);
/// How soon one that couldn't be looked at is looked at again.
pub const AGAIN: Duration = Duration::from_secs(60);

/// How far a file's time may fall short of a request's (a file system that keeps whole seconds).
const FILE_TIME_SLACK: u64 = 1_000;

/// When a file was last written (ms), if that can be read.
fn written(file: &Path) -> Option<u64> {
    let at = std::fs::metadata(file).and_then(|file| file.modified()).ok()?;
    Some(at.duration_since(std::time::UNIX_EPOCH).ok()?.as_millis() as u64)
}

/// Whether a one-off wake-up named `name`, kept since `made` (ms), is of the request asked at
/// `asked`: kept since it was asked, and due within `AT_WORK_LIMIT` of it.
fn of_request(name: &str, made: Option<u64>, asked: u64) -> Option<WakeName> {
    let wake = WakeName::parse(name).filter(|wake| wake.repeat.is_none())?;
    let due = (wake.due * 1000.0) as u64;
    let made = made?;
    (made.saturating_add(FILE_TIME_SLACK) >= asked && due < asked.saturating_add(AT_WORK_LIMIT))
        .then_some(wake)
}

/// The request's limit not past, and its wake-ups not held: where they're kept, and when it was
/// asked.
fn kept_for(folder: Option<&Path>, asked: Option<u64>, now: u64) -> Option<(&Path, u64)> {
    let (folder, asked) = (folder?, asked?);
    (now < asked.saturating_add(AT_WORK_LIMIT) && !folder.join("paused").exists())
        .then_some((folder, asked))
}

/// Whether a wake-up of the session's own holds the finish of its request, asked at `asked` (ms):
/// one that comes once, kept in its wake-ups folder (`folder`, as `kuvo-wake` keeps them, or on its
/// way in from its sandbox) since the request was asked, and due within `AT_WORK_LIMIT` of it. Its
/// turn is then part of the request, and its reply can be the report. A repeating one, one due
/// later, one from before the request, a watch, one cancelled, or any while its folder is held,
/// doesn't hold it; none does past `AT_WORK_LIMIT` from the request, though it never came. (One on
/// its way in counts from when it came in.)
pub fn wake_holds(folder: Option<&Path>, asked: Option<u64>, now: u64) -> bool {
    let Some((folder, asked)) = kept_for(folder, asked, now) else {
        return false;
    };
    // (On their way in first: one moved in meanwhile is then found where it went.)
    let places = ["inbox/wakes", ".taking/wakes", ".took/wakes", "wakes"];
    places.iter().any(|place| {
        let place = folder.join(place);
        names(&place).into_iter().any(|name| {
            of_request(&name, written(&place.join(&name)), asked).is_some_and(|wake| {
                wake.letters.is_empty()
                    || matches!(inbox::cancel_requested(folder, &wake.letters), Ok(false))
            })
        })
    })
}

/// The one-off wake-ups of the session's own from its request (as for `wake_holds`) that were sent
/// already: each one's name and the conversation it went to. Its message may still wait for its
/// turn there, behind a turn under way, and so hold the finish too.
pub fn wakes_sent(folder: Option<&Path>, asked: Option<u64>, now: u64, session: &str) -> Vec<(String, String)> {
    let Some((folder, asked)) = kept_for(folder, asked, now) else {
        return Vec::new();
    };
    let sent = folder.join(".occurrences");
    let read = |letters: String| {
        let file = sent.join(&letters);
        let saved: Value = serde_json::from_str(&kuvo_store::files::text_of(&file)?).ok()?;
        let name = saved["name"].as_str()?;
        // (When it was kept, as its record says; a record from before that said it, when it
        // was sent, which is later still.)
        let made = saved["made"].as_u64().or_else(|| written(&file));
        of_request(name, made, asked)?;
        // (As `wakes::fire` keeps it.)
        let to = saved["delivery_session"].as_str().unwrap_or(session);
        Some((name.to_owned(), to.to_owned()))
    };
    names(&sent).into_iter().filter_map(read).collect()
}

impl Watcher {
    /// Keep a pending request across restarts until its turn can be reported.
    pub(super) async fn wait_for(
        &self,
        session: &str,
        since: u64,
        asked: Option<u64>,
        order: Option<WorkOrder>,
    ) {
        let was = self.kept().waited(session).await;
        let same = was
            .as_ref()
            .is_some_and(|was| was.asked == asked && was.asked_order == order);
        if !same {
            let at = was.as_ref().map_or(since, |was| was.at);
            let waited = Waited {
                from: ENGINE.into(),
                at,
                asked,
                asked_order: order,
            };
            self.kept().wait(session, &waited).await;
        }
        self.look_while_waiting(
            session,
            if was.is_some() {
                WAITING_LOOK
            } else {
                FIRST_LOOK
            },
        );
    }

    pub(super) fn look_while_waiting(&self, session: &str, after: Duration) {
        if self.inner.over()
            || !self
                .inner
                .looking
                .lock()
                .expect("looking")
                .insert(session.to_owned())
        {
            return;
        }
        let (watcher, session) = (self.clone(), session.to_owned());
        tokio::spawn(async move {
            tokio::time::sleep(after).await;
            watcher
                .inner
                .looking
                .lock()
                .expect("looking")
                .remove(&session);
            let waited = watcher
                .kept()
                .waited(&session)
                .await
                .filter(|waited| waited.from == ENGINE);
            if waited.is_none() || watcher.inner.over() {
                return;
            }
            // (Looked at again as its finish would be: told, or held on.)
            let _ = watcher.settle(&session).await;
            if watcher
                .kept()
                .waited(&session)
                .await
                .is_some_and(|waited| waited.from == ENGINE)
            {
                watcher.look_while_waiting(&session, WAITING_LOOK);
            }
        });
    }

    /// One whose finish waits, looked at once more at the moment it may be told, where that's
    /// sooner than it would be anyway.
    pub(super) fn settle_in(&self, session: &str, after: Duration) {
        if after >= FIRST_LOOK {
            return;
        }
        let (watcher, session) = (self.clone(), session.to_owned());
        tokio::spawn(async move {
            let looks = async {
                tokio::time::sleep(after).await;
                // (Until it can be read, or it's looked at anyway.)
                while watcher.settle(&session).await.is_err() {
                    tokio::time::sleep(UNREAD).await;
                }
            };
            tokio::select! {
                _ = tokio::time::timeout(FIRST_LOOK, looks) => {}
                _ = watcher.inner.stopped.cancelled() => {}
            }
        });
    }

    /// One whose finish waits, looked at now: gone, at work again (its end comes back here), or
    /// told as its finish would be. An error where it couldn't be read.
    pub(super) async fn settle(&self, id: &str) -> Result<(), ()> {
        if !self.inner.settling.lock().expect("settling").insert(id.to_owned()) {
            return Ok(());
        }
        let _settling = Settling { all: &self.inner.settling, id };
        self.settle_now(id).await
    }

    /// Whether its last turn may still go on, so its finish is told after that. Not where it was the
    /// person's own and failed: only they may ever set it going again, unless a limit resets.
    pub(super) async fn to_go_on(engine: &kuvo_engine::BotEngine, id: &str, last: &turns::LastReply) -> bool {
        last.may_go_on() && (last.began.kind != turns::BeganBy::You || last.cut_short() || engine.waits_at_limit(id).await)
    }

    async fn settle_now(&self, id: &str) -> Result<(), ()> {
        if self.inner.over()
            || self
                .kept()
                .waited(id)
                .await
                .is_none_or(|waited| waited.from != ENGINE)
        {
            return Ok(());
        }
        let engine = self
            .work()
            .list
            .engine()
            .bot_engine()
            .ok_or(())?;
        // (Gone, or moved away: nothing to wait for.)
        let Some(session) = Self::session(&engine, id).await? else {
            self.kept().let_go_of(id).await;
            return Ok(());
        };
        let Some(starter) = started_by(&session).map(str::to_owned) else {
            self.kept().let_go_of(id).await;
            return Ok(());
        };
        if Self::at_work(&engine, id).await {
            return Ok(());
        }
        // (One whose conversation can't be read for long is told of all the same.)
        let last = turns::last_reply(&engine, id).await;
        if let Some(last) = &last
            && Self::to_go_on(&engine, id, last).await
        {
            return Ok(());
        }
        let unread = last.is_none();
        self.finish(&engine, &session, &starter, last).await;
        if unread && self.kept().waited(id).await.is_some() { Err(()) } else { Ok(()) }
    }

    /// A bot's session that finished quietly (no one asked to hear of it): shown to its bot finishing.
    pub(super) async fn finished_quietly(&self, session: &Value, bot: &str) {
        let id = session["id"].as_str().unwrap_or_default();
        if is_archived(session) || self.kept().stopped().await.contains_key(id) {
            return;
        }
        self.work().records.note_oversight(bot, id, "finished");
    }
}

/// A look at a session whose finish waits, over as this goes: also where it's cut off (`settle_in`).
struct Settling<'a> {
    all: &'a std::sync::Mutex<std::collections::HashSet<String>>,
    id: &'a str,
}

impl Drop for Settling<'_> {
    fn drop(&mut self) {
        self.all.lock().expect("settling").remove(self.id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // #5584: a session that schedules its own wake-up within the request ("I'll check CI in ten
    // minutes") is held until it comes; a repeating one, one due past the limit, one from before
    // the request, one cancelled, or any while its wake-ups are held, isn't waited on; nor any
    // once the limit from the request has gone by.
    #[test]
    fn a_wake_up_of_its_own_from_the_request_holds_its_finish_until_its_limit() {
        let home = tempfile::tempdir().unwrap();
        let folder = home.path();
        let now = super::super::told::now();
        let asked = now - 1_000;
        let wake = |place: &str, name: &str| {
            std::fs::create_dir_all(folder.join(place)).unwrap();
            std::fs::write(folder.join(place).join(name), "Check CI.").unwrap();
        };
        let clear = || {
            for place in ["wakes", "inbox", ".cancelled", "paused"] {
                let _ = std::fs::remove_dir_all(folder.join(place));
                let _ = std::fs::remove_file(folder.join(place));
            }
        };
        let soon = now / 1000 + 600;
        let late = (asked + AT_WORK_LIMIT) / 1000 + 60;
        assert!(!wake_holds(Some(folder), Some(asked), now), "none");
        wake("wakes", &format!("{soon}-Soon1"));
        assert!(wake_holds(Some(folder), Some(asked), now));
        assert!(!wake_holds(None, Some(asked), now), "no folder");
        assert!(!wake_holds(Some(folder), None, now), "no request");
        assert!(!wake_holds(Some(folder), Some(now + 60_000), now), "kept before the request");
        assert!(!wake_holds(Some(folder), Some(asked), asked + AT_WORK_LIMIT), "past the limit");
        std::fs::write(folder.join("paused"), "").unwrap();
        assert!(!wake_holds(Some(folder), Some(asked), now), "its wake-ups held");
        std::fs::remove_file(folder.join("paused")).unwrap();
        std::fs::create_dir_all(folder.join(".cancelled")).unwrap();
        std::fs::write(folder.join(".cancelled/Soon1"), "").unwrap();
        assert!(!wake_holds(Some(folder), Some(asked), now), "cancelled");
        clear();
        wake("wakes", &format!("{soon}-Again1-30m"));
        assert!(!wake_holds(Some(folder), Some(asked), now), "a repeating one");
        clear();
        wake("wakes", &format!("{late}-Later1"));
        assert!(!wake_holds(Some(folder), Some(asked), now), "due past the limit");
        clear();
        // On its way in from its sandbox: the same, unless its cancel is on its way too.
        wake("inbox/wakes", &format!("{soon}-Boxed1"));
        assert!(wake_holds(Some(folder), Some(asked), now));
        wake("inbox/cancel", "Boxed1");
        assert!(!wake_holds(Some(folder), Some(asked), now), "cancelled in the inbox");
        clear();
        wake(".taking/wakes", &format!("{soon}-Moving1"));
        assert!(wake_holds(Some(folder), Some(asked), now), "being taken in");
        let _ = std::fs::remove_dir_all(folder.join(".taking"));
    }

    // Sent already, its message may still wait for its turn behind one under way: each one-off of
    // the request that was sent is named with where it went, to be looked for there.
    #[test]
    fn the_wake_ups_of_the_request_sent_already_are_named_with_where_they_went() {
        let home = tempfile::tempdir().unwrap();
        let folder = home.path();
        let now = super::super::told::now();
        let asked = now - 1_000;
        let soon = now / 1000 + 600;
        let sent = |letters: &str, record: Value| {
            std::fs::create_dir_all(folder.join(".occurrences")).unwrap();
            std::fs::write(folder.join(".occurrences").join(letters), record.to_string()).unwrap();
        };
        sent("Once1", serde_json::json!({ "name": format!("{soon}-Once1"), "delivery_session": "ses_parent" }));
        sent("Once2", serde_json::json!({ "name": format!("{soon}-Once2") }));
        // (Kept before the request, though sent within it.)
        sent("Early1", serde_json::json!({ "name": format!("{soon}-Early1"), "made": asked - 60_000 }));
        sent("Daily1", serde_json::json!({ "name": format!("{soon}-Daily1-1d@0900"), "next": format!("{}-Daily1-1d@0900", soon + 86_400) }));
        let mut found = wakes_sent(Some(folder), Some(asked), now, "ses_work");
        found.sort();
        assert_eq!(found, [
            (format!("{soon}-Once1"), "ses_parent".to_owned()),
            (format!("{soon}-Once2"), "ses_work".to_owned()),
        ]);
        assert!(wakes_sent(Some(folder), Some(now + 60_000), now, "ses_work").is_empty(), "sent before the request");
        assert!(wakes_sent(Some(folder), Some(asked), asked + AT_WORK_LIMIT, "ses_work").is_empty(), "past the limit");
    }
}
