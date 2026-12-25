//! Composer decisions and local draft admission using the same prompt journal as direct sends.

use std::{collections::BTreeMap, path::Path};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use http::StatusCode;
use http_body_util::BodyExt;
use kuvo_protocol::routes::{
    get_kuvo_sessions_id_typed as offers, post_kuvo_sessions_id_draft as draft,
    post_kuvo_sessions_id_typed as decide_route,
};
use kuvo_server::{
    Access, Caller, LocalOrigin, Refusal, Registry, RouteCall, RouteReply, Transport,
};
use kuvo_store::messages::done;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::{Engine, LocalSessions, disk, models, receipts::{Of, Receipt}, send, sessions};

const KEEP_FOR: u64 = 60 * 60 * 1000;
const KEEP_MOST: usize = 1000;
const KEEP_BYTES: usize = 64 * 1024;
const UNAVAILABLE: &str = "The engine isn't answering. Try again in a moment.";
const DRAFT_FIELDS: &str = "Send a draft with its stable id, text and message fields.";
const UNCONFIRMED: &str =
    "The Box could not confirm the draft's outcome. Check the conversation before sending again.";

fn restore(status: StatusCode, message: &str, text: &str) -> Refusal {
    Refusal::json(
        status,
        json!({ "message": message, "restore": { "text": text } }),
    )
}

async fn decision(engine: &Engine, session: &str, text: &str) -> Result<Value, Refusal> {
    // Sent, unless its model can't run now (a sign-in, its agent installed, or another model).
    engine
        .agent_session(session)
        .await
        .map_err(|_| restore(StatusCode::SERVICE_UNAVAILABLE, UNAVAILABLE, text))?
        .ok_or_else(|| restore(StatusCode::NOT_FOUND, "There's no such conversation here.", text))?;
    if let Some(Some(ready)) = models::agent_readiness(engine, session).await
        && ready["refusal"].is_string()
    {
        return Ok(refused(text, &ready));
    }
    Ok(json!({ "send": { "text": text, "quoted": true } }))
}

/// The words kept for a model that can't run: why, and what fixes it.
fn refused(text: &str, model: &Value) -> Value {
    let mut answer = json!({ "restore": { "text": text }, "error": model["refusal"] });
    if let Some(action) = model.get("action") {
        answer["action"] = action.clone();
    }
    answer
}

#[derive(Default, Deserialize, Serialize)]
struct Decisions {
    #[serde(default, rename = "formatVersion")]
    version: u32,
    #[serde(flatten)]
    answers: BTreeMap<String, DecisionReceipt>,
}

#[derive(Deserialize, Serialize)]
struct DecisionReceipt {
    at: u64,
    status: u16,
    headers: BTreeMap<String, String>,
    body: String,
}

async fn read_decisions(path: &Path) -> Result<Decisions, Refusal> {
    let receipts = disk::read::<Decisions>(path)
        .await
        .ok()
        .flatten()
        .unwrap_or_default();
    if receipts.version > 1 {
        return Err(Refusal::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "This computer can't read saved message decisions.",
        ));
    }
    Ok(receipts)
}

async fn typed(
    engine: &Engine,
    session: &str,
    text: &str,
    id: Option<String>,
) -> Result<Value, Refusal> {
    let Some(id) = id else {
        return decision(engine, session, text).await;
    };
    let key = format!("typed\n{session}\n{id}");
    let _turn = engine.draft_turns.acquire(&key).await;
    let file = engine.home.join("run/typed-sent.json");
    let receipts = read_decisions(&file).await?;
    let now = disk::now();
    if let Some(answer) = receipts.answers.get(&key)
        && answer.status == 200
        && now.saturating_sub(answer.at) <= KEEP_FOR
        && let Ok(bytes) = STANDARD.decode(&answer.body)
        && let Ok(value) = serde_json::from_slice(&bytes)
    {
        return Ok(value);
    }
    let answer = decision(engine, session, text).await?;
    let bytes = serde_json::to_vec(&answer).expect("serializable decision");
    if bytes.len() <= KEEP_BYTES {
        let _writer = engine
            .decision_writer
            .acquire()
            .await
            .expect("the decision writer stays open");
        let mut receipts = read_decisions(&file).await?;
        let at = disk::now();
        receipts.version = 1;
        receipts
            .answers
            .retain(|_, answer| at.saturating_sub(answer.at) <= KEEP_FOR);
        receipts.answers.insert(
            key,
            DecisionReceipt {
                at,
                status: 200,
                headers: BTreeMap::from([("content-type".into(), "application/json".into())]),
                body: STANDARD.encode(bytes),
            },
        );
        let mut by_age = receipts.answers.into_iter().collect::<Vec<_>>();
        by_age.sort_by_key(|(_, answer)| answer.at);
        receipts.answers = by_age.into_iter().rev().take(KEEP_MOST).collect();
        let _ = disk::durable(file, receipts).await;
    }
    Ok(answer)
}

/// Answered ones are known by a digest of this as it's written: a field added later must be left
/// out while it's empty (`skip_serializing_if`), or every earlier message is refused when it comes again.
#[derive(Clone, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Draft {
    pub id: String,
    pub text: String,
    pub quoted_text: Option<String>,
    pub message: Map<String, Value>,
}

/// What's kept of a draft until it's answered.
#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Begun {
    author: String,
    draft: Draft,
    decision: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    submission: Option<String>,
    /// Where it waited before it came here, for a late one to be traced.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    from: Option<Waited>,
}

impl Begun {
    /// What the draft is known by when it comes again.
    pub(crate) fn digest(&self) -> String {
        digest(&self.author, &self.draft, self.submission.as_deref())
    }
}

fn digest(author: &str, draft: &Draft, submission: Option<&str>) -> String {
    crate::submissions::fingerprint(json!([author, draft, submission]))
}

/// The answer's parts that say the draft's words again.
const WORDED: [&str; 2] = ["send", "restore"];

/// An answered draft's record: its answer without the draft's own words. `given_answer` puts them
/// back from the draft sent again.
pub(crate) fn kept_answer(mut outcome: Value, text: &str, from: &Value) -> Value {
    for part in WORDED {
        if let Some(part) = outcome.pointer_mut(&format!("/answer/{part}")).and_then(Value::as_object_mut)
            && part.get("text").is_some_and(|said| said == text)
        {
            part.remove("text");
        }
    }
    let mut kept = json!({ "outcome": outcome });
    if !from.is_null() {
        kept["from"] = from.clone();
    }
    kept
}

pub(crate) fn given_answer(mut outcome: Value, text: &str) -> Value {
    for part in WORDED {
        if let Some(part) = outcome.pointer_mut(&format!("/answer/{part}")).and_then(Value::as_object_mut)
            && !part.contains_key("text")
        {
            part.insert("text".into(), json!(text));
        }
    }
    outcome
}

/// A draft held on another computer, then handed here: that computer (its key), when it was
/// saved there, and when it came here (ms).
#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Waited {
    pub computer: String,
    /// None from a computer on an earlier Kuvo, which doesn't say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub saved_at: Option<u64>,
    pub arrived_at: u64,
}

pub(crate) struct DraftContext<'a> {
    pub caller: &'a Caller,
    pub author: &'a str,
    pub delivery_mode: Option<crate::delivery::Mode>,
    pub submission: Option<&'a str>,
    pub request: DraftRequest,
    /// From another computer's outbox: where it waited.
    pub from: Option<Waited>,
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(crate) enum DraftRequest {
    Direct,
    Durable,
}

/// Whether `caller` is one of the person's own apps, on any of their computers and phones. An agent
/// that calls a route itself is none.
pub fn from_persons_app(caller: &Caller) -> bool {
    author(caller).is_ok()
}

pub(crate) fn author(caller: &Caller) -> Result<String, Refusal> {
    match caller {
        Caller::Paired { pairing, .. } => {
            Ok(format!("{}:{}", hex::encode(pairing.key), pairing.id))
        }
        Caller::Local(
            Transport::Http {
                origin: LocalOrigin::App | LocalOrigin::Mac,
                ..
            }
            | Transport::Ssh { .. },
        ) => Ok("computer".into()),
        Caller::Local(_) => Err(Refusal::new(
            StatusCode::FORBIDDEN,
            "Open the conversation as a paired Kuvo Code client.",
        )),
    }
}

fn store_error(_: std::io::Error) -> Refusal {
    Refusal::new(
        StatusCode::SERVICE_UNAVAILABLE,
        "This computer couldn’t save the message receipt. Try again in a moment.",
    )
}

/// Whether a draft was handed to its conversation here before (its receipt kept, answered or not).
pub(crate) async fn tried(engine: &Engine, session: &str, id: &str) -> bool {
    Receipt::new(engine, Of::Draft, session, id).read().await.map_or(true, |known| known.is_some())
}

pub(crate) async fn submit(
    engine: &Engine,
    list: &LocalSessions,
    session: &str,
    draft: Draft,
    context: DraftContext<'_>,
) -> Result<Value, Refusal> {
    let DraftContext {
        caller,
        author,
        delivery_mode,
        submission,
        request,
        from,
    } = context;
    let key = disk::key(session, &draft.id);
    let _turn = engine.draft_turns.acquire(&format!("draft:{key}")).await;
    let receipt = Receipt::new(engine, Of::Draft, session, &draft.id);
    let known = receipt.read().await.map_err(store_error)?;
    let recovering = known.is_some();
    let digest = digest(author, &draft, submission);
    let begun = match known {
        Some(known) if known.digest.as_ref() != Some(&digest) => {
            return Err(Refusal::new(
                StatusCode::CONFLICT,
                "That operation id is already in use.",
            ));
        }
        Some(done::Row { answer: Some(mut answer), .. }) => return Ok(given_answer(answer["outcome"].take(), &draft.text)),
        Some(known) => serde_json::from_value(known.progress.unwrap_or_default()).map_err(|error| store_error(error.into()))?,
        None => {
            crate::submissions::guard_legacy_draft(engine, session, &draft.id, submission).await?;
            Begun {
                author: author.to_owned(),
                decision: decision(engine, session, &draft.text).await?,
                draft,
                submission: submission.map(str::to_owned),
                from,
            }
        }
    };
    let answer = if let Some(text) = begun
        .decision
        .pointer("/send/text")
        .and_then(Value::as_str)
    {
        crate::consent::current(caller, &tokio_util::sync::CancellationToken::new())?;
        let mut message = begun.draft.message.clone();
        message.insert("id".into(), json!(begun.draft.id));
        let quoted = begun.decision.pointer("/send/quoted") == Some(&Value::Bool(true));
        let words = if quoted {
            begun.draft.quoted_text.as_deref().unwrap_or(text)
        } else {
            text
        };
        // (Its pasted parts are of what was typed: moved onto the words it's sent with.)
        if let Some(pasted) = message.remove("pasted")
            && let Some(moved) = crate::parts::moved_pasted(&pasted, &begun.draft.text, words)
        {
            message.insert("pasted".into(), moved);
        }
        message.insert("words".into(), json!(words));
        if let Some(mode) = delivery_mode {
            message.insert("delivery".into(), json!(mode.as_str()));
        }
        // Keep only fields the composer passes to the send route.
        message.retain(|key, _| {
            matches!(
                key.as_str(),
                "id" | "words" | "files" | "notes" | "delivery" | "comments" | "named" | "widget" | "pasted"
            )
        });
        // Record the model decision before the effect. A retry can reconcile an accepted
        // message without making a new choice based on a changed model catalog.
        receipt.begin(Some(digest.clone()), &begun).await.map_err(store_error)?;
        #[cfg(debug_assertions)]
        kuvo_store::test_stop::at("draft-begun");
        match send::send_draft(engine, list, session, message, caller).await {
            Ok(_) => {
                json!({ "answer": begun.decision, "message": begun.draft.id, "acceptedAt": disk::now() })
            }
            Err(error) => {
                let reply = error.reply();
                let unconfirmed = reply.status.is_server_error();
                if unconfirmed && request == DraftRequest::Durable {
                    return Err(Refusal::new(StatusCode::SERVICE_UNAVAILABLE, UNAVAILABLE));
                }
                if unconfirmed && recovering {
                    return Err(Refusal::json(
                        StatusCode::CONFLICT,
                        json!({ "ambiguous": true, "message": UNCONFIRMED }),
                    ));
                }
                let value: Value = reply
                    .body
                    .collect()
                    .await
                    .ok()
                    .and_then(|body| serde_json::from_slice(&body.to_bytes()).ok())
                    .unwrap_or_default();
                if crate::session_move::refused(reply.status, &value) {
                    return Err(Refusal::json(reply.status, value));
                }
                let mut refused = if unconfirmed {
                    json!({ "ambiguous": true })
                } else {
                    json!({ "restore": { "text": text } })
                };
                refused["error"] = json!(value["message"].as_str()
                    .unwrap_or("Check the conversation to see whether the draft went before sending again."));
                json!({ "answer": refused })
            }
        }
    } else {
        json!({ "answer": begun.decision })
    };
    let kept = kept_answer(answer.clone(), &begun.draft.text, &json!(begun.from));
    receipt.answer(Some(digest), &begun, kept).await.map_err(store_error)?;
    #[cfg(debug_assertions)]
    kuvo_store::test_stop::at("draft-answered");
    Ok(answer)
}

pub(crate) fn read_draft(call: &RouteCall<()>) -> Result<Draft, Refusal> {
    let bad = || Refusal::new(StatusCode::BAD_REQUEST, DRAFT_FIELDS);
    let draft: Draft = serde_json::from_slice(&call.request.body).map_err(|_| bad())?;
    if draft.id.is_empty()
        || draft.id.len() > 80
        || !draft
            .id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        || call
            .request
            .headers
            .get("idempotency-key")
            .is_some_and(|key| key.to_str().ok() != Some(draft.id.as_str()))
    {
        return Err(bad());
    }
    Ok(draft)
}

pub(crate) fn register(engine: &Engine, list: LocalSessions, routes: &mut Registry) {
    routes.register::<offers::Spec, _, _>(Access::Any, |call| async move {
        sessions::id(&call)?;
        Ok(RouteReply::json::<200>(sessions::typed(
            json!({ "keywords": [], "commands": [] }),
        )?))
    });
    let here = engine.clone();
    routes.register::<decide_route::Spec, _, _>(Access::Any, move |call| {
        let engine = here.clone();
        async move {
            let session = sessions::id(&call)?;
            let given = sessions::body(&call).unwrap_or_default();
            let text = given
                .get("text")
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    Refusal::new(StatusCode::BAD_REQUEST, "Send what was typed (text).")
                })?
                .to_owned();
            let id = given
                .get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|id| !id.is_empty())
                .or_else(|| {
                    call.request
                        .headers
                        .get("idempotency-key")
                        .and_then(|id| id.to_str().ok())
                        .map(str::trim)
                })
                .filter(|id| !id.is_empty())
                .map(|id| id.chars().take(200).collect());
            let answer = tokio::spawn(async move { typed(&engine, &session, &text, id).await })
                .await
                .map_err(|_| Refusal::new(StatusCode::SERVICE_UNAVAILABLE, UNAVAILABLE))??;
            Ok(RouteReply::json::<200>(sessions::typed(answer)?))
        }
    });
    let here = engine.clone();
    routes.register::<draft::Spec, _, _>(Access::Any, move |call| {
        let engine = here.clone();
        let list = list.clone();
        async move {
            let session = sessions::id(&call)?;
            let draft = read_draft(&call)?;
            let caller = call.request.caller;
            let author = author(&caller)?;
            let answer = tokio::spawn(async move {
                submit(
                    &engine,
                    &list,
                    &session,
                    draft,
                    DraftContext {
                        caller: &caller,
                        author: &author,
                        delivery_mode: None,
                        submission: None,
                        request: DraftRequest::Direct,
                        from: None,
                    },
                )
                .await
            })
            .await
            .map_err(|_| Refusal::new(StatusCode::SERVICE_UNAVAILABLE, UNAVAILABLE))??;
            Ok(RouteReply::json::<200>(sessions::typed(answer)?))
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_kept_answer_is_given_as_it_was_whatever_words_it_has() {
        for answer in [
            json!({ "send": { "text": "What was written", "quoted": true } }),
            json!({ "restore": { "text": "What was written" }, "notice": "Sign in first." }),
            json!({ "send": { "text": "Other words than the draft's", "quoted": true } }),
            json!({ "ambiguous": ["What was written", "Something else"] }),
            json!({ "say": "Done." }),
        ] {
            let outcome = json!({ "answer": answer, "message": "msg_known" });
            let kept = kept_answer(outcome.clone(), "What was written", &Value::Null)["outcome"].take();
            assert_eq!(given_answer(kept, "What was written"), outcome);
        }
    }

    /// Records already on people's computers have this digest: a change to it refuses their messages.
    #[test]
    fn a_draft_keeps_the_digest_its_record_was_saved_with() {
        let draft = Draft {
            id: "msg_known".into(),
            text: "What was written".into(),
            quoted_text: None,
            message: json!({ "files": [{ "uri": "data:image/png;base64,AAAA" }] }).as_object().unwrap().clone(),
        };
        assert_eq!(digest("computer", &draft, None), "GKADFHcC3izw7oG36OD5YmL8MoRkikb4JjzFRJ3QBxI");
        assert_ne!(digest("phone", &draft, None), digest("computer", &draft, None));
        assert_ne!(digest("computer", &draft, Some("another")), digest("computer", &draft, None));
    }
}
