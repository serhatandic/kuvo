//! Native routes share the same service and subscriptions as peer reads.
use super::*;
use http::StatusCode;
use kuvo_protocol::routes::*;
use kuvo_server::{Access, JsonLine, Refusal, Registry, RouteCall, RouteReply};

fn refusal(error: GroupChatError) -> Refusal {
    let status = match error {
        GroupChatError::Refused(_) => StatusCode::BAD_REQUEST,
        GroupChatError::Conflict | GroupChatError::Held => StatusCode::CONFLICT,
        GroupChatError::Missing => StatusCode::NOT_FOUND,
        GroupChatError::Unavailable(_) | GroupChatError::Unsupported => StatusCode::SERVICE_UNAVAILABLE,
        _ => {
            return Refusal::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Couldn’t read or save the group chat.",
            );
        }
    };
    Refusal::new(status, error.to_string())
}

fn older(path: &str) -> Result<Option<GroupChatRef>, Refusal> {
    let Some((_, query)) = path.split_once('?') else {
        return Ok(None);
    };
    let invalid = || Refusal::new(StatusCode::BAD_REQUEST, "Check the group chat link.");
    let mut host = None;
    let mut before = None;
    for (key, value) in url::form_urlencoded::parse(query.as_bytes()) {
        match &*key {
            "host" if host.is_none() && !value.is_empty() => host = Some(value.into_owned()),
            "before" if before.is_none() => before = Some(value.parse().map_err(|_| invalid())?),
            _ => return Err(invalid()),
        }
    }
    Ok(Some(GroupChatRef {
        host: host.ok_or_else(invalid)?,
        id: before.ok_or_else(invalid)?,
    }))
}

fn reference(call: &RouteCall<()>) -> Result<(GroupChatRef, u64), Refusal> {
    let invalid = || Refusal::new(StatusCode::BAD_REQUEST, "Check the group chat link.");
    let id = call
        .param("id")
        .ok_or_else(invalid)?
        .parse()
        .map_err(|_| invalid())?;
    let mut host = None;
    let mut after = None;
    let query = call.request.path.split_once('?').ok_or_else(invalid)?.1;
    for (key, value) in url::form_urlencoded::parse(query.as_bytes()) {
        match &*key {
            "host" if host.is_none() && !value.is_empty() => host = Some(value.into_owned()),
            "after" if after.is_none() => after = Some(value.parse().map_err(|_| invalid())?),
            _ => return Err(invalid()),
        }
    }
    Ok((
        GroupChatRef {
            host: host.ok_or_else(invalid)?,
            id,
        },
        after.unwrap_or(0),
    ))
}

pub fn register(routes: &mut Registry, service: Arc<dyn GroupChatService>, here: String) {
    register_resident(routes, Ok(service), here);
}

/// A held or newer on-disk family must not take down other resident
/// services or imply an empty group chat list. Keep all ten routes explicit.
pub fn register_resident(
    routes: &mut Registry,
    service: Reply<Arc<dyn GroupChatService>>,
    here: String,
) {
    let service = service.map_err(|error| {
        eprintln!("Couldn’t start group chats. {error}");
        "Couldn’t open saved group chats on this computer."
    });
    let unavailable = |message| Refusal::new(StatusCode::SERVICE_UNAVAILABLE, message);
    macro_rules! write {
        ($route:ident,$action:ident) => {{
            let service = service.clone();
            let here = here.clone();
            routes.register::<$route::Spec, _, _>(Access::DesktopOrPaired, move |call| {
                let service = service.clone();
                let here = here.clone();
                async move {
                    let path = call.param("id").map(str::to_owned);
                    let command = ClientCommand::$action(call.body);
                    let (_, _, group_chat) = service::target(&command).map_err(refusal)?;
                    if path.as_deref() != group_chat.as_ref().map(|r| r.id.as_str()) {
                        return Err(refusal(GroupChatError::Conflict));
                    }
                    Ok(RouteReply::json::<200>(
                        service
                            .map_err(unavailable)?
                            .client(here, command)
                            .await
                            .map_err(refusal)?,
                    ))
                }
            });
        }};
    }
    write!(post_kuvo_group_chats, Create);
    write!(post_kuvo_group_chats_id_send, Send);
    write!(post_kuvo_group_chats_id_stop, Stop);
    write!(post_kuvo_group_chats_id_viewed, Viewed);
    write!(post_kuvo_group_chats_id_start_work, StartWork);
    let picker = service.clone();
    routes.register::<get_kuvo_group_chats_candidates::Spec, _, _>(Access::Any, move |_| {
        let picker = picker.clone();
        async move {
            Ok(RouteReply::json::<200>(
                picker
                    .map_err(unavailable)?
                    .candidates()
                    .await
                    .map_err(refusal)?,
            ))
        }
    });
    macro_rules! read {
        ($route:ident,$stream:ident,$svc:ident,$call:ident,$watch:expr) => {{
            let source = service.clone();
            routes.register::<$route::Spec, _, _>(Access::Any, move |$call| {
                let $svc = source.clone();
                async move {
                    let $svc = $svc.map_err(unavailable)?;
                    let rx = $watch.map_err(refusal)?;
                    Ok(RouteReply::json::<200>(rx.borrow().as_ref().clone()))
                }
            });
            let source = service.clone();
            routes.register::<$stream::Spec, _, _>(Access::Any, move |$call| {
                let $svc = source.clone();
                async move {
                    let $svc = $svc.map_err(unavailable)?;
                    let mut rx = $watch.map_err(refusal)?;
                    Ok(RouteReply::ndjson::<200>(async_stream::try_stream! {
                        loop {
                            let value=rx.borrow_and_update().as_ref().clone();
                            yield JsonLine::new(value)?;
                            tokio::select!{
                                _=$call.cancel.cancelled()=>break,
                                r=rx.changed()=>if r.is_err(){break},
                            }
                        }
                    }))
                }
            });
        }};
    }
    read!(
        get_kuvo_group_chats,
        get_kuvo_group_chats_stream,
        svc,
        call,
        match older(&call.request.path)? {
            Some(cursor) => svc
                .older(cursor)
                .await
                .map(|page| tokio::sync::watch::channel(Arc::new(page)).1),
            None => svc.list().await,
        }
    );
    read!(get_kuvo_group_chats_id, get_kuvo_group_chats_id_events, svc, call, {
        let (group_chat, after) = reference(&call)?;
        svc.detail(group_chat, after).await
    });
}
