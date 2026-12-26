//! Bind the tool to a live step and conversation before contacting the group chat
//! host. The host owns membership and serializes grants, actions and retries.
use super::{Said, Work, refused, said};
use crate::group_chats::*;
use serde_json::{Map, Value, json};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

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
        let wish = |from, words: String| Wish { from, words, bot: Some(leader.to_owned()), used: false, refused: false };
        let Some(prompts) = self.list.engine().turn_prompts(conversation).await else { return vec![] };
        let mut wishes: Vec<_> = prompts.iter().rev()
            .filter_map(|row| Some(wish(WishFrom::Message(row["id"].as_str()?.to_owned()), kuvo_engine::turn_origin::typed(row)?)))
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
            WishFrom::Job => {
                let bot = wish.bot.as_deref().unwrap_or(leader);
                self.group_chat_taken_back(bot, &WorkSource::Job(bot.to_owned()), &wish.words).await
            }
            // (The leader took the part from it, whoever it's for.)
            WishFrom::Item(id) if wish.bot.is_none() => match self.links.get() {
                Some(link) => link.closed_by_person(id, &wish.words).await,
                None => false,
            },
            WishFrom::Item(id) => {
                let source = WorkSource::Task(id.clone());
                let (title, body) = wish.words.split_once("\n\n").unwrap_or((&wish.words, ""));
                self.group_chat_taken_back(leader, &source, title).await
                    || self.group_chat_taken_back(leader, &source, body).await
            }
        }
    }

    async fn group_chat_decline(&self, args: &Map<String, Value>, session: Option<&str>, cancel: &CancellationToken) -> Reply<()> {
        let none = || GroupChatError::Refused("This works in a turn that has a group chat’s assignment.".into());
        let service = self.group_chats.get().and_then(std::sync::Weak::upgrade).ok_or(GroupChatError::Unsupported)?;
        let engine = self.list.engine();
        let input = Value::Object(args.clone());
        let active = engine.active_tool_soon(session.ok_or_else(none)?, "group_chat_decline", &input, cancel).await.ok_or_else(none)?;
        let prompts = engine.turn_prompts(&active.root).await.ok_or_else(none)?;
        let part = prompts.iter().find_map(|row| {
            serde_json::from_value::<GroupChatAssignment>(row["metadata"]["kuvo"]["groupChatPart"].clone()).ok()
        }).filter(|part| part.conversation == active.root).ok_or_else(none)?;
        let reason = args.get("reason").and_then(Value::as_str).unwrap_or_default();
        service.decline(part, reason.trim().to_owned()).await
    }

    /// What the leader says `part` comes from, as Kuvo itself has it: the member's own job, or the
    /// leader's where the member is a session, or the open Work Queue item. Refused where there's
    /// none such.
    pub(crate) async fn group_chat_part_from(&self, leader: &str, part: &Assignment, from: &PartFrom) -> Reply<Wish> {
        match from {
            PartFrom::Item(number) => {
                let link = self.links.get().ok_or(GroupChatError::Unsupported)?;
                let Some((id, words)) = link.open_words(*number).await? else {
                    return Err(GroupChatError::Refused(format!(
                        "#{number} isn’t open in the Work Queue, so no work can come from it. Say what this part comes from, or leave go out and Kuvo asks the person."
                    )));
                };
                Ok(Wish { from: WishFrom::Item(id), words, bot: None, used: false, refused: false })
            }
            PartFrom::Job => {
                let bot = match &part.member {
                    MemberId::Bot(bot) => bot,
                    MemberId::Session(_) => leader,
                };
                let words = match crate::group_chats::bot_elsewhere(&self.peers, bot)? {
                    // (Its computer tells the others the job in a few words.)
                    Some(there) => crate::bots::primary::whole(bot, &there.about.unwrap_or_default()),
                    None => {
                        let here = crate::bots::here::BotHere::read(&self.bots, bot).ok_or(GroupChatError::Missing)?;
                        job_scope(&crate::bots::job::job_checked(&here)?).to_owned()
                    }
                };
                if words.trim().is_empty() {
                    return Err(GroupChatError::Refused(
                        "That member has no job this part could come from. Say what it comes from, or leave go out and Kuvo asks the person.".into(),
                    ));
                }
                Ok(Wish { from: WishFrom::Job, words, bot: Some(bot.to_owned()), used: false, refused: false })
            }
            PartFrom::Request => Err(GroupChatError::Conflict),
        }
    }

    pub(super) async fn group_chat_tool(
        &self,
        name: &str,
        args: &Map<String, Value>,
        session: Option<&str>,
        cancel: &CancellationToken,
    ) -> Said {
        if name == "group_chat_decline" {
            return match self.group_chat_decline(args, session, cancel).await {
                Ok(()) => said("The leader hears it. Do none of the work, and end your turn."),
                Err(error) => refused(error.to_string()),
            };
        }
        let result = self.group_chat_call(name, args, session, cancel).await;
        match result {
            Ok(receipt) => match &receipt.outcome {
                ToolOutcome::Refused { reason, .. } => refused(reason),
                _ => {
                    let mut answer = for_agents(json!(receipt));
                    // COMPAT(2027-06-25): kept with what a chat answered, for a Kuvo before this one:
                    // it needs it there, and nothing opens it. Goes when all supported releases read
                    // a chat without it.
                    if let Some(outcome) = answer["outcome"].as_object_mut() { outcome.remove("link"); }
                    if let Some(then) = then(&receipt.outcome) { answer["then"] = json!(then); }
                    said(answer.to_string())
                }
            },
            Err(error) => refused(crate::group_chats::unposted::error(name, &error)),
        }
    }

    async fn group_chat_call(
        &self,
        name: &str,
        args: &Map<String, Value>,
        session: Option<&str>,
        cancel: &CancellationToken,
    ) -> Reply<ToolReceipt> {
        let service = self
            .group_chats
            .get()
            .and_then(std::sync::Weak::upgrade)
            .ok_or(GroupChatError::Unsupported)?;
        let mut call = self.bind_group_chat_call(name, args, session, cancel).await?;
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
        service.tool(call).await
    }

    pub(crate) async fn bind_group_chat_call(
        &self,
        name: &str,
        args: &Map<String, Value>,
        session: Option<&str>,
        cancel: &CancellationToken,
    ) -> Reply<ToolCall> {
        let denied = || GroupChatError::NoTurn;
        let session = session.ok_or_else(denied)?;
        let engine = self.list.engine();
        let input = Value::Object(args.clone());
        let mut tool: GroupChatTool = serde_json::from_value(json!({"name": name, "arguments": from_agent(input.clone())}))?;
        let active = engine
            .active_tool_soon(session, name, &input, cancel)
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
                if first["metadata"]["kuvo"]["groupChatGrant"].is_object() {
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
                        "This works in a turn the group chat gives you, which comes once this one has ended. From your own turn, name the chat as group_chat in group_chat_say or, as its leader, in group_chat_plan or group_chat_part.".into(),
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
                        "This turn also got another message, so it no longer speaks for the group chat. Finish it, then use group_chat_say with group_chat from a turn of your own.".into(),
                    ));
                }
                if tool.named().is_some_and(|named| *named != key.group_chat) {
                    return Err(GroupChatError::Refused(
                        "This turn is for another group chat. Leave group_chat out to answer it.".into(),
                    ));
                }
                if !matches!(tool, GroupChatTool::GroupChatSay(_) | GroupChatTool::GroupChatPass {})
                    && !matches!(member, MemberId::Bot(_))
                {
                    return Err(denied());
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
            work_source: None, whole: None,
            tool,
        })
    }
}

/// How it goes on from there, so the leader neither waits for it in its turn nor looks for it.
fn then(outcome: &ToolOutcome) -> Option<&'static str> {
    Some(match outcome {
        ToolOutcome::Opened { .. } => "Plan it now with group_chat_plan, with this group_chat.",
        ToolOutcome::Planned { .. } => "End your turn now. The group chat then gives you one in which you choose who answers.",
        ToolOutcome::Floor { floor, .. } | ToolOutcome::Added { floor, .. } if floor.member.is_some() => {
            "They’re asked now. End your turn: the group chat gives you the next one with their answer."
        }
        ToolOutcome::Floor { .. } | ToolOutcome::Added { .. } => "End your turn now. The group chat gives you the next one.",
        ToolOutcome::Waiting { .. } => "End your turn: the group chat gives you the next one when it’s there.",
        ToolOutcome::Finished { result } if !result.assignments.is_empty() => {
            "End your turn now. Kuvo hands out the work, each part once what it depends on is done, or asks the person first where it has to. You hear of a part that can’t start, and once all of it has ended."
        }
        ToolOutcome::Finished { .. } => "End your turn now: the group chat rests.",
        _ => return None,
    })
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
