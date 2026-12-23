//! Your next prompt in a conversation, as its box suggests it (`sessions.suggestion`): made by the
//! model picked in Settings once an answer is in, for whoever has the conversation open. The box
//! decides when there's one; a client shows it, and following it is what says it's open.

use serde::Deserialize;

use crate::client::BoxClient;
use crate::follow::{Follow, Followed, follow_lines};
use crate::paths;

/// One suggestion: its words, and the answer it's for.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Suggestion {
    pub id: String,
    pub text: String,
}

/// What the box suggests now: none while there's nothing to.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct Now {
    #[serde(default)]
    pub suggestion: Option<Suggestion>,
}

impl BoxClient {
    /// Follows what's suggested in `session`: now, and again as it changes.
    pub fn follow_suggestion(&self, session: &str) -> Follow<Followed<Now>> {
        follow_lines(self, format!("kuvo/sessions/{}/suggestion/events", paths::segment(session)))
    }

    /// The same for a conversation on another computer, through this box's line.
    pub fn follow_peer_suggestion(&self, session: &str, computer: &str) -> Follow<Followed<Now>> {
        follow_lines(self, crate::messages::peer_route(computer, session, "suggestion/events"))
    }
}
