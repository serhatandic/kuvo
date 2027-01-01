//! A subagent's portable conversation, owned by the resident while its
//! parent adapter reports the native work. A child has its own turn writer;
//! it never takes an independent native thread through the normal inbox.

use crate::{
    accounts::Provider,
    feed::Feed,
    hold::TurnNote,
    session::{
        Delivery, EventEnvelope, ModelRef, Outcome, PermissionMode, Prompt, TurnEvent, TurnInput,
        TurnKind, TurnResult,
    },
    session_store::SessionStore,
    turn_projection::{Projection, now, user},
    turn_runtime::TurnWriter,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha1::{Digest, Sha1};
use std::{
    io::{self, ErrorKind},
    sync::Arc,
};
use tokio::sync::{mpsc, oneshot};

/// How a user can write to the child. The parent adapter supplies this when
/// it knows how its maker accepts messages for a spawned agent.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "via", rename_all = "lowercase")]
pub enum Messages {
    None { note: String },
    Direct,
    Parent,
}

impl Messages {
    pub fn unavailable() -> Self {
        Self::None {
            note: kuvo_store::helper_message_note(None),
        }
    }

    fn with_parent(mut self, title: Option<&str>) -> Self {
        if let Self::None { note } = &mut self {
            *note = kuvo_store::helper_message_note(title);
        }
        self
    }
}

#[derive(Clone, Debug)]
pub struct Task {
    /// The native parent's call that started this child, stable during replay.
    pub call: String,
    /// Makers with a native conversation ID use it directly.
    pub native_id: Option<String>,
    pub title: String,
    pub prompt: Option<String>,
    pub agent: Option<String>,
    pub model: ModelRef,
    /// The model the native task asked for, when the maker has not said what ran.
    pub requested_model: Option<String>,
    pub background: bool,
    pub messages: Messages,
}

/// A stable child ID in the parent's turn: replaying a held turn finds the
/// same saved conversation rather than creating a second child.
fn child_id(parent: &str, turn: &str, call: &str) -> String {
    let mut hash = Sha1::new();
    for part in [parent, turn, call] {
        hash.update((part.len() as u64).to_le_bytes());
        hash.update(part.as_bytes());
    }
    format!("ses_{}", hex::encode(hash.finalize()))
}

/// A later native run of the same child has a stable logical row prefix.
pub(crate) fn continued_turn(child: &str, parent_turn: &str, native_event: &str) -> String {
    child_id(child, parent_turn, native_event).replacen("ses_", "msg_", 1)
}

enum Write {
    Event {
        event: EventEnvelope,
        done: oneshot::Sender<io::Result<()>>,
    },
    /// The native parent goes on in the next resident; leave this child's saved turn open.
    Detach { done: oneshot::Sender<io::Result<()>> },
}

/// How long an adapter that keeps native replay waits for a child's handover.
const SAVED_WITHIN: std::time::Duration = std::time::Duration::from_secs(1);
const LET_GO_WITHIN: std::time::Duration = std::time::Duration::from_millis(100);

/// The adapter's handle to a serialized transcript writer for a child. A
/// completed child ignores late native frames, including a replay of those
/// already committed by a previous resident.
pub struct ChildTurn {
    id: String,
    turn: String,
    store: SessionStore,
    feed: Option<Feed>,
    writes: Option<mpsc::Sender<Write>>,
    permissions: Arc<std::sync::OnceLock<Arc<crate::turn_sink::AskPort>>>,
    save_failure: Arc<std::sync::OnceLock<(ErrorKind, String)>>,
}

impl ChildTurn {
    fn saved_or_failed(&self) -> io::Result<()> {
        match self.save_failure.get() {
            Some((kind, message)) => Err(io::Error::new(*kind, message.clone())),
            None => Ok(()),
        }
    }
    pub fn id(&self) -> &str {
        &self.id
    }
    /// What its turns took and never read, but for what its native turn `turn` was given again.
    pub(crate) async fn unread(&self, turn: &str) -> io::Result<Vec<crate::inbox::Input>> {
        self.store.unread_by_child(&self.id, turn).await
    }
    pub(crate) async fn given_again(&self, message: &str, turn: &str) -> io::Result<()> {
        self.store.give_child_again(&self.id, message, turn).await
    }
    pub(crate) fn running_turn(&self) -> Option<&str> {
        self.writes
            .as_ref()
            .filter(|writes| !writes.is_closed())
            .map(|_| self.turn.as_str())
    }

    pub(crate) fn asks(&self) -> Option<Arc<dyn crate::session::AskSink>> {
        self.permissions
            .get()
            .cloned()
            .map(|port| port as Arc<dyn crate::session::AskSink>)
    }
    /// For providers that can steer or restart this specific native child.
    pub(crate) fn direct_asks(&self) -> Option<Arc<dyn crate::session::AskSink>> {
        let port = self.permissions.get()?;
        Some(Arc::new(crate::turn_sink::AskPort {
            asks: port.asks.clone().with_child_replies(self.id.clone()),
            policy: port.policy.clone(),
            store: port.store.clone(),
        }))
    }

    pub(crate) fn attach_parent_asks(&self, parent: &crate::turn_sink::AskPort) {
        if let Some(turn) = self.running_turn() {
            let _ = self.permissions.set(Arc::new(crate::turn_sink::AskPort {
                asks: parent.asks.child(turn.into(), self.id.clone()),
                policy: parent.policy.clone(),
                store: parent.store.clone(),
            }));
        }
    }
    pub(crate) fn attach_resumed_asks(
        &self,
        parent: String,
        thread: Arc<dyn crate::session::Thread>,
    ) {
        if let Some(turn) = self.running_turn() {
            let book = self.store.ask_book();
            let remembered = book.remembered(&parent);
            let _ = self.permissions.set(Arc::new(crate::turn_sink::AskPort {
                asks: book.for_turn(parent.clone(), turn.into()).with_caller(self.id.clone()),
                store: self.store.clone(),
                policy: Arc::new(ChildRules {
                    parent,
                    store: self.store.clone(),
                    thread,
                    remembered,
                    base: Default::default(),
                    role: None,
                }),
            }));
        }
    }
    pub(crate) async fn spawn_nested(&self, task: Task) -> io::Result<Self> {
        let parent = self
            .store
            .read(&self.id)
            .await?
            .and_then(|header| header.parent().map(str::to_owned))
            .ok_or(ErrorKind::NotFound)?;
        let child = Self::start(
            self.store.clone(),
            self.feed.clone(),
            &parent,
            &self.turn,
            task,
        )
        .await?;
        if let Some(port) = self.permissions.get() {
            child.attach_parent_asks(port);
        }
        Ok(child)
    }

    pub(crate) async fn save_parent_state(
        &self,
        parent: &str,
        provider: &str,
        state: crate::session::VendorState,
    ) -> io::Result<()> {
        if self.store.save_state(parent, provider, state).await? {
            Ok(())
        } else {
            Err(io::Error::new(
                ErrorKind::NotFound,
                "The parent conversation has ended.",
            ))
        }
    }

    pub(crate) fn in_background(&self, background: bool) {
        self.store
            .background()
            .set_child_background(&self.id, background);
    }

    pub(crate) async fn messages(&self, messages: Messages) -> io::Result<()> {
        let messages = if matches!(&messages, Messages::None { .. }) {
            let parent = match self.store.read(&self.id).await?
                .and_then(|header| header.parent().map(str::to_owned))
            {
                Some(parent) => self.store.read(&parent).await?,
                None => None,
            };
            let title = parent.as_ref()
                .and_then(|header| header.shared_fields().get("title"))
                .and_then(Value::as_str);
            messages.with_parent(title)
        } else {
            messages
        };
        let messages = serde_json::to_value(messages)?;
        self.store
            .change_header(&self.id, move |header| {
                if let Some(kuvo) = header
                    .get_mut("metadata")
                    .and_then(|meta| meta.get_mut("kuvo"))
                    .and_then(Value::as_object_mut)
                {
                    kuvo.insert("messages".into(), messages);
                }
            })
            .await?;
        Ok(())
    }

    /// Ok once it's saved, or will be: streamed words a moment after, anything while another holds
    /// the child's database once that's free. The writer says itself if an end can't be.
    pub async fn event(&self, event: TurnEvent) -> io::Result<()> {
        let Some(writes) = &self.writes else {
            return Ok(());
        };
        let (done, written) = oneshot::channel();
        if writes
            .send(Write::Event {
                event: EventEnvelope {
                    position: None,
                    delivery: Delivery::Live,
                    event,
                },
                done,
            })
            .await
            .is_err()
        {
            // The child stopped locally or was unable to save its conversation.
            return self.saved_or_failed();
        }
        written.await.unwrap_or_else(|_| self.saved_or_failed())
    }

    pub async fn detach(mut self) -> io::Result<()> {
        let Some(writes) = self.writes.take() else {
            return Ok(());
        };
        let (done, detached) = oneshot::channel();
        if writes.send(Write::Detach { done }).await.is_err() {
            return self.saved_or_failed();
        }
        match tokio::time::timeout(SAVED_WITHIN, detached).await {
            Ok(saved) => saved.unwrap_or_else(|_| self.saved_or_failed()),
            Err(_) => Err(io::Error::new(
                ErrorKind::TimedOut,
                "The subagent's last words weren't saved in time.",
            )),
        }
    }

    pub async fn finish(&self, outcome: Outcome) -> io::Result<()> {
        self.event(ended(outcome)).await
    }

    /// Resolves once nothing more of it is to be saved: its end is, or can't be.
    async fn settled(writes: Option<mpsc::Sender<Write>>) {
        if let Some(writes) = writes {
            writes.closed().await;
        }
    }

    pub(crate) async fn start(
        store: SessionStore,
        feed: Option<Feed>,
        parent: &str,
        turn: &str,
        task: Task,
    ) -> io::Result<Self> {
        let id = task
            .native_id
            .clone()
            .unwrap_or_else(|| child_id(parent, turn, &task.call));
        let parent_header = store.read(parent).await?.ok_or(ErrorKind::NotFound)?;
        let parent_fields = Value::Object(parent_header.into_fields());
        let directory = parent_fields["location"]["directory"]
            .as_str()
            .ok_or_else(|| io::Error::other("The conversation has no working directory."))?
            .to_owned();
        let agent = task.agent.unwrap_or_else(|| {
            parent_fields["agent"]
                .as_str()
                .unwrap_or("build")
                .to_owned()
        });
        store.before_child_turn(&id).await?;
        let previous = store.read(&id).await?;
        if let Some(saved) = &previous {
            if saved.parent() != Some(parent) {
                return Err(io::Error::other(
                    "That child conversation belongs to another parent.",
                ));
            }
            if saved.outcome().is_some() {
                return Ok(Self {
                    id,
                    turn: String::new(),
                    store,
                    feed,
                    writes: None,
                    permissions: Default::default(),
                    save_failure: Default::default(),
                });
            }
        }
        if previous.is_none() {
            let mut model = json!({"providerID":task.model.provider,"id":task.model.id});
            if let Some(variant) = &task.model.variant {
                model["variant"] = json!(variant);
            }
            let at = now();
            let maker = parent_fields["metadata"]["kuvoAgent"]
                .as_str()
                .or_else(|| Provider::of_model(&task.model.provider).map(|p| p.kind.name()));
            let mut header = json!({
                "id":id, "parentID":parent,
                "agent":agent, "model":model, "cost":0,
                "tokens":{"input":0,"output":0,"reasoning":0,"cache":{"read":0,"write":0}},
                "time":{"created":at,"updated":at}, "title":task.title,
                "location":{"directory":directory},
                "metadata":{"kuvoSubagent":true,"kuvo":{"messages":task.messages.with_parent(parent_fields["title"].as_str())}},
            });
            if let Some(model) = &task.requested_model {
                header["metadata"]["kuvo"]["requestedModel"] = json!(model);
            }
            if let Some(project) = parent_fields
                .get("projectID")
                .filter(|value| !value.is_null())
            {
                header["projectID"] = project.clone();
            }
            if let Some(maker) = maker {
                header["metadata"]["kuvoAgent"] = json!(maker);
            }
            store
                .create(header.as_object().cloned().expect("child header"))
                .await?;
            if let Some(feed) = &feed {
                feed.emit_from(
                    "session.created",
                    json!({"sessionID":id,"session":header}),
                    Some(directory.clone()),
                );
            }
        }
        let child_turn = format!("msg_{}_task", id.trim_start_matches("ses_"));
        if let Some(text) = task.prompt.filter(|words| !words.is_empty())
            && !store.has_message(&id, &child_turn).await?
        {
            store
                .write_messages(
                    &id,
                    vec![user(&Prompt {
                        id: child_turn.clone(),
                        text,
                        files: vec![],
                        synthetic: false,
                        card_answer: None,
                    })],
                )
                .await?;
        }
        let kind = if previous.is_some() {
            TurnKind::Recover {
                note: TurnNote {
                    session: id.clone(),
                    from: 0,
                    replay_gap: false,
                    turn: Some(child_turn.clone()),
                    request: None,
                    earlier: Vec::new(),
                    sent_at: None,
                    state: None,
                },
            }
        } else {
            TurnKind::AgentStarted
        };
        let input = TurnInput {
            id: child_turn,
            kind,
            model: task.model,
            instructions: String::new(),
            permissions: PermissionMode::AskFirst,
            plan: false,
            start_cancel: Default::default(),
            bot: false,
        };
        Self::writer(
            store,
            feed,
            id,
            parent,
            directory,
            agent,
            input,
            task.background,
        )
        .await
    }

    async fn writer(
        store: SessionStore,
        feed: Option<Feed>,
        id: String,
        parent: &str,
        directory: String,
        agent: String,
        input: TurnInput,
        background: bool,
    ) -> io::Result<Self> {
        let activity = store.background().begin_child(parent, &id, background);
        let turn = input.id.clone();
        let mut writer = Projection::start_child(store.clone(), id.clone(), agent, &input).await?;
        if let Some(feed) = feed.clone() {
            let (session, place) = (id.clone(), directory.clone());
            writer = writer.telling(Arc::new(move |told: crate::turn_told::Told| {
                let (kind, data) = told.words(&session);
                feed.emit_from(kind, data, Some(place.clone()));
            }));
        }
        let (writes, mut inbox) = mpsc::channel::<Write>(32);
        let session = id.clone();
        let child_feed = feed.clone();
        let permissions = activity.permissions.clone();
        let asks = permissions.clone();
        let save_failure = Arc::new(std::sync::OnceLock::new());
        let failed_save = save_failure.clone();
        if let Some(feed) = &feed {
            feed.emit_from(
                "session.execution.started",
                json!({"sessionID":id}),
                Some(directory.clone()),
            );
        }
        let task_agent = crate::turn_facts::agent_of(&input.model);
        let task_key = id.clone();
        crate::turn_facts::task_started(&task_key, task_agent);
        let began = std::time::Instant::now();
        tokio::spawn(async move {
            let stop = activity.cancelled();
            let outcome = loop {
                let save_at = writer.save_at();
                tokio::select! {
                    biased;
                    () = stop.cancelled() => break Outcome::Interrupted,
                    // (What streamed is saved a moment after, at most.)
                    () = save_after(save_at) => {
                        if let Err(error) = writer.save().await {
                            if let Some(port) = asks.get() { let _ = port.asks.end().await; }
                            drop(activity);
                            let _ = failed_save.set((error.kind(), error.to_string()));
                            tell_save_failure(feed.as_ref(), &session, &directory, &error);
                            let failed = Outcome::Failed(crate::session::TurnError {
                                kind: "agent".into(),
                                message: error.to_string(),
                                status: None,
                                limit: None,
                            });
                            crate::turn_facts::task_finished(&task_key, task_agent, began, &failed);
                            return;
                        }
                    }
                    write = inbox.recv() => {
                        match write {
                            Some(Write::Detach { done }) => {
                                let result = writer.save_last().await;
                                inbox.close();
                                drop(activity);
                                if let Err(error) = &result {
                                    if let Some(port) = asks.get() { let _ = port.asks.end().await; }
                                    let _ = failed_save.set((error.kind(), error.to_string()));
                                    tell_save_failure(feed.as_ref(), &session, &directory, error);
                                }
                                let _ = done.send(result);
                                return;
                            }
                            Some(Write::Event { event, done }) => {
                                let ending = match &event.event {
                                    TurnEvent::Finished(result) => Some(result.outcome.clone()),
                                    _ => None,
                                };
                                let mut reply = Some(done);
                                if ending.is_some() {
                                    activity.ending();
                                    writer.child_end = reply.take();
                                }
                                let result = writer.apply(&event).await;
                                let failed = result.is_err();
                                let mut failure = None;
                                if let Err(error) = &result {
                                    let _ = failed_save.set((error.kind(), error.to_string()));
                                    tell_save_failure(feed.as_ref(), &session, &directory, error);
                                    failure = Some(error.to_string());
                                }
                                if let Some(done) = reply.or_else(|| writer.child_end.take()) {
                                    let _ = done.send(result);
                                }
                                if failed {
                                    if let Some(port) = asks.get() { let _ = port.asks.end().await; }
                                    let failed = Outcome::Failed(crate::session::TurnError {
                                        kind: "agent".into(),
                                        message: failure.unwrap_or_else(|| "The subagent's conversation couldn't be saved.".into()),
                                        status: None,
                                        limit: None,
                                    });
                                    crate::turn_facts::task_finished(&task_key, task_agent, began, &failed);
                                    return;
                                }
                                if let Some(outcome) = ending {
                                    inbox.close();
                                    if let Some(port) = asks.get() { let _ = port.asks.end().await; }
                                    drop(activity);
                                    tell_end(feed.as_ref(), &session, &directory, &outcome);
                                    crate::turn_facts::task_finished(&task_key, task_agent, began, &outcome);
                                    return;
                                }
                            }
                            None => break Outcome::Interrupted,
                        }
                    }
                }
            };
            inbox.close();
            activity.ending();
            let event = EventEnvelope {
                position: None,
                delivery: Delivery::Live,
                event: ended(outcome.clone()),
            };
            let result = writer.apply(&event).await;
            if let Some(port) = asks.get() {
                let _ = port.asks.end().await;
            }
            drop(activity);
            match result {
                Ok(()) => tell_end(feed.as_ref(), &session, &directory, &outcome),
                Err(error) => {
                    let _ = failed_save.set((error.kind(), error.to_string()));
                    tell_save_failure(feed.as_ref(), &session, &directory, &error);
                }
            }
            crate::turn_facts::task_finished(&task_key, task_agent, began, &outcome);
        });
        Ok(Self {
            id,
            turn,
            store,
            feed: child_feed,
            writes: Some(writes),
            permissions,
            save_failure,
        })
    }
}

/// Children whose end is still waiting for the database, each with what the next resident takes
/// it up by. Their agent's lines are kept until it is, so a box that stops first loses none.
pub(crate) struct Ending<C>(Vec<(C, ChildTurn)>);

impl<C> Default for Ending<C> {
    fn default() -> Self {
        Self(Vec::new())
    }
}

impl<C: Clone> Ending<C> {
    pub(crate) async fn end(&mut self, child: ChildTurn, taken_up_by: Option<C>, outcome: Outcome) -> io::Result<()> {
        child.finish(outcome).await?;
        // (One that's saved is let go of a moment after it says so.)
        let settled = tokio::time::timeout(LET_GO_WITHIN, ChildTurn::settled(child.writes.clone())).await;
        if let (Err(_), Some(checkpoint)) = (settled, taken_up_by) {
            self.0.push((checkpoint, child));
        }
        Ok(())
    }

    /// Those still not saved.
    pub(crate) fn unsaved(&self) -> impl Iterator<Item = C> + '_ {
        self.0.iter().filter(|(_, child)| child.running_turn().is_some()).map(|(checkpoint, _)| checkpoint.clone())
    }

    /// Whether any was saved since this was last asked: its lines can go.
    pub(crate) fn any_saved(&mut self) -> bool {
        let before = self.0.len();
        self.0.retain(|(_, child)| child.running_turn().is_some());
        self.0.len() != before
    }
}

/// A child retains its conversation when its native agent takes another message.
#[derive(Clone)]
pub struct ResumeChild {
    pub(crate) store: SessionStore,
    pub(crate) feed: Feed,
    pub(crate) id: String,
    pub(crate) parent: String,
    pub(crate) thread: Arc<dyn crate::session::Thread>,
}
impl ResumeChild {
    /// A turn that begins with the message `turn`, in the subagent's line until now.
    pub(crate) async fn start(&self, turn: String) -> io::Result<ChildTurn> {
        self.store.before_child_turn(&self.id).await?;
        if let Some(input) = self.store.line(&self.id).await?.unwrap_or_default().into_iter().find(|input| input.id == turn) {
            let row = input.row();
            self.store.write_messages(&self.id, vec![row.clone()]).await?;
            self.store.leave_line(&self.id, &turn, row, crate::inbox::Left::Began).await?;
        }
        let child = Self::begin(
            self.store.clone(),
            Some(self.feed.clone()),
            &self.id,
            turn,
            true,
            false,
        )
        .await?;
        child.attach_resumed_asks(self.parent.clone(), self.thread.clone());
        Ok(child)
    }
    pub(crate) async fn start_for(
        store: SessionStore,
        feed: Option<Feed>,
        id: &str,
        turn: String,
        background: bool,
    ) -> io::Result<ChildTurn> {
        store.before_child_turn(id).await?;
        Self::begin(store, feed, id, turn, background, false).await
    }

    /// Takes a child up again from what its agent sends once more after the box stopped.
    pub(crate) async fn start_for_replay(
        store: SessionStore,
        feed: Option<Feed>,
        id: &str,
        turn: String,
        background: bool,
        gap: bool,
    ) -> io::Result<ChildTurn> {
        store.before_child_turn(id).await?;
        // (Its end was saved after all, right before the box stopped: what's replayed is there.)
        if store.turn_messages(id, format!("msg_{turn}_")).await?.iter().any(|row| row["type"] == "idle") {
            return Ok(ChildTurn {
                id: id.to_owned(),
                turn: String::new(),
                store,
                feed,
                writes: None,
                permissions: Default::default(),
                save_failure: Default::default(),
            });
        }
        Self::begin(store, feed, id, turn, background, gap).await
    }

    async fn begin(
        store: SessionStore,
        feed: Option<Feed>,
        id: &str,
        turn: String,
        background: bool,
        gap: bool,
    ) -> io::Result<ChildTurn> {
        let header = store.read(id).await?.ok_or(ErrorKind::NotFound)?;
        let parent = header.parent().ok_or(ErrorKind::InvalidData)?.to_owned();
        let directory = header.directory().ok_or(ErrorKind::InvalidData)?.to_owned();
        let fields = Value::Object(header.into_fields());
        let agent = fields["agent"].as_str().unwrap_or("build").into();
        let model = ModelRef {
            provider: fields["model"]["providerID"]
                .as_str()
                .ok_or(ErrorKind::InvalidData)?
                .into(),
            id: fields["model"]["id"]
                .as_str()
                .ok_or(ErrorKind::InvalidData)?
                .into(),
            variant: fields["model"]["variant"].as_str().map(str::to_owned),
        };
        let prior = store.turn_messages(id, format!("msg_{turn}_")).await?;
        let kind = if prior.is_empty() && !gap {
            TurnKind::AgentStarted
        } else {
            TurnKind::Recover {
                note: TurnNote {
                    session: id.into(),
                    from: 0,
                    replay_gap: gap,
                    turn: Some(turn.clone()),
                    request: None,
                    earlier: Vec::new(),
                    sent_at: None,
                    state: None,
                },
            }
        };
        let input = TurnInput {
            id: turn,
            kind,
            model,
            instructions: String::new(),
            permissions: PermissionMode::AskFirst,
            plan: false,
            start_cancel: Default::default(),
            bot: false,
        };
        ChildTurn::writer(
            store,
            feed,
            id.to_owned(),
            &parent,
            directory,
            agent,
            input,
            background,
        )
        .await
    }
    pub(crate) async fn notice(&self, text: String) -> io::Result<()> {
        Self::notice_for(&self.store, &self.feed, &self.id, text).await
    }
    pub(crate) async fn notice_for(
        store: &SessionStore,
        feed: &Feed,
        session: &str,
        text: String,
    ) -> io::Result<()> {
        let id = SessionStore::make_id("msg")?;
        let data = json!({"type":"synthetic","id":id,"time":{"created":now()},"text":text,"metadata":{"kuvo":{"notice":true}}});
        let directory = store
            .read(session)
            .await?
            .and_then(|h| h.directory().map(str::to_owned));
        if store.write_messages(session, vec![data.clone()]).await? {
            feed.emit_from(
                "session.synthetic",
                json!({"sessionID":session,"text":data["text"],"metadata":data["metadata"]}),
                directory,
            );
        }
        Ok(())
    }
}
/// What a subagent did with a message passed to it.
#[derive(Debug, PartialEq, Eq)]
pub enum ChildTook {
    /// It took it now, and works on it from here.
    Now,
    /// It took it into the turn it's in, which says when it reads it (`TurnEvent::Message`).
    Later,
    /// It had an answer under this ID already, in these words: one it wasn't seen to take before,
    /// never sent again.
    Before(String),
    /// It didn't: it can be sent again.
    No,
}

/// An answer to a subagent's question, noted in its conversation before each time it's sent:
/// one noted is looked up before anything goes again, and one never noted goes straight.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SentAnswer {
    /// When these words were first sent, in Unix milliseconds.
    pub at: u64,
    /// The words' digest.
    pub words: String,
    /// The ID they went with: the answer's own, or one after it once the agent turned that down.
    pub client: String,
    /// The agent turned that send down: it isn't in its thread, it wasn't taken.
    #[serde(default)]
    pub turned_down: bool,
}

impl SentAnswer {
    pub(crate) fn digest(text: &str) -> String {
        hex::encode(Sha1::digest(text.as_bytes()))
    }
}

const SENT_ANSWERS: &str = "sent-answers-v1";

fn sent_path(store: &SessionStore, child: &str, message: &str) -> io::Result<std::path::PathBuf> {
    let folder = store.folder(child).ok_or(ErrorKind::InvalidInput)?;
    if message.is_empty() || !message.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-') {
        return Err(ErrorKind::InvalidInput.into());
    }
    Ok(folder.join(SENT_ANSWERS).join(format!("{message}.json")))
}

impl ResumeChild {
    pub(crate) async fn sent_answer(&self, message: &str) -> io::Result<Option<SentAnswer>> {
        let path = sent_path(&self.store, &self.id, message)?;
        tokio::task::spawn_blocking(move || kuvo_store::files::read_json(&path)).await?
    }

    pub(crate) async fn note_sent_answer(&self, message: &str, sent: &SentAnswer) -> io::Result<()> {
        let path = sent_path(&self.store, &self.id, message)?;
        let bytes = serde_json::to_vec(sent)?;
        tokio::task::spawn_blocking(move || kuvo_store::files::write_secret(&path, &bytes)).await?
    }
}

/// Once its transcript has it, an answer needs no note.
pub(crate) async fn forget_sent_answer(store: &SessionStore, child: &str, message: &str) {
    if let Ok(path) = sent_path(store, child, message)
        && let Err(error) = tokio::fs::remove_file(path).await
        && error.kind() != ErrorKind::NotFound
    {
        eprintln!("Kuvo could not remove a subagent answer's note: {error}");
    }
}

/// Queue the native message before returning its eventual acknowledgement.
/// This orders a concurrent Stop after the prompt without blocking the inbox
/// actor on the agent's reply. An error: whether it took it couldn't be told.
pub type ChildSender = Box<
    dyn FnOnce(
            Prompt,
            ResumeChild,
        ) -> futures_util::future::BoxFuture<
            'static,
            io::Result<oneshot::Receiver<io::Result<ChildTook>>>,
        > + Send,
>;

/// Once what streamed is due to be saved (never, while nothing waits).
pub(crate) async fn save_after(at: Option<tokio::time::Instant>) {
    use kuvo_os::timer_fires::{self, Timer};
    match at {
        Some(at) => timer_fires::sleep_until(Timer::AgentTranscriptSave, at).await,
        None => std::future::pending().await,
    }
}

fn ended(outcome: Outcome) -> TurnEvent {
    TurnEvent::Finished(TurnResult {
        outcome,
        took_prompt: true,
        missed: vec![],
    })
}

fn tell_save_failure(feed: Option<&Feed>, id: &str, directory: &str, error: &io::Error) {
    let message = format!("Could not save the subagent's conversation: {error}");
    eprintln!("{id}: {message}");
    tell_end(
        feed,
        id,
        directory,
        &Outcome::Failed(crate::session::TurnError {
            kind: "agent".into(),
            message,
            status: None,
            limit: None,
        }),
    );
}

fn tell_end(feed: Option<&Feed>, id: &str, directory: &str, outcome: &Outcome) {
    let Some(feed) = feed else { return };
    let (kind, data) = match outcome {
        Outcome::Succeeded => ("session.execution.succeeded", json!({"sessionID":id})),
        Outcome::Failed(error) => (
            "session.execution.failed",
            json!({"sessionID":id,"error":error.reason()}),
        ),
        Outcome::AgentExited(_) => (
            "session.execution.interrupted",
            json!({"sessionID":id,"reason":"agent-exit"}),
        ),
        _ => ("session.execution.interrupted", json!({"sessionID":id})),
    };
    feed.emit_from(kind, data, Some(directory.to_owned()));
    feed.emit_from(
        "session.idle",
        json!({"sessionID":id}),
        Some(directory.to_owned()),
    );
}

#[derive(Clone)]
struct ChildRules {
    parent: String,
    store: SessionStore,
    thread: Arc<dyn crate::session::Thread>,
    remembered: tokio::sync::watch::Sender<Vec<crate::permissions::Allowance>>,
    base: Arc<tokio::sync::OnceCell<crate::permissions::turn::TurnRules>>,
    role: Option<Vec<crate::permissions::Rule>>,
}
impl ChildRules {
    async fn rules(&self) -> io::Result<crate::permissions::turn::TurnRules> {
        let base = self
            .base
            .get_or_try_init(|| async {
                let settings = self.store.child_settings().await?;
                let header = self
                    .store
                    .read(&self.parent)
                    .await?
                    .ok_or(ErrorKind::NotFound)?;
                let directory = header.directory().ok_or(ErrorKind::InvalidData)?.into();
                let own_skills = crate::bot_memory::skills_folder(&settings.home, &self.parent, header.shared_fields());
                let (_, mut policy) = crate::turn_setup::turn_setup(
                    &settings.home,
                    directory,
                    &header.into_fields(),
                    "child",
                    TurnKind::AgentStarted,
                )?;
                policy
                    .own_folders
                    .extend([settings.home.join("agents"), settings.home.join("tmp")]);
                policy.own_skills = own_skills;
                Ok::<_, io::Error>(crate::permissions::turn::TurnRules {
                    settings,
                    current: policy,
                    plan: false,
                    thread: self.thread.clone(),
                    remembered: self.remembered.clone(),
                    store: self.store.clone(),
                    session: self.parent.clone(),
                })
            })
            .await?;
        let mut rules = base.clone();
        if let Some(role) = &self.role {
            rules.current.agent_rules = role.clone();
        }
        Ok(rules)
    }
}
impl crate::turn_sink::TurnPolicy for ChildRules {
    fn recheck(
        &self,
        ask: &crate::session::PermissionAsk,
        previous: usize,
    ) -> crate::runtime::AdapterCall<'_, bool> {
        let ask = ask.clone();
        Box::pin(async move {
            crate::turn_sink::TurnPolicy::recheck(&self.rules().await?, &ask, previous).await
        })
    }

    fn for_role(
        &self,
        rules: Vec<crate::permissions::Rule>,
    ) -> Option<Arc<dyn crate::turn_sink::TurnPolicy>> {
        let mut policy = self.clone();
        policy.role = Some(rules);
        Some(Arc::new(policy))
    }
    fn preflight(
        &self,
        ask: crate::session::PermissionAsk,
        native_plan: bool,
    ) -> crate::runtime::AdapterCall<'_, crate::session::Preflight> {
        Box::pin(async move {
            crate::turn_sink::TurnPolicy::preflight(&self.rules().await?, ask, native_plan).await
        })
    }
    fn by_what_you_said(
        &self,
        ask: crate::session::PermissionAsk,
    ) -> crate::runtime::AdapterCall<'_, crate::session::Preflight> {
        Box::pin(async move {
            crate::turn_sink::TurnPolicy::by_what_you_said(&self.rules().await?, ask).await
        })
    }
    fn permission(
        &self,
        ask: &crate::session::PermissionAsk,
    ) -> crate::runtime::AdapterCall<'_, Option<crate::session::Decision>> {
        let ask = ask.clone();
        Box::pin(async move {
            crate::turn_sink::TurnPolicy::permission(&self.rules().await?, &ask).await
        })
    }
    fn card(
        &self,
        ask: crate::session::PermissionAsk,
    ) -> crate::runtime::AdapterCall<'_, crate::session::PermissionAsk> {
        Box::pin(async move { crate::turn_sink::TurnPolicy::card(&self.rules().await?, ask).await })
    }
    fn verify_reply<'a>(
        &'a self,
        ask: &'a crate::session::PermissionAsk,
    ) -> crate::runtime::AdapterCall<'a, ()> {
        Box::pin(async move { self.rules().await?.verify_reply(ask).await })
    }
    fn remember(&self, ask: &crate::session::PermissionAsk) {
        let saved = crate::permissions::remember(ask);
        self.remembered.send_if_modified(|allowed| {
            if allowed.contains(&saved) {
                false
            } else {
                allowed.push(saved.clone());
                true
            }
        });
    }
}

#[cfg(test)]
mod save_tests {
    use super::*;
    use crate::session::TextKind;

    #[tokio::test]
    async fn a_child_whose_final_streamed_words_cannot_be_saved_reports_failure() {
        let temp = tempfile::tempdir().unwrap();
        let store = SessionStore::new(temp.path().to_owned());
        store
            .create(
                json!({"id":"ses_parent","location":{"directory":temp.path()}})
                    .as_object()
                    .unwrap()
                    .clone(),
            )
            .await
            .unwrap();
        let feed = Feed::default();
        let mut events = feed.subscribe();
        let child = ChildTurn::start(
            store,
            Some(feed),
            "ses_parent",
            "turn1",
            Task {
                call: "native-child".into(),
                native_id: Some("ses_child".into()),
                title: "Child".into(),
                prompt: None,
                agent: None,
                model: ModelRef {
                    provider: "codex-cli".into(),
                    id: "one".into(),
                    variant: None,
                },
                requested_model: None,
                background: false,
                messages: Messages::Direct,
            },
        )
        .await
        .unwrap();
        child
            .event(TurnEvent::StepStarted { model: None })
            .await
            .unwrap();

        // All writes after this point occur within the half-second streaming interval.
        tokio::time::pause();
        child
            .event(TurnEvent::TextDelta {
                kind: TextKind::Text,
                block: None,
                delta: "Last words".into(),
            })
            .await
            .unwrap();
        let folder = temp.path().join("ses_child");
        let database = folder.join("messages-v1.sqlite");
        std::fs::rename(&database, folder.join("before.sqlite")).unwrap();
        std::fs::create_dir(&database).unwrap();
        let error = child.detach().await.unwrap_err();

        let mut failures = Vec::new();
        while let Ok(event) = events.try_recv() {
            if event.kind == "session.execution.failed" {
                failures.push(event);
            }
        }
        assert_eq!(
            failures.len(),
            1,
            "the child left without reporting its failed save"
        );
        assert_eq!(failures[0].data["sessionID"], "ses_child");
        assert_eq!(
            failures[0].data["error"]["message"],
            format!("Could not save the subagent's conversation: {error}")
        );
        assert!(folder.join("before.sqlite").is_file());
    }

    /// A parent's conversation and a child at work in it, in a folder of the test's own.
    async fn child_at_work(root: &std::path::Path) -> (SessionStore, Feed, ChildTurn) {
        let store = SessionStore::new(root.to_owned());
        store
            .create(
                json!({"id":"ses_parent","location":{"directory":root}})
                    .as_object()
                    .unwrap()
                    .clone(),
            )
            .await
            .unwrap();
        let feed = Feed::default();
        let child = ChildTurn::start(
            store.clone(),
            Some(feed.clone()),
            "ses_parent",
            "turn1",
            Task {
                call: "native-child".into(),
                native_id: Some("ses_child".into()),
                title: "Child".into(),
                prompt: None,
                agent: None,
                model: ModelRef {
                    provider: "codex-cli".into(),
                    id: "one".into(),
                    variant: None,
                },
                requested_model: None,
                background: false,
                messages: Messages::Direct,
            },
        )
        .await
        .unwrap();
        child
            .event(TurnEvent::StepStarted { model: None })
            .await
            .unwrap();
        (store, feed, child)
    }

    /// Another connection takes the child's database, as another writer does, until it's dropped.
    fn hold_database(root: &std::path::Path) -> rusqlite::Connection {
        let db = rusqlite::Connection::open(root.join("ses_child/messages-v1.sqlite")).unwrap();
        db.execute_batch("BEGIN EXCLUSIVE").unwrap();
        db
    }

    fn words(text: &str) -> TurnEvent {
        TurnEvent::TextDelta {
            kind: TextKind::Text,
            block: None,
            delta: text.into(),
        }
    }

    /// What each saved step says, in the conversation's order, and how many ends it has.
    async fn saved(store: &SessionStore) -> (Vec<String>, usize) {
        let rows = store
            .turn_messages("ses_child", "msg_".into())
            .await
            .unwrap();
        let steps = rows
            .iter()
            .filter(|row| row["type"] == "assistant")
            .map(|row| {
                row["content"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter_map(|part| part["text"].as_str())
                    .collect()
            })
            .collect();
        let ends = rows.iter().filter(|row| row["type"] == "idle").count();
        (steps, ends)
    }

    /// Once the child's writer is done (and has told its end, a moment after).
    async fn let_go(store: &SessionStore) {
        let mut changed = store.background().changes();
        tokio::time::timeout(std::time::Duration::from_secs(20), async {
            while store.background().has_child("ses_child") {
                changed.changed().await.unwrap();
            }
        })
        .await
        .expect("the child never ended");
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    }

    /// The ends the child was told to have had, in order.
    fn ends(events: &mut tokio::sync::broadcast::Receiver<crate::feed::FeedEvent>) -> Vec<String> {
        std::iter::from_fn(|| events.try_recv().ok())
            .map(|event| event.kind)
            .filter(|kind| {
                kind == "session.idle"
                    || kind.starts_with("session.execution.") && kind != "session.execution.started"
            })
            .collect()
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_child_recovers_across_a_replay_gap_while_another_writer_holds_its_database() {
        let temp = tempfile::tempdir().unwrap();
        let (store, feed, child) = child_at_work(temp.path()).await;
        let turn = child.running_turn().unwrap().to_owned();
        child.event(words("before")).await.unwrap();
        child.detach().await.unwrap();
        let held = rusqlite::Connection::open(temp.path().join("ses_child/messages-v1.sqlite")).unwrap();
        held.execute_batch("BEGIN IMMEDIATE").unwrap();
        let resumed = ResumeChild::start_for_replay(
            store.clone(), Some(feed), "ses_child", turn, true, true,
        ).await.unwrap();
        resumed.event(words("after")).await.unwrap();
        drop(held);
        resumed.finish(Outcome::Succeeded).await.unwrap();
        // (Its end may still be moving from the journal into the database.)
        let_go(&store).await;
        assert_eq!(saved(&store).await, (vec!["before".into(), "after".into()], 1));
        let rows = store.turn_messages("ses_child", "msg_".into()).await.unwrap();
        assert_eq!(rows.iter().map(|row| row["type"].as_str().unwrap()).collect::<Vec<_>>(),
            ["assistant", "synthetic", "assistant", "idle"]);
    }

    #[tokio::test]
    async fn a_damaged_child_end_is_set_aside_and_the_next_turn_can_finish() {
        let temp = tempfile::tempdir().unwrap();
        let (store, _, child) = child_at_work(temp.path()).await;
        child.detach().await.unwrap();
        let idle = json!({"type":"idle","id":"msg_old_2","time":{"created":1},"outcome":"succeeded"});
        for (id, damaged) in [
            ("ses_child", "{".to_owned()),
            ("ses_child", json!([{"type":"assistant","id":"msg_old_1"}]).to_string()),
            ("ses_child", json!([{"type":"assistant"}, idle]).to_string()),
            ("ses_parent", json!([idle]).to_string()),
        ] {
            let folder = temp.path().join(id);
            let end = folder.join("child-end-v1.json");
            std::fs::write(&end, &damaged).unwrap();
            store.recover_child_end(id).await.unwrap();
            assert!(!end.exists());
            assert_eq!(std::fs::read_to_string(folder.join("child-end-v1.damaged")).unwrap(), damaged);
            store.recover_child_end(id).await.unwrap();
        }
        let next = ResumeChild::start_for(store.clone(), None, "ses_child", "msg_next".into(), false).await.unwrap();
        next.event(TurnEvent::StepStarted { model: None }).await.unwrap();
        next.event(words("Next")).await.unwrap();
        next.finish(Outcome::Succeeded).await.unwrap();
        let_go(&store).await;
        assert!(saved(&store).await.0.contains(&"Next".to_owned()));
    }

    /// Drop the first runtime while another writer holds the database. No native replay
    /// is available to the next resident.
    #[test]
    fn a_child_without_native_replay_keeps_its_last_words_across_a_crash() {
        let temp = tempfile::tempdir().unwrap();
        let runtime = || tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let held = runtime().block_on(async {
            let (_, _, child) = child_at_work(temp.path()).await;
            let held = hold_database(temp.path());
            child.event(words("Last words")).await.unwrap();
            child.finish(Outcome::Succeeded).await.unwrap();
            held
        });
        drop(held);
        runtime().block_on(async {
            let store = SessionStore::new(temp.path().to_owned());
            store.repair("ses_child").await.unwrap();
            store.repair("ses_child").await.unwrap();
            assert_eq!(saved(&store).await, (vec!["Last words".into()], 1));
            assert_eq!(store.read("ses_child").await.unwrap().unwrap().outcome(), Some("succeeded"));
        });
    }

    #[tokio::test]
    async fn the_next_call_in_a_child_waits_for_its_preceding_end() {
        let temp = tempfile::tempdir().unwrap();
        let (store, _, child) = child_at_work(temp.path()).await;
        let held = hold_database(temp.path());
        child.event(words("First")).await.unwrap();
        child.finish(Outcome::Succeeded).await.unwrap();
        let next = ResumeChild::start_for(store.clone(), None, "ses_child", "msg_next".into(), false);
        tokio::pin!(next);
        assert!(futures_util::poll!(&mut next).is_pending());
        drop(held);
        let next = next.await.unwrap();
        assert_eq!(saved(&store).await, (vec!["First".into()], 1));
        next.event(TurnEvent::StepStarted { model: None }).await.unwrap();
        next.event(words("Second")).await.unwrap();
        next.finish(Outcome::Succeeded).await.unwrap();
        let_go(&store).await;
        assert_eq!(saved(&store).await, (vec!["First".into(), "Second".into()], 2));
    }

    /// Its agent's lines may go only once its end is saved: a box that stops first takes it up by them.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_child_that_ended_is_taken_up_again_until_its_end_is_saved() {
        let temp = tempfile::tempdir().unwrap();
        let (store, _feed, child) = child_at_work(temp.path()).await;
        let turn = child.running_turn().unwrap().to_owned();
        let mut ending = Ending::default();
        let held = hold_database(temp.path());
        child.event(words("Last words")).await.unwrap();
        ending.end(child, Some("lines"), Outcome::Succeeded).await.unwrap();
        assert_eq!(ending.unsaved().collect::<Vec<_>>(), ["lines"]);
        assert!(!ending.any_saved());
        drop(held);
        let_go(&store).await;
        assert_eq!(ending.unsaved().count(), 0);
        assert!(ending.any_saved());
        assert_eq!(saved(&store).await, (vec!["Last words".into()], 1));

        // The box stopped before it let those lines go: replayed, they change nothing.
        let again = ResumeChild::start_for_replay(store.clone(), None, "ses_child", turn, true, false).await.unwrap();
        again.event(words("Last words")).await.unwrap();
        ending.end(again, Some("lines"), Outcome::Succeeded).await.unwrap();
        assert_eq!(ending.unsaved().count(), 0);
        assert_eq!(saved(&store).await, (vec!["Last words".into()], 1));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_child_keeps_every_line_and_ends_once_while_its_database_is_held_two_seconds() {
        let temp = tempfile::tempdir().unwrap();
        let (store, feed, child) = child_at_work(temp.path()).await;
        let mut events = feed.subscribe();
        let held = hold_database(temp.path());
        let since = std::time::Instant::now();

        // Twelve steps, so their order is seen to be the conversation's, not their names'.
        let mut said = Vec::new();
        for step in 0..12 {
            if step == 1 {
                // It leaves a command running: the end closes it, where it is.
                child
                    .event(TurnEvent::Tool {
                        id: "call".into(),
                        name: "shell".into(),
                        state: crate::session::ToolState::Running {
                            input: json!({"command":"true"}),
                        },
                        metadata: Default::default(),
                    })
                    .await
                    .unwrap();
            }
            let mut text = String::new();
            for line in 0..5 {
                let line = format!("step {step} line {line}\n");
                child.event(words(&line)).await.unwrap();
                text.push_str(&line);
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
            said.push(text);
            if step < 11 {
                child
                    .event(TurnEvent::StepStarted { model: None })
                    .await
                    .unwrap();
            }
        }
        // Its agent isn't kept waiting for the end to be saved (a Stop would wait behind it).
        tokio::time::timeout(
            std::time::Duration::from_secs(4),
            child.finish(Outcome::Succeeded),
        )
        .await
        .expect("the agent was kept waiting")
        .unwrap();
        // Let go of two seconds on at the soonest, with all of it said and the end waiting.
        tokio::time::sleep(std::time::Duration::from_secs(2).saturating_sub(since.elapsed())).await;
        assert!(store.background().has_child("ses_child"), "ended before it was saved");
        drop(held);
        let_go(&store).await;

        assert_eq!(saved(&store).await, (said, 1));
        assert_eq!(
            ends(&mut events),
            ["session.execution.succeeded", "session.idle"]
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_child_stopped_while_its_database_is_held_keeps_its_words_and_ends_stopped_once() {
        let temp = tempfile::tempdir().unwrap();
        let (store, feed, child) = child_at_work(temp.path()).await;
        let mut events = feed.subscribe();
        let held = hold_database(temp.path());
        child.event(words("Before ")).await.unwrap();
        // Past the half second: its save finds the database held.
        tokio::time::sleep(std::time::Duration::from_millis(1700)).await;
        child.event(words("the stop")).await.unwrap();
        assert!(store.background().stop_child("ses_child"));
        tokio::time::sleep(std::time::Duration::from_millis(1200)).await;
        assert!(store.background().has_child("ses_child"), "gone before its words were saved");
        drop(held);

        let_go(&store).await;
        // (A late word of the native agent's changes nothing.)
        child.event(words(" and more")).await.unwrap();
        assert_eq!(saved(&store).await, (vec!["Before the stop".into()], 1));
        let header = store.read("ses_child").await.unwrap().unwrap();
        assert_eq!(header.outcome(), Some("interrupted"));
        assert_eq!(
            ends(&mut events),
            ["session.execution.interrupted", "session.idle"]
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_update_never_waits_for_a_child_whose_database_is_held() {
        let temp = tempfile::tempdir().unwrap();
        let (store, _feed, child) = child_at_work(temp.path()).await;
        let held = hold_database(temp.path());
        child.event(words("Held")).await.unwrap();
        let since = std::time::Instant::now();
        child.detach().await.unwrap_err();
        // (The box gives every agent two seconds together.)
        assert!(since.elapsed() < std::time::Duration::from_secs(2), "{:?}", since.elapsed());
        let_go(&store).await;
        drop(held);
        // Its turn is left open for the next one: no end was written for it.
        assert_eq!(saved(&store).await.1, 0);
        assert_eq!(store.read("ses_child").await.unwrap().unwrap().outcome(), None);
    }

    #[tokio::test]
    async fn a_database_never_let_go_of_ends_the_child_failed_once() {
        let temp = tempfile::tempdir().unwrap();
        let (store, feed, child) = child_at_work(temp.path()).await;
        let mut events = feed.subscribe();
        let _held = hold_database(temp.path());
        child.event(words("Held")).await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(1700)).await;
        child
            .event(words(" words"))
            .await
            .expect("one save that had to wait ended the child");
        tokio::time::pause();
        tokio::time::advance(std::time::Duration::from_secs(60)).await;
        tokio::time::resume();
        let _ = child.finish(Outcome::Succeeded).await;
        let_go(&store).await;
        let error = child.saved_or_failed().unwrap_err();
        assert!(error.to_string().contains("database is locked"), "{error}");
        assert_eq!(
            ends(&mut events),
            ["session.execution.failed", "session.idle"]
        );
    }
}
