//! What an agent does to a session it started, beside starting and stopping it: puts it on another
//! model, as the model picker does, and lets its paused queue go on.

use kuvo_server::Refusal;
use serde_json::Value;

use crate::{BotEngine, Engine, SwitchWaits, disk, queue, start_session, wake_port::Unreachable};

/// A model as a session takes it, with how it's named: to the person (`shown`, with its effort),
/// and to an agent (`named`, with its `provider/model` and effort).
pub struct PickedModel {
    pub model: Value,
    pub shown: String,
    pub named: String,
}

/// What a session's queue did when its model changed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AfterSwitch {
    /// It wasn't waiting at a limit: nothing of it started.
    AtRest,
    /// It's at work, and goes on there after this.
    Working(SwitchWaits),
    /// It waited at a usage limit, and went on by itself on the new model.
    WentOn,
    /// It waited at a usage limit, and what it was to go on with couldn't be sent: why.
    NotSent(String),
    /// It still waits at its limit (the same model and account), or for the person.
    StillWaits,
}

/// How a session's queue is held, for the agent that started it to let it go on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LedQueue {
    Open,
    /// The person holds it, or nothing says who does: theirs to resume.
    UsersPause,
    /// It waits at a usage limit: until when, in words.
    Limit(String),
    /// What waited at a limit wasn't sent once it was over, and waits for the person: why, in words.
    ForUser(String),
    /// Its agent stopped it, or its turn failed: this many messages wait.
    Paused(usize),
    /// It was held so, and is let go.
    Resumed(Resumed),
}

/// What became of the messages that waited in a session's queue as it was let go.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Resumed {
    /// Those that go in order.
    pub waited: usize,
    /// Those nobody can say reached its agent: they go again only if the person sends them.
    pub unconfirmed: usize,
    pub first: FirstWaiting,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FirstWaiting {
    Went,
    /// A turn hasn't ended yet: it goes after that.
    AfterTurn,
    /// Nothing runs, and it waits still.
    Waits,
}

impl Engine {
    /// The model `given` names among those the picker offers here, for a session now on `current`:
    /// its own where none is given, so only its effort changes. Why not, in words.
    pub async fn pick_for_session(&self, current: &Value, given: Option<&Value>, effort: Option<&Value>, here: &str) -> Result<PickedModel, String> {
        let own = current["id"].is_string().then_some(current);
        let given = given.or(own);
        let _running = start_session::start_unknown(self, given).await;
        let offered = self.offered_models().await;
        if let Some(provider) = signed_out(given, &offered.signed_out) {
            return Err(format!("The account {provider} is signed out on {here}. Ask the user to sign in to it in Settings › Accounts, or pick another from list_models."));
        }
        let (chosen, variant, _) = start_session::pick_model(given, effort, &offered.models, here)?;
        // (The same model keeps what else was picked for it, and its effort where none is named.)
        let same = chosen["providerID"] == current["providerID"] && chosen["id"] == current["id"];
        let mut model = if same { current.clone() } else { chosen };
        if let Some(variant) = variant {
            model["variant"] = Value::String(variant);
        }
        Ok(self.name_model(model, &offered.models))
    }

    /// How the model a session is on now is named.
    pub async fn named_model(&self, model: &Value) -> PickedModel {
        self.name_model(model.clone(), &self.offered_models().await.models)
    }

    /// How a session put on `new` says it: the model and its effort, and the account where only
    /// that changes. (By the name it was given: a login or a plan isn't for a conversation.)
    pub async fn switched_to(&self, old: &Value, new: &PickedModel) -> String {
        let same = |field: &str| old[field] == new.model[field];
        if same("providerID") || !same("id") || !same("variant") {
            return new.shown.clone();
        }
        let label = match &self.agent_models {
            Some(models) => models.known_catalog().await.ok().and_then(|catalog| {
                catalog.accounts.into_iter().find(|account| new.model["providerID"] == account.provider.as_str())?.label
            }),
            None => None,
        };
        match label.filter(|label| !label.trim().is_empty() && !label.contains('@')) {
            Some(label) => format!("{} on {}", new.shown, label.trim()),
            None => format!("{} on another account", new.shown),
        }
    }

    fn name_model(&self, model: Value, offered: &[Value]) -> PickedModel {
        let text = |field: &str| model[field].as_str().unwrap_or_default();
        let (provider, id) = (text("providerID"), text("id"));
        let row = offered.iter().find(|row| {
            row["providerID"] == provider && (row["id"] == id || row["aliases"].as_array().is_some_and(|aliases| aliases.iter().any(|alias| alias == id)))
        });
        let name = row.and_then(|row| row["name"].as_str()).unwrap_or(id);
        let effort = Some(text("variant")).filter(|effort| !effort.is_empty());
        let effort_shown = effort.map(|effort| format!(", {effort} effort")).unwrap_or_default();
        PickedModel {
            shown: match effort {
                Some(effort) => format!("{name} · {}", kuvo_protocol::bot_words::effort_title(effort)),
                None => name.to_owned(),
            },
            named: format!("{name} ({provider}/{id}{effort_shown})"),
            model,
        }
    }
}

/// Whether two models are run by the same coding agent, so its own conversation goes on.
pub fn same_agent(one: &Value, other: &Value) -> bool {
    let agent = |model: &Value| match model["providerID"].as_str().unwrap_or_default() {
        // (Every other provider is OpenCode's.)
        provider if crate::models::agent_provider(provider) => provider.split('@').next().map(str::to_owned),
        _ => None,
    };
    agent(one) == agent(other)
}

/// The signed-out account a model's name asks for.
fn signed_out(given: Option<&Value>, signed_out: &std::collections::BTreeSet<String>) -> Option<String> {
    let given = given?;
    let provider = given.as_str().and_then(|name| name.trim().split_once('/')).map(|(provider, _)| provider).or_else(|| given["providerID"].as_str())?;
    signed_out.contains(provider).then(|| provider.to_owned())
}

impl BotEngine {
    /// The conversation put on `model`, with `said` as the line it shows of it: from the next step
    /// of a turn under way, or its next turn; and what it did then.
    pub async fn switch_model(&self, session: &str, model: &Value, said: String) -> Result<AfterSwitch, Unreachable> {
        let failed = |error: std::io::Error| Unreachable(error.to_string());
        let source = self.theirs(session).await.ok_or_else(|| Unreachable("That conversation isn't here.".into()))?;
        let waited = self.engine.queues.get(session).await.map_err(failed)?.has_limit_stop();
        let Some(turn) = source.switch_model(session, model.clone(), Some(said)).await.map_err(failed)? else {
            return Err(Unreachable("That conversation isn't here.".into()));
        };
        if !waited {
            return Ok(turn.map_or(AfterSwitch::AtRest, AfterSwitch::Working));
        }
        // (The queue hears of it by itself too: done here first, so what it did can be said.)
        // (It's on the new model by now, whatever comes of that.)
        if let Err(error) = queue::model_selected(&self.engine, session, model, disk::now()).await {
            return Ok(AfterSwitch::NotSent(error.to_string()));
        }
        let waits = self.engine.queues.get(session).await.map_err(failed)?.waits_on();
        Ok(if waits { AfterSwitch::StillWaits } else { AfterSwitch::WentOn })
    }

    /// Whether another agent's message began the session's turn, and its agent has said and done
    /// nothing since: stopped now, nobody can say whether it has the message.
    pub async fn is_being_given(&self, session: &str) -> bool {
        queue::is_being_given(&self.engine, session).await
    }

    /// How the session's queue is held.
    pub async fn led_queue(&self, session: &str) -> Result<LedQueue, Refusal> {
        queue::led_queue(&self.engine, session, false).await
    }

    /// What waits in a session's queue set going, in order, where its agent's stop or a failed turn
    /// holds it; how it
    /// was held. Where the person paused it, or a usage limit holds it, it's left as it is.
    pub async fn resume_led(&self, session: &str) -> Result<LedQueue, Refusal> {
        queue::led_queue(&self.engine, session, true).await
    }
}
