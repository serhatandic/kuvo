//! Native routes share the same service and subscriptions as peer reads.
use super::*;
use http::StatusCode;
use kuvo_protocol::routes::*;
use kuvo_server::{Access, JsonLine, Refusal, Registry, RouteCall, RouteReply};
use futures_util::{StreamExt, stream::BoxStream};
use serde_json::Value;

/// What this computer's own conversations do now, as each one's line says it.
pub trait Lines: Send + Sync {
    fn line(&self, conversation: &str) -> Option<Value>;
    /// Its changes from now on.
    fn changes(&self, conversation: String) -> BoxStream<'static, ()>;
}

impl Lines for kuvo_engine::Engine {
    fn line(&self, conversation: &str) -> Option<Value> {
        self.activity(conversation)
    }

    fn changes(&self, conversation: String) -> BoxStream<'static, ()> {
        let changes = self.activity_changes();
        futures_util::stream::unfold(changes, |mut changes| async { Some((changes.recv().await?.0, changes)) })
            .filter_map(move |changed| std::future::ready((changed == conversation).then_some(())))
            .boxed()
    }
}

/// The speaker's conversation, where it runs on this computer.
fn speaks_here(detail: &GroupChatDetail, here: &str) -> Option<String> {
    let speaker = detail.speaker.as_ref()?;
    let person = &detail.members.iter().find(|member| member.person.member == *speaker)?.person;
    person.conversation.clone().filter(|_| person.computer.key == here)
}

/// A group chat's detail for a client, each time with what its speaker does now. Where only that
/// changed, no message is sent again.
fn followed(mut rx: watch::Receiver<Arc<GroupChatDetail>>, lines: Option<Arc<dyn Lines>>, here: String) -> impl futures_util::Stream<Item = GroupChatDetail> {
    async_stream::stream! {
        loop {
            let mut detail = rx.borrow_and_update().as_ref().clone();
            let speaks = lines.as_ref().zip(speaks_here(&detail, &here));
            // (Heard from before it's read, so no change is missed.)
            let mut changes = match &speaks {
                Some((lines, conversation)) => lines.changes(conversation.clone()),
                None => futures_util::stream::pending().boxed(),
            };
            detail.line = speaks.as_ref().and_then(|(lines, conversation)| lines.line(conversation));
            // (The client asks for the rest of the messages first.)
            let more = detail.page.as_ref().is_some_and(|page| page.more);
            yield detail.clone();
            if let Some(page) = &mut detail.page {
                page.after = page.through.clone();
                page.messages.clear();
            }
            loop {
                tokio::select! {
                    changed = rx.changed() => {
                        if changed.is_err() {
                            return;
                        }
                        break;
                    }
                    Some(()) = changes.next(), if !more => {
                        detail.line = speaks.as_ref().and_then(|(lines, conversation)| lines.line(conversation));
                        yield detail.clone();
                    }
                }
            }
        }
    }
}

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
    register_resident(routes, Ok(service), here, None);
}

/// A held or newer on-disk family must not take down other resident
/// services or imply an empty group chat list. Keep all ten routes explicit.
pub fn register_resident(
    routes: &mut Registry,
    service: Reply<Arc<dyn GroupChatService>>,
    here: String,
    lines: Option<Arc<dyn Lines>>,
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
    let (source, said, own) = (service.clone(), lines.clone(), here.clone());
    routes.register::<get_kuvo_group_chats_id::Spec, _, _>(Access::Any, move |call| {
        let (source, said, own) = (source.clone(), said.clone(), own.clone());
        async move {
            let (group_chat, after) = reference(&call)?;
            let rx = source.map_err(unavailable)?.detail(group_chat, after).await.map_err(refusal)?;
            let mut detail = rx.borrow().as_ref().clone();
            detail.line = said.zip(speaks_here(&detail, &own)).and_then(|(lines, conversation)| lines.line(&conversation));
            Ok(RouteReply::json::<200>(detail))
        }
    });
    routes.register::<get_kuvo_group_chats_id_events::Spec, _, _>(Access::Any, move |call| {
        let (source, lines, here) = (service.clone(), lines.clone(), here.clone());
        async move {
            let (group_chat, after) = reference(&call)?;
            let rx = source.map_err(unavailable)?.detail(group_chat, after).await.map_err(refusal)?;
            Ok(RouteReply::ndjson::<200>(async_stream::try_stream! {
                let mut told = std::pin::pin!(followed(rx, lines, here));
                loop {
                    tokio::select! {
                        _ = call.cancel.cancelled() => break,
                        next = told.next() => match next {
                            Some(detail) => yield JsonLine::new(detail)?,
                            None => break,
                        },
                    }
                }
            }))
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tokio::sync::broadcast;

    struct Said(std::sync::Mutex<Value>, broadcast::Sender<String>);

    impl Said {
        fn say(&self, conversation: &str, line: Value) {
            *self.0.lock().unwrap() = json!({ conversation: line });
            self.1.send(conversation.to_owned()).ok();
        }
    }

    impl Lines for Said {
        fn line(&self, conversation: &str) -> Option<Value> {
            self.0.lock().unwrap().get(conversation).cloned()
        }

        fn changes(&self, conversation: String) -> BoxStream<'static, ()> {
            let changes = self.1.subscribe();
            futures_util::stream::unfold(changes, |mut changes| async { Some((changes.recv().await.ok()?, changes)) })
                .filter_map(move |changed| std::future::ready((changed == conversation).then_some(())))
                .boxed()
        }
    }

    /// Who speaks is said by its own conversation's line, as it changes, and no message is sent
    /// twice for it. One on another computer has no line here.
    #[tokio::test]
    async fn a_group_chat_says_what_its_speaker_does_now() {
        let mut detail: GroupChatDetail = serde_json::from_str(include_str!("../../../kuvo_protocol/tests/group_chats/detail.json")).unwrap();
        detail.members[0].person.conversation = Some("ses_ivy".into());
        detail.members[1].person.conversation = Some("ses_neon".into());
        detail.speaker = Some(detail.members[0].person.member.clone());
        let lines = Arc::new(Said(json!({ "ses_ivy": "Reading a.rs", "ses_neon": "Reading b.rs" }).into(), broadcast::channel(8).0));
        let (tell, rx) = watch::channel(Arc::new(detail.clone()));
        let mut told = std::pin::pin!(followed(rx, Some(lines.clone()), "keyA".into()));
        let first = told.next().await.unwrap();
        assert_eq!((first.line, first.page.unwrap().messages.len()), (Some(json!("Reading a.rs")), 1));
        lines.say("ses_other", json!("Reading c.rs"));
        lines.say("ses_ivy", json!("Read a.rs"));
        let next = told.next().await.unwrap();
        let page = next.page.unwrap();
        assert_eq!((next.line, page.messages.len()), (Some(json!("Read a.rs")), 0));
        assert_eq!((page.after.as_u64(), page.through.as_u64()), (Some(3), Some(3)), "nothing after what was sent");
        // Another speaks, from another computer.
        detail.speaker = Some(detail.members[1].person.member.clone());
        tell.send_replace(Arc::new(detail));
        let next = told.next().await.unwrap();
        assert_eq!((next.line, next.page.unwrap().messages.len()), (None, 1));
    }
}
