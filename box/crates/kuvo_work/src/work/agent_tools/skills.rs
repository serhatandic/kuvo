//! The person's skills, for any agent: read them (`skill_read`), and propose a new one or a change
//! (`skill_propose`). Requested, reversible changes share the switches' line and Undo.
//! And what else Marketplace does with a skill or a service, when they ask an agent for it: each
//! asks them on a card, or is done at once with its Undo in the chat.

use kuvo_store::bot_turns::ON_A_CARD;
use kuvo_services::{marketplace::routes::skill_tools::Came, proposals::Asker};
use serde_json::{Map, Value, json};

use super::{Caller, Said, refused, said};
use crate::work::Work;

const NOT_HERE: &str = "Skills can't be read on this computer.";
const NO_SERVICES: &str = "Services can't be read on this computer.";

impl Work {
    pub(super) async fn skill_read_tool(&self, args: &Map<String, Value>) -> Said {
        let Some((_, skills)) = &self.proposing else { return refused(NOT_HERE) };
        match skills.read_skills(args).await {
            Ok(text) => said(text),
            Err(why) => refused(why),
        }
    }

    pub(super) async fn skill_propose_tool(&self, caller: Option<&Caller>, args: &Map<String, Value>, requested: bool) -> Said {
        let Some((proposals, skills)) = &self.proposing else { return refused(NOT_HERE) };
        let Some(asker) = asker(caller) else {
            return refused("Only a conversation on this computer can propose a skill here.");
        };
        let retry = || json!(kuvo_wire::json::digest(&Value::Object(args.clone())));
        let draft = match skills.propose_skill(args).await {
            Ok(draft) => draft,
            Err(why) => {
                if requested && let Some(done) = skills.recovered_write(proposals, &asker, &retry()).await {
                    return self.marketplace_result(asker, Ok(done), false).await;
                }
                return refused(why);
            }
        };
        if requested && !proposals.open_with(&asker.session, draft.kind).iter().any(|old| old.key == draft.key) {
            let came = skills.save_requested(draft, proposals, &asker, retry()).await;
            return self.marketplace_result(asker, came, false).await;
        }
        match proposals.propose(asker, draft).await {
            Ok(made) => said(format!(
                "Asked the user, on a card in this conversation{}. Nothing is saved yet: they can change the text, then add it or not. You get their answer as a message, so go on or end your turn; don't wait or write the skill's files yourself. If they leave it for three days it ends, and no message comes. If they don't see the card, they need to open this conversation in an up-to-date Kuvo.",
                if made.replaced { ", in place of the one you proposed before" } else { "" }
            )),
            Err(why) => refused(why),
        }
    }

    pub(super) async fn service_read_tool(&self) -> Said {
        let Some((_, marketplace)) = &self.proposing else { return refused(NO_SERVICES) };
        match marketplace.read_services().await {
            Ok(text) => said(text),
            Err(why) => refused(why),
        }
    }

    /// `skill_add`, `skill_change`, `service_add` and `service_change`.
    pub(super) async fn marketplace_tool(&self, tool: &str, caller: Option<&Caller>, args: &Map<String, Value>, access: Option<kuvo_services::tool_access::ToolAccess>, requested: bool) -> Said {
        let services = tool.starts_with("service");
        let Some((_, marketplace)) = &self.proposing else { return refused(if services { NO_SERVICES } else { NOT_HERE }) };
        // (Before anything is done: the person sees it, or its card, in the conversation that asked.)
        let Some(asker) = asker(caller) else {
            return refused("Only a conversation the user reads can do this, on the computer it runs on. A subagent says in its result what should be done, so the conversation it works for does it.");
        };
        let came = match tool {
            "skill_add" => marketplace.add_skills(args, access.expect("skill source")).await,
            "skill_change" => marketplace.change_skill(args, access.expect("skill source"), requested).await,
            "service_add" => marketplace.add_service(args, access.expect("service source")).await,
            _ => marketplace.change_service(args, requested).await,
        };
        self.marketplace_result(asker, came, services).await
    }

    async fn marketplace_result(&self, asker: Asker, came: Result<Came, String>, services: bool) -> Said {
        let Some((proposals, marketplace)) = &self.proposing else { return refused(NOT_HERE) };
        match came {
            Ok(Came::Said(words)) => said(words),
            Ok(Came::Ask(draft)) => match proposals.propose(asker, draft).await {
                Ok(made) => said(format!(
                    "Asked the user, {ON_A_CARD}{}. Nothing is done yet. You get their answer as a message, so go on or end your turn; don't wait, and don't do it another way. If they leave it for three days it ends, and no message comes.",
                    if made.replaced { ", in place of the one you asked before" } else { "" }
                )),
                Err(why) => refused(why),
            },
            Ok(Came::Kept(step, told)) => {
                let mut answer = said(told);
                answer.wake.changed = Some(json!([step]));
                answer
            }
            Ok(Came::Done(step, told)) => {
                let payload = step.payload.clone();
                match proposals.done_at_once(asker, step) {
                    Ok(step) => {
                        let mut answer = said(told);
                        answer.wake.changed = Some(json!([step]));
                        answer
                    }
                    // (Without its Undo a change doesn't stay.)
                    Err(why) => {
                        let back = if services { marketplace.undo_service_change(&payload).await } else { marketplace.undo_skill_change(&payload).await };
                        refused(match back {
                            Ok(()) => format!("{why} So nothing was changed."),
                            Err(failed) => format!("{why} This is done, and couldn't be taken back: {failed} Tell the user."),
                        })
                    }
                }
            }
            Err(why) => refused(why),
        }
    }
}

/// Who asks. None: a subagent's own conversation, or none here, where the person doesn't read.
pub(super) fn asker(caller: Option<&Caller>) -> Option<Asker> {
    let caller = caller.filter(|caller| !caller.data["parentID"].is_string() && !caller.data["metadata"]["kuvo"]["engineFor"].is_string())?;
    Some(Asker {
        session: caller.session.clone(),
        child: caller.child.clone(),
        bot: caller.bot.as_ref().map(|bot| bot.id.clone()),
        name: caller.bot.is_some().then(|| caller.name.clone()),
    })
}
