//! `settings_read` and `settings_change`: this computer's settings, as its own pages have them.
//! What an agent may change by itself is decided there (`kuvo_services::settings`), from the
//! setting alone: a conversation's mode, or whoever its agent says asked, changes nothing.

use kuvo_engine::bot_turns::ON_A_CARD;
use kuvo_services::{
    proposals::Asker,
    settings::{AgentSettings, Asked},
};
use serde_json::{Map, Value};

use super::{Caller, refused, said};
use crate::work::{Work, watch::tools::Said};

const STARTING: &str = "Kuvo is still starting on this computer. Try again in a moment.";

impl Work {
    pub fn attach_agent_settings(&self, settings: AgentSettings) {
        let _ = self.agent_settings.set(settings);
    }

    pub(super) async fn settings_read_tool(&self, args: &Map<String, Value>) -> Said {
        let Some(settings) = self.agent_settings.get() else {
            return refused(STARTING);
        };
        settings.read(args).await.map_or_else(refused, said)
    }

    pub(super) async fn settings_change_tool(&self, caller: Option<&Caller>, args: &Map<String, Value>) -> Said {
        let (Some(settings), Some((proposals, _))) = (self.agent_settings.get(), &self.proposing) else {
            return refused(STARTING);
        };
        let Some(caller) = caller else {
            return refused("Only a conversation on this computer can change its settings.");
        };
        match settings.change(args).await {
            Asked::Done(words) => said(words),
            Asked::Refused(why) => refused(why),
            // (Never in a subagent's own conversation: the person doesn't read there.)
            Asked::Card(wanted) if caller.data["parentID"].is_string() || caller.data["metadata"]["kuvo"]["engineFor"].is_string() => {
                refused(format!("{} is for the person to decide, and a subagent can't ask them. Say in your result what should change and why, so the conversation you work for asks.", wanted.title))
            }
            Asked::Card(wanted) => {
                let title = wanted.title.clone();
                let asker = Asker {
                    session: caller.session.clone(),
                    bot: caller.bot.as_ref().map(|bot| bot.id.clone()),
                    name: caller.bot.is_some().then(|| caller.name.clone()),
                };
                let reason = args.get("reason").and_then(Value::as_str).map(str::to_owned);
                match proposals.propose(asker, wanted.draft(reason)).await {
                    Ok(made) => said(format!(
                        "{title} is for the user to decide: asked them, {ON_A_CARD}{}. Nothing is changed yet. You get their answer as a message, so go on or end your turn; don't wait, and don't change it another way. If they leave it for three days it ends, and no message comes.",
                        if made.replaced { ", in place of the one you asked before" } else { "" }
                    )),
                    Err(why) => refused(why),
                }
            }
        }
    }
}
