//! The person's skills, for any agent: read them (`skill_read`), and propose a new one or a change
//! (`skill_propose`). Proposing saves nothing: the person does, on the card it puts in the chat.

use kuvo_services::proposals::Asker;
use serde_json::{Map, Value};

use super::{Caller, Said, refused, said};
use crate::work::Work;

const NOT_HERE: &str = "Skills can't be read on this computer.";

impl Work {
    pub(super) async fn skill_read_tool(&self, args: &Map<String, Value>) -> Said {
        let Some((_, skills)) = &self.proposing else { return refused(NOT_HERE) };
        match skills.read_skills(args).await {
            Ok(text) => said(text),
            Err(why) => refused(why),
        }
    }

    pub(super) async fn skill_propose_tool(&self, caller: Option<&Caller>, args: &Map<String, Value>) -> Said {
        let Some((proposals, skills)) = &self.proposing else { return refused(NOT_HERE) };
        // (Never a subagent's own conversation: the person doesn't read there.)
        let Some(caller) = caller.filter(|caller| !caller.data["parentID"].is_string() && !caller.data["metadata"]["kuvo"]["engineFor"].is_string()) else {
            return refused("Only a conversation on this computer can propose a skill here.");
        };
        let draft = match skills.propose_skill(args).await {
            Ok(draft) => draft,
            Err(why) => return refused(why),
        };
        let asker = Asker {
            session: caller.session.clone(),
            bot: caller.bot.as_ref().map(|bot| bot.id.clone()),
            name: caller.bot.is_some().then(|| caller.name.clone()),
        };
        match proposals.propose(asker, draft).await {
            Ok(made) => said(format!(
                "Asked the user, on a card in this conversation{}. Nothing is saved yet: they can change the text, then add it or not. You get their answer as a message, so go on or end your turn; don't wait or write the skill's files yourself. If they leave it for three days it ends, and no message comes. If they don't see the card, they need to open this conversation in an up-to-date Kuvo.",
                if made.replaced { ", in place of the one you proposed before" } else { "" }
            )),
            Err(why) => refused(why),
        }
    }
}
