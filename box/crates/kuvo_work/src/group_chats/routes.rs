//! Native routes share the same service and subscriptions as peer reads.
use super::*;
use http::StatusCode;
use kuvo_protocol::routes::*;
use kuvo_server::{Access, JsonLine, Refusal, Registry, RouteCall, RouteReply};
use futures_util::{StreamExt, stream::BoxStream};
use kuvo_engine::GroupActivity as Doing;
use std::time::Duration;
use tokio::time::Instant;
use kuvo_peers::{directory::RecordScope, setup_lists::Reader};
use view::{WaitingFor, Why};

/// A turn that says nothing of itself for this long is waited for. Until then it has just begun.
const JUST_BEGAN: Duration = Duration::from_secs(10);

/// What this computer's own conversations do for a group chat.
pub trait Lines: Send + Sync {
    /// What `conversation` does for `prompt` now, then its changes.
    fn doing(&self, conversation: String, prompt: String) -> BoxStream<'static, Doing>;

    /// What `conversation` on another computer does for the chat, as that computer's lists here say:
    /// nothing is asked of it.
    fn elsewhere(&self, _conversation: String) -> BoxStream<'static, Doing> {
        futures_util::stream::empty().boxed()
    }
}

impl Lines for kuvo_engine::Engine {
    fn doing(&self, conversation: String, prompt: String) -> BoxStream<'static, Doing> {
        let engine = self.clone();
        async_stream::stream! {
            // (Heard from before it's read, so no change is missed.)
            let mut changes = engine.activity_changes();
            let source = engine.agent_source();
            let mut asks = source.as_ref().and_then(|source| source.waiting());
            let mut running = source.as_ref().and_then(|source| source.running_changes());
            let mut last = None;
            loop {
                if let Some(asks) = &mut asks { asks.borrow_and_update(); }
                if let Some(running) = &mut running { running.borrow_and_update(); }
                let doing = engine.group_doing(&conversation, &prompt).await;
                if last.as_ref() != Some(&doing) {
                    last = Some(doing.clone());
                    yield doing;
                }
                loop {
                    tokio::select! {
                        changed = changes.recv() => match changed {
                            Some((changed, _)) if changed == conversation => break,
                            Some(_) => {}
                            None => return,
                        },
                        () = moved(&mut asks) => break,
                        () = moved(&mut running) => break,
                    }
                }
            }
        }
        .boxed()
    }
}

/// The next change of what `of` tells; none to come where nothing does.
async fn moved<T>(of: &mut Option<watch::Receiver<T>>) {
    if let Some(told) = of
        && told.changed().await.is_ok()
    {
        return;
    }
    std::future::pending().await
}

/// This computer's own conversations, and those on the others as their lists here have them.
pub struct Everywhere {
    pub engine: kuvo_engine::Engine,
    pub peers: Reader,
}

impl Lines for Everywhere {
    fn doing(&self, conversation: String, prompt: String) -> BoxStream<'static, Doing> {
        self.engine.doing(conversation, prompt)
    }

    fn elsewhere(&self, conversation: String) -> BoxStream<'static, Doing> {
        let mut peers = self.peers.clone();
        async_stream::stream! {
            let mut last = None;
            loop {
                let doing = listed(&peers, &conversation);
                if last.as_ref() != Some(&doing) {
                    last = Some(doing.clone());
                    yield doing;
                }
                if peers.changed().await.is_err() {
                    return;
                }
            }
        }
        .boxed()
    }
}

/// What the computer that has `conversation` last told of it.
fn listed(peers: &Reader, conversation: &str) -> Doing {
    let view = peers.view();
    let owner = view.owner_of(RecordScope::Session, conversation, peers.now());
    let Some(key) = owner.and_then(|owner| owner.key) else { return Doing::Unknown };
    if view.peer_waits(&key, conversation) {
        return Doing::known(true);
    }
    let works = view.peer_sessions(&key).into_iter().flatten().any(|row| row.id == conversation && row.facts.running == Some(true));
    if works { Doing::known(false) } else { Doing::Unknown }
}

/// The speaker's name and conversation, and whether that runs on this computer.
fn speaks(detail: &GroupChatDetail, here: &str) -> Option<(String, String, bool)> {
    let speaker = detail.speaker.as_ref()?;
    let person = &detail.members.iter().find(|member| member.person.member == *speaker)?.person;
    Some((person.name.clone(), person.conversation.clone()?, person.computer.key == here))
}

/// A group chat's detail with what its speaker does now, which only ever changes that.
struct Told {
    detail: GroupChatDetail,
    status: String,
    waiting: Option<WaitingFor>,
    name: String,
    doing: BoxStream<'static, Doing>,
    said: Doing,
    /// More may come from `doing`.
    follows: bool,
    /// Until when its speaker's turn has only just begun.
    begins: Option<Instant>,
}

impl Told {
    fn new(mut detail: GroupChatDetail, lines: Option<&dyn Lines>, here: &str) -> Self {
        // Neither a peer's line nor the prompt id goes to the app.
        detail.line = None;
        let prompt = detail.speaker_prompt.take();
        // (Elsewhere: once its turn has begun there, and while that computer is heard from.)
        let begun = detail.waiting.as_ref().is_some_and(|w| w.why == Why::NoReply);
        let (name, doing) = match lines.zip(speaks(&detail, here)).zip(prompt) {
            Some(((lines, (name, conversation, true)), prompt)) => (name, lines.doing(conversation, prompt)),
            Some(((lines, (name, conversation, false)), _)) if begun => (name, lines.elsewhere(conversation)),
            _ => (String::new(), futures_util::stream::empty().boxed()),
        };
        let begins = detail.waiting.as_ref().filter(|w| w.why == Why::NoReply).and_then(|w| {
            let been = Duration::from_millis(kuvo_store::now_ms_u64().saturating_sub(w.since.as_u64()?));
            Some(Instant::now() + JUST_BEGAN.checked_sub(been)?)
        });
        Self { status: detail.status.clone(), waiting: detail.waiting.clone(), detail, name, doing, said: Doing::Unknown, follows: true, begins }
    }

    /// As it is now.
    async fn first(&mut self) {
        match self.doing.next().await {
            Some(doing) => self.said = doing,
            None => self.follows = false,
        }
        self.tell();
    }

    /// Its next change; false once there's none to come.
    async fn next(&mut self) -> bool {
        loop {
            let begun = self.begins;
            tokio::select! {
                doing = self.doing.next(), if self.follows => match doing {
                    Some(doing) => self.said = doing,
                    None => {
                        self.follows = false;
                        continue;
                    }
                },
                () = tokio::time::sleep_until(begun.unwrap_or_else(Instant::now)), if begun.is_some() => self.begins = None,
                else => return false,
            }
            self.tell();
            return true;
        }
    }

    fn tell(&mut self) {
        let busy = self.said == Doing::Busy;
        self.detail.status = if busy { format!("{} is busy · answers after its current task", self.name) } else { self.status.clone() };
        self.detail.line = match &self.said {
            Doing::Answers(line) => Some(line.clone()),
            _ => None,
        };
        self.detail.waiting = self.waiting.clone();
        // (Its own turn speaks: it began, and the chat only hasn't kept that yet.)
        if self.detail.line.is_some()
            && let Some(waiting) = self.detail.waiting.as_mut().filter(|w| matches!(w.why, Why::Queued | Why::Sending))
        {
            waiting.why = Why::NoReply;
            self.detail.status = view::answering(&self.name);
        }
        if let Some(waiting) = self.detail.waiting.as_mut().filter(|w| w.why == Why::NoReply) {
            if busy {
                (waiting.why, waiting.why_words) = (Why::Queued, view::AFTER_ITS_TASK.into());
            } else if self.begins.is_some() || self.detail.line.is_some() {
                // (Its line says what it does.)
                waiting.why_words.clear();
            }
        }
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
            told.first().await;
            let mut goes_on = true;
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
        GroupChatError::Refused(_) | GroupChatError::NoTurn => StatusCode::BAD_REQUEST,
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

/// What a list is asked for: an older page of one computer's, and whether the client reads when each
/// chat was made. An app from before that refuses a list that says it, so only one that asks gets it.
fn asked(path: &str) -> Result<(Option<GroupChatRef>, bool), Refusal> {
    let Some((_, query)) = path.split_once('?') else {
        return Ok((None, false));
    };
    let invalid = || Refusal::new(StatusCode::BAD_REQUEST, "Check the group chat link.");
    let mut host = None;
    let mut before = None;
    let mut created = false;
    for (key, value) in url::form_urlencoded::parse(query.as_bytes()) {
        match &*key {
            "host" if host.is_none() && !value.is_empty() => host = Some(value.into_owned()),
            "before" if before.is_none() => before = Some(value.parse().map_err(|_| invalid())?),
            "created" if value == "1" => created = true,
            _ => return Err(invalid()),
        }
    }
    let page = match (host, before) {
        (None, None) => None,
        (Some(host), Some(id)) => Some(GroupChatRef { host, id }),
        _ => return Err(invalid()),
    };
    Ok((page, created))
}

async fn followed_list(service: &dyn GroupChatService, page: Option<GroupChatRef>) -> Result<watch::Receiver<Arc<GroupChatList>>, Refusal> {
    let list = match page {
        Some(cursor) => service.older(cursor).await.map(|page| watch::channel(Arc::new(page)).1),
        None => service.list().await,
    };
    list.map_err(refusal)
}

fn as_asked(list: &GroupChatList, created: bool) -> GroupChatList {
    let mut list = list.clone();
    if !created {
        for row in &mut list.group_chats {
            row.created_at = None;
        }
    }
    list
}

fn reference(call: &RouteCall<()>) -> Result<(GroupChatRef, Reading), Refusal> {
    let invalid = || Refusal::new(StatusCode::BAD_REQUEST, "Check the group chat link.");
    let id = call
        .param("id")
        .ok_or_else(invalid)?
        .parse()
        .map_err(|_| invalid())?;
    let mut host = None;
    let (mut after, mut newest, mut before) = (None, false, None);
    let query = call.request.path.split_once('?').ok_or_else(invalid)?.1;
    for (key, value) in url::form_urlencoded::parse(query.as_bytes()) {
        match &*key {
            "host" if host.is_none() && !value.is_empty() => host = Some(value.into_owned()),
            "after" if after.is_none() => after = Some(value.parse().map_err(|_| invalid())?),
            "before" if before.is_none() => before = Some(value.parse().map_err(|_| invalid())?),
            "newest" if !newest && value == "1" => newest = true,
            _ => return Err(invalid()),
        }
    }
    Ok((
        GroupChatRef {
            host: host.ok_or_else(invalid)?,
            id,
        },
        Reading { after: after.unwrap_or(0), newest, before },
    ))
}

pub fn register(routes: &mut Registry, service: Arc<dyn GroupChatService>, here: String) {
    register_resident(routes, Ok(service), here, None);
}

/// A held or newer on-disk family must not take down other resident
/// services or imply an empty group chat list. Keep every route explicit.
pub fn register_resident(
    routes: &mut Registry,
    service: Reply<Arc<dyn GroupChatService>>,
    here: String,
    lines: Option<Arc<dyn Lines>>,
) {
    let service = service.map_err(|error| {
        eprintln!("Couldn’t start group chats. {error}");
        match error {
            GroupChatError::Version(_) => "A newer Kuvo saved the group chats on this computer. Update Kuvo here to open them.",
            _ => "Couldn’t open saved group chats on this computer.",
        }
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
    write!(post_kuvo_group_chats_id_answer, Answer);
    write!(post_kuvo_group_chats_id_go_on, GoOn);
    write!(post_kuvo_group_chats_id_lead, Lead);
    write!(post_kuvo_group_chats_id_rename, Rename);
    write!(post_kuvo_group_chats_id_delete, Delete);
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
    let source = service.clone();
    routes.register::<get_kuvo_group_chats::Spec, _, _>(Access::Any, move |call| {
        let source = source.clone();
        async move {
            let (page, created) = asked(&call.request.path)?;
            let list = followed_list(&*source.map_err(unavailable)?, page).await?;
            Ok(RouteReply::json::<200>(as_asked(&list.borrow(), created)))
        }
    });
    let source = service.clone();
    routes.register::<get_kuvo_group_chats_stream::Spec, _, _>(Access::Any, move |call| {
        let source = source.clone();
        async move {
            let (page, created) = asked(&call.request.path)?;
            let mut list = followed_list(&*source.map_err(unavailable)?, page).await?;
            Ok(RouteReply::ndjson::<200>(async_stream::try_stream! {
                loop {
                    let said = as_asked(&list.borrow_and_update(), created);
                    yield JsonLine::new(said)?;
                    tokio::select! {
                        _ = call.cancel.cancelled() => break,
                        changed = list.changed() => if changed.is_err() { break },
                    }
                }
            }))
        }
    });
    let source = service.clone();
    routes.register::<get_kuvo_group_chats_id_actions::Spec, _, _>(Access::DesktopOrPaired, move |call| {
        let source = source.clone();
        async move {
            let (group_chat, _) = reference(&call)?;
            let menu = source.map_err(unavailable)?.actions(group_chat).await.map_err(refusal)?;
            Ok(RouteReply::json::<200>(serde_json::from_value(menu).map_err(|error| refusal(error.into()))?))
        }
    });
    let (source, said, own) = (service.clone(), lines.clone(), here.clone());
    routes.register::<get_kuvo_group_chats_id::Spec, _, _>(Access::Any, move |call| {
        let (source, said, own) = (source.clone(), said.clone(), own.clone());
        async move {
            let (group_chat, reading) = reference(&call)?;
            let rx = source.map_err(unavailable)?.detail(group_chat, reading).await.map_err(refusal)?;
            let detail = rx.borrow().as_ref().clone();
            let mut told = Told::new(detail, said.as_deref(), &own);
            told.first().await;
            Ok(RouteReply::json::<200>(told.detail))
        }
    });
    routes.register::<get_kuvo_group_chats_id_events::Spec, _, _>(Access::Any, move |call| {
        let (source, lines, here) = (service.clone(), lines.clone(), here.clone());
        async move {
            let (group_chat, reading) = reference(&call)?;
            let rx = source.map_err(unavailable)?.detail(group_chat, reading).await.map_err(refusal)?;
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
    use serde_json::{Value, json};

    /// What each conversation does, as the test says it.
    struct Said(watch::Sender<Value>);

    impl Lines for Said {
        fn doing(&self, conversation: String, prompt: String) -> BoxStream<'static, Doing> {
            assert_eq!(prompt, "msg_ivy");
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
        detail.speaker_prompt = Some("msg_ivy".into());
        detail.speaker = Some(detail.members[0].person.member.clone());
        detail.status = "Ivy is answering…".into();
        detail.waiting = serde_json::from_value(json!({
            "id":"grant_ivy","kind":"turn","member":{"bot":"bot_ivy"},"leads":true,"since":kuvo_store::now_ms_u64(),"sinceWords":"12:58",
            "why":"noReply","whyWords":"no reply yet","goOn":false,"leaders":[]
        })).unwrap();
        detail
    }

    /// Who speaks is said by its own conversation's line, as it changes, and no message is sent
    /// twice for it. One on another computer has no line here. A client takes none of these for a
    /// gap: each is numbered one after the last.
    #[tokio::test]
    async fn a_group_chat_says_what_its_speaker_does_now() {
        let mut detail = talk();
        let lines = Arc::new(Said(watch::channel(json!({ "ses_ivy": "Reading files", "ses_neon": "Searching" })).0));
        let (tell, rx) = watch::channel(Arc::new(detail.clone()));
        let mut told = std::pin::pin!(followed(rx, Some(lines.clone()), "keyA".into()));
        let first = told.next().await.unwrap();
        assert!(first.speaker_prompt.is_none());
        assert_eq!((first.sequence.as_u64(), first.line, first.page.unwrap().messages.len()), (Some(12), Some(json!("Reading files")), 1));
        for (n, line) in ["Read files", "Editing files"].into_iter().enumerate() {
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
        let waiting = first.waiting.unwrap();
        assert_eq!((waiting.why, waiting.why_words.as_str()), (Why::Queued, "it answers after its current task"));
        lines.0.send_replace(json!({ "ses_ivy": "Reading files" }));
        let next = told.next().await.unwrap();
        assert_eq!((next.status.as_str(), next.line), ("Ivy is answering…", Some(json!("Reading files"))));
        assert_eq!(next.waiting.unwrap().why, Why::NoReply);
    }

    /// Its turn runs before the chat has kept that it was handed over.
    #[tokio::test]
    async fn a_turn_whose_line_is_told_is_no_longer_said_to_wait_for_its_start() {
        let mut detail = talk();
        detail.status = "Waiting for Ivy on Studio".into();
        let waiting = detail.waiting.as_mut().unwrap();
        (waiting.why, waiting.why_words) = (Why::Queued, view::AFTER_ITS_TASK.into());
        let lines = Arc::new(Said(watch::channel(json!({})).0));
        let (_tell, rx) = watch::channel(Arc::new(detail));
        let mut told = std::pin::pin!(followed(rx, Some(lines.clone()), "keyA".into()));
        let said = |detail: GroupChatDetail| (detail.status, detail.line, detail.waiting.map(|w| (w.why, w.why_words)));
        let queued = ("Waiting for Ivy on Studio".to_owned(), None, Some((Why::Queued, view::AFTER_ITS_TASK.to_owned())));
        assert_eq!(said(told.next().await.unwrap()), queued);
        lines.0.send_replace(json!({ "ses_ivy": "Thinking" }));
        assert_eq!(said(told.next().await.unwrap()), ("Ivy is answering…".to_owned(), Some(json!("Thinking")), Some((Why::NoReply, String::new()))));
    }

    /// A turn on an agent that tells nothing, or on another computer: it has just begun, and only
    /// after a while it's waited for.
    #[tokio::test(start_paused = true)]
    async fn a_turn_that_says_nothing_of_itself_is_waited_for_after_a_while() {
        for here in ["keyA", "keyB"] {
            let lines = Arc::new(Said(watch::channel(json!({})).0));
            let mut detail = talk();
            let (tell, rx) = watch::channel(Arc::new(detail.clone()));
            let mut told = std::pin::pin!(followed(rx, Some(lines.clone()), here.into()));
            let words = |detail: &GroupChatDetail| detail.waiting.as_ref().unwrap().why_words.clone();
            assert_eq!(words(&told.next().await.unwrap()), "", "just begun");
            let began = Instant::now();
            let next = told.next().await.unwrap();
            assert_eq!((words(&next).as_str(), next.sequence.as_u64()), ("no reply yet", Some(13)));
            assert!(began.elapsed() <= JUST_BEGAN);
            // Opened later, it says so at once.
            detail.waiting.as_mut().unwrap().since = 1.into();
            tell.send_replace(Arc::new(detail));
            assert_eq!(words(&told.next().await.unwrap()), "no reply yet");
        }
    }
}
