//! What a group chat's menu offers beside its pin, and what is asked first, in words.
use super::{service::GroupChats, view::Freshness, *};
use kuvo_protocol::routes::types::GetKuvoGroupChatsCandidatesStatus200CandidatesItemPersonMember as Pick;
use serde_json::json;

impl GroupChats {
    pub(super) fn menu(&self, group_chat: &GroupChatRef) -> Reply<serde_json::Value> {
        let row = self.row(group_chat)?;
        let mut menu = json!({"actions":[
            {"id":"rename","label":"Rename"},
            {"id":"delete","label":"Delete","destructive":true,"confirm":{
                "title":format!("Delete “{}”?", row.name),
                "message":self.comes_to(group_chat, &row),
                "label":"Delete",
            }},
        ]});
        if let Some(held) = self.held(group_chat)? {
            menu["held"] = held.into();
        }
        Ok(menu)
    }

    fn held(&self, group_chat: &GroupChatRef) -> Reply<Option<String>> {
        let computer = view::computers(&self.0.reader).into_iter().find(|c| c.key == group_chat.host).ok_or(GroupChatError::Missing)?;
        let name = &computer.name;
        let view = self.0.reader.view();
        Ok(match computer.freshness {
            Freshness::Fresh if self.manages(&group_chat.host) => None,
            Freshness::Fresh | Freshness::Unsupported => Some(needs_update(name)),
            Freshness::Unavailable | Freshness::Stale => {
                let member = view.roster.members.iter().find(|m| kuvo_wire::keys::encode(&m.key) == group_chat.host);
                // (Else this computer's own line is down, or that one is asleep: its notice says so.)
                let offline = view.relay_connected && member.is_some_and(|m| self.0.reader.rental_said(&m.key, name).is_none());
                let why = computer.notice.filter(|_| !offline).unwrap_or_else(|| format!("{name} is offline."));
                Some(format!("{why} Rename or delete it once {name} is back."))
            }
            Freshness::Checking => computer.notice,
        })
    }

    /// What deleting it comes to: what goes, what ends, and what stays.
    fn comes_to(&self, group_chat: &GroupChatRef, row: &GroupChatSummary) -> String {
        let mut words = "Its messages and results are deleted.".to_owned();
        let here = self.0.actor.watch(group_chat).ok().map(|chat| chat.borrow().clone());
        // (Of one on another computer its row says that someone is at work, not who.)
        let (at_work, handed_out) = match &here {
            Some(chat) => (
                chat.grant.as_ref().filter(|_| row.waiting != Some(true)).map(|g| chat.name_of(&g.key.member).to_owned()),
                chat.tasks().any(|t| t.status == TaskStatus::Started),
            ),
            None => ((row.state != GroupChatState::Resting && row.waiting != Some(true)).then(|| "Whoever is at work".to_owned()), false),
        };
        if let Some(name) = &at_work {
            words.push_str(&format!(" {name} stops what it’s doing here."));
        }
        if at_work.is_some() || handed_out {
            words.push_str(" Work already handed out goes on.");
        }
        let names = self.names(group_chat, row);
        let keep = if names.len() == 1 && names[0] != MEMBERS { "keeps its own conversation" } else { "keep their own conversations" };
        words.push_str(&format!("\n\n{} {keep} and files. This can’t be undone.", asks::joined(&names)));
        words
    }

    /// Its members as they're called now, its leader first.
    fn names(&self, group_chat: &GroupChatRef, row: &GroupChatSummary) -> Vec<String> {
        let leader = MemberSpec::Bot(row.leader.clone());
        let others = row.other_members.iter().flatten().map(|pick| match pick {
            Pick::Bot(b) => MemberSpec::Bot(b.bot.clone()),
            Pick::Session(s) => MemberSpec::Session(s.session.clone()),
        });
        let all: Vec<_> = std::iter::once(leader).chain(others).collect();
        let mut names: Vec<_> = all.iter().filter_map(|spec| Some(view::resolve(&self.0.reader, group_chat, spec, "").ok()?.name)).collect();
        // (One that can't be found now is still counted.)
        match all.len() - names.len() {
            0 => {}
            _ if names.is_empty() => names.push(MEMBERS.into()),
            missing => names.push(format!("{missing} more")),
        }
        names
    }
}

const MEMBERS: &str = "Its members";

pub(super) fn needs_update(computer: &str) -> String {
    format!("Update Kuvo on {computer} to rename or delete its group chats.")
}
