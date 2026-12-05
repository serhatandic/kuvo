//! A finish held until what its session left running is over (a build, a subagent; not a service
//! it left up): told nothing meanwhile, and looked at again as that ends, as it stops counting at
//! its limit, or every little while, in case its end wasn't heard.

use std::time::Duration;

use serde_json::Value;

use super::{
    Watcher,
    background::{Running, WorkOrder},
    is_archived, started_by,
    told::{ENGINE, Waited},
};

/// How often a finish that waits looks whether that's over, in case its end wasn't heard.
pub const WAITING_LOOK: Duration = Duration::from_secs(10 * 60);
/// The first of those looks, sooner: a server just started may not listen yet.
pub const FIRST_LOOK: Duration = Duration::from_secs(60);
/// How soon one that couldn't be looked at is looked at again.
pub const AGAIN: Duration = Duration::from_secs(60);

/// Whether what a session left running holds its finish: any of it but its services, or, for a turn
/// that answered a question, only what began since that was asked.
pub fn holds(still: Option<&Running>, asked: Option<u64>, order: Option<&WorkOrder>) -> bool {
    let Some(work) = still.and_then(Running::awaited) else {
        return false;
    };
    asked.is_none_or(|asked| work.started_since(asked, order))
}

impl Watcher {
    /// Held: told nothing until what it left running is over, however long that takes.
    pub(super) fn wait_for(
        &self,
        session: &str,
        since: u64,
        asked: Option<u64>,
        order: Option<WorkOrder>,
    ) {
        let was = self.kept().waited(session);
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
            self.kept().wait(session, &waited);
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

    /// Every finish that waits, looked at again as what any session left running changes: one
    /// whose work is done is told at once (the timed looks stay, in case a change isn't heard).
    pub(super) fn follow_left_running(&self) {
        let engine = self.work().list.engine().work_engine();
        let Some(mut changes) = engine.left_running_changes() else {
            return;
        };
        let watcher = self.clone();
        tokio::spawn(async move {
            while changes.changed().await.is_ok() && !watcher.inner.over() {
                for (session, waited) in watcher.kept().all_waited() {
                    if waited.from == ENGINE {
                        let _ = watcher.settle(&session).await;
                    }
                }
            }
        });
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
                .filter(|waited| waited.from == ENGINE);
            if waited.is_none() || watcher.inner.over() {
                return;
            }
            // (Looked at again as its finish would be: told, or held on.)
            let _ = watcher.settle(&session).await;
            if watcher
                .kept()
                .waited(&session)
                .is_some_and(|waited| waited.from == ENGINE)
            {
                watcher.look_while_waiting(&session, WAITING_LOOK);
            }
        });
    }

    /// One whose finish waits, looked at now: gone, at work again (its end comes back here), or
    /// told as its finish would be. An error where it couldn't be read.
    pub(super) async fn settle(&self, id: &str) -> Result<(), ()> {
        if !self.inner.settling.lock().expect("settling").insert(id.to_owned()) {
            return Ok(());
        }
        let settled = self.settle_now(id).await;
        self.inner.settling.lock().expect("settling").remove(id);
        settled
    }

    async fn settle_now(&self, id: &str) -> Result<(), ()> {
        if self.inner.over()
            || self
                .kept()
                .waited(id)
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
        let Some(session) = Self::session(&engine, id).await else {
            self.kept().let_go_of(id);
            return Ok(());
        };
        let Some(starter) = started_by(&session).map(str::to_owned) else {
            self.kept().let_go_of(id);
            return Ok(());
        };
        if Self::at_work(&engine, id).await {
            return Ok(());
        }
        self.finish(&engine, &session, &starter, None).await;
        Ok(())
    }

    /// A bot's session that finished quietly (no one asked to hear of it): shown to its bot finishing.
    pub(super) async fn finished_quietly(&self, session: &Value, bot: &str) {
        let id = session["id"].as_str().unwrap_or_default();
        if is_archived(session) || self.kept().stopped().contains_key(id) {
            return;
        }
        self.work().records.note_oversight(bot, id, "finished");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::background::Command;

    fn command(started: u64, ports: Vec<u16>) -> Command {
        Command { id: format!("cmd{started}"), command: "npm run dev".into(), started, order: None, folder: None, ports }
    }

    // A session that leaves a dev server up is finished at once; a build it started for the
    // request holds its finish; one from before the request doesn't.
    #[test]
    fn a_service_or_work_from_before_the_request_does_not_hold_its_finish() {
        let serving = Running { commands: vec![command(20, vec![5173])], ..Running::default() };
        assert!(!holds(Some(&serving), Some(10), None));
        assert!(!holds(Some(&serving), None, None));
        let building = Running { commands: vec![command(20, vec![])], ..Running::default() };
        assert!(holds(Some(&building), Some(10), None));
        assert!(!holds(Some(&building), Some(30), None), "begun before the request");
        assert!(!holds(None, Some(10), None));
    }
}
