//! Live projections. One upstream subscription per computer or open page,
//! shared by all local clients. No renewal timer, idle traffic or history
//! broadcast. A watch token scopes sequence numbers to one connection.
use super::{service::GroupChats, view::Freshness, *};
use std::{collections::BTreeMap, sync::Mutex, time::Duration};
use tokio_util::sync::CancellationToken;

type Local = BTreeMap<GroupChatRef, GroupChatSummary>;
const CLOSED_PAGE: usize = 32;
/// What changes in a chat goes to who reads it elsewhere this long after the first of it.
const GATHERS: Duration = Duration::from_millis(250);
/// Of what arrived, how many deliveries a window is told.
const RECENT: usize = 32;
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Page {
    Directory,
    Older(GroupChatId),
    Detail(GroupChatRef, Reading),
}
type Topic = (String, Page);
struct Feed {
    token: String,
    latest: Option<MailKind>,
    /// The last frame of a group chat as its host sent it, for what changes in it.
    frame: Vec<u8>,
    users: usize,
    connected: bool,
}
struct State {
    local: Local,
    feeds: BTreeMap<Topic, Feed>,
    serving: BTreeMap<(String, String), CancellationToken>,
    merged: Option<watch::Sender<Arc<GroupChatList>>>,
}
pub(super) struct News {
    state: Mutex<State>,
    changed: watch::Sender<()>,
}
impl Default for News {
    fn default() -> Self {
        Self {
            state: Mutex::new(State {
                local: BTreeMap::new(),
                feeds: BTreeMap::new(),
                serving: BTreeMap::new(),
                merged: None,
            }),
            changed: watch::channel(()).0,
        }
    }
}

fn token() -> Reply<String> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).map_err(|_| GroupChatError::Unsupported)?;
    Ok(format!("watch_{}", hex::encode(bytes)))
}
fn empty() -> GroupChatList {
    GroupChatList {
        sequence: 0.into(),
        computers: vec![],
        group_chats: vec![],
    }
}
fn directory(list: GroupChatList) -> MailKind {
    // The agents already travel through the setup's revisioned directory.
    MailKind::Directory {
        list,
        candidates: Candidates {
            computers: vec![],
            candidates: vec![],
        },
    }
}

impl GroupChats {
    pub(super) fn observe(&self, mut rx: watch::Receiver<Arc<GroupChat>>) {
        let publish = |group_chats: &GroupChats, group_chat: &GroupChat| {
            if let Some(native) = &group_chats.0.native {
                native.work.group_chat_asks().follow(group_chat);
            }
            let news = &group_chats.0.news;
            if group_chat.deleted {
                if news.state.lock().unwrap().local.remove(&group_chat.group_chat).is_some() {
                    news.changed.send_replace(());
                }
                return;
            }
            let mut summary =
                view::summary(group_chat, group_chats.0.reader.view().roster.local().name, group_chats.now());
            summary.created_at = Some(group_chat.created_at.into());
            let mut state = news.state.lock().unwrap();
            if let Some(old) = state.local.get(&group_chat.group_chat) {
                // A receipt changes the revision and relative time can drift
                // between saves. Neither is new activity in the directory.
                let mut visible = summary.clone();
                visible.revision = old.revision.clone();
                visible.time_words.clone_from(&old.time_words);
                if &visible == old {
                    return;
                }
            }
            state.local.insert(group_chat.group_chat.clone(), summary);
            news.changed.send_replace(());
        };
        publish(self, &rx.borrow_and_update());
        let weak = Arc::downgrade(&self.0);
        tokio::spawn(async move {
            while rx.changed().await.is_ok() {
                let Some(inner) = weak.upgrade() else { break };
                publish(&GroupChats(inner), &rx.borrow_and_update());
            }
        });
    }

    fn snapshot(&self, merged: bool) -> GroupChatList {
        let mut computers = view::computers(&self.0.reader);
        if !merged {
            computers.truncate(1)
        }
        let state = self.0.news.state.lock().unwrap();
        let mut group_chats = state.local.values().cloned().collect::<Vec<_>>();
        for c in computers.iter_mut().skip(1) {
            let feed = state.feeds.get(&(c.key.clone(), Page::Directory));
            let copy = feed.and_then(|feed| feed.latest.as_ref());
            if c.freshness == Freshness::Fresh
                && (copy.is_none() || !feed.is_some_and(|f| f.connected))
            {
                c.freshness = Freshness::Checking;
                c.notice = Some(format!("Checking {}…", c.name));
            }
            if let Some(MailKind::Directory { list, .. }) = copy {
                for mut row in list.group_chats.clone() {
                    row.host_name = c.name.clone();
                    if c.freshness != Freshness::Fresh {
                        row.freshness = Freshness::Stale;
                        row.notice = c.notice.clone();
                    }
                    group_chats.push(row);
                }
            }
        }
        drop(state);
        // Only the client view gets provider marks. Older peers reject
        // unfamiliar fields, and already share session agents in setup lists.
        if merged {
            for row in &mut group_chats {
                view::session_faces(row, &self.0.reader);
            }
        }
        // (By name, which nothing said in one changes: a client draws those that say when they were
        // made newest first. Another computer pages through the resting ones by when they last spoke.)
        if merged {
            group_chats.sort_by_cached_key(|r| (r.name.to_lowercase(), r.group_chat.id.clone()));
        } else {
            group_chats.sort_by_key(|r| {
                (
                    r.state == GroupChatState::Resting && !r.unread,
                    std::cmp::Reverse(r.activity_at.as_u64()),
                    r.group_chat.id.clone(),
                )
            });
        }
        GroupChatList {
            computers,
            group_chats,
            sequence: 1.into(),
        }
    }

    /// Its row in the list, wherever it's kept.
    pub(super) fn row(&self, group_chat: &GroupChatRef) -> Reply<GroupChatSummary> {
        let link = view::link(group_chat);
        let listed = self.snapshot(true).group_chats.into_iter().find(|row| row.group_chat == link);
        // (Another computer lists only its latest: an older one can still be open here.)
        let open = || self.0.news.state.lock().unwrap().feeds.iter().find_map(|((_, page), feed)| match (page, &feed.latest) {
            (Page::Detail(open, _), Some(MailKind::Detail { detail, .. })) if open == group_chat => Some(detail.summary.clone()),
            _ => None,
        });
        listed.or_else(open).ok_or(GroupChatError::Missing)
    }

    /// The list as that computer can read it. When a chat was made never changes, so it's never why
    /// a list is sent.
    fn readable(&self, peer: &str, mut list: GroupChatList) -> GroupChatList {
        let view = self.0.reader.view();
        if !view.confirmed_announcement(peer).is_some_and(|a| a.supports(CREATED_FEATURE)) {
            for row in &mut list.group_chats {
                row.created_at = None;
            }
        }
        list
    }

    fn directory_page(&self, before: Option<&GroupChatId>) -> Reply<GroupChatList> {
        let mut list = self.snapshot(false);
        if let Some(id) = before {
            let index = list
                .group_chats
                .iter()
                .position(|r| r.group_chat.id == id.as_str() && r.state == GroupChatState::Resting)
                .ok_or(GroupChatError::Missing)?;
            list.group_chats.drain(..=index);
            list.group_chats.retain(|r| r.state == GroupChatState::Resting);
        }
        let mut closed = 0;
        list.group_chats.retain(|r| {
            if r.state != GroupChatState::Resting {
                return true;
            }
            closed += 1;
            closed <= CLOSED_PAGE
        });
        Ok(list)
    }

    pub(super) async fn older_group_chats(&self, cursor: GroupChatRef) -> Reply<GroupChatList> {
        if cursor.host == self.here() {
            return self.directory_page(Some(&cursor.id));
        }
        let topic = (cursor.host, Page::Older(cursor.id));
        let mut changed = self.0.news.changed.subscribe();
        let _guard = self.subscribe(topic.clone())?;
        tokio::time::timeout(Duration::from_secs(12), async {
            loop {
                if self.computer(&topic.0)?.freshness != Freshness::Fresh {
                    return Err(GroupChatError::Unavailable(
                        "Waiting for the other computer.".into(),
                    ));
                }
                {
                    let state = self.0.news.state.lock().unwrap();
                    let feed = state.feeds.get(&topic).ok_or(GroupChatError::Missing)?;
                    if feed.connected {
                        return match &feed.latest {
                            Some(MailKind::Directory { list, .. }) => Ok(list.clone()),
                            _ => Err(GroupChatError::Missing),
                        };
                    }
                }
                changed.changed().await.map_err(|_| GroupChatError::Missing)?;
            }
        })
        .await
        .map_err(|_| {
            GroupChatError::Unavailable("Couldn’t reach the group chat’s computer. Try again.".into())
        })?
    }

    pub(super) fn lists(&self) -> Reply<watch::Receiver<Arc<GroupChatList>>> {
        let mut changed = self.0.news.changed.subscribe();
        let mut reader = self.0.reader.clone();
        let (tx, rx) = watch::channel(Arc::new(self.snapshot(true)));
        {
            let mut state = self.0.news.state.lock().unwrap();
            if let Some(sender) = state.merged.as_ref().filter(|s| s.receiver_count() > 0) {
                return Ok(sender.subscribe());
            }
            state.merged = Some(tx.clone());
        }
        let group_chats = self.clone();
        tokio::spawn(async move {
            let mut feeds = BTreeMap::new();
            loop {
                let mut list = group_chats.snapshot(true);
                feeds.retain(|key, _| list.computers.iter().skip(1).any(|c| &c.key == key));
                for c in list.computers.iter().skip(1) {
                    if !feeds.contains_key(&c.key)
                        && let Ok(guard) = group_chats.subscribe((c.key.clone(), Page::Directory))
                    {
                        feeds.insert(c.key.clone(), guard);
                    }
                }
                tx.send_if_modified(|old| {
                    if old.computers == list.computers && old.group_chats == list.group_chats {
                        return false;
                    }
                    list.sequence = (old.sequence.as_u64().unwrap_or(0) + 1).into();
                    *old = Arc::new(list);
                    true
                });
                tokio::select! {
                    _=tx.closed()=>break,
                    r=changed.changed()=>if r.is_err(){break},
                    r=reader.changed()=>if r.is_err(){break},
                }
            }
        });
        Ok(rx)
    }

    pub(super) async fn details(
        &self,
        group_chat: GroupChatRef,
        reading: Reading,
        for_client: bool,
    ) -> Reply<watch::Receiver<Arc<GroupChatDetail>>> {
        let mut reader = self.0.reader.clone();
        if group_chat.host == self.here() {
            let mut rx = self.0.actor.watch(&group_chat)?;
            let mut deliveries = self.delivery_changes();
            let weak = Arc::downgrade(&self.0);
            // (Where it begins stays, however much is said from here on.)
            let after = view::starts(&rx.borrow(), reading);
            let project = move |chat: &GroupChat, reader: &kuvo_peers::setup_lists::Reader| {
                if chat.deleted {
                    return Err(GroupChatError::Missing);
                }
                let group_chats = GroupChats(weak.upgrade().ok_or(GroupChatError::Unsupported)?);
                let facts = view::Facts {
                    now: reader.now() as u64,
                    zone: group_chats.0.native.as_ref().map_or_else(jiff::tz::TimeZone::system, |n| n.zone()),
                    arrived: chat.grant.as_ref().is_some_and(|grant| group_chats.arrived(grant)),
                };
                let mut detail = view::detail(chat, reader, after, reading.before, &facts)?;
                if let Some(page) = detail.page.as_ref().filter(|_| reading.before.is_some()) {
                    detail.results.retain(|result| page.messages.iter().any(|m| m.result_id.as_ref() == Some(&result.id)));
                } else if reading.newest {
                    let asks = serde_json::to_string(&detail.asks)?;
                    let last = detail.result.as_ref().map(|result| result.id.clone());
                    detail.results.retain(|result| last.as_ref() == Some(&result.id) || asks.contains(&result.id));
                }
                if for_client {
                    recent(&mut detail.deliveries);
                    view::detail_faces(&mut detail, reader);
                    group_chats.show_files(&mut detail);
                } else {
                    // (Another computer has what was sent from there in its own journals. With all of
                    // it, every change of a long chat sent it again and a page became too large.)
                    detail.deliveries.clear();
                }
                Ok::<_, GroupChatError>(detail)
            };
            let initial = project(&rx.borrow_and_update(), &reader)?;
            let (tx, out) = watch::channel(Arc::new(initial));
            tokio::spawn(async move {
                loop {
                    tokio::select! {
                        _=tx.closed()=>break,
                        r=rx.changed()=>if r.is_err(){break},
                        r=reader.changed()=>if r.is_err(){break},
                        r=deliveries.changed()=>if r.is_err(){break},
                    }
                    let Ok(detail) = project(&rx.borrow_and_update(), &reader) else {
                        break;
                    };
                    // A background directory publication can change relative
                    // time labels. Only group chat or membership changes need a frame.
                    let unchanged = {
                        let old = tx.borrow();
                        old.summary.revision == detail.summary.revision
                            && old.summary.host_name == detail.summary.host_name
                            && old.members == detail.members
                            && old.wait == detail.wait
                            && old.waiting == detail.waiting
                            && old.actions == detail.actions
                    };
                    if !unchanged {
                        update(&tx, detail);
                    }
                }
            });
            return Ok(out);
        }
        let topic = (group_chat.host.clone(), Page::Detail(group_chat.clone(), reading));
        let mut changed = self.0.news.changed.subscribe();
        let mut deliveries = self.delivery_changes();
        let guard = self.subscribe(topic.clone())?;
        let host = self.computer(&group_chat.host)?.name;
        let group_chats = self.clone();
        let current = move || -> Reply<Option<GroupChatDetail>> {
            // (A computer that left says nothing of its group chats: this one isn't known to be deleted.)
            let computer = group_chats.computer(&group_chat.host).map_err(|error| match error {
                GroupChatError::Missing => GroupChatError::Unavailable("This group chat’s computer is no longer one of yours.".into()),
                error => error,
            })?;
            let mut detail = {
                let state = group_chats.0.news.state.lock().unwrap();
                let feed = state.feeds.get(&topic).ok_or(GroupChatError::Missing)?;
                match &feed.latest {
                    Some(MailKind::Detail { detail, .. }) => {
                        let mut d = detail.clone();
                        if !feed.connected || computer.freshness != Freshness::Fresh {
                            view::stale(&mut d, &computer)
                        }
                        d
                    }
                    Some(MailKind::Refused { reason, .. }) if *reason == GroupChatError::Missing.to_string() => {
                        return Err(GroupChatError::Missing);
                    }
                    Some(MailKind::Refused { reason, .. }) => {
                        return Err(GroupChatError::Unavailable(reason.clone()));
                    }
                    _ if computer.freshness != Freshness::Fresh => {
                        return Err(GroupChatError::Unavailable(view::not_here(computer)));
                    }
                    _ => return Ok(None),
                }
            };
            if for_client {
                view::detail_faces(&mut detail, &group_chats.0.reader);
                group_chats.show_files(&mut detail);
            }
            for receipt in group_chats.deliveries(&group_chat) {
                if !detail
                    .deliveries
                    .iter()
                    .any(|d| d.operation == receipt.operation)
                {
                    detail.deliveries.push(receipt)
                }
            }
            if for_client {
                recent(&mut detail.deliveries);
            }
            Ok(Some(detail))
        };
        let initial = tokio::time::timeout(Duration::from_secs(12), async {
            loop {
                if let Some(d) = current()? {
                    return Ok::<_, GroupChatError>(d);
                }
                changed.changed().await.map_err(|_| GroupChatError::Missing)?;
            }
        })
        .await
        .map_err(|_| GroupChatError::Unavailable(format!("{host} is connected but didn’t answer. Try again.")))??;
        let (tx, out) = watch::channel(Arc::new(initial));
        tokio::spawn(async move {
            let _guard = guard;
            loop {
                tokio::select! {
                    _=tx.closed()=>break,
                    r=changed.changed()=>if r.is_err(){break},
                    r=deliveries.changed()=>if r.is_err(){break},
                    r=reader.changed()=>if r.is_err(){break},
                }
                match current() {
                    Ok(Some(detail)) => update(&tx, detail),
                    Ok(None) => {}
                    Err(_) => break,
                }
            }
        });
        Ok(out)
    }

    pub(super) fn reset_streams(&self, peer: Option<&str>) {
        let news = &self.0.news;
        let mut state = news.state.lock().unwrap();
        for ((key, _), feed) in &mut state.feeds {
            if peer.is_none_or(|p| p == key) {
                feed.connected = false;
                if let Ok(next) = token() {
                    let old = std::mem::replace(&mut feed.token, next);
                    self.leave(key.clone(), old);
                }
            }
        }
        news.changed.send_replace(());
    }

    fn subscribe(&self, topic: Topic) -> Reply<Subscription> {
        let guard = Subscription(self.clone(), topic.clone());
        {
            let mut state = self.0.news.state.lock().unwrap();
            if let Some(feed) = state.feeds.get_mut(&topic) {
                feed.users += 1;
                return Ok(guard);
            }
            state.feeds.insert(
                topic.clone(),
                Feed {
                    users: 1,
                    token: token()?,
                    latest: None,
                    frame: vec![],
                    connected: false,
                },
            );
        }
        let group_chats = self.clone();
        tokio::spawn(async move {
            let mut reader = group_chats.0.reader.clone();
            let mut changes = group_chats.0.news.changed.subscribe();
            let mut active = None;
            let mut retry = None;
            loop {
                let ready = group_chats
                    .computer(&topic.0)
                    .is_ok_and(|c| c.freshness == Freshness::Fresh);
                let request = {
                    let mut state = group_chats.0.news.state.lock().unwrap();
                    let Some(feed) = state.feeds.get_mut(&topic) else {
                        break;
                    };
                    if active.as_ref().is_some_and(|id| id != &feed.token) {
                        retry = None;
                    }
                    if !ready {
                        if active.take().is_some() {
                            feed.connected = false;
                            let Ok(next) = token() else { break };
                            feed.token = next;
                            group_chats.0.news.changed.send_replace(());
                        }
                        retry = None;
                        None
                    } else if feed.connected {
                        retry = None;
                        None
                    } else if retry.is_none() {
                        active = Some(feed.token.clone());
                        let body = match &topic.1 {
                            Page::Detail(group_chat, reading) => MailKind::Read {
                                group_chat: group_chat.clone(),
                                after: reading.after,
                                newest: reading.newest,
                                before: reading.before,
                                changes: true,
                            },
                            Page::Directory => directory(empty()),
                            Page::Older(before) => MailKind::Older {
                                before: before.clone(),
                            },
                        };
                        Some(GroupChatMail {
                            kuvo: 1,
                            delivery: feed.token.clone(),
                            body,
                        })
                    } else {
                        None
                    }
                };
                if let Some(request) = request {
                    let _ = group_chats.send(&topic.0, &request).await;
                    retry = Some(tokio::time::Instant::now() + Duration::from_secs(5));
                }
                tokio::select! {
                    r=reader.changed()=>if r.is_err(){break},
                    r=changes.changed()=>if r.is_err(){break},
                    _=async{if let Some(at)=retry{tokio::time::sleep_until(at).await}else{std::future::pending().await}}=>retry=None,
                }
            }
        });
        Ok(guard)
    }

    fn resnapshot(&self, sender: &str, feed: &mut Feed) -> Reply<()> {
        feed.connected = false;
        let previous = std::mem::replace(&mut feed.token, token()?);
        self.0.news.changed.send_replace(());
        self.leave(sender.to_owned(), previous);
        Ok(())
    }

    /// An empty directory with a watch ID requests a snapshot. A Read opens
    /// the same stream for one public page. Ack releases that watch only.
    pub(super) async fn stream_mail(&self, sender: &str, mail: &GroupChatMail) -> Reply<bool> {
        let news = &self.0.news;
        if let MailKind::Ack { delivery } = &mail.body
            && delivery.starts_with("watch_")
        {
            if let Some(token) = news
                .state
                .lock()
                .unwrap()
                .serving
                .remove(&(sender.into(), delivery.clone()))
            {
                token.cancel()
            }
            return Ok(true);
        }
        if let Some(subscription) = mail.delivery.strip_prefix("snapshot_") {
            let mut state = news.state.lock().unwrap();
            let Some(((host, topic), feed)) = state
                .feeds
                .iter_mut()
                .find(|((host, _), f)| host == sender && f.token == subscription)
            else {
                return Ok(true);
            };
            let mut body = mail.body.clone();
            if let MailKind::Changed { request, whole, delta } = &body {
                if request != subscription || !matches!(topic, Page::Detail(..)) {
                    return Err(GroupChatError::Conflict);
                }
                let frame = match (whole, delta) {
                    (Some(whole), _) => Some(serde_json::to_vec(whole)?),
                    (None, Some(delta)) => kuvo_peers::copy_delta::apply(&feed.frame, delta.clone()),
                    (None, None) => None,
                };
                let Some(frame) = frame else {
                    self.resnapshot(sender, feed)?;
                    return Ok(true);
                };
                let detail = serde_json::json!({ "kind": "detail", "request": request, "detail": serde_json::from_slice::<serde_json::Value>(&frame)? });
                body = serde_json::from_value(detail)?;
                feed.frame = frame;
            }
            match (&mut body, topic) {
                (MailKind::Directory { list, .. }, Page::Directory | Page::Older(_)) => {
                    if list
                        .group_chats
                        .iter()
                        .any(|r| r.group_chat.host != *host || view::reference(&r.group_chat).is_err())
                    {
                        return Err(GroupChatError::Conflict);
                    }
                    if feed.connected
                        && let Some(MailKind::Directory { list: old, .. }) = &feed.latest
                        && old.sequence.as_u64() >= list.sequence.as_u64()
                    {
                        return Ok(true);
                    }
                    // The initial directory names its host. Later frames carry
                    // only changed rows. Never apply a delta across a gap.
                    if list.computers.is_empty() {
                        let Some(MailKind::Directory { list: old, .. }) = &feed.latest else {
                            self.resnapshot(sender, feed)?;
                            return Ok(true);
                        };
                        if !feed.connected
                            || old.sequence.as_u64().and_then(|n| n.checked_add(1))
                                != list.sequence.as_u64()
                        {
                            self.resnapshot(sender, feed)?;
                            return Ok(true);
                        }
                        list.computers = old.computers.clone();
                        let mut rows = old
                            .group_chats
                            .iter()
                            .map(|r| (r.group_chat.id.clone(), r.clone()))
                            .collect::<BTreeMap<_, _>>();
                        for row in list.group_chats.drain(..) {
                            rows.insert(row.group_chat.id.clone(), row);
                        }
                        list.group_chats = rows.into_values().collect();
                    }
                }
                (MailKind::Detail { request, detail }, Page::Detail(group_chat, reading))
                    if request == subscription
                        && view::reference(&detail.summary.group_chat)? == *group_chat =>
                {
                    let prior = match &feed.latest {
                        Some(MailKind::Detail { detail: old, .. }) => {
                            if old.summary.revision.as_u64() > detail.summary.revision.as_u64()
                                || (feed.connected
                                    && old.sequence.as_u64() >= detail.sequence.as_u64())
                            {
                                return Ok(true);
                            }
                            old.page.as_ref()
                        }
                        _ => None,
                    };
                    let Some(page) = detail.page.as_mut() else {
                        return Err(GroupChatError::Conflict);
                    };
                    // (Where the last page begins, its host says with the first frame.)
                    let begins = !feed.connected && detail.sequence.as_u64() == Some(1) && match (reading.before, page.after.as_u64(), page.through.as_u64()) {
                        (Some(before), Some(after), Some(through)) => after <= through && through < before,
                        (None, Some(after), _) => reading.newest && after >= reading.after,
                        _ => false,
                    };
                    if !begins && (reading.before.is_some() || page.after.as_u64() != Some(reading.after)) {
                        if let Some(old) = prior
                            && old.through == page.after
                        {
                            page.after = old.after.clone();
                            page.messages.splice(..0, old.messages.clone());
                        } else {
                            // A missing delta or a reordered first snapshot. Keep
                            // the last page, but fence actions until resnapshot.
                            self.resnapshot(sender, feed)?;
                            return Ok(true);
                        }
                    }
                }
                (MailKind::Refused { delivery, .. }, _) if delivery == subscription => {}
                _ => return Err(GroupChatError::Conflict),
            }
            feed.connected = true;
            feed.latest = Some(body);
            news.changed.send_replace(());
            return Ok(true);
        }
        if !mail.delivery.starts_with("watch_") {
            return Ok(false);
        }
        if let MailKind::Older { before } = &mail.body {
            let body = match self.directory_page(Some(before)) {
                Ok(list) => directory(self.readable(sender, list)),
                Err(e) => MailKind::Refused {
                    delivery: mail.delivery.clone(),
                    reason: e.to_string(),
                },
            };
            self.send(
                sender,
                &GroupChatMail {
                    kuvo: 1,
                    delivery: format!("snapshot_{}", mail.delivery),
                    body,
                },
            )
            .await?;
            return Ok(true);
        }
        let target = match &mail.body {
            MailKind::Directory { list, .. }
                if list.computers.is_empty() && list.group_chats.is_empty() =>
            {
                None
            }
            MailKind::Read { group_chat, after, newest, before, changes } if group_chat.host == self.here() => {
                Some((group_chat.clone(), Reading { after: *after, newest: *newest, before: *before }, *changes))
            }
            _ => return Err(GroupChatError::Conflict),
        };
        let key = (sender.to_string(), mail.delivery.clone());
        let cancel = CancellationToken::new();
        {
            let mut state = news.state.lock().unwrap();
            if let Some(prior) = state.serving.insert(key.clone(), cancel.clone()) {
                prior.cancel()
            }
        }
        let group_chats = self.clone();
        tokio::spawn(async move {
            tokio::select! {
                _=cancel.cancelled()=>return,
                _=group_chats.serve_watch(&key.0,&key.1,target)=>{}
            }
            if !cancel.is_cancelled() {
                group_chats.0.news.state.lock().unwrap().serving.remove(&key);
            }
        });
        Ok(true)
    }

    fn leave(&self, peer: String, delivery: String) {
        let group_chats = self.clone();
        tokio::spawn(async move {
            let _ = group_chats
                .send(
                    &peer,
                    &GroupChatMail {
                        kuvo: 1,
                        delivery: format!("close_{delivery}"),
                        body: MailKind::Ack { delivery },
                    },
                )
                .await;
        });
    }

    /// Why a group chat here doesn't open on another computer, in words for whoever is there.
    fn unopened(&self, error: &GroupChatError) -> String {
        if matches!(error, GroupChatError::Missing | GroupChatError::Unsupported | GroupChatError::Held | GroupChatError::Unavailable(_)) {
            return error.to_string();
        }
        eprintln!("A group chat didn’t open on another computer. {error}");
        format!("{} couldn’t open this group chat.", self.0.reader.view().roster.local().name)
    }

    async fn serve_watch(&self, peer: &str, id: &str, target: Option<(GroupChatRef, Reading, bool)>) -> Reply<()> {
        let mut reader = self.0.reader.clone();
        let mut changed = self.0.news.changed.subscribe();
        let mut previous = None;
        let mut sequence = 0u64;
        let mut cursor = None;
        let mut dirty = true;
        let group_chat = target.as_ref().map(|(group_chat, ..)| group_chat.clone());
        let once = target.as_ref().is_some_and(|(_, reading, _)| reading.before.is_some());
        let changes = target.as_ref().is_some_and(|(.., changes)| *changes);
        let mut frame = None;
        let mut detail = match target {
            Some((group_chat, reading, _)) => Some(self.details(group_chat, reading, false).await),
            None => None,
        };
        loop {
            if self.computer(peer)?.freshness != Freshness::Fresh {
                break;
            }
            // (One deleted while it's read ends its watch: whoever reads it is told.)
            if let Some(Ok(rx)) = &detail
                && rx.has_changed().is_err()
                && let Some(group_chat) = &group_chat
                && let Err(gone @ GroupChatError::Missing) = self.0.actor.watch(group_chat)
            {
                detail = Some(Err(gone));
            }
            let body = match &mut detail {
                None => {
                    let list = self.directory_page(None)?;
                    if previous.as_ref() != Some(&list) {
                        let old = previous.replace(list.clone());
                        let mut frame = list;
                        if let Some(old) = old
                            && old.computers == frame.computers
                        {
                            let known = old
                                .group_chats
                                .iter()
                                .map(|r| (&r.group_chat.id, r))
                                .collect::<BTreeMap<_, _>>();
                            if frame
                                .group_chats
                                .iter()
                                .filter(|r| known.contains_key(&r.group_chat.id))
                                .count()
                                == known.len()
                            {
                                frame.computers.clear();
                                frame
                                    .group_chats
                                    .retain(|r| known.get(&r.group_chat.id).copied() != Some(r));
                            }
                        }
                        sequence += 1;
                        frame.sequence = sequence.into();
                        Some(directory(self.readable(peer, frame)))
                    } else {
                        None
                    }
                }
                Some(Ok(rx)) if dirty || rx.has_changed().unwrap_or(false) => {
                    dirty = false;
                    sequence += 1;
                    let mut detail = rx.borrow_and_update().as_ref().clone();
                    detail.sequence = sequence.into();
                    if let Some(page) = detail.page.as_mut() {
                        if let Some(after) = cursor {
                            page.messages.retain(|m| m.sequence.as_u64() > Some(after));
                            page.after = after.into();
                        }
                        cursor = page.through.as_u64();
                    }
                    if !self.takes_files(peer) {
                        self.show_without_files(&mut detail);
                    }
                    Some(if changes {
                        let now = serde_json::to_value(&detail)?;
                        let bytes = serde_json::to_vec(&now)?;
                        let delta = frame.replace(bytes.clone()).and_then(|last| kuvo_peers::copy_delta::between(&last, &bytes));
                        MailKind::Changed { request: id.into(), whole: delta.is_none().then_some(now), delta }
                    } else {
                        MailKind::Detail { request: id.into(), detail }
                    })
                }
                Some(Err(e)) => Some(MailKind::Refused {
                    delivery: id.into(),
                    reason: self.unopened(e),
                }),
                _ => None,
            };
            if let Some(body) = body {
                let mut mail = GroupChatMail { kuvo: 1, delivery: format!("snapshot_{id}"), body };
                let sent = self.send(peer, &mail).await;
                // (Too large to send: whoever waits for it is told, and not left to think this computer is away.)
                if let Err(error @ GroupChatError::Refused(_)) = &sent {
                    mail.body = MailKind::Refused { delivery: id.into(), reason: self.unopened(error) };
                    self.send(peer, &mail).await?;
                }
                sent?;
            }
            match &mut detail {
                Some(Err(_)) => break,
                Some(Ok(_)) if once => break,
                Some(Ok(rx)) => {
                    tokio::select! {r=rx.changed()=>{if r.is_err()&&!group_chat.as_ref().is_some_and(|group_chat|matches!(self.0.actor.watch(group_chat),Err(GroupChatError::Missing))){break}dirty=true},r=reader.changed()=>if r.is_err(){break}}
                    if dirty {
                        // (Whoever is asked by a message begins right after it: one frame says both.)
                        tokio::time::sleep(GATHERS).await;
                    }
                }
                None => {
                    tokio::select! {r=changed.changed()=>if r.is_err(){break},r=reader.changed()=>if r.is_err(){break}}
                    // Batch from the first change. Later saves never push
                    // this deadline out. The initial snapshot is immediate.
                    tokio::time::sleep(Duration::from_secs(1)).await;
                    changed.borrow_and_update();
                }
            }
        }
        Ok(())
    }
}

struct Subscription(GroupChats, Topic);
impl Drop for Subscription {
    fn drop(&mut self) {
        let news = &self.0.0.news;
        let mut state = news.state.lock().unwrap();
        if let Some(feed) = state.feeds.get_mut(&self.1) {
            feed.users -= 1;
            if feed.users == 0 {
                let (group_chats, peer, delivery) =
                    (self.0.clone(), self.1.0.clone(), feed.token.clone());
                state.feeds.remove(&self.1);
                news.changed.send_replace(());
                if !matches!(self.1.1, Page::Older(_)) {
                    group_chats.leave(peer, delivery);
                }
            }
        }
    }
}
/// A window needs what waits or failed, and of what arrived only what it may have just sent.
fn recent(deliveries: &mut Vec<ClientReceipt>) {
    let arrived = |d: &ClientReceipt| d.status == DeliveryStatus::Accepted;
    // (A host from before still says every one, and this computer's own come in any order.)
    deliveries.sort_by_key(|d| if arrived(d) { d.revision.as_ref().and_then(|n| n.as_u64()) } else { Some(u64::MAX) });
    let mut old = deliveries.iter().filter(|d| arrived(d)).count().saturating_sub(RECENT);
    deliveries.retain(|d| {
        let drop = old > 0 && arrived(d);
        old -= usize::from(drop);
        !drop
    });
}
fn update(tx: &watch::Sender<Arc<GroupChatDetail>>, mut detail: GroupChatDetail) {
    tx.send_if_modified(|old| {
        detail.sequence = old.sequence.clone();
        if **old == detail {
            return false;
        }
        detail.sequence = (old.sequence.as_u64().unwrap_or(0) + 1).into();
        *old = Arc::new(detail);
        true
    });
}

/// Called directly after the host seals a transition. Watches may coalesce
/// several revisions or replay a snapshot on restart, so they can't count it.
pub(super) fn committed(before: Option<&GroupChat>, group_chat: &GroupChat) {
    use kuvo_telemetry::{catalog::*, record};
    if before.is_none() {
        record(GroupChatOpened {
            opener: Some(match group_chat.creator {
                Creator::User => GroupChatOpener::User,
                Creator::Bot(_) => GroupChatOpener::Bot,
            }),
        });
    }
    if group_chat.purpose.is_some() && before.is_none_or(|old| old.purpose.is_none()) {
        record(GroupChatStarted {});
    }
    for m in &group_chat.members {
        let prior = before.and_then(|old| {
            old.members
                .iter()
                .find(|v| v.admission.operation == m.admission.operation)
        });
        if m.admission.status == Admission::Joined
            && prior.is_none_or(|old| old.admission.status != Admission::Joined)
        {
            record(GroupChatMemberAdded {
                kind: Some(match m.spec {
                    MemberSpec::Bot(_) => GroupChatMemberKind::Bot,
                    MemberSpec::Session(_) => GroupChatMemberKind::ExistingSession,
                    MemberSpec::Fresh(_) => GroupChatMemberKind::FreshSession,
                }),
            });
        }
        if m.unavailable.is_some() && prior.is_none_or(|old| old.unavailable.is_none()) {
            record(GroupChatWaited {
                kind: Some(GroupChatWaitKind::Unavailable),
            });
        }
    }
    if group_chat.state == GroupChatState::WaitingForEvidence
        && before.is_none_or(|old| old.state != group_chat.state)
    {
        record(GroupChatWaited {
            kind: Some(GroupChatWaitKind::Work),
        });
    }
    if let Some(rest) = &group_chat.rest
        && before.and_then(|old| old.rest.as_ref()) != Some(rest)
    {
        let end = match rest.reason {
            RestReason::Result => group_chat.result().map(|r| match r.end {
                EndKind::Decided => GroupChatEnd::Decided,
                _ => GroupChatEnd::Open,
            }),
            RestReason::Stopped => Some(GroupChatEnd::Stopped),
            RestReason::NoAnswer | RestReason::Failed | RestReason::Unavailable => {
                Some(GroupChatEnd::Incomplete)
            }
            RestReason::Answered | RestReason::Earlier => None,
        };
        if end.is_some() {
            record(GroupChatClosed { end });
        }
    }
    let notes = |group_chat: &GroupChat| {
        group_chat.outbox
            .iter()
            .filter(|d| matches!(d.effect, Effect::Note { .. }))
            .map(|d| (d.id.clone(), d.status))
            .collect::<Vec<_>>()
    };
    let known = before.map(notes).unwrap_or_default();
    for note in notes(group_chat).into_iter().filter(|note| !known.contains(note)) {
        record(GroupChatResultNote {
            status: Some(match note.1 {
                DeliveryStatus::Pending => GroupChatNoteStatus::Pending,
                DeliveryStatus::Accepted => GroupChatNoteStatus::Saved,
                DeliveryStatus::Failed => GroupChatNoteStatus::Failed,
            }),
        });
    }
    for t in group_chat.tasks() {
        if before.is_some_and(|r| {
            r.tasks()
                .any(|old| old.id == t.id && old.status == t.status)
        }) {
            continue;
        }
        let status = match t.status {
            super::TaskStatus::Proposed => GroupChatWorkStatus::Proposed,
            super::TaskStatus::Started => GroupChatWorkStatus::Started,
            super::TaskStatus::Refused => GroupChatWorkStatus::Refused,
            _ => continue,
        };
        record(GroupChatWork {
            status: Some(status),
        });
    }
}
