//! The resident owns the service. Work keeps a weak reference so a sleeping
//! group chat cannot keep an old engine alive after shutdown.
use super::{
    runner::{Host, Runner},
    service::{GroupChats, digest},
    work::Start,
    *,
};
use crate::{queue, work::Work};
use kuvo_agents::session_store::SessionStore;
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
    sessions: SessionStore,
    engine: Engine,
) -> Pending<'a, Arc<dyn GroupChatService>> {
    Box::pin(async move {
        let store = Arc::new(store::Store::new(home));
        let host = Arc::new(Native {
            home: home.to_owned(),
            reader: peers.reader(),
            store: store.clone(),
            work: work.clone(),
            queue: queue.start_link(),
            engine,
            proposals: Default::default(),
        });
        let group_chats = Arc::new(GroupChats::build(
            peers.reader(),
            peers.relay_handle(),
            store.clone(),
            Arc::new(work.group_chat_voice(sessions)),
            Some(host.clone()),
            None,
            |dispatch| Arc::new(Runner::new(store, dispatch, host)),
        )?);
        let service: Arc<dyn GroupChatService> = group_chats.clone();
        work.attach_group_chats(&service);
        group_chats.resume().await?;
        Ok(service)
    })
}

pub(super) struct Native {
    home: PathBuf,
    reader: Reader,
    store: Arc<dyn GroupChatStore>,
    pub work: Work,
    queue: queue::StartLink,
    engine: Engine,
    proposals: Mutex<Vec<Arc<Verified>>>,
}

impl Native {
    pub(super) fn zone(&self) -> jiff::tz::TimeZone {
        kuvo_store::time_labels::display_zone(&self.home)
    }
}

// Async permission reads finish before entering the synchronous reducer.
// Scope the facts to this exact proposal and discard them after submission.
// They are never sufficient to authorize a dispatch.
pub(super) struct Verified {
    group_chat: GroupChatRef,
    mode: Start,
    parts: Vec<Assignment>,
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
        if self.owner(group_chat, &task.assignment).is_err() {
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

    fn owner(&self, group_chat: &GroupChat, a: &Assignment) -> Reply<String> {
        let member = group_chat.member(&a.member).ok_or(GroupChatError::Missing)?;
        let owner = view::owner(&self.reader, &a.member)?;
        if member.admission.status != Admission::Joined
            || member.admission.computer.as_ref() != Some(&owner)
            || member.unavailable.is_some()
        {
            return Err(GroupChatError::Conflict);
        }
        Ok(owner)
    }

    async fn recipient(&self, leader: &str, a: &Assignment, conversation: &str) -> Reply<()> {
        if self.work.group_chat_conversation(&a.member).await? != conversation {
            return Err(GroupChatError::Conflict);
        }
        if let MemberId::Bot(bot) = &a.member
            && !work::accepts_bot(&self.home, leader, bot, conversation)
        {
            return Err(GroupChatError::Refused(
                "This bot doesn’t take work from the group chat leader.".into(),
            ));
        }
        Ok(())
    }

    async fn send_task(&self, part: &GroupChatAssignment) -> Reply<()> {
        let session = &part.conversation;
        self.recipient(&part.leader, &part.assignment, session)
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
                    text: format!("[Group chat assignment] {}", part.assignment.task),
                    from: "Group Chat",
                    words: &part.assignment.task,
                    steer: false,
                    metadata: Some(json!({"kuvo":{"groupChatTask":part.task,"informationOnly":false}})),
                },
            )
            .await
            .map_err(|e| GroupChatError::Unavailable(e.to_string()))?;
        Ok(())
    }

    // A task report is just the outcome of its exact turn. Never forward
    // the recipient's private answer or any other conversation content.
    async fn outcome(&self, part: &GroupChatAssignment) -> Reply<TaskStatus> {
        let session = &part.conversation;
        let source = self.engine.agent_source().ok_or(GroupChatError::Unsupported)?;
        let mut changes = source.message_changes().ok_or(GroupChatError::Unsupported)?;
        let prompt = task_prompt(part)?;
        let mut cursor = prompt.clone();
        loop {
            changes.borrow_and_update();
            if source.has_message(session, &prompt).await? {
                let page = source.after(session, &cursor, 128).await?;
                for row in &page {
                    if row["type"] == "idle" {
                        return Ok(match row["outcome"].as_str() {
                            Some("failed") => TaskStatus::Failed,
                            Some("interrupted") => TaskStatus::Cancelled,
                            _ => TaskStatus::Completed,
                        });
                    }
                    if row["type"] == "user" && row["delivery"] != "queue" {
                        return Ok(TaskStatus::Cancelled);
                    }
                }
                if let Some(id) = page.last().and_then(|r| r["id"].as_str()) {
                    cursor = id.into();
                    if page.len() == 128 {
                        continue;
                    }
                }
            }
            changes.changed().await.map_err(|_| GroupChatError::Missing)?;
        }
    }
}

fn task_prompt(part: &GroupChatAssignment) -> Reply<String> {
    Ok(format!("msg_{}", &digest(&("group_chat-task", part))?[..36]))
}

fn part(group_chat: &GroupChat, task: &Task) -> Reply<GroupChatAssignment> {
    let (recorded, _) = group_chat.task(&task.id).ok_or(GroupChatError::Missing)?;
    Ok(GroupChatAssignment {
        group_chat: group_chat.group_chat.clone(),
        leader: recorded.leader.clone(),
        result: recorded.result.id.clone(),
        assignment: task.assignment.clone(),
        task: task.id.clone(),
        conversation: group_chat
            .member(&task.assignment.member)
            .and_then(|m| m.admission.conversation.clone())
            .ok_or(GroupChatError::Missing)?,
    })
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
        let (mode, parts) = match command {
            Command::Tool(ToolCall {
                tool: GroupChatTool::GroupChatFinish(f),
                grant,
                ..
            }) if f.go && !f.assignments.is_empty() => {
                let group_chat = self.0.actor.watch(key)?.borrow().clone();
                if group_chat.grant.as_ref().map(|g| &g.key) != grant.as_ref() {
                    return Ok(None);
                }
                for a in &f.assignments {
                    if native
                        .work
                        .group_chat_work_source(&group_chat.leader, a)
                        .await
                        .is_none()
                    {
                        return Ok(None);
                    }
                }
                (Start::Automatic, f.assignments.clone())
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
                    self.verify_task(&group_chat, t, Start::User, &c.operation)
                        .await?;
                }
                (
                    Start::User,
                    recorded.tasks.iter().map(|t| t.assignment.clone()).collect(),
                )
            }
            _ => return Ok(None),
        };
        let verified = Arc::new(Verified {
            group_chat: key.clone(),
            mode,
            parts,
        });
        native.proposals.lock().unwrap().push(verified.clone());
        Ok(Some(Guard(native.clone(), verified)))
    }

    async fn verify_task(&self, group_chat: &GroupChat, t: &Task, mode: Start, attempt: &str) -> Reply<()> {
        let native = self.native()?;
        let owner = native.owner(group_chat, &t.assignment)?;
        let leader = &group_chat.task(&t.id).ok_or(GroupChatError::Missing)?.0.leader;
        // Recheck each part, even after a previous dependency took hours.
        // The person’s own answer is the user's separate authorization.
        let source = native
            .work
            .group_chat_work_source(leader, &t.assignment)
            .await;
        if mode == Start::Automatic && (owner != self.here() || source.is_none()) {
            return Err(GroupChatError::Refused(
                "This assignment needs your go-ahead.".into(),
            ));
        }
        let part = part(group_chat, t)?;
        if owner == self.here() {
            native
                .recipient(leader, &t.assignment, &part.conversation)
                .await
        } else {
            let id = digest(&("check", &part, attempt))?;
            self.task_request(owner, id, MailKind::CheckTask { part })
                .await
        }
    }

    async fn task_request(&self, peer: String, id: String, body: MailKind) -> Reply<()> {
        let id = self.deferred_id(&peer, id);
        let starting = matches!(body, MailKind::StartTask { .. });
        self.enqueue(peer.clone(), id.clone(), body)?;
        // Once a start is journaled, a lost ack is an unknown outcome.
        // Only the recipient can resolve it. Never label that task refused.
        let reply = if starting {
            Some(self.wait_for_reply(&peer, &id).await?)
        } else {
            self.response(&peer, &id, Duration::from_secs(15)).await?
        };
        match reply {
            Some(MailKind::Ack { .. }) => Ok(()),
            Some(MailKind::Refused { reason, .. }) => Err(GroupChatError::Refused(reason)),
            _ => Err(GroupChatError::Unavailable(
                "Waiting for the recipient’s computer.".into(),
            )),
        }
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
                let mode = work::start_mode(&delivery);
                let (recorded, task) = group_chat.task(id).ok_or(GroupChatError::Missing)?;
                for t in recorded
                    .tasks
                    .iter()
                    .filter(|t| t.status == TaskStatus::Pending)
                {
                    self.verify_task(&group_chat, t, mode, &delivery.id).await?;
                }
                let mut task = task.clone();
                let owner = native.owner(&group_chat, &task.assignment)?;
                let part = part(&group_chat, &task)?;
                if owner == self.here() {
                    native.send_task(&part).await?;
                    self.follow_task(part)?;
                } else {
                    let id = digest(&("start", &part))?;
                    self.task_request(owner, id, MailKind::StartTask { part })
                        .await?;
                }
                task.status = TaskStatus::Started;
                self.submit(group_chat.group_chat.clone(), Command::Task(task)).await?;
                Ok(())
            }
            _ => Err(GroupChatError::Unsupported),
        }
    }

    pub(super) fn resume_tasks(&self, group_chat: &GroupChat) -> Reply<()> {
        for task in group_chat
            .tasks()
            .filter(|t| t.status == TaskStatus::Started)
        {
            if group_chat
                .member(&task.assignment.member)
                .and_then(|m| m.admission.computer.as_ref())
                == Some(&group_chat.group_chat.host)
            {
                self.follow_task(part(group_chat, task)?)?;
            }
        }
        Ok(())
    }

    pub(super) fn follow_task(&self, part: GroupChatAssignment) -> Reply<()> {
        let native = self.native()?.clone();
        let weak = Arc::downgrade(&self.0);
        let id = digest(&("task-report", &part))?;
        let id = self.deferred_id(&part.group_chat.host, id);
        if self.queued(&part.group_chat.host, &id) {
            return Ok(());
        }
        tokio::spawn(async move {
            let status = native.outcome(&part).await.unwrap_or(TaskStatus::Failed);
            let Some(inner) = weak.upgrade() else { return };
            let group_chats = GroupChats(inner);
            if part.group_chat.host == group_chats.here() {
                let _ = group_chats
                    .report_task(&group_chats.here(), &part.group_chat, &part.task, status)
                    .await;
            } else {
                let _ = group_chats.enqueue(
                    part.group_chat.host.clone(),
                    id,
                    MailKind::TaskReport {
                        group_chat: part.group_chat,
                        task: part.task,
                        status,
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
    ) -> Reply<()> {
        if group_chat.host != self.here()
            || !matches!(
                status,
                TaskStatus::Completed | TaskStatus::Failed | TaskStatus::Cancelled
            )
        {
            return Err(GroupChatError::Conflict);
        }
        let snapshot = self.0.actor.watch(group_chat)?.borrow().clone();
        let mut task = snapshot.task(id).ok_or(GroupChatError::Missing)?.1.clone();
        if self.native()?.owner(&snapshot, &task.assignment)? != sender {
            return Err(GroupChatError::Conflict);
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
        self.require_owner(&part.assignment.member, &self.here())?;
        let native = self.native()?;
        if start {
            native.send_task(part).await
        } else {
            native
                .recipient(&part.leader, &part.assignment, &part.conversation)
                .await
        }
    }
}
