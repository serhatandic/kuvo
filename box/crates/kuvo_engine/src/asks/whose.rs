//! Whose an ask of a session is. What a session asks that another conversation started is its
//! starter's first, and nobody else's: until it's answered, or the starter is done with it without
//! an answer. That's for the work watcher to say, which brings the starter the ask and hears its
//! turns end (`kuvo_work`'s `watch/holding.rs`): it notes it in `kuvo_store::work::TOLD`. The card in
//! the starter's chat, the lists, what's counted and the notices all go by this one answer.

use std::path::Path;

use serde_json::{Map, Value};

/// What the watcher noted of the asks.
#[derive(Default)]
pub(crate) struct Whose(Value);

impl Whose {
    pub(crate) fn read_now(home: &Path) -> Self {
        let told = kuvo_store::work::TOLD.read(&home.join("run"));
        Self(told.inspect_err(|error| eprintln!("Kuvo could not read whose asks are: {error}")).ok().flatten().unwrap_or_default())
    }

    pub(crate) async fn read(home: &Path) -> Self {
        let home = home.to_owned();
        tokio::task::spawn_blocking(move || Self::read_now(&home)).await.unwrap_or_default()
    }

    /// What was told of a session, and noted of its asks.
    pub(crate) fn of(&self, session: &str) -> &Value {
        &self.0["sessions"][session]
    }

    /// Whether `ask` of `session` (the conversation, for a subagent's) is its starter's now, so the
    /// person isn't asked. `notes`: the session's own. `here`: whether the starter is on this
    /// computer, and then whether it's archived. On restart the letter already sent to
    /// another computer still counts while its list of conversations is coming in.
    pub(crate) fn is_starters(
        &self,
        session: &str,
        ask: &str,
        notes: Option<&Map<String, Value>>,
        here: impl FnOnce(&str) -> Option<bool>,
        elsewhere: &dyn Fn(&str) -> bool,
    ) -> bool {
        let Some(starter) = crate::start_session::ask_starter(notes) else { return false };
        let noted = |field: &str| self.of(session)[field].as_array().is_some_and(|asks| asks.iter().any(|each| each == ask));
        // (One that went with a stop is never told its starter.)
        if noted("askHandedOn") || noted("askNewsSuppressed") {
            return false;
        }
        here(starter).map_or_else(
            || self.of(session)["askLetters"][ask].is_object() || elsewhere(starter),
            |archived| !archived,
        )
    }
}
