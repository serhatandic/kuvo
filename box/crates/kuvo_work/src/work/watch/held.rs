//! A report waiting on an unread turn or a wake-up scheduled as part of the request.

use std::time::Duration;

use kuvo_store::wakes::Contents;

use serde_json::Value;

use super::{
    Watcher,
    background::{AT_WORK_LIMIT, WorkOrder},
    due::UNREAD,
    is_archived, started_by,
    told::{ENGINE, Waited},
    turns,
};

/// How often a finish that waits looks whether that's over, in case its end wasn't heard.
pub const WAITING_LOOK: Duration = Duration::from_secs(10 * 60);
/// The first of those looks, sooner: the turn may have just become readable.
pub const FIRST_LOOK: Duration = Duration::from_secs(60);
/// How soon one that couldn't be looked at is looked at again.
pub const AGAIN: Duration = Duration::from_secs(60);

/// Whether what a session has (`all`) may hold its request asked at `asked` (ms): its limit not past,
/// and none held.
fn may_hold(all: &Contents, asked: u64, now: u64) -> bool {
    now < asked.saturating_add(AT_WORK_LIMIT) && all.place.hold.is_none()
}

/// Whether a one-off set at `made` (ms) and due at `due` (s) is of the request asked at `asked`: set
/// since, and due within `AT_WORK_LIMIT` of it.
fn of_request(made: i64, due: i64, asked: u64) -> bool {
    made as u64 >= asked && (due as u64).saturating_mul(1000) < asked.saturating_add(AT_WORK_LIMIT)
}

/// Whether a wake-up of the session's own holds the finish of its request, asked at `asked` (ms):
/// one that comes once, set since the request was asked, and due within `AT_WORK_LIMIT` of it. Its
/// turn is then part of the request, and its reply can be the report. A repeating one, one due
/// later, one from before the request, a watch, or any while they're held, doesn't hold it; none does
/// past `AT_WORK_LIMIT` from the request, though it never came.
pub fn wake_holds(all: &Contents, asked: Option<u64>, now: u64) -> bool {
    asked.is_some_and(|asked| may_hold(all, asked, now)
        && all.wakes.iter().any(|wake| wake.repeat.is_none() && wake.due.is_some_and(|due| of_request(wake.made, due, asked))))
}

/// The one-off wake-ups of the session's own from its request (as for `wake_holds`) that were sent
/// already: each one's name and the conversation it went to. Its message may still wait for its
/// turn there, behind a turn under way, and so hold the finish too.
pub fn wakes_sent(all: &Contents, asked: Option<u64>, now: u64) -> Vec<(String, String)> {
    let Some(asked) = asked.filter(|asked| may_hold(all, *asked, now)) else { return Vec::new() };
    all.sent.iter()
        // (`<due>-<letters>`, and a repeat after that.)
        .filter(|sent| sent.name.split_once('-').is_some_and(|(due, rest)| !rest.contains('-') && due.parse().is_ok_and(|due| of_request(sent.made, due, asked))))
        .map(|sent| (sent.name.clone(), sent.session.clone()))
        .collect()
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

    use kuvo_store::wakes::{Place, Sent, Wake, name};

    fn wake(due: u64, letters: &str, repeat: Option<&str>, made: u64) -> Wake {
        let due = Some(due as i64);
        Wake {
            letters: letters.into(), name: name(due, letters, repeat), due, repeat: repeat.map(Into::into), note: "Check CI.".into(), summary: None,
            made: made as i64, sending: None,
        }
    }

    // #5584: a session that schedules its own wake-up within the request ("I'll check CI in ten
    // minutes") is held until it comes; a repeating one, one due past the limit, one from before
    // the request, or any while its wake-ups are held, isn't waited on; nor any once the limit from
    // the request has gone by.
    #[test]
    fn a_wake_up_of_its_own_from_the_request_holds_its_finish_until_its_limit() {
        let now = super::super::told::now();
        let asked = now - 1_000;
        let (soon, late) = (now / 1000 + 600, (asked + AT_WORK_LIMIT) / 1000 + 60);
        let with = |wake: Wake| Contents { wakes: vec![wake], ..Contents::default() };
        let holds = |all: &Contents| wake_holds(all, Some(asked), now);
        assert!(!holds(&Contents::default()), "none");
        let mut one = with(wake(soon, "Soon1", None, now));
        assert!(holds(&one));
        assert!(!wake_holds(&one, None, now), "no request");
        assert!(!wake_holds(&one, Some(now + 60_000), now), "kept before the request");
        assert!(!wake_holds(&one, Some(asked), asked + AT_WORK_LIMIT), "past the limit");
        one.place = Place { hold: Some("paused".into()), ..Place::default() };
        assert!(!holds(&one), "its wake-ups held");
        assert!(!holds(&with(wake(soon, "Again1", Some("30m"), now))), "a repeating one");
        assert!(!holds(&with(wake(late, "Later1", None, now))), "due past the limit");
        assert!(!holds(&with(Wake { due: None, ..wake(soon, "Back1", None, now) })), "one that waits for the person");
    }

    // Sent already, its message may still wait for its turn behind one under way: each one-off of
    // the request that was sent is named with where it went, to be looked for there.
    #[test]
    fn the_wake_ups_of_the_request_sent_already_are_named_with_where_they_went() {
        let now = super::super::told::now();
        let asked = now - 1_000;
        let soon = now / 1000 + 600;
        let sent = |letters: &str, repeat: Option<&str>, made: u64| {
            let name = name(Some(soon as i64), letters, repeat);
            Sent { letters: letters.into(), name: name.clone(), delivery: name, session: "ses_parent".into(), made: made as i64, at: now as i64 }
        };
        let all = Contents {
            sent: vec![sent("Once1", None, now), sent("Early1", None, asked - 60_000), sent("Daily1", Some("1d@0900"), now)],
            ..Contents::default()
        };
        assert_eq!(wakes_sent(&all, Some(asked), now), [(format!("{soon}-Once1"), "ses_parent".to_owned())]);
        assert!(wakes_sent(&all, Some(now + 60_000), now).is_empty(), "sent before the request");
        assert!(wakes_sent(&all, Some(asked), asked + AT_WORK_LIMIT).is_empty(), "past the limit");
    }
}
