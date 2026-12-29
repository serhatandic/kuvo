//! What a conversation's events say of it from moment to moment, as its list row shows it: its
//! model thinking, its steps failing one after the other, its last turn stopped on an error or a usage limit, retrying a while, and a
//! bot's turn begun by a wake-up.

use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};

use serde_json::Value;
use tokio::time::Instant;

use super::{activity::Failed, reasoning::Reasoning};

/// How long a turn retries (no step begun since) before it's blocked.
const RETRY_BLOCKS_AFTER: Duration = Duration::from_secs(10);

/// What blocks a conversation, as its row says (`blocked`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Blocked {
    Error,
    Limit,
}

impl Blocked {
    /// What a failed turn's or a retry's `error` blocks it with: a usage limit, else an error (a
    /// sign-in that ended among them).
    fn of(error: &Value) -> Self {
        if crate::queue::limit::is_limit(error) { Self::Limit } else { Self::Error }
    }

    pub(crate) fn word(self) -> &'static str {
        match self {
            Self::Error => "error",
            Self::Limit => "limit",
        }
    }
}

/// The moments of the conversations here, as they stand.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Moments {
    pub thinking: BTreeSet<String>,
    /// Those at work whose last steps failed, several in a row.
    pub failing: BTreeSet<String>,
    /// Those whose last turn stopped on an error or a limit, and that haven't run since.
    pub stopped: BTreeMap<String, Blocked>,
    /// Those that have been retrying a while.
    pub retrying: BTreeMap<String, Blocked>,
    /// Those whose turn under way began with a wake-up.
    pub waking: BTreeSet<String>,
    /// Those a limit doesn't hold any more, by when the last turn it stopped had ended.
    pub limits_over: BTreeMap<String, u64>,
    /// When the queue's limits were first read: one that stopped a turn before then and isn't in
    /// `stopped` is over. None: not read yet.
    pub limits_known: Option<u64>,
}

/// How a conversation's last turn stopped, as its header says in the write that ends the turn.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Stopped {
    pub on: Blocked,
    /// When it ended, as the row that ends it says: the queue's limit is as old.
    pub at: u64,
}

impl Stopped {
    /// What still blocks it: an error does until it runs again or is read, a limit until the queue
    /// lets it go. What isn't heard of the queue yet never makes it look finished.
    pub(crate) fn blocks(self, id: &str, moments: &Moments) -> Option<Blocked> {
        let over = self.on == Blocked::Limit
            && (moments.limits_known.is_some_and(|known| self.at <= known)
                || moments.limits_over.get(id).is_some_and(|over| self.at <= *over));
        moments.stopped.get(id).copied().or((!over).then_some(self.on))
    }
}

/// Follows the events, keeping what `Moments` says.
#[derive(Default)]
pub(super) struct Follow {
    reasoning: Reasoning,
    stopped: BTreeMap<String, Blocked>,
    /// Retrying since: blocked from the deadline on, by the latest cause.
    retries: BTreeMap<String, (Instant, Blocked)>,
    /// Running, each with whether its turn began with a wake-up.
    turns: BTreeMap<String, bool>,
    /// Whether the first message delivered for the turn about to start was a wake-up (one
    /// delivered after it, as it starts, goes into that turn).
    next: BTreeMap<String, bool>,
    /// Those running with a step that failed since one worked.
    failed: BTreeMap<String, Failed>,
    limits_over: BTreeMap<String, u64>,
    limits_known: Option<u64>,
}

impl Follow {
    /// Those stopped as the list was last kept: stopped still, until they run.
    pub(super) fn seeded(stopped: impl IntoIterator<Item = (String, Blocked)>) -> Self {
        Self { stopped: stopped.into_iter().collect(), ..Self::default() }
    }

    pub(super) fn hear(&mut self, session: &str, kind: &str, data: &Value) {
        self.reasoning.hear(session, kind);
        if self.failed.contains_key(session) || matches!(kind, "session.tool.success" | "session.tool.failed") {
            let mut failed = self.failed.remove(session).unwrap_or_default();
            failed.hear(kind, data);
            if failed != Failed::default() {
                self.failed.insert(session.to_owned(), failed);
            }
        }
        let run_ends = matches!(kind, "session.execution.succeeded" | "session.execution.failed" | "session.execution.interrupted");
        match kind {
            "session.inbox.delivered" if !self.turns.contains_key(session) => {
                let message = &data["message"];
                let wakes = message["type"] == "user"
                    && message["text"].as_str().is_some_and(|text| text.starts_with(crate::WAKE_MARKER));
                self.next.entry(session.to_owned()).or_insert(wakes);
            }
            "session.execution.started" => {
                self.stopped.remove(session);
                let wakes = self.next.remove(session).unwrap_or(false);
                self.turns.insert(session.to_owned(), wakes);
            }
            // (Nothing runs and nothing's about to: what was to start a turn didn't.)
            "session.idle" => {
                self.next.remove(session);
            }
            "session.execution.succeeded" => {
                self.limits_over.remove(session);
            }
            "session.deleted" => {
                self.stopped.remove(session);
                self.limits_over.remove(session);
                self.turns.remove(session);
                self.next.remove(session);
            }
            "session.execution.failed" => {
                self.stopped.insert(session.to_owned(), Blocked::of(&data["error"]));
            }
            "session.retry.scheduled" => {
                let cause = Blocked::of(&data["error"]);
                self.retries
                    .entry(session.to_owned())
                    .and_modify(|(_, was)| *was = cause)
                    .or_insert((Instant::now() + RETRY_BLOCKS_AFTER, cause));
            }
            _ => {}
        }
        if run_ends && let Some(wakes) = self.turns.remove(session)
            && data["reason"] == "superseded"
        {
            // (It goes on in the turn that takes its place.)
            self.next.insert(session.to_owned(), wakes);
        }
        if run_ends || matches!(kind, "session.execution.started" | "session.deleted") {
            self.failed.remove(session);
        }
        // (A step begun, or the run over: it isn't retrying.)
        if run_ends
            || matches!(kind, "session.execution.started" | "session.deleted" | "session.step.started"
                | "session.text.started" | "session.reasoning.started" | "session.tool.called")
        {
            self.retries.remove(session);
        }
    }

    /// The queue let go of the limit that stopped the turn that ended at `stopped`.
    pub(super) fn limit_over(&mut self, session: &str, stopped: u64) {
        self.limits_over.insert(session.to_owned(), stopped);
    }

    pub(super) fn limits_read(&mut self, at: u64) {
        self.limits_known = Some(at);
    }

    /// The queue kept no stop for a turn that failed at a limit: it stopped on an error, until it
    /// runs again.
    pub(super) fn limit_unkept(&mut self, session: &str) {
        if let Some(blocked) = self.stopped.get_mut(session) {
            *blocked = Blocked::Error;
        }
    }

    /// Events were missed: what's running and about to is known again only from the next.
    pub(super) fn missed(&mut self) {
        self.turns.clear();
        self.next.clear();
        self.failed.clear();
    }

    pub(super) fn advance(&mut self) {
        self.reasoning.advance();
    }

    pub(super) fn next(&self) -> Option<Instant> {
        let now = Instant::now();
        let retry = self.retries.values().map(|(at, _)| *at).filter(|at| *at > now).min();
        self.reasoning.next().into_iter().chain(retry).min()
    }

    pub(super) fn moments(&self) -> Moments {
        let now = Instant::now();
        Moments {
            thinking: self.reasoning.visible(),
            failing: self.failed.iter().filter(|(_, failed)| failed.again_and_again()).map(|(id, _)| id.clone()).collect(),
            stopped: self.stopped.clone(),
            retrying: self.retries.iter().filter(|(_, (at, _))| *at <= now).map(|(id, (_, by))| (id.clone(), *by)).collect(),
            waking: self.turns.iter().filter(|(_, wakes)| **wakes).map(|(id, _)| id.clone()).collect(),
            limits_over: self.limits_over.clone(),
            limits_known: self.limits_known,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test(start_paused = true)]
    async fn a_turn_stopped_on_a_limit_stays_stopped_until_it_runs_again() {
        let mut follow = Follow::default();
        follow.hear("ses_a", "session.execution.started", &json!({}));
        let limit = json!({ "error": { "type": "provider.rate-limit", "message": "Slow down." } });
        follow.hear("ses_a", "session.execution.failed", &limit);
        follow.hear("ses_b", "session.execution.failed", &json!({ "error": { "type": "provider.auth", "message": "Sign in again." } }));
        let now = follow.moments();
        assert_eq!(now.stopped.get("ses_a"), Some(&Blocked::Limit));
        assert_eq!(now.stopped.get("ses_b"), Some(&Blocked::Error));
        follow.hear("ses_a", "session.execution.started", &json!({}));
        assert!(!follow.moments().stopped.contains_key("ses_a"));
    }

    #[tokio::test(start_paused = true)]
    async fn a_retry_blocks_only_once_it_has_gone_on_a_while_and_ends_with_a_step() {
        let mut follow = Follow::default();
        let retry = json!({ "error": { "type": "provider.overloaded", "message": "Overloaded." } });
        follow.hear("ses_a", "session.retry.scheduled", &retry);
        assert!(follow.moments().retrying.is_empty());
        tokio::time::advance(RETRY_BLOCKS_AFTER).await;
        assert_eq!(follow.moments().retrying.get("ses_a"), Some(&Blocked::Error));
        follow.hear("ses_a", "session.text.started", &json!({}));
        assert!(follow.moments().retrying.is_empty());
    }

    #[test]
    fn steps_that_fail_one_after_the_other_are_said_until_one_works_or_the_turn_ends() {
        let mut follow = Follow::default();
        let mut ends = |well: bool| {
            follow.hear("ses_a", if well { "session.tool.success" } else { "session.tool.failed" }, &json!({ "id": "c1" }));
            follow.moments().failing.contains("ses_a")
        };
        assert_eq!([false, false, true, false, false, false, false, true].map(&mut ends), [false, false, false, false, false, true, true, false]);
        assert_eq!([false, false, false].map(&mut ends), [false, false, true]);
        follow.hear("ses_a", "session.execution.succeeded", &json!({}));
        assert_eq!((follow.moments().failing.len(), follow.failed.len()), (0, 0));
    }

    #[test]
    fn a_turn_a_wake_up_begins_is_waking_and_one_steered_into_isnt() {
        let mut follow = Follow::default();
        let wake = json!({ "message": { "type": "user", "text": "[Wake-up] check the build" } });
        follow.hear("ses_bot", "session.inbox.delivered", &wake);
        follow.hear("ses_bot", "session.execution.started", &json!({}));
        assert!(follow.moments().waking.contains("ses_bot"));
        follow.hear("ses_bot", "session.execution.succeeded", &json!({}));
        assert!(follow.moments().waking.is_empty());
        follow.hear("ses_bot", "session.inbox.delivered", &json!({ "message": { "type": "user", "text": "Hello" } }));
        follow.hear("ses_bot", "session.execution.started", &json!({}));
        // (A wake-up steered into the turn under way doesn't make it a wake-up's.)
        follow.hear("ses_bot", "session.inbox.delivered", &wake);
        assert!(follow.moments().waking.is_empty());
    }

    #[test]
    fn the_first_message_delivered_before_a_turn_starts_says_whose_turn_it_is() {
        let wake = json!({ "message": { "type": "user", "text": "[Wake-up] check the build" } });
        let yours = json!({ "message": { "type": "user", "text": "And the tests" } });
        let mut follow = Follow::default();
        // (Yours taken in as the wake-up's turn starts: still the wake-up's.)
        follow.hear("ses_bot", "session.inbox.delivered", &wake);
        follow.hear("ses_bot", "session.inbox.delivered", &yours);
        follow.hear("ses_bot", "session.execution.started", &json!({}));
        assert!(follow.moments().waking.contains("ses_bot"));
        // (It goes on in a turn that takes its place.)
        follow.hear("ses_bot", "session.execution.interrupted", &json!({ "reason": "superseded" }));
        follow.hear("ses_bot", "session.execution.started", &json!({}));
        assert!(follow.moments().waking.contains("ses_bot"));
        follow.hear("ses_bot", "session.execution.succeeded", &json!({}));
        // A wake-up whose turn never started doesn't mark a later one.
        follow.hear("ses_bot", "session.inbox.delivered", &wake);
        follow.hear("ses_bot", "session.idle", &json!({}));
        follow.hear("ses_bot", "session.execution.started", &json!({}));
        assert!(follow.moments().waking.is_empty());
        let mut follow = Follow::default();
        follow.hear("ses_bot", "session.inbox.delivered", &yours);
        follow.hear("ses_bot", "session.inbox.delivered", &wake);
        follow.hear("ses_bot", "session.execution.started", &json!({}));
        assert!(follow.moments().waking.is_empty());
    }

    #[test]
    fn a_limit_blocks_until_the_queue_lets_that_one_go_whichever_is_heard_first() {
        let mut follow = Follow::default();
        let limit = |at| Stopped { on: Blocked::Limit, at };
        // Its end is known, and nothing of it heard yet, of the events or the queue.
        assert_eq!(limit(20).blocks("ses_a", &follow.moments()), Some(Blocked::Limit));
        follow.limits_read(10);
        assert_eq!(limit(20).blocks("ses_a", &follow.moments()), Some(Blocked::Limit));
        // One from before the start that the queue doesn't hold is over.
        assert_eq!(limit(9).blocks("ses_a", &follow.moments()), None);
        follow.limit_over("ses_a", 20);
        assert_eq!(limit(20).blocks("ses_a", &follow.moments()), None);
        // It went on and stopped again, the news of which is late.
        assert_eq!(limit(30).blocks("ses_a", &follow.moments()), Some(Blocked::Limit));
        assert_eq!(Stopped { on: Blocked::Error, at: 9 }.blocks("ses_a", &follow.moments()), Some(Blocked::Error));
    }
}
