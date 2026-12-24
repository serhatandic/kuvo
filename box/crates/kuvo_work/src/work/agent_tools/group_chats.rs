//! Bind the tool to a live step and conversation before contacting the group chat
//! host. The host owns membership and serializes grants, actions and retries.
use super::{Caller, Said, Work, refused, said};
use crate::group_chats::*;
use kuvo_engine::group_turn::Delegation;
use serde_json::{Map, Value, json};
use std::sync::Arc;

impl Work {
    /// The resident owns the service, which can itself hold a voice adapter.
    pub fn attach_group_chats(&self, service: &Arc<dyn GroupChatService>) {
        let _ = self.group_chats.set(Arc::downgrade(service));
    }

    pub fn group_chat_voice(&self) -> voice::GroupChatVoice {
        voice::GroupChatVoice::new(self.clone(), self.list.engine().clone())
    }

    pub(crate) async fn group_chat_conversation(&self, member: &MemberId) -> Reply<String> {
        let missing = || {
            GroupChatError::Unavailable(
                "That conversation is no longer available on this computer.".into(),
            )
        };
        let session = match member {
            MemberId::Bot(id) => {
                let bot = crate::bots::here::BotHere::read(&self.bots, id).ok_or_else(missing)?;
                if bot.moving() || bot.unfinished {
                    return Err(missing());
                }
                bot.session
            }
            MemberId::Session(id) => {
                if self.bot_of_conversation(id).is_some() {
                    return Err(GroupChatError::Conflict);
                }
                id.clone()
            }
        };
        if !super::session_id(&session)
            || self.peers.view().local.ownership.frozen.contains(&session)
        {
            return Err(missing());
        }
        let engine = self.list.engine();
        let data = engine
            .group_chat_participant(&session)
            .await
            .map_err(|_| missing())?;
        if data["id"] != session
            || !data["parentID"].is_null()
            || !data["metadata"]["kuvo"]["engineFor"].is_null()
            || !data["metadata"]["kuvo"]["sideOf"].is_null()
            || data["metadata"]["kuvoSubagent"] == true
            || kuvo_engine::old_seat::is(&data)
            || crate::work::watch::is_archived(&data)
        {
            return Err(missing());
        }
        Ok(session)
    }

    /// Why a conversation of this computer can't work any more, once that's certain. One it can't
    /// read, or that nothing is known of yet, says nothing.
    pub(crate) async fn group_chat_ended(&self, member: &MemberId) -> Option<&'static str> {
        use crate::group_chats::{ARCHIVED, BOT_DELETED, DELETED};
        let id = match member {
            MemberId::Session(id) => id,
            MemberId::Bot(id) => {
                let view = self.peers.view();
                let here = view.roster.local().id;
                let gone = crate::bots::here::BotHere::read(&self.bots, id).is_none()
                    && view.held_nowhere(kuvo_peers::directory::RecordScope::Bot, id, &here, self.peers.now());
                return gone.then_some(BOT_DELETED);
            }
        };
        match self.list.engine().letter_lookup(id).await {
            Ok(Some(data)) => crate::work::watch::is_archived(&data).then_some(ARCHIVED),
            Ok(None) => {
                let local = &self.peers.view().local;
                let read = !local.from_last_run && local.list.as_ref().is_some_and(|list| !list.sessions.contains_key(id));
                read.then_some(DELETED)
            }
            Err(_) => None,
        }
    }

    pub(crate) fn group_chat_computer(&self) -> Reply<String> {
        self.peers
            .view()
            .roster
            .here
            .map(|key| kuvo_wire::keys::encode(&key))
            .ok_or_else(|| GroupChatError::Unavailable("This computer's identity isn't ready.".into()))
    }

    /// What lets `caller` start or write `words`: only a group chat's discussion and its split need
    /// a source. A task reference is a selector, never evidence by itself. Check again
    /// for each action, before choosing local delivery or peer transport.
    pub(super) async fn action_source(
        &self,
        caller: &Caller,
        words: &str,
        target: Option<&str>,
        item: Option<&Value>,
        proposal: bool,
    ) -> Reply<Option<WorkSource>> {
        let denied = || {
            GroupChatError::Refused("Use the exact task from the user, your job or an assigned Work Queue item. A group chat discussion can't authorize other work.".into())
        };
        match self
            .list
            .engine()
            .check_work(&caller.session, words, target, proposal)
            .await
        {
            Delegation::Ordinary => return Ok(None),
            Delegation::Verified(source) => return Ok(Some(source)),
            Delegation::Refused => return Err(denied()),
            Delegation::NeedsSource => {}
        }
        let bot = caller
            .bot
            .as_ref()
            .filter(|b| !b.moving())
            .ok_or_else(denied)?;
        if words.trim().is_empty() {
            return Err(denied());
        }
        if let Some(link) = self.links.get() {
            let reference = match item {
                None | Some(Value::Null) => None,
                Some(Value::String(value)) => Some(value.clone()),
                Some(Value::Number(value)) => Some(value.to_string()),
                _ => return Err(denied()),
            };
            if let Some(id) = link
                .assigned_task(
                    &caller.session,
                    &bot.id,
                    reference.as_deref(),
                    words,
                    target,
                )
                .await
            {
                return Ok(Some(WorkSource::Task(id)));
            }
        }
        let job = crate::bots::job::job_of(bot, false);
        if job_scope(&job) == words.trim() {
            return Ok(Some(WorkSource::Job(bot.id.clone())));
        }
        Err(denied())
    }

    /// Whether the person themselves has since changed the job, or the Work Queue item, that gave
    /// `leader` the go-ahead for `words`. What can't be read or found says nothing.
    pub(crate) async fn group_chat_taken_back(&self, leader: &str, source: &WorkSource, words: &str) -> bool {
        let Some(bot) = crate::bots::here::BotHere::read(&self.bots, leader).filter(|bot| !bot.moving()) else {
            return false;
        };
        match source {
            // (Only the person changes a bot's job. One that says more than before still says this.)
            WorkSource::Job(_) => crate::bots::job::job_checked(&bot).is_ok_and(|job| !job_scope(&job).contains(words.trim())),
            WorkSource::Task(item) => match self.links.get() {
                Some(link) => link.taken_back(item, &bot.session, &bot.id, words).await,
                None => false,
            },
            WorkSource::UserMessage(_) | WorkSource::SessionLineage(_) | WorkSource::Delegation(_) => false,
        }
    }

    /// What the person asked `leader` for in the turn it's in: what they typed to it, the task they
    /// gave it, or its job when a wake-up began the turn. All of it from Kuvo's own records.
    pub(crate) async fn group_chat_wishes(&self, leader: &str, conversation: &str, item: Option<u64>) -> Vec<Wish> {
        let wish = |from, words: String| Wish { from, words, bot: Some(leader.to_owned()), used: false };
        let Some(prompts) = self.list.engine().turn_prompts(conversation).await else { return vec![] };
        let mut wishes: Vec<_> = prompts.iter().rev()
            .filter_map(|row| Some(wish(WishFrom::Message(row["id"].as_str()?.to_owned()), kuvo_engine::group_turn::typed(row)?)))
            .collect();
        if let (Some(number), Some(link)) = (item, self.links.get())
            && let Some((id, words)) = link.given_words(conversation, leader, number).await
        {
            wishes.push(wish(WishFrom::Item(id), words));
        }
        if prompts.last().is_some_and(|row| row["metadata"]["kuvo"]["wake"].is_object() && row["metadata"]["kuvo"]["person"] == false)
            && let Some(bot) = crate::bots::here::BotHere::read(&self.bots, leader).filter(|bot| !bot.moving() && bot.session == conversation)
            && let Ok(job) = crate::bots::job::job_checked(&bot)
            && !job_scope(&job).is_empty()
        {
            wishes.push(wish(WishFrom::Job, job_scope(&job).to_owned()));
        }
        wishes
    }

    /// Whether the person has since taken back what they asked for: the item closed, deleted, given
    /// to someone else or worded anew, or the job changed.
    pub(crate) async fn group_chat_wish_gone(&self, leader: &str, wish: &Wish) -> bool {
        match &wish.from {
            WishFrom::Message(_) | WishFrom::Chat(_) => false,
            WishFrom::Job => self.group_chat_taken_back(leader, &WorkSource::Job(leader.to_owned()), &wish.words).await,
            WishFrom::Item(id) => {
                let source = WorkSource::Task(id.clone());
                let (title, body) = wish.words.split_once("\n\n").unwrap_or((&wish.words, ""));
                self.group_chat_taken_back(leader, &source, title).await
                    || self.group_chat_taken_back(leader, &source, body).await
            }
        }
    }

    async fn group_chat_decline(&self, args: &Map<String, Value>, session: Option<&str>) -> Reply<()> {
        let none = || GroupChatError::Refused("This works in a turn that has a group chat’s assignment.".into());
        let service = self.group_chats.get().and_then(std::sync::Weak::upgrade).ok_or(GroupChatError::Unsupported)?;
        let engine = self.list.engine();
        let input = Value::Object(args.clone());
        let active = engine.active_tool(session.ok_or_else(none)?, "group_chat_decline", &input).await.ok_or_else(none)?;
        let prompts = engine.turn_prompts(&active.root).await.ok_or_else(none)?;
        let part = prompts.iter().find_map(|row| {
            serde_json::from_value::<GroupChatAssignment>(row["metadata"]["kuvo"]["groupChatPart"].clone()).ok()
        }).filter(|part| part.conversation == active.root).ok_or_else(none)?;
        let reason = args.get("reason").and_then(Value::as_str).unwrap_or_default();
        service.decline(part, reason.trim().to_owned()).await
    }

    /// Recheck a proposed assignment on the leader's computer. A discussion
    /// session has no starter and cannot count as the leader's prior work.
    pub async fn group_chat_work_source(
        &self,
        leader: &str,
        assignment: &Assignment,
    ) -> Option<WorkSource> {
        let bot = crate::bots::here::BotHere::read(&self.bots, leader)?;
        if bot.moving() {
            return None;
        }
        let engine = self.list.engine();
        let data = engine.letter_lookup(&bot.session).await.ok()??;
        let caller = self.caller_of(bot.session, data, true);
        let target = match &assignment.member {
            MemberId::Session(id) => {
                let child = engine.letter_lookup(id).await.ok()??;
                if kuvo_engine::started_by(&child) != Some(&caller.session) {
                    return None;
                }
                Some(id.as_str())
            }
            MemberId::Bot(id) => {
                let recipient = crate::bots::here::BotHere::read(&self.bots, id)?;
                if recipient.moving()
                    || !kuvo_engine::work_source(&self.bots, id, &recipient.session, leader)
                {
                    return None;
                }
                None
            }
        };
        self.action_source(&caller, &assignment.task, target, None, true)
            .await
            .ok()
            .flatten()
    }

    pub(super) async fn group_chat_tool(
        &self,
        name: &str,
        args: &Map<String, Value>,
        session: Option<&str>,
    ) -> Said {
        if name == "group_chat_decline" {
            return match self.group_chat_decline(args, session).await {
                Ok(()) => said("The leader hears it. Do none of the work, and end your turn."),
                Err(error) => refused(error.to_string()),
            };
        }
        let result = self.group_chat_call(name, args, session).await;
        match result {
            Ok(receipt) => match &receipt.outcome {
                ToolOutcome::Refused { reason, .. } => refused(reason),
                _ => said(json!(receipt).to_string()),
            },
            Err(error) => refused(error.to_string()),
        }
    }

    async fn group_chat_call(
        &self,
        name: &str,
        args: &Map<String, Value>,
        session: Option<&str>,
    ) -> Reply<ToolReceipt> {
        let service = self
            .group_chats
            .get()
            .and_then(std::sync::Weak::upgrade)
            .ok_or(GroupChatError::Unsupported)?;
        let mut call = self.bind_group_chat_call(name, args, session).await?;
        let picks = match &mut call.tool {
            GroupChatTool::GroupChatOpen(open) => open.members.iter_mut().collect::<Vec<_>>(),
            GroupChatTool::GroupChatAdd(add) => add
                .additions
                .iter_mut()
                .chain(&mut add.floor.add)
                .map(|addition| &mut addition.member)
                .collect(),
            GroupChatTool::GroupChatFloor(floor) => floor
                .add
                .iter_mut()
                .map(|addition| &mut addition.member)
                .collect(),
            _ => Vec::new(),
        };
        if picks
            .iter()
            .any(|spec| !matches!(spec, MemberSpec::Fresh(_)))
        {
            let directory = service.candidates().await?;
            for spec in picks {
                resolve(spec, &directory)?;
            }
        }
        if let GroupChatTool::GroupChatOpen(open) = &mut call.tool {
            let mut seen = std::collections::HashSet::from([call.member.clone()]);
            open.members.retain(|spec| match spec {
                MemberSpec::Bot(id) => seen.insert(MemberId::Bot(id.clone())),
                MemberSpec::Session(id) => seen.insert(MemberId::Session(id.clone())),
                MemberSpec::Fresh(_) => true,
            });
        }
        let conversation = call.conversation.clone();
        let prompt = call.prompt.clone();
        let receipt = service.tool(call).await?;
        let posted = match &receipt.outcome {
            ToolOutcome::Said { sequence } => Some(json!({"groupChat":receipt.group_chat,"sequence":sequence})),
            ToolOutcome::Finished { result } => Some(json!({"groupChat":receipt.group_chat,"result":result.id})),
            _ => None,
        };
        if let Some(post) = posted
            && let Some(source) = self.list.engine().agent_source()
        {
            let rows = self.list.engine().turn_prompts(&conversation).await.unwrap_or_default();
            let mut posts = rows
                .iter()
                .find(|row| row["id"] == prompt)
                .and_then(|row| row["metadata"]["kuvo"]["groupChatPosted"].as_array().cloned())
                .unwrap_or_default();
            if !posts.contains(&post) {
                posts.push(post);
                let _ = source.mark_row(&conversation, &prompt, "groupChatPosted", posts.into()).await;
            }
        }
        Ok(receipt)
    }

    pub(crate) async fn bind_group_chat_call(
        &self,
        name: &str,
        args: &Map<String, Value>,
        session: Option<&str>,
    ) -> Reply<ToolCall> {
        let denied =
            || GroupChatError::Refused("This call needs the conversation's current turn.".into());
        let session = session.ok_or_else(denied)?;
        let engine = self.list.engine();
        let input = Value::Object(args.clone());
        let mut tool: GroupChatTool = serde_json::from_value(json!({"name": name, "arguments":input}))?;
        let active = engine
            .active_tool(session, name, &input)
            .await
            .ok_or_else(denied)?;
        let (row, step) = active.call.ok_or_else(denied)?;
        if active.seat || active.session != session {
            return Err(denied());
        }
        if active.root != session {
            let wrapper = engine
                .letter_lookup(session)
                .await
                .ok()
                .flatten()
                .ok_or_else(denied)?;
            if !wrapper["parentID"].is_null()
                || wrapper["metadata"]["kuvo"]["engineFor"] != active.root
            {
                return Err(denied());
            }
        }
        let conversation = active.root;
        let member = match self.bot_of_conversation(&conversation) {
            Some(bot) => MemberId::Bot(bot.id),
            None => MemberId::Session(conversation.clone()),
        };
        if self.group_chat_conversation(&member).await? != conversation {
            return Err(denied());
        }
        let computer = self.group_chat_computer()?;
        let prompts = engine
            .turn_prompts(&conversation)
            .await
            .ok_or_else(denied)?;
        let first = prompts.last().ok_or_else(denied)?;
        let prompt = first["id"].as_str().ok_or_else(denied)?.to_owned();
        if let GroupChatTool::GroupChatOpen(open) = &mut tool {
            open.asked &= prompts.iter().any(kuvo_store::message_origin::persons_word);
        }
        let mut work_source = None;
        let grant = match &tool {
            GroupChatTool::GroupChatOpen(open) => {
                let MemberId::Bot(_) = &member else {
                    return Err(denied());
                };
                if open.name.trim().is_empty() || open.purpose.trim().is_empty() {
                    return Err(GroupChatError::Refused(
                        "Give the group chat a name and a purpose.".into(),
                    ));
                }
                if first["metadata"]["kuvo"]["groupChatGrant"].is_object()
                    || engine.turn_group(&conversation).await.is_some()
                {
                    return Err(GroupChatError::Refused(
                        "Open a group chat from the bot's own conversation.".into(),
                    ));
                }
                None
            }
            GroupChatTool::GroupChatRead(_) | GroupChatTool::GroupChatRequestFloor(_) => None,
            // A turn of its own. One a group gave can't pass for it.
            _ if !first["metadata"]["kuvo"]["groupChatGrant"].is_object() => {
                if tool.named().is_none() {
                    return Err(GroupChatError::Refused(
                        "This works in a turn the group chat gives you. From your own turn, name the chat as groupChat in group_chat_say or, as its leader, in group_chat_plan or group_chat_part.".into(),
                    ));
                }
                if engine.turn_group(&conversation).await.is_some() {
                    return Err(GroupChatError::Refused(
                        "Do this from a turn in your own conversation.".into(),
                    ));
                }
                None
            }
            _ => {
                let key: GrantKey =
                    serde_json::from_value(first["metadata"]["kuvo"]["groupChatGrant"].clone())
                        .map_err(|_| denied())?;
                if key.member != member
                    || key.conversation != conversation
                    || key.prompt != prompt
                    || key.computer != computer
                {
                    return Err(denied());
                }
                if prompts.len() != 1 {
                    return Err(GroupChatError::Refused(
                        "This turn also got another message, so it no longer speaks for the group chat. Finish it, then use group_chat_say with groupChat from a turn of your own.".into(),
                    ));
                }
                if tool.named().is_some_and(|named| *named != key.group_chat) {
                    return Err(GroupChatError::Refused(
                        "This turn is for another group chat. Leave groupChat out to answer it.".into(),
                    ));
                }
                if !matches!(tool, GroupChatTool::GroupChatSay(_) | GroupChatTool::GroupChatPass {})
                    && !matches!(member, MemberId::Bot(_))
                {
                    return Err(denied());
                }
                if let (GroupChatTool::GroupChatFinish(finish), MemberId::Bot(leader)) = (&tool, &member)
                    && finish.go
                {
                    for assignment in &finish.assignments {
                        let source = self.group_chat_work_source(leader, assignment).await;
                        if source.is_none() || work_source.is_some() && work_source != source {
                            work_source = None;
                            break;
                        }
                        work_source = source;
                    }
                }
                Some(key)
            }
        };
        Ok(ToolCall {
            operation: kuvo_wire::keys::encode(&kuvo_wire::json::digest(&json!([
                session, row, step
            ]))),
            computer,
            conversation,
            member,
            prompt,
            grant,
            work_source,
            tool,
        })
    }
}

/// What a job lets its bot start by itself.
fn job_scope(job: &crate::bots::job::Job) -> &str {
    let details = job.details.trim();
    if details.is_empty() { job.line.trim() } else { details }
}

/// Pin names and aliases before the actor reserves a member. The destination
/// still rechecks availability, identity and ownership at admission.
fn resolve(spec: &mut MemberSpec, directory: &Candidates) -> Reply<()> {
    let (name, bot) = match spec {
        MemberSpec::Bot(name) => (name.trim(), true),
        MemberSpec::Session(name) => (name.trim(), false),
        MemberSpec::Fresh(_) => return Ok(()),
    };
    let mut found = Vec::new();
    for candidate in &directory.candidates {
        let person = &candidate.person;
        let id: MemberId = serde_json::from_value(json!(person.member))?;
        let matches = match &id {
            MemberId::Bot(id) => {
                bot && (name == id
                    || kuvo_engine::folded(name) == kuvo_engine::folded(&person.name))
                    || person.conversation.as_deref() == Some(name)
            }
            MemberId::Session(id) => {
                !bot && (name == id
                    || kuvo_engine::folded(name) == kuvo_engine::folded(&person.name))
            }
        };
        if matches {
            found.push((candidate, id));
        }
    }
    match found.as_slice() {
        [(_, id)] => {
            *spec = match id {
                MemberId::Bot(id) => MemberSpec::Bot(id.clone()),
                MemberId::Session(id) => MemberSpec::Session(id.clone()),
            };
            Ok(())
        }
        [] => Err(GroupChatError::Refused(format!("Couldn't find {name}."))),
        _ => Err(GroupChatError::Refused(format!(
            "Choose an address for {name}. {}",
            found
                .iter()
                .map(|(c, _)| format!("{} on {}", c.person.name, c.person.computer.name))
                .collect::<Vec<_>>()
                .join(", ")
        ))),
    }
}
