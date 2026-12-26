//! Kuvo's own calls that stand still until the person does something: a card of the browser, a
//! request of the Vault. An agent reads what's written to it only once its step is over, and such a
//! call is its step. So what the person writes ends the wait: the call answers that nothing came of
//! it, and the agent reads the message in the same turn. It's never taken for a yes.
//!
//! One rule for every agent: the line hands the message over as it always does, then ends the waits
//! (`tell`). An agent that takes no message mid-turn (Antigravity) has it in the call's own answer
//! (`give`), as that's all it hears before its turn ends.

use std::{
    collections::{BTreeMap, HashMap},
    sync::{Arc, Mutex, MutexGuard},
};

use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

#[derive(Clone, Default)]
pub struct PersonWaits(Arc<Mutex<State>>);

#[derive(Default)]
struct State {
    last: u64,
    open: BTreeMap<u64, Open>,
    /// Who hears of each conversation where a wait begins.
    begun: Option<mpsc::UnboundedSender<String>>,
    /// What the person wrote, by the conversation whose call answers with it.
    words: HashMap<String, String>,
}

struct Open {
    session: String,
    root: String,
    wrote: CancellationToken,
}

impl Open {
    /// Whether a message to `session` is one this wait keeps from being read: its own, or that of
    /// the conversation its subagent works for, which stands still with it.
    fn keeps(&self, session: &str) -> bool {
        self.session == session || self.root == session
    }

    fn say(&self, begun: &mpsc::UnboundedSender<String>) {
        let _ = begun.send(self.root.clone());
        if self.session != self.root {
            let _ = begun.send(self.session.clone());
        }
    }
}

/// A call waiting for the person, until it's dropped.
pub struct PersonWait {
    waits: PersonWaits,
    id: u64,
    wrote: CancellationToken,
}

impl PersonWait {
    /// Once the person wrote instead.
    pub async fn wrote(&self) {
        self.wrote.cancelled().await;
    }
}

impl Drop for PersonWait {
    fn drop(&mut self) {
        self.waits.state().open.remove(&self.id);
    }
}

impl PersonWaits {
    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(|error| error.into_inner())
    }

    /// A call of `session` begins to wait. `root`: the conversation it works for, its own included.
    pub fn begin(&self, session: &str, root: &str) -> PersonWait {
        let wrote = CancellationToken::new();
        let open = Open { session: session.to_owned(), root: root.to_owned(), wrote: wrote.clone() };
        let mut state = self.state();
        if let Some(begun) = &state.begun {
            open.say(begun);
        }
        state.last += 1;
        let id = state.last;
        state.open.insert(id, open);
        drop(state);
        PersonWait { waits: self.clone(), id, wrote }
    }

    /// Whether a message to `session` would wait for the person's own answer.
    pub fn holds(&self, session: &str) -> bool {
        self.state().open.values().any(|open| open.keeps(session) && !open.wrote.is_cancelled())
    }

    /// The person wrote to `session`, and its agent has the message.
    pub fn tell(&self, session: &str) {
        for open in self.state().open.values().filter(|open| open.keeps(session)) {
            open.wrote.cancel();
        }
    }

    /// The same, with the message itself as the answer of one of the calls. False where none waits.
    pub fn give(&self, session: &str, words: &str) -> bool {
        let mut state = self.state();
        let State { open, words: given, .. } = &mut *state;
        let mut to = None;
        for open in open.values().filter(|open| open.keeps(session) && !open.wrote.is_cancelled()) {
            to.get_or_insert_with(|| open.session.clone());
            open.wrote.cancel();
        }
        let Some(to) = to else { return false };
        let given = given.entry(to).or_default();
        if !given.is_empty() {
            given.push_str("\n\n");
        }
        given.push_str(words);
        true
    }

    /// What the person wrote, for the answer of `session`'s call: told once.
    pub fn take_words(&self, session: &str) -> Option<String> {
        self.state().words.remove(session)
    }

    /// Each conversation where a wait begins, those that wait now first. For one listener.
    pub(crate) fn begun(&self) -> mpsc::UnboundedReceiver<String> {
        let (say, begun) = mpsc::unbounded_channel();
        let mut state = self.state();
        state.open.values().for_each(|open| open.say(&say));
        state.begun = Some(say);
        begun
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn what_the_person_writes_ends_every_wait_that_kept_it_from_being_read() {
        let waits = PersonWaits::default();
        let own = waits.begin("ses_a", "ses_a");
        let child = waits.begin("ses_child", "ses_a");
        let other = waits.begin("ses_b", "ses_b");
        let mut begun = waits.begun();
        for expected in ["ses_a", "ses_a", "ses_child", "ses_b"] {
            assert_eq!(begun.try_recv().unwrap(), expected);
        }
        waits.tell("ses_a");
        own.wrote().await;
        child.wrote().await;
        assert!(!waits.holds("ses_a") && !waits.holds("ses_child"));
        assert!(waits.holds("ses_b") && !other.wrote.is_cancelled());
        let _late = waits.begin("ses_c", "ses_c");
        assert_eq!(begun.try_recv().unwrap(), "ses_c");
        assert!(begun.try_recv().is_err());
    }

    #[test]
    fn a_message_given_as_an_answer_is_told_once_and_only_while_one_waits() {
        let waits = PersonWaits::default();
        assert!(!waits.give("ses_a", "Lost?"));
        let first = waits.begin("ses_a", "ses_a");
        let second = waits.begin("ses_a", "ses_a");
        assert!(waits.give("ses_a", "Open the page"));
        assert!(first.wrote.is_cancelled() && second.wrote.is_cancelled());
        assert!(!waits.give("ses_a", "And this"), "nothing waits for it any more");
        assert_eq!(waits.take_words("ses_a").as_deref(), Some("Open the page"));
        assert_eq!(waits.take_words("ses_a"), None);
    }
}
