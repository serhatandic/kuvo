use std::sync::Arc;

use http::StatusCode;
use kuvo_protocol::routes::{
    get_kuvo_vault_asks as list, get_kuvo_vault_asks_events as events,
    post_kuvo_vault_asks_id as answer,
};
use kuvo_server::{Access, JsonLine, Refusal, Registry, RouteReply};
use serde_json::{Value, json};

use super::{
    Error,
    asks::{Answer, Decision, Question},
    routes::{Resident, VerifiedVaultClient, body, typed},
    store::missing,
};

/// The requests waiting, and why those from before this start couldn't be read, where they
/// couldn't: the list is then not all there is.
fn waiting(asks: &[Question], unreadable: Option<&str>) -> Value {
    let mut said = json!({ "asks": asks });
    if let Some(why) = unreadable {
        said["unreadable"] = json!(why);
    }
    said
}

pub(super) fn register(resident: &Arc<Resident>, routes: &mut Registry) {
    let list_resident = resident.clone();
    routes.register::<list::Spec, _, _>(Access::Any, move |call| {
        let resident = list_resident.clone();
        async move {
            let (request, verified) = (call.request.clone(), call.extension::<VerifiedVaultClient>().cloned());
            resident.block(move |local| local.client_as(&request, verified.as_ref())).await?;
            let asks = &resident.broker.asks;
            typed::<_, 200>(waiting(&asks.list(), asks.unreadable()))
        }
    });
    let events_resident = resident.clone();
    routes.register::<events::Spec, _, _>(Access::Any, move |call| {
        let resident = events_resident.clone();
        async move {
            let (request, verified) = (call.request.clone(), call.extension::<VerifiedVaultClient>().cloned());
            resident.block(move |local| local.client_as(&request, verified.as_ref())).await?;
            let mut stream = resident.broker.asks.events();
            let unreadable = resident.broker.asks.unreadable().map(str::to_owned);
            let cancel = call.cancel;
            Ok(RouteReply::ndjson::<200>(async_stream::try_stream! {
                loop {
                    let asks = stream.borrow_and_update().clone();
                    let body = serde_json::from_value(waiting(&asks, unreadable.as_deref()))?;
                    yield JsonLine::<events::Spec, 200>::new(body)?;
                    tokio::select! {
                        _ = cancel.cancelled() => break,
                        result = stream.changed() => if result.is_err() { break },
                    };
                }
            }))
        }
    });
    let answer_resident = resident.clone();
    routes.register::<answer::Spec, _, _>(Access::Any, move |call| {
        let resident = answer_resident.clone();
        async move {
            let (request, verified) = (call.request.clone(), call.extension::<VerifiedVaultClient>().cloned());
            let by = resident.block(move |local| local.client_as(&request, verified.as_ref())).await?;
            let given = body(&call.request);
            let decision = given
                .get("answer")
                .and_then(|value| serde_json::from_value::<Decision>(value.clone()).ok())
                .ok_or_else(|| Error::refused(400, "Answer “once”, “always” or “no”."))?;
            let item = given
                .get("item")
                .and_then(Value::as_str)
                .filter(|item| !item.is_empty())
                .map(str::to_owned);
            let id = call
                .param("id")
                .and_then(|id| percent_encoding::percent_decode_str(id).decode_utf8().ok());
            let id = id.ok_or_else(|| Refusal::json(StatusCode::NOT_FOUND, json!({})))?;
            let ask = resident.broker.asks.list().into_iter().find(|ask| ask.id == &*id)
                .ok_or_else(|| Refusal::json(StatusCode::NOT_FOUND, json!({})))?;
            if let Some(item) = &item {
                let (item, asked) = (item.clone(), ask.clone());
                resident.block(move |local| {
                    let item = local.vault.item(&item)?.ok_or_else(missing)?;
                    if !item.for_agents() { return Err(Error::refused(400, super::tools::NOT_FOR_AGENTS)); }
                    if !asked.accepts(&item) { return Err(Error::refused(400, super::session_asks::NOT_ASKED_KIND)); }
                    Ok(())
                }).await?;
            }
            if decision == Decision::Always && (!ask.always || ask.group.is_some()) {
                return Err(Error::refused(400, "This ask can be given once.").into());
            }
            if decision != Decision::No && matches!(ask.kind, super::asks::AskKind::Item) && item.is_none() {
                return Err(Error::refused(400, "Say which item to give it.").into());
            }
            if item.is_some() && (decision == Decision::No || matches!(ask.kind, super::asks::AskKind::Use)) {
                return Err(Error::refused(400, "This answer doesn't choose an item.").into());
            }
            let reply = resident.broker.asks.reply(&id, None, Answer { decision, item, by: Some(by), ..Answer::default() })?;
            resident.finish_reply(reply).await?;
            typed::<_, 200>(json!({}))
        }
    });
}
