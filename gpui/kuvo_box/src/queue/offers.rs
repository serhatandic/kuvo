//! Queue actions shared by listed messages and the sending offer in `kuvo/info`.

use serde::Deserialize;

/// One action, as its box words it (#5616): which it is (`steer`, `now`, `edit`, `remove`,
/// `resume`), its title, and its tooltip where it has one.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Action {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub tooltip: Option<String>,
}

/// What's offered in one of a conversation's states: a line of words, the main action (`go`) and
/// the rest (`menu`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
pub struct Offered {
    #[serde(default)]
    pub line: Option<String>,
    #[serde(default)]
    pub go: Option<Action>,
    #[serde(default)]
    pub menu: Vec<Action>,
}

/// What's offered in each of a conversation's states: a client draws the one it's in, as its box
/// says whether it runs.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
pub struct ByState {
    #[serde(default)]
    pub running: Offered,
    #[serde(default)]
    pub idle: Offered,
}

impl ByState {
    pub fn now(&self, running: bool) -> &Offered {
        if running { &self.running } else { &self.idle }
    }
}

/// When the agent reads what's sent while it works, where that isn't its next step, as the box
/// says it with the queue (`bar.running.menu`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WhileWorking {
    /// Beside Send in its menu: "When it finishes".
    pub when: String,
    /// The same where others wait for after the run, which it goes ahead of.
    pub first: String,
    /// Beside Queue for After This Run, which goes behind them.
    pub last: String,
    /// On Send, before its keys.
    pub tooltip: String,
    /// In the empty message box.
    pub placeholder: String,
    /// Under one that waits in the conversation.
    pub waiting: String,
    /// Offered on one on its way there, instead of Steer.
    pub now: Action,
}

impl ByState {
    /// None where it's the agent's next step, or the box doesn't say.
    pub fn while_working(&self) -> Option<WhileWorking> {
        let said = |id: &str| self.running.menu.iter().find(|action| action.id == id);
        let steer = said("steer")?;
        let title = |id: &str| said(id).map(|action| action.title.clone());
        Some(WhileWorking {
            when: steer.title.clone(), first: title("first")?, last: title("last")?, tooltip: steer.tooltip.clone()?,
            placeholder: title("typing")?, waiting: title("waiting")?, now: said("now")?.clone(),
        })
    }
}

/// What's offered on a message of yours on its way, before a list has it, as its box says it
/// beforehand (`kuvo/info`'s `sendingOffer`): what its row will offer, and where it'll be drawn.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct SendingOffer {
    pub actions: ByState,
    #[serde(rename = "shownIn")]
    pub shown_in: String,
}
