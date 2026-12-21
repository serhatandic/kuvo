//! The resident owns the service. Work keeps a weak reference so a sleeping
//! room cannot keep an old engine alive after shutdown.
use super::{
    runner::{Host, Runner},
    service::{Rooms, digest},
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
) -> Pending<'a, Arc<dyn RoomService>> {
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
        let rooms = Arc::new(Rooms::build(
            peers.reader(),
            peers.relay_handle(),
            store.clone(),
            Arc::new(work.room_voice(sessions)),
            Some(host.clone()),
            None,
            |dispatch| Arc::new(Runner::new(store, dispatch, host)),
        )?);
        let service: Arc<dyn RoomService> = rooms.clone();
        work.attach_rooms(&service);
        rooms.resume().await?;
        Ok(service)
    })
}

pub(super) struct Native {
    home: PathBuf,
    reader: Reader,
    store: Arc<dyn RoomStore>,
    pub work: Work,
    queue: queue::StartLink,
    engine: Engine,
    proposals: Mutex<Vec<Arc<Verified>>>,
}

// Async permission reads finish before entering the synchronous reducer.
// Scope the facts to this exact proposal and discard them after submission.
// They are never sufficient to authorize a dispatch.
pub(super) struct Verified {
    room: RoomRef,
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
    fn member(&self, room: &RoomRef, spec: &MemberSpec, operation: &str) -> Reply<Member> {
        service::member(&self.reader, self.store.as_ref(), room, spec, operation)
    }
    fn item(&self, caller: &ToolCall, number: u64) -> Reply<ItemLink> {
        self.queue.room_item(&caller.conversation, number)
    }
    fn running(&self, room: &Room, wait: &Wait) -> bool {
        self.check_owner(room, wait).is_some_and(|session| {
            self.work
                .room_checks()
                .room_running(session, &wait.operation.event)
        })
    }
    fn allows(&self, room: &Room, task: &Task, mode: Start) -> bool {
        if self.owner(room, &task.assignment).is_err() {
            return false;
        }
        task.status == TaskStatus::Pending
            || self.proposals.lock().unwrap().iter().any(|v| {
                v.mode == mode
                    && v.room == room.room
                    && room
                        .result
                        .as_ref()
                        .is_some_and(|r| r.assignments == v.parts)
            })
    }
}

impl Native {
    fn check_owner<'a>(&self, room: &'a Room, wait: &Wait) -> Option<&'a str> {
        if wait.operation.computer != room.room.host {
            return None;
        }
        let source = room
            .agenda
            .iter()
            .find(|p| p.plan.id == wait.need.point)?
            .plan
            .sources
            .iter()
            .find(|s| s.id == wait.need.source)?;
        let leader = room.leader_id();
        let member = room.member(source.member.as_ref().unwrap_or(&leader))?;
        (member.admission.status == Admission::Joined
            && member.admission.computer.as_ref() == Some(&wait.operation.computer))
        .then_some(member.admission.conversation.as_deref())?
    }

    fn owner(&self, room: &Room, a: &Assignment) -> Reply<String> {
        let member = room.member(&a.member).ok_or(RoomError::Missing)?;
        let owner = view::owner(&self.reader, &a.member)?;
        if member.admission.status != Admission::Joined
            || member.admission.computer.as_ref() != Some(&owner)
            || member.unavailable.is_some()
        {
            return Err(RoomError::Conflict);
        }
        Ok(owner)
    }

    async fn recipient(&self, leader: &str, a: &Assignment, conversation: &str) -> Reply<()> {
        if self.work.room_conversation(&a.member).await? != conversation {
            return Err(RoomError::Conflict);
        }
        if let MemberId::Bot(bot) = &a.member
            && !work::accepts_bot(&self.home, leader, bot, conversation)
        {
            return Err(RoomError::Refused(
                "This bot doesn’t take work from the group chat leader.".into(),
            ));
        }
        Ok(())
    }

    async fn send_task(&self, part: &RoomAssignment) -> Reply<()> {
        let session = &part.conversation;
        self.recipient(&part.leader, &part.assignment, session)
            .await?;
        let agents = self
            .engine
            .agents_wake_engine()
            .ok_or(RoomError::Unsupported)?;
        agents
            .tell(
                session,
                BoxMessage {
                    id: task_prompt(part)?,
                    text: format!("[Group chat assignment] {}", part.assignment.task),
                    from: "Group Chat",
                    words: &part.assignment.task,
                    steer: false,
                    metadata: Some(json!({"kuvo":{"roomTask":part.task,"informationOnly":false}})),
                },
            )
            .await
            .map_err(|e| RoomError::Unavailable(e.to_string()))?;
        Ok(())
    }

    // A task report is just the outcome of its exact turn. Never forward
    // the recipient's private answer or any other conversation content.
    async fn outcome(&self, part: &RoomAssignment) -> Reply<TaskStatus> {
        let session = &part.conversation;
        let source = self.engine.agent_source().ok_or(RoomError::Unsupported)?;
        let mut changes = source.message_changes().ok_or(RoomError::Unsupported)?;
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
            changes.changed().await.map_err(|_| RoomError::Missing)?;
        }
    }
}

fn task_prompt(part: &RoomAssignment) -> Reply<String> {
    Ok(format!("msg_{}", &digest(&("room-task", part))?[..36]))
}

fn part(room: &Room, task: &Task) -> Reply<RoomAssignment> {
    Ok(RoomAssignment {
        room: room.room.clone(),
        leader: room.leader.clone(),
        result: room.result.as_ref().ok_or(RoomError::Missing)?.id.clone(),
        assignment: task.assignment.clone(),
        task: task.id.clone(),
        conversation: room
            .member(&task.assignment.member)
            .and_then(|m| m.admission.conversation.clone())
            .ok_or(RoomError::Missing)?,
    })
}

impl Rooms {
    pub(super) fn native(&self) -> Reply<&Arc<Native>> {
        self.0.native.as_ref().ok_or(RoomError::Unsupported)
    }

    pub(super) async fn prepare_work(
        &self,
        key: &RoomRef,
        command: &Command,
    ) -> Reply<Option<Guard>> {
        let Some(native) = &self.0.native else {
            return Ok(None);
        };
        let (mode, parts) = match command {
            Command::Tool(ToolCall {
                tool: RoomTool::RoomFinish(f),
                grant,
                ..
            }) if f.go && !f.assignments.is_empty() => {
                let room = self.0.actor.watch(key)?.borrow().clone();
                if room.grant.as_ref().map(|g| &g.key) != grant.as_ref() {
                    return Ok(None);
                }
                for a in &f.assignments {
                    if native
                        .work
                        .room_work_source(&room.leader, a)
                        .await
                        .is_none()
                    {
                        return Ok(None);
                    }
                }
                (Start::Automatic, f.assignments.clone())
            }
            Command::Client {
                command: ClientCommand::StartWork(c),
                ..
            } => {
                let room = self.0.actor.watch(key)?.borrow().clone();
                if c.revision.as_u64() != Some(room.revision)
                    || room.result.as_ref().is_none_or(|r| r.id != c.result_id)
                    || !room.tasks.iter().all(|t| t.status == TaskStatus::Proposed)
                {
                    return Ok(None);
                }
                for t in &room.tasks {
                    self.verify_task(&room, t, Start::User, &c.operation)
                        .await?;
                }
                (
                    Start::User,
                    room.tasks.iter().map(|t| t.assignment.clone()).collect(),
                )
            }
            _ => return Ok(None),
        };
        let verified = Arc::new(Verified {
            room: key.clone(),
            mode,
            parts,
        });
        native.proposals.lock().unwrap().push(verified.clone());
        Ok(Some(Guard(native.clone(), verified)))
    }

    async fn verify_task(&self, room: &Room, t: &Task, mode: Start, attempt: &str) -> Reply<()> {
        let native = self.native()?;
        let owner = native.owner(room, &t.assignment)?;
        // Recheck each part, even after a previous dependency took hours.
        // The explicit StartWork receipt is the user's separate authorization.
        let source = native
            .work
            .room_work_source(&room.leader, &t.assignment)
            .await;
        if mode == Start::Automatic && (owner != self.here() || source.is_none()) {
            return Err(RoomError::Refused(
                "This assignment needs your go-ahead.".into(),
            ));
        }
        let part = part(room, t)?;
        if owner == self.here() {
            native
                .recipient(&room.leader, &t.assignment, &part.conversation)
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
            Some(MailKind::Refused { reason, .. }) => Err(RoomError::Refused(reason)),
            _ => Err(RoomError::Unavailable(
                "Waiting for the recipient’s computer.".into(),
            )),
        }
    }

    pub(super) async fn native_effect(&self, room: Arc<Room>, delivery: Delivery) -> Reply<()> {
        let native = self.native()?;
        match &delivery.effect {
            Effect::Note(_) => {
                native.queue.room_note(&room).await?;
                self.confirm(&room.room, delivery).await
            }
            Effect::Observe(w) => {
                let session = native.check_owner(&room, w).ok_or(RoomError::Missing)?;
                let outcome = native
                    .work
                    .room_checks()
                    .room_outcome(session, &w.operation.event)
                    .await;
                self.submit(
                    room.room.clone(),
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
                for t in room
                    .tasks
                    .iter()
                    .filter(|t| t.status == TaskStatus::Pending)
                {
                    self.verify_task(&room, t, mode, &delivery.id).await?;
                }
                let mut task = room
                    .tasks
                    .iter()
                    .find(|t| &t.id == id)
                    .ok_or(RoomError::Missing)?
                    .clone();
                let owner = native.owner(&room, &task.assignment)?;
                let part = part(&room, &task)?;
                if owner == self.here() {
                    native.send_task(&part).await?;
                    self.follow_task(part)?;
                } else {
                    let id = digest(&("start", &part))?;
                    self.task_request(owner, id, MailKind::StartTask { part })
                        .await?;
                }
                task.status = TaskStatus::Started;
                self.submit(room.room.clone(), Command::Task(task)).await?;
                Ok(())
            }
            _ => Err(RoomError::Unsupported),
        }
    }

    pub(super) fn resume_tasks(&self, room: &Room) -> Reply<()> {
        for task in room
            .tasks
            .iter()
            .filter(|t| t.status == TaskStatus::Started)
        {
            if room
                .member(&task.assignment.member)
                .and_then(|m| m.admission.computer.as_ref())
                == Some(&room.room.host)
            {
                self.follow_task(part(room, task)?)?;
            }
        }
        Ok(())
    }

    pub(super) fn follow_task(&self, part: RoomAssignment) -> Reply<()> {
        let native = self.native()?.clone();
        let weak = Arc::downgrade(&self.0);
        let id = digest(&("task-report", &part))?;
        let id = self.deferred_id(&part.room.host, id);
        if self.queued(&part.room.host, &id) {
            return Ok(());
        }
        tokio::spawn(async move {
            let status = native.outcome(&part).await.unwrap_or(TaskStatus::Failed);
            let Some(inner) = weak.upgrade() else { return };
            let rooms = Rooms(inner);
            if part.room.host == rooms.here() {
                let _ = rooms
                    .report_task(&rooms.here(), &part.room, &part.task, status)
                    .await;
            } else {
                let _ = rooms.enqueue(
                    part.room.host.clone(),
                    id,
                    MailKind::TaskReport {
                        room: part.room,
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
        room: &RoomRef,
        id: &str,
        status: TaskStatus,
    ) -> Reply<()> {
        if room.host != self.here()
            || !matches!(
                status,
                TaskStatus::Completed | TaskStatus::Failed | TaskStatus::Cancelled
            )
        {
            return Err(RoomError::Conflict);
        }
        let snapshot = self.0.actor.watch(room)?.borrow().clone();
        let mut task = snapshot
            .tasks
            .iter()
            .find(|t| t.id == id)
            .ok_or(RoomError::Missing)?
            .clone();
        if self.native()?.owner(&snapshot, &task.assignment)? != sender {
            return Err(RoomError::Conflict);
        }
        task.status = status;
        self.submit(room.clone(), Command::Task(task)).await?;
        Ok(())
    }

    pub(super) async fn receive_task(
        &self,
        sender: &str,
        part: &RoomAssignment,
        start: bool,
    ) -> Reply<()> {
        if sender != part.room.host {
            return Err(RoomError::Conflict);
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
