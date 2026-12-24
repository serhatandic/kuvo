//! A message is sent once by its id. Where it goes keeps it durably: the conversation's line
//! (or the queue waiting for it), which takes an id once. Its answer is then noted, unflushed,
//! for a send again to get; a claim an earlier version left without one is checked against
//! the queue, inbox and transcript before the prompt is offered again. Once answered, the record
//! no longer has the message itself (`short_receipts`).

use std::{io, path::PathBuf, sync::atomic::Ordering, time::Duration};

use http::StatusCode;
use kuvo_protocol::routes::{
    post_kuvo_sessions_id_queue_add as add, post_kuvo_sessions_id_send as send,
};
use kuvo_server::{
    Access, Caller, LocalOrigin, Refusal, Registry, RouteCall, RouteReply, Transport,
};
use kuvo_store::message_origin;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::{
    Engine, api, disk, parts,
    queue::{self, Delivery, Prompt},
    sessions, short_receipts,
};

const BAD_ID: &str = "This message couldn’t be queued. Send it again as a new message.";

pub(crate) fn valid_id(id: &str) -> bool {
    id.strip_prefix("msg_").is_some_and(|suffix| {
        (1..=80).contains(&suffix.len()) && suffix.bytes().all(|ch| ch.is_ascii_alphanumeric())
    })
}

pub(crate) fn new_id(engine: &Engine) -> Result<String, Refusal> {
    new_id_with(engine, "msg")
}

/// An ID in the engine's ascending format, so it sorts among the engine's own.
pub(crate) fn new_id_with(engine: &Engine, prefix: &str) -> Result<String, Refusal> {
    let now = disk::now() << 12;
    let tick = engine
        .message_clock
        .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |earlier| {
            Some(now.max(earlier + 1))
        })
        .expect("the engine's message clock always advances");
    let mut random = [0u8; 14];
    getrandom::fill(&mut random).map_err(|_| {
        Refusal::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "The computer couldn’t make an ID.",
        )
    })?;
    const ALPHABET: &[u8] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
    let random = random
        .into_iter()
        .map(|byte| char::from(ALPHABET[usize::from(byte) % ALPHABET.len()]))
        .collect::<String>();
    Ok(format!(
        "{prefix}_{:012x}{random}",
        now.max(tick + 1) & 0xffff_ffff_ffff
    ))
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Receipt {
    format_version: u32,
    request: Send,
    /// A persisted answer is returned even if the engine has since parked.
    #[serde(skip_serializing_if = "Option::is_none")]
    answer: Option<Answer>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Send {
    prompt: Prompt,
    words: Option<String>,
    from: Option<String>,
    before: Option<String>,
    immediate: bool,
    #[serde(default)]
    undo: bool,
    form: Form,
}

#[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Form {
    Send,
    Add,
}

#[derive(Clone, Serialize, Deserialize)]
struct Answer {
    value: Value,
    delivered: bool,
}

impl Receipt {
    /// An answered one is only asked for its answer: what the message said and carried goes.
    fn short(mut self) -> Self {
        if self.answer.is_some() {
            let Send { prompt, words, from, before, .. } = &mut self.request;
            prompt.text.clear();
            prompt.files.clear();
            prompt.metadata = None;
            (*words, *from, *before) = (None, None, None);
        }
        self
    }
}

/// An answered record without its message; None where there's nothing to take out.
pub(crate) fn shortened(record: &[u8]) -> Option<Vec<u8>> {
    let receipt = serde_json::from_slice::<Receipt>(record)
        .ok()
        .filter(|receipt| receipt.format_version == 1 && receipt.answer.is_some())?;
    let short = serde_json::to_vec(&receipt.short()).ok()?;
    (short.len() < record.len()).then_some(short)
}

fn receipt_path(engine: &Engine, session: &str, id: &str) -> PathBuf {
    engine
        .home
        .join("run/prompt-receipts")
        .join(format!("{}.json", disk::key(session, id)))
}

fn disk_failure(error: io::Error) -> Refusal {
    if let Some(refusal) = queue::format_refusal(&error) {
        return refusal;
    }
    Refusal::new(
        StatusCode::SERVICE_UNAVAILABLE,
        format!("This computer couldn’t save the message receipt: {error}"),
    )
}

fn waiting_failure(form: Form, error: io::Error) -> Refusal {
    match form {
        Form::Send => disk_failure(error),
        Form::Add => queue::format_refusal(&error).unwrap_or_else(|| {
            eprintln!("Saving a waiting message: {error}");
            Refusal::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "This computer couldn’t save the message. Try sending it again.",
            )
        }),
    }
}

fn engine_busy() -> Refusal {
    Refusal::new(
        StatusCode::SERVICE_UNAVAILABLE,
        "The engine isn't answering. Try again in a moment.",
    )
}

async fn read(engine: &Engine, session: &str, id: &str) -> Result<Option<Receipt>, Refusal> {
    let saved: Option<Receipt> = disk::read(&receipt_path(engine, session, id))
        .await
        .map_err(disk_failure)?;
    if saved
        .as_ref()
        .is_some_and(|saved| saved.format_version != 1)
    {
        return Err(Refusal::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Unsupported prompt receipt format.",
        ));
    }
    Ok(saved)
}

pub(crate) async fn was_sent(engine: &Engine, session: &str, id: &str) -> Result<bool, Refusal> {
    Ok(read(engine, session, id)
        .await?
        .and_then(|receipt| receipt.answer)
        .is_some_and(|answer| answer.delivered))
}

pub(crate) async fn forget(engine: &Engine, session: &str, id: &str) -> Result<(), Refusal> {
    let path = receipt_path(engine, session, id);
    let removals = engine.receipt_removals.clone();
    tokio::task::spawn_blocking(move || {
        let _removing = removals.lock().unwrap_or_else(|error| error.into_inner());
        kuvo_store::files::remove_file_synced(&path)
    })
        .await.map_err(io::Error::other).map_err(disk_failure)?.map_err(disk_failure)
}

struct Arrival {
    id: String,
    given: Map<String, Value>,
    phone: bool,
    /// Sent by one of the person's own apps.
    person: bool,
    form: Form,
}

fn arrival(engine: &Engine, call: &RouteCall<()>, form: Form) -> Result<Arrival, Refusal> {
    let given = sessions::body(call)
        .map_err(|_| Refusal::new(StatusCode::BAD_REQUEST, "Send what was written (words)."))?;
    arrive(engine, given, &call.request.caller, form)
}

fn arrive(
    engine: &Engine,
    given: Map<String, Value>,
    caller: &Caller,
    form: Form,
) -> Result<Arrival, Refusal> {
    let id = match given.get("id") {
        Some(Value::String(id)) if valid_id(id) => id.clone(),
        None => new_id(engine)?,
        _ => return Err(Refusal::new(StatusCode::BAD_REQUEST, BAD_ID)),
    };
    let phone = !match caller {
        Caller::Paired { pairing, .. } => pairing.desktop,
        Caller::Local(
            Transport::Http {
                origin: LocalOrigin::Direct,
                ..
            }
            | Transport::Relay,
        ) => false,
        Caller::Local(_) => true,
    };
    Ok(Arrival {
        id,
        given,
        phone,
        person: crate::typed::from_persons_app(caller),
        form,
    })
}

pub(crate) async fn send_draft(
    engine: &Engine,
    list: &crate::LocalSessions,
    session: &str,
    given: Map<String, Value>,
    caller: &Caller,
) -> Result<Value, Refusal> {
    deliver(
        engine,
        list,
        session,
        arrive(engine, given, caller, Form::Send)?,
    )
    .await
}

async fn compose(
    engine: &Engine,
    list: &crate::LocalSessions,
    session: &str,
    arrival: Arrival,
) -> Result<Send, Refusal> {
    let Arrival {
        id,
        given,
        phone,
        person,
        form,
    } = arrival;
    let files = given
        .get("files")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    // COMPAT(2027-03-11): Accept the released queue/add envelope. Goes when no supported peer, client or rollback release uses the earlier protocol.
    let legacy_queue = form == Form::Add;
    let has_files = !files.is_empty();
    let kept = if legacy_queue && given.get("kept") == Some(&Value::Bool(true)) {
        crate::attachments::Attachments {
            files,
            ..Default::default()
        }
    } else {
        crate::attachments::Attachments::keep(engine, session, files).await
    };
    let naming = if given
        .get("words")
        .and_then(Value::as_str)
        .is_some_and(|words| words.contains('@'))
    {
        crate::naming::Naming::local(engine, list).await
    } else {
        crate::naming::Naming::default()
    };
    let composed = parts::compose(
        &given,
        has_files,
        &kept,
        phone,
        legacy_queue,
        &naming,
        session,
    )
    .map_err(|message| {
        Refusal::new(
            if message.starts_with("An agent") {
                StatusCode::CONFLICT
            } else {
                StatusCode::BAD_REQUEST
            },
            message,
        )
    })?;
    let mut metadata = composed
        .parts
        .map(|parts| json!({ "kuvo": { "parts": parts } }));
    if legacy_queue
        && let Some(summary) = given
            .get("metadata")
            .and_then(|meta| meta.pointer("/kuvo/wake/summary"))
            .and_then(Value::as_str)
    {
        let summary: String = summary
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(300)
            .collect();
        if !summary.is_empty() {
            metadata.get_or_insert_with(|| json!({ "kuvo": {} }))["kuvo"]["wake"] =
                json!({ "summary": summary });
        }
    }
    let choice = given.get("delivery").and_then(Value::as_str);
    let delivery = if choice == Some("queue") || (legacy_queue && choice != Some("steer")) {
        Delivery::Queue
    } else {
        Delivery::Steer
    };
    let from = legacy_queue
        .then(|| given.get("from").and_then(Value::as_str))
        .flatten()
        .map(str::trim)
        .filter(|from| !from.is_empty())
        .map(|from| from.chars().take(80).collect());
    let before = legacy_queue
        .then(|| given.get("before").and_then(Value::as_str))
        .flatten()
        .filter(|before| {
            !before.is_empty()
                && before.len() <= 100
                && before
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'_')
        })
        .map(str::to_owned);
    // Words are the person's as they come from their app. A whole message sent again, or put back in
    // the queue, can be anyone's: it's theirs by its own mark, or as it reads.
    let person = person && from.is_none() && match given.get("text").and_then(Value::as_str) {
        None => true,
        Some(_) if message_origin::persons_mark(given.get("metadata")) == Some(false) => false,
        Some(_) => message_origin::from_person(&composed.text, metadata.as_ref()),
    };
    let mut prompt = Prompt {
        id,
        text: composed.text,
        delivery,
        send_now: choice == Some("now") && !legacy_queue,
        files: kept.files,
        metadata,
    };
    prompt.mark_person(person);
    if person {
        crate::models::used_in(engine, session);
    }
    Ok(Send {
        form,
        prompt,
        words: composed.words,
        from,
        before,
        immediate: choice == Some("now") && !legacy_queue,
        undo: legacy_queue && given.get("kept") == Some(&Value::Bool(true)),
    })
}

/// A waiting message's new words and files, made as a send makes them (its parts, its files kept
/// here), for an edit in its place.
pub(crate) struct Recomposed {
    pub(crate) text: String,
    pub(crate) words: String,
    pub(crate) files: Vec<Value>,
    pub(crate) metadata: Option<Value>,
}

pub(crate) async fn recompose(
    engine: &Engine,
    list: &crate::LocalSessions,
    session: &str,
    id: &str,
    words: &str,
    files: Vec<Value>,
    person: bool,
) -> Result<Recomposed, Refusal> {
    let mut given = Map::new();
    given.insert("id".into(), json!(id));
    given.insert("words".into(), json!(words));
    if !files.is_empty() {
        given.insert("files".into(), Value::Array(files));
    }
    let arrival = Arrival { id: id.to_owned(), given, phone: false, person, form: Form::Send };
    let Send { prompt, words: shown, .. } = compose(engine, list, session, arrival).await?;
    Ok(Recomposed {
        words: shown.unwrap_or_else(|| words.to_owned()),
        text: prompt.text,
        files: prompt.files,
        metadata: prompt.metadata,
    })
}

pub(crate) async fn post(
    engine: &Engine,
    target: queue::Target<'_>,
    session: &str,
    prompt: &Prompt,
) -> Result<Value, Refusal> {
    target
        .prompt(engine, session, prompt, Duration::from_secs(120))
        .await
        .map_err(|error| match error {
            api::Error::Status(status, message) => Refusal::json(status, json!({ "message": message })),
            _ => engine_busy(),
        })
}

/// Takes a message into its conversation. One the person wrote brings an archived conversation back
/// to the lists: they go on with it.
async fn deliver(
    engine: &Engine,
    list: &crate::LocalSessions,
    session: &str,
    arrival: Arrival,
) -> Result<Value, Refusal> {
    let (answer, persons) = take(engine, list, session, arrival).await?;
    if persons {
        engine.bring_back(session).await;
    }
    Ok(answer)
}

/// The answer, and whether this took a message of the person's (one taken before, asked again, is
/// only answered).
async fn take(
    engine: &Engine,
    list: &crate::LocalSessions,
    session: &str,
    arrival: Arrival,
) -> Result<(Value, bool), Refusal> {
    let _turn = engine.turn(session).await;
    let _admitted = crate::session_move::admit(engine, session, None).await?;
    let path = receipt_path(engine, session, &arrival.id);
    let saved = read(engine, session, &arrival.id).await?;
    if saved.is_some() {
        disk::seal(path.clone()).await.map_err(disk_failure)?;
    }
    if let Some(receipt) = &saved
        && let Some(answer) = &receipt.answer
    {
        if receipt.request.undo {
            queue::finish_undo(engine, session, &receipt.request.prompt.id)
                .await
                .map_err(disk_failure)?;
        }
        return Ok((answer.value.clone(), false));
    }
    let interrupted = saved.is_some();
    // Resolve a new send before inspecting its attachment capabilities. Those
    // extra reads are optional and have their own shorter deadline.
    let lease = if saved.is_none()
        && !engine
            .queues
            .get(session)
            .await
            .map_err(disk_failure)?
            .contains(&arrival.id)
    {
        Some(delivery_target(engine, session).await?)
    } else {
        None
    };
    let mut receipt = match saved {
        Some(receipt) => receipt,
        None => Receipt {
            format_version: 1,
            request: compose(engine, list, session, arrival).await?,
            answer: None,
        },
    };
    let request = &receipt.request;
    let id = &request.prompt.id;
    if request.undo {
        queue::check_undo(engine, session, id)
            .await
            .map_err(disk_failure)?;
    }
    // Claim the composed prompt before the first handoff. A repeat uses the same
    // payload and operation id, even when settings or attachments changed meanwhile.
    disk::durable(path.clone(), receipt.clone()).await.map_err(disk_failure)?;
    #[cfg(debug_assertions)]
    short_receipts::stop_for_test("message-begun");
    let queue = engine.queues.get(session).await.map_err(disk_failure)?;
    let arriving = queue.arriving(id);
    let mut admitted = queue.contains(id);
    if admitted {
        engine.queues.seal_waiting(session, id).await.map_err(disk_failure)?;
    }
    let mut delivered = false;
    let mut answer = json!({});
    if !admitted {
        let place = match lease {
            Some(lease) => lease,
            None => delivery_target(engine, session).await?,
        };
        if interrupted {
            delivered = queue::reached(engine, place.target(), session, id)
                .await
                .map_err(|_| engine_busy())?;
        }
        if !delivered {
            let inbox = if request.before.is_some() {
                queue::inbox(engine, place.target(), session)
                    .await
                    .unwrap_or_default()
            } else {
                Vec::new()
            };
            let force = engine.project_holds(session)
                || engine.project_backlog(session).await
                || !request.immediate && queue::limit::admit(engine, place.target(), session, request.prompt.delivery).await.map_err(disk_failure)?;
            admitted = engine
                .queues
                .keep_for_turn(
                    session,
                    &request.prompt,
                    request.words.as_deref(),
                    request.from.clone(),
                    request
                        .before
                        .as_deref()
                        .map(|anchor| (anchor, inbox.as_slice())),
                    force,
                )
                .await
                .map_err(|error| waiting_failure(request.form, error))?;
            if !admitted {
                let mut prompt = request.prompt.clone();
                prompt.send_now = request.immediate && !arriving;
                if arriving {
                    prompt.delivery = Delivery::Queue;
                }
                answer = post(engine, place.target(), session, &prompt).await?;
                delivered = true;
                engine.queues.notify();
            }
        }
        if delivered && request.immediate && !arriving
            && !engine.queues.get(session).await.map_err(disk_failure)?.arriving(id)
        {
            engine.queues.release_send_now(session).await.map_err(disk_failure)?;
        }
        if delivered
            && (arriving
                || engine
                    .queues
                    .get(session)
                    .await
                    .map_err(disk_failure)?
                    .arriving(id))
        {
            queue::hold_arrival(engine, place.target(), session, id)
                .await
                .map_err(|_| engine_busy())?;
        }
    }

    if request.form == Form::Add {
        answer = engine
            .queues
            .get(session)
            .await
            .map_err(disk_failure)?
            .shown(&engine.home);
        answer["waits"] = json!(admitted);
    } else if admitted {
        answer = json!({ "waits": true });
        if let Some(line) = engine.queues.get(session).await.map_err(disk_failure)?.limit_line(&engine.home) {
            answer["line"] = json!(line);
        }
    }
    #[cfg(debug_assertions)]
    short_receipts::stop_for_test("message-taken");
    let undo = receipt.request.undo;
    let id = receipt.request.prompt.id.clone();
    let persons = message_origin::persons_mark(receipt.request.prompt.metadata.as_ref()) == Some(true);
    receipt.answer = Some(Answer {
        value: answer.clone(),
        delivered,
    });
    short_receipts::save(engine, path, receipt, Receipt::short).await.map_err(disk_failure)?;
    #[cfg(debug_assertions)]
    short_receipts::stop_for_test("message-answered");
    if undo {
        queue::finish_undo(engine, session, &id)
            .await
            .map_err(disk_failure)?;
    }
    Ok((answer, persons))
}

async fn delivery_target(engine: &Engine, session: &str) -> Result<queue::Place, Refusal> {
    queue::command_target(engine, session).await
}

async fn apply(
    engine: Engine,
    list: crate::LocalSessions,
    call: RouteCall<()>,
    form: Form,
) -> Result<Value, Refusal> {
    let session = sessions::id(&call)?;
    let arrival = arrival(&engine, &call, form)?;
    // The handoff owns its claim even after the caller disconnects.
    tokio::spawn(async move { deliver(&engine, &list, &session, arrival).await })
        .await
        .map_err(|_| engine_busy())?
}

pub(crate) fn register(engine: &Engine, list: crate::LocalSessions, routes: &mut Registry) {
    let local = engine.clone();
    let known = list.clone();
    routes.register::<send::Spec, _, _>(Access::Any, move |call| {
        let engine = local.clone();
        let list = known.clone();
        async move {
            Ok(RouteReply::json::<200>(
                apply(engine, list, call, Form::Send).await?,
            ))
        }
    });
    let local = engine.clone();
    routes.register::<add::Spec, _, _>(Access::Any, move |call| {
        let engine = local.clone();
        let list = list.clone();
        async move {
            Ok(RouteReply::json::<200>(sessions::typed(
                apply(engine, list, call, Form::Add).await?,
            )?))
        }
    });
}
