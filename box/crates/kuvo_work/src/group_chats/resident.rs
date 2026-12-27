//! The resident owns the service. Work keeps a weak reference so a sleeping
//! group chat cannot keep an old engine alive after shutdown.
use super::{
    runner::{Host, Runner},
    service::{GroupChats, digest},
    work::Start,
    *,
};
use crate::{queue, work::Work};
use kuvo_engine::{BoxMessage, Engine};
use kuvo_peers::setup_lists::{Reader, ResidentPeers};
use serde_json::json;
use std::{
    path::{Path, PathBuf},
    sync::Mutex,
    time::Duration,
};

pub fn open<'a>(
    home: &'a Path,
    peers: &'a ResidentPeers,
    work: &'a Work,
    queue: &'a queue::Runtime,
    engine: Engine,
) -> Pending<'a, Arc<dyn GroupChatService>> {
    Box::pin(async move {
        let store = Arc::new(store::Store::new(home));
        let here = peers.reader().view().roster.local();
        let (host, computer) = (here.id, here.name);
        let checked = store.clone();
        let aside = tokio::task::spawn_blocking(move || checked.set_damaged_aside()).await.map_err(std::io::Error::other)??;
        if let Some(aside) = aside {
            eprintln!("The group chats kept here were damaged. Kuvo began anew and keeps them in {}", aside.display());
            tell(work, format!("Group chats on {computer} couldn’t be read"),
                format!("Their file is damaged, so Kuvo began a new one. The damaged one stays until you delete it: {}", aside.display()));
        }
        let (at, saved) = (home.to_owned(), store.clone());
        let left = tokio::task::spawn_blocking(move || old_files::bring(&at, &saved)).await.map_err(std::io::Error::other)??;
        let (at, saved, key, name) = (home.to_owned(), store.clone(), host.clone(), computer.clone());
        let _ = tokio::task::spawn_blocking(move || {
            old_groups::OldGroups { home: &at, store: &saved, host: key, computer: name, now: kuvo_store::now_ms() as u64 }.bring();
        }).await;
        old_groups::follow_trial(home.to_owned(), store.clone(), host, computer.clone());
        let host = Arc::new(Native {
            home: home.to_owned(),
            reader: peers.reader(),
            store: store.clone(),
            work: work.clone(),
            queue: queue.start_link(),
            engine,
            proposals: Default::default(),
            chats: Default::default(),
            bringing: Default::default(),
        });
        let group_chats = Arc::new(GroupChats::build(
            peers.reader(),
            peers.relay_handle(),
            store.clone(),
            Arc::new(work.group_chat_voice()),
            Some(host.clone()),
            None,
            |dispatch| Arc::new(Runner::new(store, dispatch, host.clone())),
        )?);
        let _ = host.chats.set(Arc::downgrade(&group_chats.0));
        if let Some(source) = host.engine.agent_source() {
            source.use_part_gate(part_gate(&host));
            if let Err(error) = source.look_again(None).await {
                eprintln!("Kuvo could not go on with the parts of group chats that wait here: {error}");
            }
        }
        let service: Arc<dyn GroupChatService> = group_chats.clone();
        work.attach_group_chats(&service);
        match group_chats.resume().await? + left {
            0 => {}
            1 => tell(work, format!("A group chat on {computer} couldn’t be opened"), KEPT.into()),
            n => tell(work, format!("{n} group chats on {computer} couldn’t be opened"), KEPT.into()),
        }
        Ok(service)
    })
}

/// Holds a part in its conversation's line until it's known to be this computer's still.
fn part_gate(native: &Arc<Native>) -> kuvo_engine::PartGate {
    let native = Arc::downgrade(native);
    Arc::new(move |_, kuvo| {
        let Some(native) = native.upgrade() else { return false };
        let Ok(chats) = native.chats() else { return false };
        // (One that says nothing of whose it is can't be asked about.)
        let Ok(part) = serde_json::from_value::<GroupChatAssignment>(kuvo["groupChatPart"].clone()) else { return true };
        chats.may_begin(&part)
    })
}

const KEPT: &str = "Kuvo couldn’t read what it kept. Nothing was deleted, and Kuvo tries again when it next starts.";

fn tell(work: &Work, title: String, body: String) {
    work.notices.tell_apart(crate::notices::Notice { title, body: Some(body), category: "group-chats".into(), ..Default::default() });
}

pub(super) struct Native {
    home: PathBuf,
    reader: Reader,
    store: Arc<dyn GroupChatStore>,
    pub work: Work,
    queue: queue::StartLink,
    engine: Engine,
    proposals: Mutex<Vec<Arc<Verified>>>,
    chats: std::sync::OnceLock<std::sync::Weak<service::Inner>>,
    /// Folders a file is being brought to right now.
    bringing: Mutex<std::collections::HashMap<PathBuf, std::sync::Weak<tokio::sync::Mutex<()>>>>,
}

impl Native {
    pub(super) fn engine(&self) -> &Engine {
        &self.engine
    }

    /// One at a time brings a file to `folder`.
    pub(super) fn bringing(&self, folder: &Path) -> Arc<tokio::sync::Mutex<()>> {
        let mut folders = self.bringing.lock().unwrap();
        folders.retain(|_, one| one.strong_count() > 0);
        if let Some(one) = folders.get(folder).and_then(std::sync::Weak::upgrade) {
            return one;
        }
        let one = Arc::default();
        folders.insert(folder.to_owned(), Arc::downgrade(&one));
        one
    }

    /// Where the file of that SHA-256 is that this computer shares.
    pub(super) fn shared(&self, id: &str) -> Option<PathBuf> {
        kuvo_engine::shared_attachment(&self.home, id)
    }

    pub(super) fn zone(&self) -> jiff::tz::TimeZone {
        kuvo_store::time_labels::display_zone(&self.home)
    }
}

// Async permission reads finish before entering the synchronous reducer.
// Scope the facts to this exact proposal and discard them after submission.
// Only what the actor saves with the result covers a dispatch.
pub(super) struct Verified {
    group_chat: GroupChatRef,
    mode: Start,
    parts: Vec<Assignment>,
    /// What the person said or gave in the turn that opened or planned the chat, or what the parts
    /// of a result come from.
    wishes: Vec<Wish>,
    /// What of the chat's the person has taken back since.
    gone: Vec<Wish>,
}
pub(super) struct Guard(Arc<Native>, Arc<Verified>);
impl Drop for Guard {
    fn drop(&mut self) {
        self.0
            .proposals
            .lock()
            .unwrap()
            .retain(|v| !Arc::ptr_eq(v, &self.1));
    }
}

impl Native {
    /// Whether something of a deleted chat stayed here, as when Kuvo stopped while it went.
    pub(super) fn remains(&self, id: &GroupChatId) -> bool {
        old_groups::remains(&self.home, id)
    }

    /// What else on this computer was there for a chat that was deleted: its pin, a meeting it had and
    /// all there was of it before it came along.
    pub(super) async fn clear(&self, id: GroupChatId) {
        let engine = self.engine.work_engine();
        let mut kept = false;
        for (old, bot, seat) in old_groups::seats(&self.home, &id).into_iter()
            .flat_map(|(old, seats)| seats.into_iter().map(move |(bot, seat)| (old.clone(), bot, seat)))
        {
            let made_for_it = |info: serde_json::Value| kuvo_engine::old_seat::note(&info["metadata"]).is_some_and(|note| {
                kuvo_engine::old_seat::group(note) == Some(&old) && kuvo_engine::old_seat::bot(note) == Some(&bot)
            });
            let gone = match engine.session_here(&seat).await {
                Ok(found) => !found.is_some_and(made_for_it) || engine.delete_agent_session(&seat).await,
                Err(_) => false,
            };
            if !gone {
                kept = true;
                eprintln!("Kuvo could not delete the conversation {seat} of the deleted group chat {id}");
            }
        }
        let home = self.home.clone();
        let _ = tokio::task::spawn_blocking(move || {
            if let Err(error) = old_groups::call_off_meeting(&home, &id)
                .and_then(|()| old_files::erase(&home, &id))
                // (The old one names its conversations: it stays until the last of them is gone.)
                .and_then(|()| if kept { Ok(()) } else { old_groups::erase(&home, &id) })
            {
                eprintln!("Kuvo could not remove all of the deleted group chat {id}: {error}");
            }
            kuvo_store::pins::change(&home, |pins| pins.unpin(id.as_str(), &kuvo_store::pins::Now { chief: None, there: &|_| true }))
                .inspect_err(|error| eprintln!("Kuvo could not unpin the deleted group chat {id}: {error}"))
        }).await;
    }
}

impl Host for Native {
    fn member(&self, group_chat: &GroupChatRef, spec: &MemberSpec, operation: &str) -> Reply<Member> {
        service::member(&self.reader, self.store.as_ref(), group_chat, spec, operation)
    }
    fn item(&self, caller: &ToolCall, number: u64) -> Reply<ItemLink> {
        self.queue.group_chat_item(&caller.conversation, number)
    }
    fn running(&self, group_chat: &GroupChat, wait: &Wait) -> bool {
        self.check_owner(group_chat, wait).is_some_and(|session| {
            self.work
                .group_chat_checks()
                .group_chat_running(session, &wait.operation.event)
        })
    }
    fn allows(&self, group_chat: &GroupChat, task: &Task, mode: Start) -> bool {
        if self.place(group_chat, &task.assignment.member).is_err() {
            return false;
        }
        task.status == TaskStatus::Pending
            || group_chat.task(&task.id).is_some_and(|(r, _)| {
                self.proposals.lock().unwrap().iter().any(|v| {
                    v.mode == mode
                        && v.group_chat == group_chat.group_chat
                        && r.result.assignments == v.parts
                })
            })
    }
    fn withdraw(&self, group_chat: &GroupChatRef, part: &str) -> bool {
        self.chats.get().and_then(std::sync::Weak::upgrade).is_some_and(|inner| GroupChats(inner).withdraw(group_chat, part))
    }
    fn settled(&self, group_chat: &GroupChatRef) {
        if let Some(inner) = self.chats.get().and_then(std::sync::Weak::upgrade) {
            GroupChats(inner).settle_withdrawn(group_chat);
        }
    }
    fn left(&self, group_chat: &GroupChatRef, part: &str) -> bool {
        self.chats.get().and_then(std::sync::Weak::upgrade).is_some_and(|inner| GroupChats(inner).left(group_chat, part))
    }
    fn calls_off(&self, group_chat: &GroupChatRef, part: &str) -> bool {
        self.chats.get().and_then(std::sync::Weak::upgrade).map(GroupChats)
            .is_some_and(|chats| chats.handed(group_chat, part).is_some_and(|(peer, _)| chats.calls_off(&peer)))
    }
    fn wishes(&self, group_chat: &GroupChatRef) -> Vec<Wish> {
        self.proposals.lock().unwrap().iter()
            .filter(|v| v.group_chat == *group_chat)
            .flat_map(|v| v.wishes.clone())
            .collect()
    }
    fn gone(&self, group_chat: &GroupChatRef) -> Vec<Wish> {
        self.proposals.lock().unwrap().iter()
            .filter(|v| v.group_chat == *group_chat)
            .flat_map(|v| v.gone.clone())
            .collect()
    }
}

impl Native {
    fn check_owner<'a>(&self, group_chat: &'a GroupChat, wait: &Wait) -> Option<&'a str> {
        if wait.operation.computer != group_chat.group_chat.host {
            return None;
        }
        let source = group_chat
            .agenda
            .iter()
            .find(|p| p.plan.id == wait.need.point)?
            .plan
            .sources
            .iter()
            .find(|s| s.id == wait.need.source)?;
        let leader = group_chat.leader_id();
        let member = group_chat.member(source.member.as_ref().unwrap_or(&leader))?;
        (member.admission.status == Admission::Joined
            && member.admission.computer.as_ref() == Some(&wait.operation.computer))
        .then_some(member.admission.conversation.as_deref())?
    }

    /// The computer a member is on now, and its conversation there. It can have moved since its
    /// last turn. While nobody can say, that's no answer: `Unavailable`.
    fn place(&self, group_chat: &GroupChat, id: &MemberId) -> Reply<(String, String)> {
        let member = group_chat
            .member(id)
            .filter(|m| m.admission.status == Admission::Joined)
            .ok_or(GroupChatError::Missing)?;
        let owner = view::owner(&self.reader, id)?;
        let spec = match id {
            MemberId::Bot(id) => MemberSpec::Bot(id.clone()),
            MemberId::Session(id) => MemberSpec::Session(id.clone()),
        };
        let now = self.member(&group_chat.group_chat, &spec, &member.admission.operation).ok();
        let there = |a: &AdmissionReceipt| a.conversation.clone().filter(|_| a.computer.as_ref() == Some(&owner));
        let conversation = now.and_then(|now| there(&now.admission)).or_else(|| there(&member.admission));
        conversation
            .map(|conversation| (owner, conversation))
            .ok_or_else(|| GroupChatError::Unavailable("Checking where this conversation is…".into()))
    }

    async fn recipient(&self, a: &Assignment, conversation: &str) -> Reply<()> {
        let here = match self.work.group_chat_conversation(&a.member).await {
            Err(error) => {
                let ended = self.work.group_chat_ended(&a.member).await;
                return Err(ended.map_or(error, |why| GroupChatError::Refused(why.into())));
            }
            Ok(here) => here,
        };
        if here != conversation {
            return Err(GroupChatError::Conflict);
        }
        Ok(())
    }

    async fn send_task(&self, part: &GroupChatAssignment) -> Reply<()> {
        let session = &part.conversation;
        self.recipient(&part.assignment, session)
            .await?;
        let agents = self
            .engine
            .agents_wake_engine()
            .ok_or(GroupChatError::Unsupported)?;
        agents
            .tell(
                session,
                BoxMessage {
                    id: task_prompt(part)?,
                    text: wishes::told(part),
                    from: "Group Chat",
                    words: &part.assignment.task,
                    steer: false,
                    files: vec![],
                    // COMPAT(2027-06-25): `informationOnly` tells a computer from before 0.8.0-beta.104
                    // that the person didn't write this.
                    metadata: Some(json!({"kuvo":{"groupChatTask":part.task,"groupChatPart":part,"informationOnly":false}})),
                },
            )
            .await
            .map_err(|e| GroupChatError::Unavailable(e.to_string()))?;
        Ok(())
    }

    // A task report is just the outcome of its exact turn. Never forward
    // the recipient's private answer or any other conversation content.
    // None: it isn't this computer's part any more.
    async fn outcome(&self, part: &GroupChatAssignment) -> Reply<Option<TaskStatus>> {
        let session = &part.conversation;
        let source = self.engine.agent_source().ok_or(GroupChatError::Unsupported)?;
        let mut changes = source.message_changes().ok_or(GroupChatError::Unsupported)?;
        let mut away = self.chats()?.long_absences();
        let mut prompt = task_prompt(part)?;
        for cuts in 1.. {
            // Its conversation can have other work first.
            while !source.has_message(session, &prompt).await? {
                if !self.ours(part, cuts - 1).await? {
                    return self.stops(part).await.map(|()| None);
                }
                tokio::select! {
                    told = changes.changed() => told.map_err(|_| GroupChatError::Missing)?,
                    told = away.changed() => told.map_err(|_| GroupChatError::Missing)?,
                }
            }
            let end = voice::turn_end(&self.engine, session, &prompt).await?;
            match end.outcome {
                Settlement::NoReply => return Ok(Some(TaskStatus::Completed)),
                // Nobody meant to stop it, so it's still the same part.
                Settlement::Cancelled if end.cut && cuts <= CUTS => {
                    let next = cut_prompt(part, cuts)?;
                    if !source.has_message(session, &next).await? {
                        if !self.ours(part, cuts).await? {
                            return self.stops(part).await.map(|()| None);
                        }
                        self.go_on(part, cuts).await?;
                    }
                    prompt = next;
                }
                Settlement::Cancelled if !end.cut => return Ok(Some(TaskStatus::Cancelled)),
                _ => break,
            }
        }
        Ok(Some(TaskStatus::Failed))
    }

    async fn stops(&self, part: &GroupChatAssignment) -> Reply<()> {
        loop {
            match self.call_off(part).await {
                Err(GroupChatError::Io(_) | GroupChatError::Unavailable(_)) => tokio::time::sleep(Duration::from_secs(15)).await,
                done => return done,
            }
        }
    }

    fn chats(&self) -> Reply<GroupChats> {
        self.chats.get().and_then(std::sync::Weak::upgrade).map(GroupChats).ok_or(GroupChatError::Missing)
    }

    /// Whether `part` is still this computer's to begin or go on with. Its leader's computer is
    /// asked where this one was away for as long as it takes to be given on. From then on the part's
    /// message may leave its conversation's line.
    async fn ours(&self, part: &GroupChatAssignment, cut: u32) -> Reply<bool> {
        loop {
            match self.asks_if_ours(part, cut).await {
                // (What couldn't be read or saved now says nothing of the part.)
                Err(GroupChatError::Io(_) | GroupChatError::Unavailable(_)) => tokio::time::sleep(Duration::from_secs(15)).await,
                answer => return answer,
            }
        }
    }

    async fn asks_if_ours(&self, part: &GroupChatAssignment, cut: u32) -> Reply<bool> {
        let chats = self.chats()?;
        if part.group_chat.host == chats.here() {
            return Ok(true);
        }
        let known = chats.ours_at(part);
        let (open, no) = chats.asked_of(part);
        if no {
            return Ok(false);
        }
        // (One it still waits for a word on, from before its box started, is still to be answered.)
        let since = chats.away_after(known.unwrap_or_default());
        match since.or(open.as_ref().filter(|_| known.is_none()).map(|_| 0)) {
            None if known.is_some() => return Ok(true),
            None => {}
            Some(since) => if !self.still_ours(&chats, part, cut, since, open).await? {
                return Ok(false);
            }
        }
        chats.is_ours(part);
        let source = self.engine.agent_source().ok_or(GroupChatError::Unsupported)?;
        source.look_again(Some(&part.conversation)).await?;
        Ok(true)
    }

    /// Has it noted when this computer is away, from the last sign of it before its box started.
    pub(super) async fn follow_link(&self, chats: &GroupChats) {
        let kept = self.home.join("run/group-chats-away.json");
        let since = match begins::Reached::kept(&kept) {
            Some(at) if !at.online => at.since,
            // (Without a sign the parts here are asked about.)
            at => self.last_sign(chats).await.unwrap_or_default().max(at.map_or(0, |at| at.since)),
        };
        chats.follow_link(since, kept);
    }

    async fn last_sign(&self, chats: &GroupChats) -> Reply<u64> {
        let source = self.engine.agent_source().ok_or(GroupChatError::Unsupported)?;
        let started = chats.now().saturating_sub(self.engine.up_for());
        let parts = chats.parts_here();
        if parts.is_empty() {
            return Ok(started);
        }
        let mut signs: Vec<_> = source.inventory().await?.iter().filter_map(|row| row.header.get("time")?["updated"].as_u64()).collect();
        for part in &parts {
            let session = &part.conversation;
            signs.extend(source.recent(session, 64).await?.iter()
                .filter_map(|row| row["time"]["completed"].as_u64().or_else(|| row["time"]["created"].as_u64())));
            signs.extend(source.waiting_since(session, &task_prompt(part)?).await?);
            for cut in 1..=CUTS {
                signs.extend(source.waiting_since(session, &cut_prompt(part, cut)?).await?);
            }
        }
        Ok(signs.into_iter().filter(|at| *at < started).max().unwrap_or_default())
    }

    /// Whether the leader still counts on this computer for `part`, as its own computer says. That
    /// can be away too: then the conversation says what it waits for.
    async fn still_ours(&self, chats: &GroupChats, part: &GroupChatAssignment, cut: u32, since: u64, open: Option<String>) -> Reply<bool> {
        let host = &part.group_chat.host;
        let (mut open, mut since) = (open, since);
        loop {
            let (asked, before) = (chats.now(), open.is_some());
            // (Asked before a restart, it's answered under that id.)
            let id = match open {
                Some(id) => id,
                None => match chats.asks_about(part, cut, since)? {
                    Some(id) => id,
                    None => return Ok(true),
                },
            };
            let reply = match chats.response(host, &id, Duration::from_secs(15)).await? {
                Some(reply) => reply,
                None => {
                    let leaders = self.reader.view().roster.members.iter().find(|m| kuvo_wire::keys::encode(&m.key) == *host).map(|m| m.name.clone());
                    let leaders = leaders.unwrap_or_else(|| "the leader’s computer".into());
                    self.says(part, &format!("asks{cut}"), format!("Waiting for {leaders}: it says whether this part of the group chat is still to be done here.")).await;
                    chats.wait_for_reply(host, &id).await?
                }
            };
            if !matches!(reply, MailKind::Ack { .. }) {
                return Ok(false);
            }
            // (Its yes can be from before this computer was away again. The time away it was asked
            // for ends only as the question gets through.)
            match chats.away_after(asked).filter(|again| before || *again > asked) {
                Some(again) => (open, since) = (None, again),
                None => return Ok(true),
            }
        }
    }

    /// A line for the person in the part's conversation. No agent is woken by it.
    async fn says(&self, part: &GroupChatAssignment, what: &str, line: String) {
        if let Some(agents) = self.engine.agents_wake_engine()
            && let Err(error) = agents.keep_unanswered(&self.line(part, what, &line)).await
        {
            eprintln!("Kuvo could not say in a conversation how its part of a group chat stands: {}", error.0);
        }
    }

    /// Its agent reads that the part was called off with the next message it gets.
    async fn tells_next(&self, part: &GroupChatAssignment) {
        let Some(agents) = self.engine.agents_wake_engine() else { return };
        let late = kuvo_engine::LateAnswer { told: TOLD_OFF, ..self.line(part, "told", CALLED_OFF) };
        if let Err(error) = agents.tell_with_next(&late).await {
            eprintln!("Kuvo could not tell a conversation that its part was called off: {}", error.0);
        }
    }

    fn line<'a>(&self, part: &'a GroupChatAssignment, what: &'a str, line: &'a str) -> kuvo_engine::LateAnswer<'a> {
        kuvo_engine::LateAnswer { session: &part.conversation, ask: &part.task, again: what, asked: serde_json::Value::Null, told: line, line, card: None }
    }

    /// Stops the part here. A turn that's also about something else goes on, and is told.
    pub(super) async fn call_off(&self, part: &GroupChatAssignment) -> Reply<()> {
        let session = &part.conversation;
        let agents = self.engine.agents_wake_engine().ok_or(GroupChatError::Unsupported)?;
        let unavailable = |e: kuvo_engine::Unreachable| GroupChatError::Unavailable(e.to_string());
        let mut prompts = vec![task_prompt(part)?];
        for cut in 1..=CUTS {
            prompts.push(cut_prompt(part, cut)?);
        }
        for prompt in &prompts {
            if agents.waits(session, prompt).await {
                if !agents.withdraw(session, prompt).await.map_err(unavailable)? {
                    return Err(GroupChatError::Unavailable("Its message can’t be taken back now.".into()));
                }
            }
        }
        let now = self.engine.turn_prompts(session).await.unwrap_or_default();
        let of_it = |row: &serde_json::Value| prompts.iter().any(|id| row["id"] == *id);
        if now.iter().any(of_it) {
            if now.iter().all(of_it) {
                let source = self.engine.agent_source().ok_or(GroupChatError::Unsupported)?;
                source.interrupt_turns(session, prompts.clone()).await?;
            } else {
                let id = format!("msg_{}", &digest(&("group_chat-task-off", part))?[..36]);
                let message = BoxMessage {
                    id, text: TOLD_OFF.into(), from: "Group Chat", words: CALLED_OFF, steer: true, files: vec![],
                    metadata: Some(json!({"kuvo":{"groupChatTask":part.task,"note":{"from":"Group Chat","line":CALLED_OFF}}})),
                };
                agents.tell(session, message).await.map_err(unavailable)?;
                return Ok(());
            }
        }
        self.says(part, "stopped", CALLED_OFF.into()).await;
        // (An agent that never read of it has nothing to stop.)
        let source = self.engine.agent_source().ok_or(GroupChatError::Unsupported)?;
        for prompt in &prompts {
            if source.has_message(session, prompt).await? {
                self.tells_next(part).await;
                break;
            }
        }
        Ok(())
    }

    /// Has a part whose turn was cut off go on in the next one. Its message has the same id each
    /// time, so a computer that restarts again meanwhile sends it once.
    async fn go_on(&self, part: &GroupChatAssignment, cuts: u32) -> Reply<String> {
        let session = &part.conversation;
        let id = cut_prompt(part, cuts)?;
        loop {
            let sent = match self.recipient(&part.assignment, session).await {
                Ok(()) => {
                    let agents = self.engine.agents_wake_engine().ok_or(GroupChatError::Unsupported)?;
                    agents
                        .tell(
                            session,
                            BoxMessage {
                                id: id.clone(),
                                text: "[Group chat assignment] Your turn on this assignment was cut off before it was done, and nobody meant to stop the work. Go on with it from there, unless you were told otherwise since. See first what you already did, so nothing is done twice.".into(),
                                from: "Group Chat",
                                words: "Go on with the part that was cut off",
                                steer: false,
                                files: vec![],
                                metadata: Some(json!({"kuvo":{"groupChatTask":part.task,"groupChatPart":part,"informationOnly":false}})),
                            },
                        )
                        .await
                        .is_ok()
                }
                Err(GroupChatError::Unavailable(_)) => false,
                Err(error) => return Err(error),
            };
            if sent {
                return Ok(id);
            }
            tokio::time::sleep(Duration::from_secs(15)).await;
        }
    }
}

const CALLED_OFF: &str = "The group chat’s leader called this part off while this computer was away, so it stopped here.";
const TOLD_OFF: &str = "[Group chat assignment] The leader called off the part of the group chat you had here while this computer was away: someone else has it, or nobody needs it any more. Do no more of it and leave what you changed as it is.";

/// The message that has a part go on after it was cut off, the `cuts`th time.
fn cut_prompt(part: &GroupChatAssignment, cuts: u32) -> Reply<String> {
    Ok(format!("msg_{}", &digest(&("group_chat-task-cut", part, cuts))?[..36]))
}

/// How often a part whose turn is cut off goes on by itself.
const CUTS: u32 = 5;

/// Ends once the leader's computer says that this part was called off.
async fn called_off(chats: &std::sync::Weak<service::Inner>, part: &GroupChatAssignment) {
    let Some(mut changed) = chats.upgrade().map(|inner| GroupChats(inner).delivery_changes()) else { return };
    while chats.upgrade().is_some_and(|inner| !GroupChats(inner).was_called_off(&part.group_chat, &part.task))
        && changed.changed().await.is_ok()
    {}
}

fn answer(reply: Option<MailKind>) -> Reply<()> {
    match reply {
        Some(MailKind::Ack { .. }) => Ok(()),
        Some(MailKind::Refused { reason, .. }) => Err(GroupChatError::Refused(reason)),
        _ => Err(GroupChatError::Unavailable("Waiting for the recipient’s computer.".into())),
    }
}

fn task_prompt(part: &GroupChatAssignment) -> Reply<String> {
    Ok(format!("msg_{}", &digest(&("group_chat-task", part))?[..36]))
}

/// `reads`: its computer reads what the person asked for.
fn part(group_chat: &GroupChat, task: &Task, conversation: String, reads: bool) -> Reply<GroupChatAssignment> {
    let (recorded, _) = group_chat.task(&task.id).ok_or(GroupChatError::Missing)?;
    let result = result_for(recorded, task);
    let mut assignment = task.assignment.clone();
    if !task.given.is_empty() {
        assignment.depends_on.clear();
    }
    Ok(GroupChatAssignment {
        group_chat: group_chat.group_chat.clone(),
        leader: recorded.leader.clone(),
        result: result.id,
        assignment,
        task: task.attempt(),
        conversation,
        asked: recorded.wishes.iter().filter(|_| reads)
            .filter_map(|w| {
                let job = w.from == WishFrom::Job;
                let whose = w.bot.as_ref().filter(|bot| job && **bot != recorded.leader);
                // (Another member's own job says nothing of this part.)
                let own = whose.is_some_and(|bot| task.assignment.member == MemberId::Bot(bot.clone()));
                (whose.is_none() || own).then(|| AskedFor { words: w.words.clone(), job, own, item: w.named_item() })
            })
            .collect(),
    })
}

/// The result as whoever does `task` has it. A computer takes work only as a result it has says it,
/// so a part given on goes with one of its own, which says just that.
fn result_for(recorded: &Recorded, task: &Task) -> GroupChatResult {
    let mut result = recorded.result.clone();
    if let Some(id) = task.attempt().strip_suffix("_task_0").filter(|_| !task.given.is_empty()) {
        result.id = id.to_owned();
        result.assignments = vec![Assignment { depends_on: vec![], ..task.assignment.clone() }];
    }
    result
}

/// A part began. Kept until the chat says so: until then nobody can take it back.
struct Began {
    _starting: Option<peer::Starting>,
}

impl GroupChats {
    pub(super) fn native(&self) -> Reply<&Arc<Native>> {
        self.0.native.as_ref().ok_or(GroupChatError::Unsupported)
    }

    pub(super) async fn prepare_work(
        &self,
        key: &GroupChatRef,
        command: &Command,
    ) -> Reply<Option<Guard>> {
        let Some(native) = &self.0.native else {
            return Ok(None);
        };
        let mut wishes = vec![];
        let mut gone = vec![];
        let (mode, parts) = match command {
            Command::Tool(ToolCall { tool, conversation, member: MemberId::Bot(bot), computer, .. })
                if *computer == self.here()
                    && matches!(tool, GroupChatTool::GroupChatOpen(_) | GroupChatTool::GroupChatPlan(Plan { group_chat: Some(_), .. })) =>
            {
                let item = match tool {
                    GroupChatTool::GroupChatOpen(open) => open.item,
                    _ => None,
                };
                wishes = native.work.group_chat_wishes(bot, conversation, item).await;
                (Start::Automatic, vec![])
            }
            Command::Tool(ToolCall {
                tool: GroupChatTool::GroupChatFinish(f),
                grant,
                ..
            }) if f.go && !f.assignments.is_empty() => {
                let mut group_chat = GroupChat::clone(&self.0.actor.watch(key)?.borrow());
                if group_chat.grant.as_ref().map(|g| &g.key) != grant.as_ref() {
                    return Ok(None);
                }
                gone = self.taken_back(&group_chat).await?;
                group_chat.forget(&gone);
                let Some(behind) = self.behind(native, &group_chat, &f.assignments).await? else { return Ok(None) };
                // An older computer can't show what was asked, so there the person says yes.
                let old = |a: &Assignment| native.place(&group_chat, &a.member).is_ok_and(|(owner, _)| !self.reads_all(&owner, &group_chat.leader, &behind));
                if f.assignments.iter().any(old) {
                    return Ok(None);
                }
                wishes = behind;
                (Start::Automatic, f.assignments.iter().map(|a| Assignment { from: None, ..a.clone() }).collect())
            }
            Command::Client {
                command: ClientCommand::Answer(c),
                ..
            } if c.yes => {
                let group_chat = self.0.actor.watch(key)?.borrow().clone();
                let Some(recorded) = asks::split_of(&c.ask).and_then(|id| group_chat.recorded(id)) else {
                    return Ok(None);
                };
                if !recorded.tasks.iter().all(|t| t.status == TaskStatus::Proposed)
                {
                    return Ok(None);
                }
                for t in &recorded.tasks {
                    self.verify_task(&group_chat, t, &c.operation)
                        .await?;
                }
                gone = self.taken_back(&group_chat).await?;
                (
                    Start::User,
                    recorded.tasks.iter().map(|t| t.assignment.clone()).collect(),
                )
            }
            Command::Tool(ToolCall {
                tool: GroupChatTool::GroupChatPart(HandOn { part, choice: PartChoice::Give, to: Some(to), .. }),
                operation,
                ..
            }) => {
                let group_chat = self.0.actor.watch(key)?.borrow().clone();
                let Some(mut task) = group_chat.numbered(part).map(|(r, p)| group_chat.results[r].tasks[p].clone()) else {
                    return Ok(None);
                };
                if task.status != TaskStatus::Pending && task.stuck.is_none() || task.assignment.member == *to || group_chat.member(to).is_none() {
                    return Ok(None);
                }
                // As it'll be: whoever takes it over says whether it does before the other loses it.
                task.given.push(Given { member: std::mem::replace(&mut task.assignment.member, to.clone()), why: Why::Chosen });
                Box::pin(self.verify_task(&group_chat, &task, operation)).await.map_err(|error| match error {
                    GroupChatError::Unavailable(why) => GroupChatError::Refused(format!(
                        "It can’t be asked now: {why} Give the part to someone whose computer is on, or let it wait."
                    )),
                    error => error,
                })?;
                return Ok(None);
            }
            _ => return Ok(None),
        };
        let verified = Arc::new(Verified {
            group_chat: key.clone(),
            mode,
            parts,
            wishes,
            gone,
        });
        native.proposals.lock().unwrap().push(verified.clone());
        Ok(Some(Guard(native.clone(), verified)))
    }

    /// What the parts of a finish come from: what the leader says of each, as Kuvo itself has it, or
    /// what the person asked for where it says nothing. None: they have to say yes first. Refused:
    /// what it says isn't so.
    async fn behind(&self, native: &Native, group_chat: &GroupChat, parts: &[Assignment]) -> Reply<Option<Vec<Wish>>> {
        let mut behind = vec![];
        for part in parts {
            let from = match &part.from {
                None => group_chat.wished(),
                Some(PartFrom::Request) => group_chat.asked_before(),
                Some(from) => Some(vec![native.work.group_chat_part_from(&group_chat.leader, part, from).await?]),
            };
            let Some(from) = from else { return Ok(None) };
            wishes::together(&mut behind, from);
        }
        Ok(wishes::fits(&behind).then_some(behind))
    }

    /// The part as `owner` gets it. Where nobody but the leader said it may start, whoever gets it
    /// has to be able to hold it against what was asked.
    fn part(&self, group_chat: &GroupChat, task: &Task, owner: &str, conversation: String) -> Reply<GroupChatAssignment> {
        let at = group_chat.results.iter().position(|r| r.tasks.iter().any(|t| t.id == task.id)).ok_or(GroupChatError::Missing)?;
        let recorded = &group_chat.results[at];
        let reads = self.reads_all(owner, &recorded.leader, &recorded.wishes);
        let by_itself = group_chat.mode(at) == Start::Automatic && recorded.allowed.is_empty() && !recorded.wishes.is_empty();
        let computer = || group_chat.member(&task.assignment.member).and_then(|m| m.computer_name.clone()).unwrap_or_else(|| "Its computer".into());
        rules::require(reads || !by_itself, &format!("{} has an older Kuvo, which can’t take this work before it’s updated.", computer()))?;
        part(group_chat, task, conversation, reads)
    }

    async fn verify_task(&self, group_chat: &GroupChat, t: &Task, attempt: &str) -> Reply<()> {
        let native = self.native()?;
        let (owner, conversation) = native.place(group_chat, &t.assignment.member)?;
        self.authorized(group_chat, t).await?;
        let part = self.part(group_chat, t, &owner, conversation)?;
        if owner == self.here() {
            return native.recipient(&t.assignment, &part.conversation).await;
        }
        self.tell_result(group_chat, t, &part, &owner)?;
        let id = self.deferred_id(&owner, digest(&("check", &part, attempt))?);
        self.enqueue(owner.clone(), id.clone(), MailKind::CheckTask { part })?;
        answer(self.response(&owner, &id, Duration::from_secs(15)).await?)
    }

    async fn taken_back(&self, group_chat: &GroupChat) -> Reply<Vec<Wish>> {
        let work = &self.native()?.work;
        let mut gone = vec![];
        for wish in &group_chat.wishes {
            if work.group_chat_wish_gone(&group_chat.leader, wish).await {
                gone.push(wish.clone());
            }
        }
        Ok(gone)
    }

    /// Whoever let the work start, the person's own answer or what the leader's finish was checked
    /// against, let exactly that work start. That their words can no longer be read says nothing:
    /// only the person taking it back does.
    pub(super) async fn authorized(&self, group_chat: &GroupChat, t: &Task) -> Reply<()> {
        let recorded = group_chat.task(&t.id).ok_or(GroupChatError::Missing)?.0;
        let at = work::covered(recorded, t).ok_or_else(|| GroupChatError::Refused("This assignment needs your go-ahead.".into()))?;
        let work = &self.native()?.work;
        let taken_back = || GroupChatError::Refused("You took this work back before it started.".into());
        if let Some(source) = recorded.allowed.get(at)
            && work.group_chat_taken_back(&recorded.leader, source, &t.assignment.task).await
        {
            return Err(taken_back());
        }
        let result = group_chat.results.iter().position(|r| r.result.id == recorded.result.id).ok_or(GroupChatError::Missing)?;
        // (Their yes on the card is newer than what they asked for before.)
        if group_chat.mode(result) == Start::Automatic {
            for wish in &recorded.wishes {
                if work.group_chat_wish_gone(&recorded.leader, wish).await {
                    return Err(taken_back());
                }
            }
        }
        Ok(())
    }

    /// Starts one task where its member is, however long that computer is away. Meanwhile the
    /// leader hears what keeps it, and `None`: it can't start there any more.
    async fn hand_out(&self, group_chat: &GroupChat, task: &Task) -> Reply<Option<Began>> {
        let (key, attempt) = (&group_chat.group_chat, task.attempt());
        // Whoever got it says whether it takes it. Once its start is on its way, nothing learned
        // here since does.
        let asked = async |peer: &str, id: &str| {
            let reply = tokio::select! {
                reply = self.wait_for_reply(peer, id) => reply?,
                over = self.hindered(key, &attempt, Some(peer), true) => return over.map(|()| None),
            };
            Ok(self.takes(key, &attempt, answer(Some(reply))).await?.then_some(Began { _starting: None }))
        };
        if let Some((peer, id)) = self.handed(key, &attempt) {
            return asked(&peer, &id).await;
        }
        // Before the wait for its computer, and again after it: that can take days.
        self.authorized(group_chat, task).await?;
        let native = self.native()?;
        let mut reader = self.0.reader.clone();
        let placed = async {
            loop {
                match native.place(group_chat, &task.assignment.member) {
                    Err(GroupChatError::Unavailable(_)) => {
                        let id = &task.assignment.member;
                        if group_chat.member(id).is_some_and(|m| m.admission.computer.as_ref() == Some(&self.here()))
                            && let Some(why) = native.work.group_chat_ended(id).await
                        {
                            return Err(GroupChatError::Refused(why.into()));
                        }
                        reader.changed().await.map_err(|_| GroupChatError::Missing)?
                    }
                    place => return place,
                }
            }
        };
        let (owner, conversation) = tokio::select! {
            place = placed => match place {
                Err(GroupChatError::Refused(why)) => {
                    self.takes(key, &attempt, Err(GroupChatError::Refused(why))).await?;
                    return Ok(None);
                }
                place => place?,
            },
            over = self.hindered(key, &attempt, None, true) => return over.map(|()| None),
        };
        // (A conversation here that can't take it yet can a little later.)
        let mut kept = std::pin::pin!(self.hindered(key, &attempt, None, true));
        let part = loop {
            tokio::select! {
                heard = self.heard_out(key, &attempt) => heard?,
                over = self.hindered(key, &attempt, None, false) => return over.map(|()| None),
            }
            self.authorized(group_chat, task).await?;
            let part = match self.part(group_chat, task, &owner, conversation.clone()) {
                Err(GroupChatError::Refused(why)) => {
                    self.takes(key, &attempt, Err(GroupChatError::Refused(why))).await?;
                    return Ok(None);
                }
                part => part?,
            };
            if owner != self.here() {
                break part;
            }
            let (started, starting) = match self.begin_here(&part, Box::pin(native.send_task(&part))).await {
                Err(GroupChatError::Unavailable(_)) => tokio::select! {
                    _ = tokio::time::sleep(Duration::from_secs(60)) => continue,
                    over = &mut kept => return over.map(|()| None),
                },
                Ok(starting) => (Ok(()), Some(starting)),
                Err(error) => (Err(error), None),
            };
            if !self.takes(key, &attempt, started).await? {
                return Ok(None);
            }
            self.follow_task(part)?;
            return Ok(Some(Began { _starting: starting }));
        };
        self.tell_result(group_chat, task, &part, &owner)?;
        let id = self.deferred_id(&owner, digest(&("start", &part))?);
        self.enqueue(owner.clone(), id.clone(), MailKind::StartTask { part })?;
        asked(&owner, &id).await
    }

    /// Its recipient's no goes to the leader. Anything else says nothing of it yet.
    async fn takes(&self, key: &GroupChatRef, attempt: &str, answer: Reply<()>) -> Reply<bool> {
        match answer {
            Err(GroupChatError::Refused(reason)) => {
                let stuck = Command::Stuck { part: attempt.to_owned(), why: Why::of(reason), on_its_way: false, since: None };
                self.submit(key.clone(), stuck).await?;
                Ok(false)
            }
            answer => answer.map(|()| true),
        }
    }

    /// A computer takes work only from a result it has. One the member moved to since doesn't.
    fn tell_result(&self, group_chat: &GroupChat, task: &Task, part: &GroupChatAssignment, peer: &str) -> Reply<()> {
        if !task.given.is_empty() {
            let (recorded, _) = group_chat.task(&task.id).ok_or(GroupChatError::Missing)?;
            let id = digest(&("given", &group_chat.group_chat, &part.task))?;
            let result = result_for(recorded, task);
            let member = part.assignment.member.clone();
            return self.enqueue(peer.to_owned(), id, MailKind::Result {
                group_chat: part.group_chat.clone(), member, result, tell: None, ended: vec![],
            });
        }
        let Some((card, member, result, tell)) = group_chat.outbox.iter().find_map(|d| match &d.effect {
            Effect::Card { member, result, tell } if *member == part.assignment.member && *result == part.result => {
                let tell = *tell && d.status == DeliveryStatus::Pending;
                Some((&d.id, member, group_chat.recorded(result)?.result.clone(), tell.then(|| group_chat.name.clone())))
            }
            _ => None,
        }) else {
            return Ok(());
        };
        let id = digest(&("effect", &group_chat.group_chat, card))?;
        if self.queued(peer, &id) {
            return Ok(());
        }
        let result = MailKind::Result { group_chat: part.group_chat.clone(), member: member.clone(), result, tell, ended: vec![] };
        self.enqueue(peer.to_owned(), id, result)
    }

    pub(super) async fn native_effect(&self, group_chat: Arc<GroupChat>, delivery: Delivery) -> Reply<()> {
        let native = self.native()?;
        match &delivery.effect {
            Effect::Note { result, .. } => {
                native.queue.group_chat_note(&group_chat, result).await?;
                self.confirm(&group_chat.group_chat, delivery).await
            }
            Effect::Observe(w) => {
                let session = native.check_owner(&group_chat, w).ok_or(GroupChatError::Missing)?;
                let outcome = native
                    .work
                    .group_chat_checks()
                    .group_chat_outcome(session, &w.operation.event)
                    .await;
                self.submit(
                    group_chat.group_chat.clone(),
                    Command::Evidence {
                        operation: w.operation.clone(),
                        outcome,
                    },
                )
                .await?;
                Ok(())
            }
            Effect::Task(id) => {
                let mut task = group_chat.task(id).ok_or(GroupChatError::Missing)?.1.clone();
                if task.attempt() != *id {
                    return Ok(());
                }
                let Some(began) = Box::pin(self.hand_out(&group_chat, &task)).await? else { return Ok(()) };
                task.stuck = None;
                task.status = TaskStatus::Started;
                // (On its own: once the chat says it began, this delivery is over and is ended.)
                let (chats, key, id) = (self.clone(), group_chat.group_chat.clone(), id.clone());
                tokio::spawn(async move {
                    let _began = began;
                    chats.submit(key.clone(), Command::Task(task)).await?;
                    if let Some((peer, _)) = chats.handed(&key, &id) {
                        chats.watch_far(key, id, peer);
                    }
                    Ok(())
                })
                .await
                .unwrap_or(Err(GroupChatError::Missing))
            }
            _ => Err(GroupChatError::Unsupported),
        }
    }

    pub(super) fn resume_tasks(&self, group_chat: &GroupChat) -> Reply<()> {
        for task in group_chat
            .tasks()
            .filter(|t| t.status == TaskStatus::Started)
        {
            if let Some((peer, _)) = self.handed(&group_chat.group_chat, &task.attempt()) {
                self.watch_far(group_chat.group_chat.clone(), task.attempt(), peer);
                continue;
            }
            let id = &task.assignment.member;
            let now = self.native()?.place(group_chat, id).ok().filter(|(computer, _)| *computer == self.here());
            let saved = || {
                let admission = &group_chat.member(id)?.admission;
                Some((admission.computer.clone()?, admission.conversation.clone()?))
            };
            if let Some((computer, conversation)) = now.or_else(saved)
                && computer == group_chat.group_chat.host
            {
                self.follow_task(part(group_chat, task, conversation, true)?)?;
            }
        }
        Ok(())
    }

    pub(super) fn follow_task(&self, part: GroupChatAssignment) -> Reply<()> {
        let native = self.native()?.clone();
        let weak = Arc::downgrade(&self.0);
        let id = digest(&("task-report", &part))?;
        let id = self.deferred_id(&part.group_chat.host, id);
        if self.queued(&part.group_chat.host, &id) || self.was_called_off(&part.group_chat, &part.task) {
            return Ok(());
        }
        tokio::spawn(async move {
            let status = tokio::select! {
                biased;
                _ = called_off(&weak, &part) => None,
                status = native.outcome(&part) => status.unwrap_or(Some(TaskStatus::Failed)),
            };
            if let Some(inner) = weak.upgrade() {
                GroupChats(inner).done_with_part(&part);
            }
            let (Some(status), Some(inner)) = (status, weak.upgrade()) else { return };
            let group_chats = GroupChats(inner);
            if part.group_chat.host == group_chats.here() {
                let _ = group_chats
                    .report_task(&group_chats.here(), &part.group_chat, &part.task, status, None)
                    .await;
            } else {
                let _ = group_chats.enqueue(
                    part.group_chat.host.clone(),
                    id,
                    MailKind::TaskReport {
                        group_chat: part.group_chat,
                        task: part.task,
                        status,
                        reason: None,
                    },
                );
            }
        });
        Ok(())
    }

    pub(super) async fn report_task(
        &self,
        sender: &str,
        group_chat: &GroupChatRef,
        id: &str,
        status: TaskStatus,
        reason: Option<String>,
    ) -> Reply<()> {
        let no = reason.filter(|_| status == TaskStatus::Refused);
        if group_chat.host != self.here()
            || no.is_none() && !matches!(
                status,
                TaskStatus::Completed | TaskStatus::Failed | TaskStatus::Cancelled
            )
        {
            return Err(GroupChatError::Conflict);
        }
        let snapshot = self.0.actor.watch(group_chat)?.borrow().clone();
        // (One given on since is another part.)
        let mut task = snapshot.task(id).filter(|(_, t)| t.attempt() == id).ok_or(GroupChatError::Missing)?.1.clone();
        // Whoever it was handed to says how it went, wherever that member is by now.
        if sender != self.here() && self.handed(group_chat, id).is_none_or(|(peer, _)| peer != sender) {
            return Err(GroupChatError::Conflict);
        }
        if let Some(reason) = no {
            let stuck = Command::Stuck { part: id.to_owned(), why: Why::Declined(reason), on_its_way: false, since: None };
            self.submit(group_chat.clone(), stuck).await?;
            return Ok(());
        }
        task.status = status;
        self.submit(group_chat.clone(), Command::Task(task)).await?;
        Ok(())
    }

    pub(super) async fn receive_task(
        &self,
        sender: &str,
        part: &GroupChatAssignment,
        start: bool,
    ) -> Reply<()> {
        if sender != part.group_chat.host {
            return Err(GroupChatError::Conflict);
        }
        let native = self.native()?;
        if let Err(error) = self.require_owner(&part.assignment.member, &self.here()) {
            // Nobody has it any more, and it was here last: that's an answer.
            let ended = native.work.group_chat_ended(&part.assignment.member).await;
            return Err(ended.map_or(error, |why| GroupChatError::Refused(why.into())));
        }
        if start {
            self.is_ours(part);
            native.send_task(part).await
        } else {
            native
                .recipient(&part.assignment, &part.conversation)
                .await
        }
    }
}
