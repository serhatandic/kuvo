//! `settings_read` and `settings_change`: a computer's settings, as its own pages have them, and
//! the app's own. What an agent may change by itself is decided by the computer they're on
//! (`kuvo_services::settings`). Only a verified request can skip a reversible value’s card. The line with Undo, and the card, are in the conversation here.

use std::sync::Arc;

use kuvo_store::bot_turns::ON_A_CARD;
use kuvo_peers::{calls::{SETTINGS_FEATURE, Tool}, directory::Member};
use kuvo_services::{
    proposals::{Asker, Draft, Later},
    settings::{self, AgentSettings, Asked, Computer, Did, Elsewhere, Stands},
};
use kuvo_wire::keys::encode;
use serde_json::{Map, Value, json};

use super::{Caller, calls::{Keep, Went, name_of}, refused, said, skills::asker};
use crate::work::{Work, watch::tools::Said};

const STARTING: &str = "Kuvo is still starting on this computer. Try again in a moment.";
const KIND: &str = "setting";

/// Whether a call from another computer is about this one's app alone.
pub(in crate::work) fn own_app(tool: Tool, args: &Map<String, Value>) -> bool {
    tool == Tool::Settings && settings::about_the_app(args)
}

/// One of those computers in a row, as a sentence names them: "Mini and MacBook".
fn listed(names: &[String]) -> String {
    match names {
        [names @ .., last] if !names.is_empty() => format!("{} and {last}", names.join(", ")),
        names => names.concat(),
    }
}

// (Their futures are on the heap: under a tool's call, reading and changing a page is deep.)
impl Work {
    pub fn attach_agent_settings(&self, settings: AgentSettings) {
        settings.reach(Arc::new(Others(self.clone())));
        let _ = self.agent_settings.set(settings);
    }

    /// An open card about another computer says whether it can be done now, so it's read again as
    /// that computer goes, comes back or updates. With none open, nothing is read.
    pub fn follow_settings_cards(&self) {
        let Some((proposals, _)) = self.proposing.clone() else { return };
        let (work, mut waiting, mut peers) = (self.clone(), proposals.waiting(), self.peers.clone());
        tokio::spawn(async move {
            let mut seen: Vec<(String, String)> = Vec::new();
            loop {
                let asking: std::collections::BTreeSet<String> = waiting.borrow_and_update().iter().map(|ask| ask.session.clone()).collect();
                let now: Vec<(String, String)> = asking.iter().flat_map(|session| proposals.open_with(session, KIND))
                    .filter_map(|open| open.payload["computer"]["key"].as_str().map(str::to_owned))
                    .map(|key| {
                        let stands = match work.settings_stand(&key) {
                            Stands::Ready => String::new(),
                            Stands::Waits(why) | Stands::Gone(why) => why,
                        };
                        (key, stands)
                    })
                    .collect();
                if seen != now && !now.is_empty() { proposals.changed(); }
                let open = !now.is_empty();
                seen = now;
                tokio::select! {
                    heard = waiting.changed() => if heard.is_err() { return },
                    heard = peers.changed(), if open => if heard.is_err() { return },
                }
            }
        });
    }

    /// How another computer stands for a change there, as its card says it.
    fn settings_stand(&self, key: &str) -> Stands {
        let view = self.peers.view();
        let Some(member) = view.roster.members.iter().find(|member| encode(&member.key) == key) else {
            return Stands::Gone("It isn’t one of your computers any more.".into());
        };
        let name = name_of(member);
        // (A rented one on standby is woken for it.)
        if view.away(&member.key) && !view.wakes_by_itself(&member.key) {
            Stands::Waits(format!("{name} can’t be reached now"))
        } else if view.lacks(&member.key, SETTINGS_FEATURE) {
            Stands::Waits(format!("{name} needs a newer version of Kuvo for this"))
        } else {
            Stands::Ready
        }
    }

    /// What `AgentSettings::answer` says on another computer. An error is said as it is.
    fn settings_there<'a>(&'a self, peer: &'a Member, caller: &'a Caller, what: Value) -> Later<'a, Result<Value, String>> {
        Box::pin(async move {
            let name = name_of(peer);
            let older = || format!("{name} needs a newer version of Kuvo for this. It updates by itself.");
            let view = self.peers.view();
            let away = view.away(&peer.key) && !view.wakes_by_itself(&peer.key);
            if !away && view.lacks(&peer.key, SETTINGS_FEATURE) { return Err(older()); }
            let changes = matches!(what["do"].as_str(), Some("change" | "apply" | "undo"));
            let args = what.as_object().cloned().unwrap_or_default();
            match self.call_peer(peer, "settings", args, caller, Keep::No, None).await {
                Went::Answer(answer) if answer.refused => Err(answer.text),
                Went::Answer(answer) => serde_json::from_str(&answer.text).map_err(|_| format!("{name}’s answer couldn’t be read.")),
                Went::Failed(why) => Err(why),
                Went::Older => Err(older()),
                Went::Offline { .. } => Err(self.offline_words(&name)),
                Went::Away { sent: true, .. } if changes => Err(format!("{name} didn’t answer in time, so it may be done already. Look at how it is there before you try again.")),
                Went::Away { why: super::calls::Unanswered::Sandbox, .. } =>
                    Err(format!("{name} is on standby. Its current settings aren’t kept here.")),
                Went::Away { why, .. } => Err(format!("{name} isn’t answering ({why}), so its settings can’t be read or changed now, and nothing is kept for later. Try again once it’s back.")),
            }
        })
    }

    /// The computer the tool is for (`None`: this one). Without a name, the app's own page is the
    /// app's on the computer the person is at.
    fn settings_of(&self, settings: &AgentSettings, args: &Map<String, Value>) -> Result<Option<Member>, String> {
        let named = args.get("computer").and_then(Value::as_str).is_some_and(|name| !name.trim().is_empty());
        if named || !args.get("page").and_then(Value::as_str).is_some_and(settings::is_app) {
            return self.computer_of(args.get("computer"));
        }
        let view = self.peers.view();
        let places = settings.apps();
        let at: Vec<_> = places.iter().filter(|place| place.at).collect();
        let open = if at.is_empty() { places.iter().collect() } else { at.clone() };
        let member = |key: &kuvo_peers::directory::ComputerKey| view.roster.member(key).cloned();
        match open.as_slice() {
            [one] => match &one.key {
                None => Ok(None),
                Some(key) => member(key).map(Some).ok_or_else(|| "That computer isn’t one of theirs any more.".into()),
            },
            [] => Err("Kuvo's app isn't open on any computer this one knows of now, and it keeps these settings itself, so they can't be read or changed. Nothing is kept for later: tell the user it works once the app is open.".into()),
            several => {
                let names: Vec<String> = several.iter().map(|place| place.key.as_ref().map_or_else(|| self.own_name(), |key| member(key).as_ref().map_or_else(|| "another computer".into(), name_of))).collect();
                let names = listed(&names);
                let why = if at.is_empty() { format!("It isn't known which computer the user is at, and the app is open on {names}") } else { format!("The user is at {names}") };
                Err(format!("{why}. Each has its own look, sounds and notifications. Unless they said which one, ask them in plain words, by those names, then send it as computer."))
            }
        }
    }

    pub(super) fn settings_read_tool<'a>(&'a self, caller: Option<&'a Caller>, args: &'a Map<String, Value>) -> Later<'a, Said> {
        Box::pin(async move {
            let Some(settings) = self.agent_settings.get() else {
                return refused(STARTING);
            };
            match self.settings_of(settings, args) {
                Err(why) => refused(why),
                Ok(None) => settings.read(args).await.map_or_else(refused, said),
                Ok(Some(peer)) => {
                    let Some(caller) = caller else {
                        return refused("Only a conversation on this computer can read another's settings.");
                    };
                    match self.settings_there(&peer, caller, json!({ "do": "read", "args": without_computer(args) })).await {
                        Ok(answer) => said(answer["text"].as_str().unwrap_or_default()),
                        Err(why) => refused(why),
                    }
                }
            }
        })
    }

    pub(super) fn settings_change_tool<'a>(&'a self, caller: Option<&'a Caller>, args: &'a Map<String, Value>, requested: bool) -> Later<'a, Said> {
        Box::pin(async move {
            let (Some(settings), Some(_)) = (self.agent_settings.get(), &self.proposing) else {
                return refused(STARTING);
            };
            let Some(caller) = caller else {
                return refused("Only a conversation on this computer can change settings.");
            };
            let reason = args.get("why").and_then(Value::as_str).map(str::to_owned);
            let peer = match self.settings_of(settings, args) {
                Ok(peer) => peer,
                Err(why) => return refused(why),
            };
            let Some(peer) = peer else {
                let change = if requested { settings.requested_change(args) } else { settings.change(args) };
                return match change.await {
                    Asked::Done(did) => self.settings_done(settings, caller, None, *did).await,
                    Asked::Refused(why) => refused(why),
                    Asked::Card(wanted) => {
                        let title = wanted.title.clone();
                        self.settings_asked(caller, title, wanted.draft(reason)).await
                    }
                };
            };
            let mut came = match self.settings_there(&peer, caller, json!({ "do": "change", "args": without_computer(args) })).await {
                Ok(came) => came,
                Err(why) => return refused(why),
            };
            let computer = Computer { key: encode(&peer.key), name: name_of(&peer) };
            let unread = || refused(format!("{}’s answer couldn’t be read. Look at how it is there before you try again.", computer.name));
            if came.get("done").is_some() {
                let Ok(did) = serde_json::from_value::<Did>(came["done"].take()) else { return unread() };
                return self.settings_done(settings, caller, Some(computer), did).await;
            }
            let title = format!("{} on {}", came["card"]["wanted"]["title"].as_str().unwrap_or("This"), computer.name);
            match settings::draft(computer.clone(), &caller.session, &came["card"], reason) {
                Ok(draft) => self.settings_asked(caller, title, draft).await,
                Err(_) => unread(),
            }
        })
    }

    /// What was changed at once, with its line in the conversation.
    fn settings_done<'a>(&'a self, settings: &'a AgentSettings, caller: &'a Caller, computer: Option<Computer>, did: Did) -> Later<'a, Said> {
        Box::pin(async move {
            // (In a subagent's own conversation nobody reads it: its agent says so instead.)
            let unseen = did.told_unseen();
            let (Some(step), Some(asker), Some((proposals, _))) = (did.step, asker(Some(caller)), &self.proposing) else { return said(unseen) };
            let mut answer = said(did.told.clone());
            let step = step.at_once(computer, &caller.session);
            let payload = step.payload.clone();
            match proposals.done_at_once(asker, step) {
                Ok(step) => {
                    answer.wake.changed = Some(json!([step]));
                    answer
                }
                // (Without its Undo a change doesn't stay.)
                Err(why) => refused(match settings.take_back(&payload).await {
                    Ok(()) => format!("{why} So nothing was changed."),
                    Err(failed) => format!("{why} It is changed, and couldn't be put back: {failed} Tell the user. {}", did.told),
                }),
            }
        })
    }

    fn settings_asked<'a>(&'a self, caller: &'a Caller, title: String, draft: Draft) -> Later<'a, Said> {
        Box::pin(async move {
            let Some((proposals, _)) = &self.proposing else { return refused(STARTING) };
            // (Never in a subagent's own conversation: the person doesn't read there.)
            let Some(asker): Option<Asker> = asker(Some(caller)) else {
                return refused(format!("{title} is for the person to decide, and a subagent can't ask them. Say in your result what should change and why, so the conversation you work for asks."));
            };
            match proposals.propose(asker, draft).await {
                Ok(made) => said(format!(
                    "{title} is for the user to decide: asked them, {ON_A_CARD}{}. Nothing is changed yet. You get their answer as a message, so go on or end your turn; don't wait, and don't change it another way. If they leave it for three days it ends, and no message comes.",
                    if made.replaced { ", in place of the one you asked before" } else { "" }
                )),
                Err(why) => refused(why),
            }
        })
    }
}

fn without_computer(args: &Map<String, Value>) -> Map<String, Value> {
    let mut args = args.clone();
    args.remove("computer");
    args.remove("user_request");
    args.remove("why");
    args
}

/// The person's other computers, for the cards and lines about them.
struct Others(Work);

impl Elsewhere for Others {
    fn stands(&self, key: &str) -> Stands {
        self.0.settings_stand(key)
    }

    fn ask<'a>(&'a self, key: &'a str, asker: &'a str, what: Value) -> Later<'a, Result<Value, String>> {
        Box::pin(async move {
            let peer = self.0.peers.view().roster.members.iter().find(|member| encode(&member.key) == key).cloned()
                .ok_or("It isn’t one of your computers any more.")?;
            let caller = self.0.asking(asker).await.ok_or("The conversation that asked for this isn’t here any more.")?;
            self.0.settings_there(&peer, &caller, what).await
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn computers_are_named_as_a_sentence_does() {
        let of = |names: &[&str]| listed(&names.iter().map(|name| (*name).to_owned()).collect::<Vec<_>>());
        assert_eq!((of(&["Mini"]), of(&["Mini", "MacBook"]), of(&["Mini", "MacBook", "PC"])), ("Mini".into(), "Mini and MacBook".into(), "Mini, MacBook and PC".into()));
    }

    #[test]
    fn only_what_is_about_the_app_is_taken_by_a_computer_that_takes_no_work() {
        let args = |value: Value| value.as_object().cloned().unwrap();
        assert!(own_app(Tool::Settings, &args(json!({"do":"read","args":{"page":"app"}}))));
        assert!(own_app(Tool::Settings, &args(json!({"do":"undo","back":{"section":"app"}}))));
        for other in [json!({"do":"read","args":{}}), json!({"do":"change","args":{"page":"storage"}}), json!({"do":"apply","args":{"page":"app"},"wanted":{"section":"storage"}}), json!({"do":"undo","args":{"page":"app"},"back":{"section":"browser"}})] {
            assert!(!own_app(Tool::Settings, &args(other.clone())), "{other}");
        }
        assert!(!own_app(Tool::Bots, &args(json!({"do":"read","args":{"page":"app"}}))));
    }
}
