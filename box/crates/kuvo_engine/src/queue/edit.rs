//! A waiting message edited in its place (`queue.edit`): its id, its place and how it goes stay;
//! only its words and files change, and only from the revision it was opened at. Where it waits
//! decides it between deliveries (the agents' line, or this box while its queue is paused), so it
//! goes once: as edited, or as it was when the agent took it first.

use std::time::Duration;

use http::StatusCode;
use kuvo_protocol::routes::{
    get_kuvo_sessions_id_queue_item_edit as open, post_kuvo_sessions_id_queue_item_edit as save,
    post_kuvo_sessions_id_queue_item_edit_cancel as cancel,
    post_kuvo_sessions_id_queue_item_edit_renew as renew_route,
};
use kuvo_server::{Access, Refusal, Registry, RouteCall, RouteReply};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{
    Place, Target, attached, command_target, file_names, inbox, queue_failed, queue_item,
    save_failed, transcript_has,
};
use crate::{AgentEdit, AgentLineEdit, Engine, send, sessions};

/// The next lease deadline, always later than the one it replaces so an old timer never ends
/// a renewed edit.
fn next_edit_lease(previous: u64) -> u64 {
    let wanted = kuvo_store::now_ms_u64().saturating_add(kuvo_store::EDIT_HOLD_LEASE_MS);
    if wanted <= previous { previous.saturating_add(1) } else { wanted }
}

/// Why an edit wasn't made.
pub(crate) enum NotEdited {
    /// It went to the agent already.
    Delivered,
    /// It isn't waiting any more (taken back elsewhere).
    Gone,
    /// It's being handed to the agent: asked again, it's settled.
    Busy,
    /// It was edited meanwhile: its revision now.
    Stale(u32),
    /// Not yours: another agent's letter, a wake-up, a note.
    NotYours,
}

/// What's said of a change that found its message changed meanwhile, with what to do.
pub(crate) const STALE_NOTE: &str = "It was changed elsewhere meanwhile. Save again to put yours in its place.";

impl NotEdited {
    /// Refusing a save: what a client says beside the change it still holds (`note`), with what to
    /// do with it. (Opening one holds no change yet: only `message`.)
    fn unsaved(self) -> Refusal {
        let note = match self {
            NotEdited::Delivered => "It already went to the agent · Send your change as a new message",
            NotEdited::Gone => "It isn’t waiting any more · Send your change as a new message",
            NotEdited::Stale(_) => STALE_NOTE,
            NotEdited::Busy | NotEdited::NotYours => return self.into(),
        };
        let (status, mut body) = self.said();
        body["note"] = json!(note);
        Refusal::json(status, body)
    }

    fn said(self) -> (StatusCode, Value) {
        match self {
            NotEdited::Delivered => (StatusCode::NOT_FOUND, json!({ "message": "It already went to the agent.", "delivered": true })),
            NotEdited::Gone => (StatusCode::NOT_FOUND, json!({ "message": "It isn’t waiting any more." })),
            NotEdited::Busy => (StatusCode::CONFLICT, json!({ "message": "It's being handed to the agent. Try again in a moment.", "busy": true })),
            NotEdited::Stale(revision) => (StatusCode::CONFLICT, json!({ "message": "It was changed meanwhile.", "revision": revision })),
            NotEdited::NotYours => (StatusCode::CONFLICT, json!({ "message": "Only your own messages can be edited." })),
        }
    }
}

impl From<NotEdited> for Refusal {
    fn from(why: NotEdited) -> Self {
        let (status, body) = why.said();
        Refusal::json(status, body)
    }
}

/// What Edit opens: the words as you wrote them, every file it went with, and its revision.
async fn editing(
    engine: &Engine,
    id: &str,
    text: &str,
    words: &str,
    files: &[Value],
    metadata: Option<&Value>,
    revision: u32,
) -> Value {
    let attached = attached(engine, id, text, words, files, metadata).await;
    json!({ "id": id, "words": words, "draft": words, "files": files, "attached": attached, "revision": revision })
}

/// One the line no longer has: delivered if its conversation has it, else taken back.
async fn missing(engine: &Engine, target: Target<'_>, session: &str, id: &str) -> NotEdited {
    match transcript_has(engine, target, session, id).await {
        Ok(true) => NotEdited::Delivered,
        _ => NotEdited::Gone,
    }
}

/// Let a waiting message's open edit go (Esc, or its lease ran out): clear its hold, then let it
/// go on in its place if its turn has ended and the queue isn't paused. `only_lease`: only if
/// that lease is still the one saved.
async fn release_waiting_edit(
    engine: &Engine,
    session: &str,
    id: &str,
    only_lease: Option<u64>,
) -> std::io::Result<bool> {
    let _turn = engine.turn(session).await;
    let Ok(_admitted) = crate::session_move::admit(engine, session, None).await else {
        return Ok(false);
    };
    let mut released = false;
    let queue = engine
        .queues
        .put(session, |queue| {
            if let Some(row) = queue.waiting.iter_mut().find(|row| row.id == id)
                && only_lease.is_none_or(|until| row.edit_hold && row.edit_lease == until)
            {
                row.edit_hold = false;
                row.edit_lease = 0;
                released = true;
            }
        })
        .await?;
    if !released {
        return Ok(false);
    }
    if let Some(place) = Place::passive(engine, session).await {
        let entries = inbox(engine, place.target(), session)
            .await
            .map_err(std::io::Error::other)?;
        super::drain(engine, place.target(), session, &queue, &entries).await?;
    }
    Ok(true)
}

/// Release a waiting edit once its lease runs out, unless the editor renewed it meanwhile.
fn arm_waiting_edit_lease(engine: &Engine, session: &str, id: &str, until: u64) {
    let (engine, session, id) = (engine.clone(), session.to_owned(), id.to_owned());
    let delay = Duration::from_millis(until.saturating_sub(kuvo_store::now_ms_u64()).max(1));
    let deadline = tokio::time::Instant::now() + delay;
    tokio::spawn(async move {
        tokio::time::sleep_until(deadline).await;
        if let Err(error) = release_waiting_edit(&engine, &session, &id, Some(until)).await {
            eprintln!("Kuvo could not release the edited message in {session}: {error}");
        }
    });
}

async fn open_reply(engine: &Engine, call: RouteCall<()>) -> Result<Value, Refusal> {
    let session = sessions::id(&call)?;
    let id = queue_item(&call)?;
    let current = engine.queues.get(&session).await.map_err(save_failed)?;
    if let Some(waiting) = current.waiting.iter().find(|row| row.id == id) {
        if waiting.from.is_some() {
            return Err(NotEdited::NotYours.into());
        }
        let prompt = engine.queues.waiting_prompt(waiting).await.map_err(save_failed)?.ok_or(NotEdited::Gone)?;
        let metadata = prompt.metadata.as_ref();
        // Open for editing: held here until saved, cancelled or its lease lapses.
        let updated = engine
            .queues
            .put(&session, |queue| {
                if let Some(row) = queue.waiting.iter_mut().find(|row| row.id == id) {
                    let until = next_edit_lease(row.edit_lease);
                    row.edit_hold = true;
                    row.edit_lease = until;
                }
            })
            .await
            .map_err(save_failed)?;
        if let Some(row) = updated.waiting.iter().find(|row| row.id == id && row.edit_hold) {
            arm_waiting_edit_lease(engine, &session, &id, row.edit_lease);
        }
        return Ok(editing(engine, &id, &prompt.text, &waiting.text, &prompt.files, metadata, waiting.revision).await);
    }
    let lease = command_target(engine, &session).await?;
    let items = inbox(engine, lease.target(), &session).await.map_err(queue_failed)?;
    let Some(item) = items.iter().find(|row| row.id == id && row.is_message()) else {
        return Err(missing(engine, lease.target(), &session, &id).await.into());
    };
    let (words, from) = item.shown();
    if from.is_some() {
        return Err(NotEdited::NotYours.into());
    }
    let _ = lease.target().edit_hold(&session, &id, true).await.map_err(queue_failed)?;
    Ok(editing(engine, &id, item.text().unwrap_or_default(), &words, item.files(), item.metadata(), item.revision).await)
}

#[derive(Deserialize)]
struct Save {
    words: String,
    revision: u32,
    #[serde(default)]
    files: Vec<Value>,
}

async fn save_reply(engine: &Engine, list: &crate::LocalSessions, call: RouteCall<()>) -> Result<Value, Refusal> {
    let session = sessions::id(&call)?;
    let id = queue_item(&call)?;
    let given: Save = serde_json::from_slice(&call.request.body).map_err(|_| {
        Refusal::new(StatusCode::BAD_REQUEST, "Give the message's words and the revision it was opened at.")
    })?;
    if given.words.trim().is_empty() && given.files.is_empty() {
        return Err(Refusal::new(StatusCode::BAD_REQUEST, "Write something, or remove the message."));
    }
    // (Made as a send makes it, before the turn: keeping its files can take a moment.)
    let person = crate::typed::from_persons_app(&call.request.caller);
    let made = send::recompose(engine, list, &session, &id, &given.words, given.files, person).await?;
    // Being handed to the agent now: decided once that send is answered, not "busy, try again".
    super::handoff::answered(engine, &session, &id, super::handoff::HANDOFF_WAIT).await?;
    // Still out once the wait ran out: busy now, not once that send lets the turn go.
    let prior = engine.queues.get(&session).await.map_err(save_failed)?;
    if prior.waiting.iter().any(|row| row.id == id) && prior.handoffs.check(&id).is_err() {
        return Err(NotEdited::Busy.into());
    }
    let _turn = engine.turn(&session).await;
    let _admitted = crate::session_move::admit(engine, &session, None).await?;
    let current = engine.queues.get(&session).await.map_err(save_failed)?;
    let revision = if let Some(waiting) = current.waiting.iter().find(|row| row.id == id) {
        // Waiting here (its queue paused): this box sends it, under the same turn.
        if waiting.from.is_some() {
            return Err(NotEdited::NotYours.into());
        }
        if current.handoffs.check(&id).is_err() {
            return Err(NotEdited::Busy.into());
        }
        if waiting.revision != given.revision {
            // A previous revision commit may have succeeded before its compatibility
            // copy or reply. Repair the derived copy before reporting the new revision.
            if waiting.payload_revision.is_some() {
                engine.queues.seal_waiting(&session, &id).await.map_err(save_failed)?;
            }
            return Err(NotEdited::Stale(waiting.revision).unsaved());
        }
        let mut prompt = engine.queues.waiting_prompt(waiting).await.map_err(save_failed)?.ok_or_else(|| NotEdited::Gone.unsaved())?;
        prompt.text = made.text;
        prompt.files = made.files;
        prompt.metadata = made.metadata;
        let revision = waiting.revision.checked_add(1).ok_or_else(|| save_failed(std::io::Error::other("Message revision exhausted")))?;
        let names = file_names(&prompt.files);
        engine.queues.save_payload(&prompt, Some(revision)).await.map_err(save_failed)?;
        #[cfg(debug_assertions)]
        kuvo_store::test_stop::at("edit-payload");
        engine
            .queues
            .put(&session, |queue| {
                if let Some(row) = queue.waiting.iter_mut().find(|row| row.id == id) {
                    row.text = made.words;
                    row.files = names;
                    row.revision = revision;
                    row.payload_revision = Some(revision);
                    row.edit_hold = false;
                    row.edit_lease = 0;
                }
            })
            .await
            .map_err(save_failed)?;
        #[cfg(debug_assertions)]
        kuvo_store::test_stop::at("edit-saved");
        // Old residents still read the unversioned file. Only replace that projection
        // after the canonical revision points at the already durable payload.
        engine.queues.project_waiting(&prompt).await.map_err(save_failed)?;
        // Saved: let it go on in its place if the turn has ended and the queue isn't paused.
        let queue = engine.queues.get(&session).await.map_err(save_failed)?;
        if let Some(place) = Place::passive(engine, &session).await {
            let entries = inbox(engine, place.target(), &session).await.map_err(queue_failed)?;
            super::drain(engine, place.target(), &session, &queue, &entries)
                .await
                .map_err(save_failed)?;
        }
        revision
    } else {
        let lease = command_target(engine, &session).await?;
        let edit = AgentLineEdit {
            revision: given.revision,
            text: made.text,
            files: made.files,
            metadata: made.metadata.and_then(|metadata| metadata.as_object().cloned()),
        };
        let edited = lease.target().edit(&session, &id, edit).await.map_err(queue_failed)?;
        #[cfg(debug_assertions)]
        kuvo_store::test_stop::at("edit-in-line");
        match edited {
            AgentEdit::Changed(revision) => revision,
            AgentEdit::Busy => return Err(NotEdited::Busy.into()),
            AgentEdit::Stale(revision) => return Err(NotEdited::Stale(revision).unsaved()),
            AgentEdit::Missing => return Err(missing(engine, lease.target(), &session, &id).await.unsaved()),
        }
    };
    let mut shown = engine.queues.get(&session).await.map_err(save_failed)?.shown(&engine.home);
    shown["edited"] = json!({ "id": id, "revision": revision });
    Ok(shown)
}

/// Esc: let an open edit go. The original waits as it was, queued in its place; if its turn has
/// ended, it goes on now.
async fn cancel_reply(engine: &Engine, call: RouteCall<()>) -> Result<Value, Refusal> {
    let session = sessions::id(&call)?;
    let id = queue_item(&call)?;
    let current = engine.queues.get(&session).await.map_err(save_failed)?;
    if current.waiting.iter().any(|row| row.id == id) {
        let _ = release_waiting_edit(engine, &session, &id, None)
            .await
            .map_err(save_failed)?;
    } else {
        let _turn = engine.turn(&session).await;
        let _admitted = crate::session_move::admit(engine, &session, None).await?;
        let lease = command_target(engine, &session).await?;
        let _ = lease.target().edit_hold(&session, &id, false).await.map_err(queue_failed)?;
    }
    let shown = engine.queues.get(&session).await.map_err(save_failed)?.shown(&engine.home);
    let mut answer = json!({ "paused": shown["paused"], "held": shown["held"] });
    if let Some(line) = shown.get("line") {
        answer["line"] = line.clone();
    }
    Ok(answer)
}

/// The open editor is still there: renew the lease of its held message. `held`: false once the
/// message isn't held any more (its lease ran out, or it was saved or taken back).
async fn renew_reply(engine: &Engine, call: RouteCall<()>) -> Result<Value, Refusal> {
    let session = sessions::id(&call)?;
    let id = queue_item(&call)?;
    let _turn = engine.turn(&session).await;
    let _admitted = crate::session_move::admit(engine, &session, None).await?;
    let current = engine.queues.get(&session).await.map_err(save_failed)?;
    if current.waiting.iter().any(|row| row.id == id) {
        let now = kuvo_store::now_ms_u64();
        let updated = engine
            .queues
            .put(&session, |queue| {
                if let Some(row) = queue
                    .waiting
                    .iter_mut()
                    .find(|row| row.id == id && row.edit_hold && row.edit_lease > now)
                {
                    row.edit_lease = next_edit_lease(row.edit_lease);
                }
            })
            .await
            .map_err(save_failed)?;
        let Some(row) = updated
            .waiting
            .iter()
            .find(|row| row.id == id && row.edit_hold && row.edit_lease > now)
        else {
            return Ok(json!({ "held": false }));
        };
        arm_waiting_edit_lease(engine, &session, &id, row.edit_lease);
        return Ok(json!({ "held": true }));
    }
    let lease = command_target(engine, &session).await?;
    let held = lease.target().renew_edit(&session, &id).await.map_err(queue_failed)?;
    Ok(json!({ "held": held }))
}

pub(crate) fn register(engine: &Engine, list: crate::LocalSessions, routes: &mut Registry) {
    let local = engine.clone();
    routes.register::<open::Spec, _, _>(Access::Any, move |call| {
        let engine = local.clone();
        async move { Ok(RouteReply::json::<200>(sessions::typed(open_reply(&engine, call).await?)?)) }
    });
    let local = engine.clone();
    routes.register::<save::Spec, _, _>(Access::Any, move |call| {
        let (engine, list) = (local.clone(), list.clone());
        async move { Ok(RouteReply::json::<200>(sessions::typed(save_reply(&engine, &list, call).await?)?)) }
    });
    let local = engine.clone();
    routes.register::<cancel::Spec, _, _>(Access::Any, move |call| {
        let engine = local.clone();
        async move { Ok(RouteReply::json::<200>(sessions::typed(cancel_reply(&engine, call).await?)?)) }
    });
    let local = engine.clone();
    routes.register::<renew_route::Spec, _, _>(Access::Any, move |call| {
        let engine = local.clone();
        async move { Ok(RouteReply::json::<200>(sessions::typed(renew_reply(&engine, call).await?)?)) }
    });
}
