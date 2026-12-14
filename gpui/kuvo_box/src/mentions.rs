//! Suggestions for @ in a conversation or group chat. The box ranks them and supplies the
//! text to insert, the session to name and the bot's sidebar appearance when known.

use serde::Deserialize;

use crate::client::BoxClient;
use crate::error::Result;
use crate::paths;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct BotFace {
    pub id: String,
    pub look: crate::areas::Look,
}

/// One suggestion: what goes in the message, its name, what's beside it, what it is, and (an
/// agent's) its session, which the send names.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Mention {
    pub text: String,
    pub title: String,
    pub detail: Option<String>,
    pub kind: String,
    pub session: Option<String>,
    pub bot: Option<BotFace>,
}

impl BoxClient {
    /// Before a conversation has a session, there is no current agent to leave out.
    pub fn mentions(&self, session: Option<&str>, query: &str) -> Result<Vec<Mention>> {
        #[derive(Deserialize)]
        struct Answer {
            mentions: Vec<Mention>,
        }
        let id = paths::segment(session.unwrap_or("new"));
        let answer: Answer = self.get(&format!("kuvo/sessions/{id}/mentions?for=agents&q={}", paths::query_value(query)))?;
        Ok(answer.mentions)
    }

    /// What "@" offers in group chat `group` for `query`: its bots first, then the guests a
    /// message there can name, as its box ranks them.
    pub fn group_mentions(&self, group: &str, query: &str) -> Result<Vec<Mention>> {
        #[derive(Deserialize)]
        struct Answer {
            mentions: Vec<Mention>,
        }
        let answer: Answer = self.get(&format!("kuvo/groups/{}/mentions?q={}", paths::segment(group), paths::query_value(query)))?;
        Ok(answer.mentions)
    }
}
