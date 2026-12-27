//! One snapshot for naming, listing and choosing among the asks of a session.
//! The agent gets an abbreviation. Only native IDs reach the watcher and the agent adapter.

use super::{
    BotEngine, Value, Work, catchup::asks_in, lines::describe_permission, question::Question,
    tools::Ask,
};
use sha2::{Digest, Sha256};

pub(super) struct OpenAsk {
    pub short: String,
    pub ask: Ask,
}

impl Ask {
    pub fn id(&self) -> &str {
        match self {
            Self::Permission(value) | Self::Question(value) => {
                value["id"].as_str().unwrap_or_default()
            }
        }
    }
}

impl OpenAsk {
    pub fn line(&self, work: &Work, session: &Value) -> String {
        match &self.ask {
            Ask::Permission(value) => work.permission_line(session, value, &self.short),
            Ask::Question(value) => work.form_line(session, value, &self.short),
        }
    }

    pub fn words(&self) -> String {
        match &self.ask {
            Ask::Permission(value) => describe_permission(value),
            Ask::Question(value) => {
                let q = Question::of(value);
                format!("Asks: {}\n{}", q.whole(), q.how_to_answer())
            }
        }
    }

    pub fn named(&self) -> String {
        format!("(ask {}) {}", self.short, self.words())
    }
}

pub(super) async fn current(engine: &BotEngine, session: &str) -> Option<Vec<OpenAsk>> {
    let (permissions, questions, whole) = asks_in(engine, session).await;
    whole.then(|| {
        abbreviate(
            permissions
                .into_iter()
                .map(Ask::Permission)
                .chain(questions.into_iter().map(Ask::Question)),
        )
    })
}

fn abbreviate(asks: impl Iterator<Item = Ask>) -> Vec<OpenAsk> {
    // Never use a position. Removing the first ask mustn't give its name to the second.
    let mut open: Vec<_> = asks
        .map(|ask| OpenAsk {
            short: hex::encode(Sha256::digest(ask.id())),
            ask,
        })
        .collect();
    let full: Vec<_> = open.iter().map(|item| item.short.clone()).collect();
    for item in &mut open {
        let mut len = 8;
        while len < item.short.len()
            && full
                .iter()
                .any(|other| other != &item.short && other.starts_with(&item.short[..len]))
        {
            len += 1;
        }
        item.short.truncate(len);
    }
    open
}
