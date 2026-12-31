//! Each conversation's queue, in the messages' database: what holds for the whole of it, and each
//! message it keeps with what that goes with. A change is one transaction with all of that, and
//! with the agent's line where a message joins it.

use std::{collections::{BTreeMap, BTreeSet}, io, path::Path, sync::{Arc, Mutex, MutexGuard, PoisonError}};

use kuvo_store::{
    message_origin,
    messages::{Messages, line::{self as rows, Message, Of, State}},
    sqlite::Error,
};
use rusqlite::Connection;
use tokio::sync::{OwnedRwLockWriteGuard, RwLock, broadcast, watch};

use super::{CarriedWaiting, Delivery, Inbox, Prompt, Queue, Waiting, file_names, is_news, limit, owner, passed_on_by, views};
use crate::disk;

/// A limit a queue is held at: when it resets, where that's known, and when it stopped the turn.
pub(crate) struct ActiveLimit {
    pub resets_at: Option<u64>,
    pub stopped_at: Option<u64>,
}

#[derive(Clone)]
pub(crate) struct QueueStore {
    messages: Arc<Messages>,
    choosing: Arc<Mutex<BTreeSet<String>>>,
    pub(crate) awaits_model: Arc<Mutex<std::collections::HashMap<String, Option<String>>>>,
    /// Each change goes through it, any number at once; alone in it is what no queue may change
    /// under (`archive_guard`, `leave`).
    gate: Arc<RwLock<()>>,
    /// Those being deleted (`Leaving`): nothing more goes into their queues.
    leaving: Arc<Mutex<BTreeSet<String>>>,
    /// Only fresh sign-in readings. A true value also permits an explicit retry.
    checked: Arc<Mutex<BTreeMap<String, bool>>>,
    pub(super) changes: watch::Sender<u64>,
    /// The list need not read the queue on unrelated message edits.
    limit_changes: watch::Sender<u64>,
    /// Conversations whose turn failed at a limit that their queue kept no stop for.
    pub(super) limits_unkept: broadcast::Sender<String>,
    pub(super) handing: Arc<super::handoff::Sends>,
    pub(super) cap_checks: limit::CapChecks,
    pub(super) views: views::Views,
}

pub(super) type Index = BTreeMap<String, Queue>;

/// Conversations being deleted together (`QueueStore::leave`). Once it's decided that they go,
/// what's sent to one is refused until this is dropped, never kept only to be thrown away.
pub(crate) struct Leaving {
    sessions: Arc<BTreeSet<String>>,
    all: Arc<Mutex<BTreeSet<String>>>,
}

impl Drop for Leaving {
    fn drop(&mut self) {
        locked(&self.all).retain(|id| !self.sessions.contains(id));
    }
}

fn locked<T>(all: &Mutex<T>) -> MutexGuard<'_, T> {
    all.lock().unwrap_or_else(PoisonError::into_inner)
}

fn unreadable(error: serde_json::Error) -> Error {
    io::Error::new(io::ErrorKind::InvalidData, error).into()
}

fn load(db: &Connection, session: &str) -> Result<Queue, Error> {
    let mut queue = rows::whole(db, Of::Queue, session)?.map(|json| read(&json)).transpose()?.unwrap_or_default();
    for message in rows::messages(db, Of::Queue, session)? {
        let CarriedWaiting { shown, message } = serde_json::from_str(&message.input).map_err(unreadable)?;
        queue.waiting.push(Waiting { prompt: Arc::new(message), ..shown });
    }
    Ok(queue)
}

fn read(json: &str) -> Result<Queue, Error> {
    let mut fields = serde_json::from_str(json).map_err(unreadable)?;
    owner::settle(&mut fields);
    serde_json::from_value(fields.into()).map_err(unreadable)
}

fn save(db: &Connection, session: &str, queue: &Queue) -> Result<(), Error> {
    let messages = queue.waiting.iter().map(|row| {
        let input = serde_json::to_string(&serde_json::json!({ "shown": row, "message": row.prompt })).map_err(unreadable)?;
        Ok(Message { id: row.id.clone(), state: State::Kept, input })
    }).collect::<Result<Vec<_>, Error>>()?;
    rows::set_messages(db, Of::Queue, session, &messages, &queue.sent)?;
    let whole = queue.has_state().then(|| serde_json::to_string(queue)).transpose().map_err(unreadable)?;
    rows::set_whole(db, Of::Queue, session, whole.as_deref())
}

impl QueueStore {
    pub(crate) fn open(home: &Path) -> Self {
        Self {
            messages: Messages::of(home),
            choosing: Arc::default(),
            awaits_model: Arc::default(),
            gate: Arc::default(),
            leaving: Arc::default(),
            checked: Arc::default(),
            changes: watch::channel(0).0,
            limit_changes: watch::channel(0).0,
            limits_unkept: broadcast::channel(256).0,
            handing: Default::default(),
            cap_checks: Default::default(),
            views: views::Views::new(),
        }
    }

    pub(super) fn begin_choice(&self, session: &str) -> bool {
        locked(&self.choosing).insert(session.to_owned())
    }

    pub(crate) fn choosing(&self, session: &str) -> bool {
        locked(&self.choosing).contains(session)
    }

    pub(super) fn end_choice(&self, session: &str) {
        locked(&self.choosing).remove(session);
        self.notify();
        self.limit_changes.send_modify(|revision| *revision = revision.wrapping_add(1));
    }

    pub(super) fn checked(&self, session: &str, can_retry: Option<bool>) {
        let mut known = locked(&self.checked);
        let changed = match can_retry {
            Some(retry) => known.insert(session.to_owned(), retry) != Some(retry),
            None => known.remove(session).is_some(),
        };
        if changed {
            self.notify();
            self.limit_changes.send_modify(|revision| *revision = revision.wrapping_add(1));
        }
    }

    pub(super) fn sign_in_waiting(&self, session: &str) -> bool {
        locked(&self.checked).contains_key(session)
    }

    fn read_queue(&self, db: &Connection, session: &str) -> Result<Queue, Error> {
        let mut queue = load(db, session)?;
        let checked = locked(&self.checked).get(session).copied();
        queue.unread_sign_in = queue.held_for_sign_in() && (queue.plan().is_some() || checked.is_none());
        queue.can_retry_sign_in = checked == Some(true) && queue.sign_in().is_some() && !self.choosing(session);
        Ok(queue)
    }

    pub(super) async fn index(&self) -> io::Result<Index> {
        let store = self.clone();
        self.messages.read(move |db| {
            rows::wholes(db, Of::Queue)?.into_iter().map(|(session, _)| {
                let queue = store.read_queue(db, &session)?;
                Ok((session, queue))
            }).collect()
        }).await
    }

    pub(crate) async fn get(&self, session: &str) -> io::Result<Queue> {
        let session = session.to_owned();
        let store = self.clone();
        self.messages.read(move |db| store.read_queue(db, &session)).await
    }

    /// Check the last committed queues together, without joining the writer.
    /// Only for a move's preliminary check, never for the copy itself.
    pub(crate) fn check_saved_waits(
        home: &Path, sessions: &[String], accepts: bool,
    ) -> Result<(), (Option<String>, crate::MoveEngineError)> {
        use crate::MoveEngineError::UnreadableQueue;
        kuvo_store::messages::read_in(home, |db| {
            Ok(sessions.iter().try_for_each(|session| {
                load(db, session)
                    .map_err(|error| UnreadableQueue(error.into()))
                    .and_then(|queue| queue.check_move(accepts))
                    .map_err(|error| (Some(session.clone()), error))
            }))
        })
        .map_err(|error| (None, UnreadableQueue(error.into())))?
        .unwrap_or(Ok(()))
    }

    /// Take the ranks from a single committed view of both queues. An
    /// admitted write can be holding the writer while it waits for the
    /// fence. The copy reads through the writer once admission has closed.
    pub(crate) fn saved_order(
        home: &Path, sessions: &[String], lines: BTreeSet<String>,
        listed: fn(&str, &str) -> serde_json::Result<serde_json::Value>,
    ) -> io::Result<BTreeMap<String, Vec<String>>> {
        // Reserve even an empty line. An admitted writer might still
        // commit behind this snapshot, or a timer might fire during copy.
        let mut waiting: BTreeMap<_, _> = lines.into_iter().map(|id| (id, Vec::new())).collect();
        kuvo_store::messages::read_in(home, |db| {
            for session in sessions {
                let queue = load(db, session)?;
                if !queue.in_turn() && !waiting.contains_key(session) { continue; }
                let entries = rows::messages(db, Of::Line, session)?.into_iter()
                    .filter(|row| row.state == State::Waiting)
                    .map(|row| listed(session, &row.input).and_then(serde_json::from_value))
                    .collect::<Result<Vec<Inbox>, _>>().map_err(unreadable)?;
                let order = queue.order(&entries);
                if !order.is_empty() {
                    waiting.insert(session.clone(), order.into_iter().map(str::to_owned).collect());
                }
            }
            Ok(())
        })?;
        Ok(waiting)
    }

    /// A late send's Stop check can be next in line, ahead of the inbox
    /// notification for this newer steer. Only release the stop we saw.
    pub(crate) async fn steered(&self, session: &str, before: &Queue, prompt: &Prompt, at: u64) -> io::Result<()> {
        if prompt.delivery == Delivery::Steer
            && message_origin::persons_mark(prompt.metadata.as_ref()) == Some(true)
            && let Some(stop) = &before.stopped_by && !stop.over
        {
            let (id, stop) = (prompt.id.clone(), stop.clone());
            self.put(session, move |queue| {
                if queue.stopped_by.as_ref() == Some(&stop) {
                    queue.reopen(&id, at);
                }
            }).await?;
        }
        Ok(())
    }

    pub(crate) async fn release_send_now(&self, session: &str, id: &str) -> io::Result<()> {
        let id = id.to_owned();
        self.put(session, move |queue| {
            if !queue.stopped_send(&id) { queue.resume(); }
        }).await.map(drop)
    }

    pub(crate) async fn active_limits(&self) -> io::Result<BTreeMap<String, ActiveLimit>> {
        let now = disk::now();
        Ok(self.index().await?.into_iter().filter_map(|(id, queue)| {
            let paused = queue.is_paused();
            queue.hold.limit().filter(|stop| paused && !stop.due(now)).map(|stop| {
                let resets_at = if stop.cap.is_some() { None } else { stop.resets_at };
                (id, ActiveLimit { resets_at, stopped_at: stop.stopped_at })
            })
        }).collect())
    }

    /// Every queue held at a usage limit, with why (`Queue::limit_line`).
    pub(crate) async fn limit_lines(&self, home: &Path) -> io::Result<BTreeMap<String, String>> {
        Ok(self.index().await?.into_iter().filter_map(|(id, queue)| Some((id, queue.limit_line(home)?))).collect())
    }

    /// No queue changes through an automatic archive, including the early arrival reservations made
    /// by Stop before it takes the session turn.
    pub(crate) async fn archive_guard(&self, session: &str) -> io::Result<Option<OwnedRwLockWriteGuard<()>>> {
        let alone = self.gate.clone().write_owned().await;
        Ok((!self.get(session).await?.pending_archive()).then_some(alone))
    }

    /// For deleting `sessions` together: none while anything waits in one's queue. No queue
    /// changes from here until the answer is told whether they go (or is dropped): a message that
    /// comes meanwhile waits, and is then kept, or refused if its conversation goes. The others
    /// are let in there, before what each kept is cleared, which is a change again.
    pub(crate) async fn leave(&self, sessions: BTreeSet<String>) -> io::Result<Option<(Leaving, crate::AgentDecided)>> {
        self.leave_if(sessions, |_, queue| !queue.pending_archive()).await
    }

    pub(crate) async fn leave_if(&self, sessions: BTreeSet<String>, accepts: impl Fn(&str, &Queue) -> bool)
        -> io::Result<Option<(Leaving, crate::AgentDecided)>> {
        let alone = self.gate.clone().write_owned().await;
        let index = self.index().await?;
        let empty = Queue::default();
        if sessions.iter().any(|id| !accepts(id, index.get(id).unwrap_or(&empty))) {
            return Ok(None);
        }
        let sessions = Arc::new(sessions);
        let all = Arc::clone(&self.leaving);
        let leaving = Leaving { sessions: Arc::clone(&sessions), all: Arc::clone(&all) };
        let sessions = Arc::downgrade(&sessions);
        let decided: crate::AgentDecided = Box::new(move |go| {
            // (Not once the delete was given up on: they'd be refused for good.)
            if go && let Some(sessions) = sessions.upgrade() {
                locked(&all).extend(sessions.iter().cloned());
            }
            drop(alone);
        });
        Ok(Some((leaving, decided)))
    }

    pub(crate) async fn display_deadline(&self, home: &Path, session: &str) -> Option<u64> {
        self.get(session).await.ok()?.display_deadline(home)
    }

    pub(crate) async fn discard(&self, session: &str) -> io::Result<()> {
        self.change(session, true, |queue, _| Ok(*queue = Queue::default())).await.map(drop)
    }

    pub(super) async fn put(&self, session: &str, edit: impl FnOnce(&mut Queue) + Send + 'static) -> io::Result<Queue> {
        self.change(session, false, |queue, _| Ok(edit(queue))).await.map(|(queue, ())| queue)
    }

    /// Changes a conversation's queue, and answers with it as it's saved. `edit` is part of the
    /// transaction. `leaves`: also of one that's being deleted.
    pub(super) async fn change<T: Send + 'static>(
        &self,
        session: &str,
        leaves: bool,
        edit: impl FnOnce(&mut Queue, &Connection) -> Result<T, Error> + Send + 'static,
    ) -> io::Result<(Queue, T)> {
        let among = self.gate.clone().read_owned().await;
        if !leaves && locked(&self.leaving).contains(session) {
            return Err(io::Error::new(io::ErrorKind::NotFound, "That conversation is being deleted."));
        }
        let (store, session) = (self.clone(), session.to_owned());
        // (Those who follow it are told even where who asked is gone.)
        let saved = tokio::spawn(async move {
            let _among = among;
            let reader = store.clone();
            let id = session.clone();
            let (before, queue, value) = store.messages.change(move |db| {
                let before = reader.read_queue(db, &session)?;
                let mut queue = before.clone();
                let value = edit(&mut queue, db)?;
                queue.expire(disk::now());
                if queue != before {
                    save(db, &session, &queue)?;
                }
                Ok((before, queue, value))
            }).await?;
            if queue != before {
                #[cfg(debug_assertions)]
                kuvo_store::test_stop::at("queue-saved");
                if before.held_for_sign_in() && !queue.held_for_sign_in() {
                    locked(&store.checked).remove(&id);
                }
                store.notify();
                if before.hold != queue.hold || (queue.ordered || queue.held_for_sign_in()) && before.waiting != queue.waiting {
                    store.limit_changes.send_modify(|revision| *revision = revision.wrapping_add(1));
                }
            }
            Ok((queue, value))
        });
        saved.await.map_err(io::Error::other)?
    }

    pub(crate) fn notify(&self) {
        self.changes
            .send_modify(|revision| *revision = revision.wrapping_add(1));
    }

    pub(crate) fn changes(&self) -> watch::Receiver<u64> { self.changes.subscribe() }

    pub(crate) fn limit_changes(&self) -> watch::Receiver<u64> {
        self.limit_changes.subscribe()
    }

    pub(crate) fn limits_unkept(&self) -> broadcast::Receiver<String> {
        self.limits_unkept.subscribe()
    }

    /// Whether no queue may change just now.
    #[cfg(test)]
    pub(super) fn shut(&self) -> bool { self.gate.try_read().is_err() }

    #[cfg(test)]
    pub(super) fn none_leave(&self) -> bool { locked(&self.leaving).is_empty() }

    /// Whether the message waits here now, put in the queue if it's to. `before`: in the place of
    /// one of its agent's line or the queue, `force`: whatever holds it.
    pub(crate) async fn keep(
        &self,
        session: &str,
        prompt: &Prompt,
        words: Option<&str>,
        from: Option<String>,
        before: Option<(String, Vec<Inbox>)>,
        force: bool,
    ) -> io::Result<bool> {
        let (id, mut prompt) = (session.to_owned(), prompt.clone());
        let words = words.unwrap_or(&prompt.text).to_owned();
        let choosing = self.choosing(session);
        let awaits_model = self.awaits_model.clone();
        let (_, kept) = self.change(session, false, move |queue, db| {
            // (Once in its agent's line, that keeps it.)
            if queue.contains(&prompt.id) || rows::in_line(db, &id, &prompt.id)? {
                return Ok(true);
            }
            if locked(&awaits_model).contains_key(&id) {
                queue.hold_first();
            }
            let arriving = queue.arriving(&prompt.id);
            // At a limit, what's sent waits behind the rest, the person's too, unless sent now: a
            // try would only end at the limit again.
            let limited = queue.holds_sends(disk::now()) && !prompt.send_now;
            let releasing = queue.hold.limit().is_some_and(|stop| stop.releasing);
            // One switch answers every waiting conversation, including paused bots.
            // Check the hold in this transaction so an answer cannot steer past it.
            if queue.stopped_by_you() && prompt.metadata.as_ref()
                .and_then(|m| m["kuvo"]["answer"]["ask"].as_str()).is_some_and(|id| id.starts_with("mac_"))
            {
                prompt.delivery = Delivery::Queue;
            }
            queue.ordered |= choosing;
            let force = force || queue.ordered;
            let steers = prompt.delivery == Delivery::Steer && !arriving && !limited;
            // (Behind those still waiting here, though nothing holds them any more: each turn's end
            // lets one go.)
            let behind = !queue.waiting.is_empty() && !queue.is_paused()
                && prompt.delivery == Delivery::Queue && !prompt.send_now;
            if !force && !releasing && !behind && (!queue.is_paused() || steers) {
                return Ok(false);
            }
            if message_origin::persons_mark(prompt.metadata.as_ref()).is_none() {
                prompt.mark_person(false);
            }
            if arriving || queue.hold.account() || queue.ordered {
                prompt.send_now = false;
            }
            // (Held for the limit, it waits its turn over the composer, not for a step under way.)
            if arriving || limited || force {
                prompt.delivery = Delivery::Queue;
            }
            let from = from.or_else(|| passed_on_by(&prompt.text, prompt.metadata.as_ref()));
            queue.take_in(Waiting {
                id: prompt.id.clone(),
                text: words,
                files: file_names(&prompt.files),
                at: disk::now(),
                from,
                news: is_news(prompt.metadata.as_ref()),
                prompt: Arc::new(prompt),
                ..Waiting::default()
            }, arriving, before.as_ref().map(|(anchor, inbox)| (anchor.as_str(), inbox.as_slice())));
            Ok(true)
        }).await?;
        Ok(kept)
    }

    /// The message isn't the queue's any more: the conversation has it (`sent`), or it was taken out.
    pub(crate) async fn clear(&self, session: &str, id: &str, sent: bool) -> io::Result<Queue> {
        let id = id.to_owned();
        self.put(session, move |queue| {
            queue.sent.extend(queue.waiting.iter().filter(|row| sent && row.id == id).map(|row| row.id.clone()));
            queue.waiting.retain(|waiting| waiting.id != id);
            queue.held.retain(|held| *held != id);
            queue.order.retain(|ordered| *ordered != id);
            queue.came_held.retain(|held| *held != id);
            if !sent && queue.waiting.is_empty() && queue.held.is_empty() && queue.order.is_empty()
                && queue.hold.account() && queue.plan().is_none()
                && queue.interrupted_at.is_none() {
                queue.hold.wait = super::Wait::None;
            }
        }).await
    }
}
