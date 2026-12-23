//! Native routes share the same service and subscriptions as peer reads.
use super::*;
use http::StatusCode;
use kuvo_protocol::routes::*;
use kuvo_server::{Access, JsonLine, Refusal, Registry, RouteCall, RouteReply};
use futures_util::{StreamExt, stream::BoxStream};
use serde_json::Value;

/// What the conversation of a group chat's speaker does now, as far as the group may know.
#[derive(Clone, Debug, PartialEq)]
pub enum Doing {
    /// Nothing that's known.
    Unknown,
    /// Something of its own: the group's message waits until that's done.
    Busy,
    /// It answers the group: its own conversation's line.
    Answers(Value),
}

/// What this computer's own conversations do for a group chat.
pub trait Lines: Send + Sync {
    /// What `conversation` does for `group_chat` (as its messages name it) now, then its changes.
    fn doing(&self, conversation: String, group_chat: Value) -> BoxStream<'static, Doing>;
}

impl Lines for kuvo_engine::Engine {
    fn doing(&self, conversation: String, group_chat: Value) -> BoxStream<'static, Doing> {
        let engine = self.clone();
        async_stream::stream! {
            // (Heard from before it's read, so no change is missed.)
            let mut changes = engine.activity_changes();
            let (mut own, mut last) = (None, None);
            loop {
                let doing = match engine.activity(&conversation) {
                    None => Doing::Unknown,
                    Some(line) => match for_group(&engine, &conversation, &group_chat, &mut own).await {
                        None => Doing::Unknown,
                        Some(false) => Doing::Busy,
                        Some(true) => Doing::Answers(line),
                    },
                };
                if last.as_ref() != Some(&doing) {
                    last = Some(doing.clone());
                    yield doing;
                }
                loop {
                    match changes.recv().await {
                        Some((changed, _)) if changed == conversation => break,
                        Some(_) => {}
                        None => return,
                    }
                }
            }
        }
        .boxed()
    }
}

/// Whether the running turn of `conversation` answers a message of `group_chat` and nothing else.
/// None before its first message is known. `own`: the last turn found to be about something else,
/// which may be long, so it's read once.
pub(super) async fn for_group(engine: &kuvo_engine::Engine, conversation: &str, group_chat: &Value, own: &mut Option<String>) -> Option<bool> {
    let turn = engine.agent_source()?.current_turn(conversation).await.ok().flatten();
    if turn.is_some() && turn == *own {
        return Some(false);
    }
    let prompts = engine.turn_prompts(conversation).await?;
    let first = prompts.last()?;
    let answers = prompts.len() == 1 && first["metadata"]["kuvo"]["groupChatGrant"]["groupChat"] == *group_chat;
    *own = turn.filter(|turn| !answers && first["id"] == **turn);
    Some(answers)
}

/// The speaker's name and conversation, where that runs on this computer.
fn speaks_here(detail: &GroupChatDetail, here: &str) -> Option<(String, String)> {
    let speaker = detail.speaker.as_ref()?;
    let person = &detail.members.iter().find(|member| member.person.member == *speaker)?.person;
    person.conversation.clone().filter(|_| person.computer.key == here).map(|conversation| (person.name.clone(), conversation))
}

/// A group chat's detail with what its speaker does now, which only ever changes that.
struct Told {
    detail: GroupChatDetail,
    status: String,
    name: String,
    doing: BoxStream<'static, Doing>,
}

impl Told {
    fn new(detail: GroupChatDetail, lines: Option<&dyn Lines>, here: &str) -> Self {
        let speaks = lines.zip(speaks_here(&detail, here));
        let (name, doing) = match speaks {
            Some((lines, (name, conversation))) => (name, lines.doing(conversation, serde_json::json!(detail.summary.group_chat))),
            None => (String::new(), futures_util::stream::empty().boxed()),
        };
        Self { status: detail.status.clone(), detail, name, doing }
    }

    /// Its next change; false once there's none to come.
    async fn next(&mut self) -> bool {
        let Some(doing) = self.doing.next().await else { return false };
        self.detail.status = match doing {
            Doing::Busy => format!("{} is busy · answers after its current task", self.name),
            _ => self.status.clone(),
        };
        self.detail.line = match doing {
            Doing::Answers(line) => Some(line),
            _ => None,
        };
        true
    }
}

/// A group chat's detail for a client, each time with what its speaker does now. Where only that
/// changed, no message is sent again. Each is numbered one after the last: a client that finds a gap
/// takes it that it missed something, and reads the group chat anew.
fn followed(mut rx: watch::Receiver<Arc<GroupChatDetail>>, lines: Option<Arc<dyn Lines>>, here: String) -> impl futures_util::Stream<Item = GroupChatDetail> {
    async_stream::stream! {
        let mut more_told = 0;
        loop {
            let detail = rx.borrow_and_update().as_ref().clone();
            let sequence = detail.sequence.as_u64().unwrap_or(0);
            let mut told = Told::new(detail, lines.as_deref(), &here);
            let mut goes_on = told.next().await;
            told.detail.sequence = (sequence + more_told).into();
            yield told.detail.clone();
            if let Some(page) = &mut told.detail.page {
                // (The client asks for the rest of the messages first.)
                goes_on &= !page.more;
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
                    next = told.next(), if goes_on => {
                        goes_on = next;
                        if next {
                            more_told += 1;
                            told.detail.sequence = (sequence + more_told).into();
                            yield told.detail.clone();
                        }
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
            let detail = rx.borrow().as_ref().clone();
            let mut told = Told::new(detail, said.as_deref(), &own);
            told.next().await;
            Ok(RouteReply::json::<200>(told.detail))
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

    /// What each conversation does, as the test says it.
    struct Said(watch::Sender<Value>);

    impl Lines for Said {
        fn doing(&self, conversation: String, group_chat: Value) -> BoxStream<'static, Doing> {
            assert_eq!(group_chat, json!({ "host": "keyA", "id": "group_chat_search" }));
            let doing = move |said: Value| match &said[&conversation] {
                Value::Null => Doing::Unknown,
                Value::Bool(_) => Doing::Busy,
                line => Doing::Answers(line.clone()),
            };
            let mut said = self.0.subscribe();
            async_stream::stream! {
                loop {
                    let now = said.borrow_and_update().clone();
                    yield doing(now);
                    if said.changed().await.is_err() {
                        return;
                    }
                }
            }
            .boxed()
        }
    }

    fn talk() -> GroupChatDetail {
        let mut detail: GroupChatDetail = serde_json::from_str(include_str!("../../../kuvo_protocol/tests/group_chats/detail.json")).unwrap();
        detail.members[0].person.conversation = Some("ses_ivy".into());
        detail.members[1].person.conversation = Some("ses_neon".into());
        detail.speaker = Some(detail.members[0].person.member.clone());
        detail.status = "Ivy is answering…".into();
        detail
    }

    /// Who speaks is said by its own conversation's line, as it changes, and no message is sent
    /// twice for it. One on another computer has no line here. A client takes none of these for a
    /// gap: each is numbered one after the last.
    #[tokio::test]
    async fn a_group_chat_says_what_its_speaker_does_now() {
        let mut detail = talk();
        let lines = Arc::new(Said(watch::channel(json!({ "ses_ivy": "Reading a.rs", "ses_neon": "Reading b.rs" })).0));
        let (tell, rx) = watch::channel(Arc::new(detail.clone()));
        let mut told = std::pin::pin!(followed(rx, Some(lines.clone()), "keyA".into()));
        let first = told.next().await.unwrap();
        assert_eq!((first.sequence.as_u64(), first.line, first.page.unwrap().messages.len()), (Some(12), Some(json!("Reading a.rs")), 1));
        for (n, line) in ["Read a.rs", "Reading c.rs"].into_iter().enumerate() {
            lines.0.send_replace(json!({ "ses_ivy": line }));
            let next = told.next().await.unwrap();
            let page = next.page.unwrap();
            assert_eq!((next.sequence.as_u64(), next.line, page.messages.len()), (Some(13 + n as u64), Some(json!(line)), 0));
            assert_eq!((page.after.as_u64(), page.through.as_u64()), (Some(3), Some(3)), "nothing after what was sent");
        }
        // Another speaks, from another computer.
        detail.speaker = Some(detail.members[1].person.member.clone());
        detail.sequence = 13.into();
        tell.send_replace(Arc::new(detail.clone()));
        let next = told.next().await.unwrap();
        assert_eq!((next.sequence.as_u64(), next.line, next.page.unwrap().messages.len()), (Some(15), None, 1));
        // One that was really missed is still a gap.
        detail.sequence = 15.into();
        tell.send_replace(Arc::new(detail));
        assert_eq!(told.next().await.unwrap().sequence.as_u64(), Some(17));
    }

    #[tokio::test]
    async fn a_speaker_busy_with_its_own_work_says_only_that() {
        let lines = Arc::new(Said(watch::channel(json!({ "ses_ivy": true })).0));
        let (_tell, rx) = watch::channel(Arc::new(talk()));
        let mut told = std::pin::pin!(followed(rx, Some(lines.clone()), "keyA".into()));
        let first = told.next().await.unwrap();
        assert_eq!((first.status.as_str(), first.line), ("Ivy is busy · answers after its current task", None));
        lines.0.send_replace(json!({ "ses_ivy": "Reading a.rs" }));
        let next = told.next().await.unwrap();
        assert_eq!((next.status.as_str(), next.line), ("Ivy is answering…", Some(json!("Reading a.rs"))));
    }
}
