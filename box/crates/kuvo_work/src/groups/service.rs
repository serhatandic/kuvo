//! The resident's group catalog. Group tasks are created only for real records,
//! and their timer and turn task go when their record is deleted.
use super::{
    changes, named,
    runner::{self, Chat, Request},
    voice::Port,
    settings::Settings,
    store::{Store, group_id},
    view::{self, Member},
};
use crate::bots::Bots;
use jiff::tz::TimeZone;
use kuvo_peers::{
    directory::RecordScope,
    setup_lists::Reader,
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashSet},
    path::{Path, PathBuf},
    sync::Arc,
};
use tokio::sync::{RwLock, watch};

#[derive(Clone)]
pub struct Groups(Arc<Inner>);

struct Inner {
    home: PathBuf,
    store: Store,
    voices: Arc<dyn Port>,
    network: Option<super::peer::Network>,
    bots: Bots,
    peers: Reader,
    notices: crate::notices::Notices,
    chats: RwLock<BTreeMap<String, Chat>>,
    changed: watch::Sender<u64>,
    following: std::sync::Mutex<Option<tokio::task::JoinHandle<()>>>,
}

impl Groups {
    pub fn open(
        home: &Path,
        voices: Arc<dyn Port>,
        bots: Bots,
        peers: Reader,
        notices: crate::notices::Notices,
        network: Option<super::peer::Network>,
    ) -> Self {
        let store = Store::new(home);
        let changed = watch::channel(0).0;
        let mut chats = BTreeMap::new();
        for id in store.ids() {
            match store.read_owner(&id) {
                Ok(Some(kept)) => {
                    let chat = runner::start_notifying(
                        home.to_owned(),
                        kept,
                        voices.clone(),
                        settings_zone(home, &bots),
                        Some(changed.clone()),
                        Some(notices.clone()),
                        network.clone(),
                    );
                    chats.insert(id, chat);
                }
                Ok(None) => (),
                Err(error) => eprintln!("Kuvo could not load group transcript {id}: {error}"),
            }
        }
        let has_groups = !chats.is_empty();
        if has_groups {
            let _ = Settings::resolve(home, bots.group_settings());
        }
        let service = Self(Arc::new(Inner {
            home: home.to_owned(),
            store,
            voices,
            network,
            bots,
            peers,
            notices,
            chats: RwLock::new(chats),
            changed,
            following: std::sync::Mutex::new(None),
        }));
        let weak = Arc::downgrade(&service.0);
        service.0.bots.attach_group_cleanup(Arc::new(move |bot| {
            let weak = weak.clone();
            Box::pin(async move {
                let Some(inner) = weak.upgrade() else {
                    return false;
                };
                Groups(inner).forget_bot(&bot).await
            })
        }));
        // (A line for a chat hosted here, from the computer where one of its bots' asks was answered.)
        if let Some(network) = &service.0.network {
            let weak = Arc::downgrade(&service.0);
            network.on_note(Arc::new(move |chat, text| {
                if let Some(inner) = weak.upgrade() {
                    tokio::spawn(async move {
                        let _ = Groups(inner).request(&chat, runner::Request::Note(text)).await;
                    });
                }
            }));
        }
        if has_groups {
            service.start_follow();
        }
        service
    }

    /// The line a bot's ask answered in a group's turn leaves there, on the group's own computer:
    /// added here, or sent to it.
    async fn note_answer(&self, answer: kuvo_engine::group_turn::GroupAnswer) {
        let Some(bot) = self.members().into_iter().find(|member| member.session == answer.session) else {
            return;
        };
        let text = answered_line(&bot.name, &answer.answered);
        let owner = self.0.peers.view().owner_of(RecordScope::Group, &answer.group, self.0.peers.now());
        match owner {
            Some(owner) if !owner.local => {
                if let (Some(key), Some(network)) = (owner.key, &self.0.network) {
                    network.send_note(key, answer.group, text).await;
                }
            }
            _ => {
                let _ = self.request(&answer.group, runner::Request::Note(text)).await;
            }
        }
    }

    pub fn changes(&self) -> watch::Receiver<u64> {
        self.0.changed.subscribe()
    }
    pub fn zone(&self) -> TimeZone {
        settings_zone(&self.0.home, &self.0.bots)
    }

    fn changed(&self) {
        self.0.changed.send_modify(|version| *version += 1);
    }

    pub(super) fn local_bot_exists(&self, id: &str) -> bool {
        crate::bots::here::BotHere::read(&self.0.home.join("bots"), id).is_some()
    }

    pub fn members(&self) -> Vec<Member> {
        view::members(&self.0.home, self.0.network.as_ref())
    }

    /// Everyone a kept group can name, including earlier peers whose bots
    /// no longer take seats.
    pub fn directory(&self) -> named::Directory {
        let view = self.0.peers.view();
        named::directory(&self.0.home, &view, view.local.list.as_ref(), true)
    }

    /// No group watcher exists until a group record exists. It sleeps on
    /// changes and only refreshes memory once the chat has fallen quiet.
    fn start_follow(&self) {
        let Ok(mut active) = self.0.following.lock() else {
            return;
        };
        if active.as_ref().is_some_and(|task| !task.is_finished()) {
            return;
        }
        let weak = Arc::downgrade(&self.0);
        let mut changed = self.changes();
        let mut peers = self.0.peers.clone();
        let task = tokio::spawn(async move {
            loop {
                tokio::time::sleep(std::time::Duration::from_secs(3)).await;
                let Some(inner) = weak.upgrade() else {
                    break;
                };
                let groups = Groups(inner);
                if groups.0.chats.read().await.is_empty() {
                    break;
                }
                let _ = Settings::resolve(&groups.0.home, groups.0.bots.group_settings());
                groups.catch_up_memory().await;
                groups.refresh_memory(&[]).await;
                if let Some(network) = &groups.0.network {
                    network.follow_letters();
                }
                drop(groups);
                changed.borrow_and_update();
                tokio::select! {
                    result=changed.changed()=>if result.is_err(){break;},
                    result=peers.changed()=>{
                        if result.is_err(){break;}
                        if let Some(inner)=weak.upgrade(){Groups(inner).changed();}
                    },
                    _=tokio::time::sleep(std::time::Duration::from_secs(60))=>(),
                }
            }
        });
        *active = Some(task);
    }
    fn stop_follow(&self) {
        if let Ok(mut active) = self.0.following.lock()
            && let Some(task) = active.take()
        {
            task.abort();
        }
    }
    // Earlier Macs left this list for a bot whose former computer was away.
    // Keep unknown bots' entries until a local record or peer announcement
    // identifies them. A real group starts this catch-up, not idle startup.
    async fn catch_up_memory(&self) {
        let file = self.0.home.join("groups/pending-memory.json");
        let Some(text) = kuvo_store::files::text_of(&file) else {
            return;
        };
        let Ok(pending) = serde_json::from_str::<BTreeMap<String, Vec<String>>>(&text) else {
            return;
        };
        let mut left = BTreeMap::new();
        let mut remembered = Vec::new();
        for (bot, gone) in &pending {
            if !crate::bots::here::bot_id(bot) {
                continue;
            }
            let local = crate::bots::here::BotHere::read(&self.0.home.join("bots"), bot).is_some();
            let peer = self
                .0
                .network
                .as_ref()
                .and_then(|network| network.bot(bot))
                .filter(|peer| peer.takes_groups);
            if !local && peer.is_none() {
                left.insert(bot.clone(), gone.clone());
                continue;
            }
            let mut failed = vec![];
            for group in gone
                .iter()
                .filter(|id| group_id(id))
                .collect::<HashSet<_>>()
            {
                let forgotten = if local {
                    super::memory::forget(&self.0.home, bot, group)
                } else if let (Some(network), Some(peer)) = (&self.0.network, &peer) {
                    network.forget_memory(peer.key, bot, group)
                } else {
                    continue;
                };
                if forgotten.is_err() {
                    failed.push(group.clone());
                }
            }
            if !failed.is_empty() {
                left.insert(bot.clone(), failed);
            }
            remembered.push(bot.clone());
        }
        if left != pending {
            if left.is_empty() {
                let _ = std::fs::remove_file(&file);
            } else if let Ok(bytes) = serde_json::to_vec_pretty(&left) {
                let _ = kuvo_store::files::write_secret(&file, &bytes);
            }
        }
        if !remembered.is_empty() {
            self.refresh_memory(&remembered).await;
        }
    }

    async fn refresh_memory(&self, extra: &[String]) {
        let snapshots = self
            .0
            .chats
            .read()
            .await
            .values()
            .map(Chat::snapshot)
            .collect::<Vec<_>>();
        if extra.is_empty() && snapshots.iter().all(|snapshot| snapshot.state.discussing) {
            return;
        }
        let members = self.members();
        let names: std::collections::HashMap<String, String> = members
            .iter()
            .map(|member| (member.id.clone(), member.name.clone()))
            .collect();
        let zone = self.zone();
        let settings = Settings::read(&self.0.home).unwrap_or_default();
        let clock = super::memory::Clock::new(&zone, settings.locale.as_deref());
        let chats = snapshots
            .iter()
            .map(|snapshot| snapshot.kept.as_ref())
            .collect::<Vec<_>>();
        for member in members {
            if !extra.contains(&member.id)
                && !chats
                    .iter()
                    .any(|chat| chat.record.group.members.contains(&member.id))
            {
                continue;
            }
            if let Some(network) = &self.0.network
                && let Some(peer) = network.bot(&member.id)
            {
                if !peer.takes_groups {
                    continue;
                }
                for chat in chats.iter().filter(|chat| {
                    chat.record.status == super::store::Status::Active
                        && chat.record.group.members.contains(&member.id)
                        && !chat.messages.is_empty()
                }) {
                    let group = &chat.record.group;
                    let memory = super::peer::MemoryGiven {
                        chat: group.id.clone(),
                        bot: member.id.clone(),
                        at: None,
                        forget: None,
                        name: Some(group.name.clone()),
                        others: Some(
                            group
                                .members
                                .iter()
                                .filter(|id| *id != &member.id)
                                .filter_map(|id| names.get(id).cloned())
                                .collect(),
                        ),
                        recap: super::memory::recap_for(peer.own_turns, chat, &names, &clock),
                        transcript: Some(super::memory::transcript(chat, &names, &clock)),
                        time: chat.messages.last().map(|m| m.time.clone()),
                    };
                    // Don't send an older snapshot after source retirement
                    // has removed its remote recap. The retired-source
                    // operation holds this same lock while journaling forgets.
                    let current = self.0.chats.read().await;
                    if current.get(&group.id).is_some_and(|chat| {
                        chat.snapshot().kept.record.status == super::store::Status::Active
                    }) {
                        let _ = network.remember(peer.key, memory);
                    }
                }
                continue;
            }
            let Some(bot) = crate::bots::here::BotHere::read(&self.0.home.join("bots"), &member.id)
            else {
                continue;
            };
            if let Ok(text) = super::memory::remember(&bot, &chats, &names, &clock) {
                let _ = self.0.voices.remember(&member.id, text).await;
            }
        }
    }

    async fn forget_bot(&self, bot: &str) -> bool {
        let chats = self
            .0
            .chats
            .read()
            .await
            .values()
            .cloned()
            .collect::<Vec<_>>();
        let mut done = true;
        for chat in chats {
            if chat.ask(Request::ForgetBot(bot.to_owned())).await.is_err() {
                done = false;
            }
        }
        done
    }

    pub async fn list(&self) -> Value {
        let bots = self.members();
        let asking = self.asking();
        let chats = self.0.chats.read().await;
        let mut groups = chats.values().filter_map(|chat| {
            let snapshot=chat.snapshot();
            let mut listed=view::listed(&snapshot.kept,&bots,&snapshot.state)?;
            // (Waiting on you while the bell has one of its bots' asks in its turns, as the bell says it.)
            if asking.contains(&snapshot.kept.record.group.id) { listed["asking"]=json!(true); }
            Some(listed)
        }).collect::<Vec<_>>();
        // (By name, which nothing said in one changes. A client draws them newest first, by `created`.)
        groups.sort_by_cached_key(|group| (group["name"].as_str().unwrap_or_default().to_lowercase(), group["id"].as_str().unwrap_or_default().to_owned()));
        json!({"groups":groups})
    }

    /// The groups the bell has an ask of now, on any computer: asked in a turn the group began.
    fn asking(&self) -> std::collections::BTreeSet<String> {
        let view = self.0.peers.view();
        view.merged_notices(self.0.peers.now())
            .notices
            .into_iter()
            .filter(|entry| matches!(entry.notice.category.as_str(), "permission" | "question"))
            .filter_map(|entry| entry.notice.data.as_ref()?.get("group").cloned())
            .collect()
    }

    pub async fn get(&self, id: &str) -> Result<Chat, changes::Error> {
        if !group_id(id) {
            return Err(missing());
        }
        if let Some(chat) = self.0.chats.read().await.get(id) {
            return Ok(chat.clone());
        }
        if self.0.store.read(id).is_err() {
            return Err(changes::Error{status:http::StatusCode::SERVICE_UNAVAILABLE,message:"This computer couldn’t read the group’s conversation. Restart Kuvo and try again.".into()});
        }
        Err(missing())
    }

    pub async fn make(&self, given: Value) -> Result<Value, changes::Error> {
        let bots = self.members();
        let zone = self.zone();
        let kept = changes::make(&given, &bots, &zone, kuvo_store::now_secs())?;
        let id = kept.record.group.id.clone();
        self.0.store.create(&kept).map_err(unavailable)?;
        let _ = Settings::resolve(&self.0.home, self.0.bots.group_settings());
        let chat = runner::start_notifying(
            self.0.home.clone(),
            kept,
            self.0.voices.clone(),
            zone,
            Some(self.0.changed.clone()),
            Some(self.0.notices.clone()),
            self.0.network.clone(),
        );
        let snapshot = chat.snapshot();
        self.0.chats.write().await.insert(id, chat);
        self.start_follow();
        self.changed();
        Ok(json!({"group":view::listed(&snapshot.kept,&bots,&snapshot.state)}))
    }

    /// The move driver owns admission to these local transfer operations.
    /// A held imported chat is deliberately invisible to client routes until
    /// the owning driver commits activation.
    pub async fn hold(&self, id: &str) -> Result<Value, changes::Error> {
        self.get(id).await?.ask(Request::Hold).await
    }
    pub async fn activate(&self, id: &str) -> Result<(), changes::Error> {
        self.get(id).await?.ask(Request::Activate).await?;
        self.changed();
        Ok(())
    }
    pub async fn import(
        &self,
        kept: super::store::Kept,
        replace: bool,
    ) -> Result<(), changes::Error> {
        if !Store::validate(&kept) {
            return Err(changes::Error {
                status: http::StatusCode::BAD_REQUEST,
                message: "That isn't a group chat.".into(),
            });
        }
        let id = kept.record.group.id.clone();
        let mut chats = self.0.chats.write().await;
        if let Some(chat) = chats.get(&id) {
            if !replace {
                return Err(changes::Error {
                    status: http::StatusCode::CONFLICT,
                    message: "That chat is here already.".into(),
                });
            }
            chat.ask(Request::Replace(kept)).await?;
        } else {
            // A group with unreadable saved messages is never an empty new group.
            if let Some(previous) = self.0.store.read_owner(&id).map_err(unavailable)? {
                if !replace || previous.record.restore_review {
                    return Err(changes::Error {
                        status: http::StatusCode::CONFLICT,
                        message: "That chat is here already.".into(),
                    });
                }
                self.0
                    .store
                    .replace(&previous, &kept)
                    .map_err(unavailable)?;
            } else {
                self.0.store.import(&kept).map_err(unavailable)?;
            }
            let _ = Settings::resolve(&self.0.home, self.0.bots.group_settings());
            let chat = runner::start_notifying(
                self.0.home.clone(),
                kept,
                self.0.voices.clone(),
                self.zone(),
                Some(self.0.changed.clone()),
                Some(self.0.notices.clone()),
                self.0.network.clone(),
            );
            chats.insert(id, chat);
        }
        drop(chats);
        self.start_follow();
        self.changed();
        Ok(())
    }
    /// Only the move driver's retired source calls this. A remote bot's
    /// old-host recap is no longer authoritative; its conversation is not touched.
    /// Keep the held source available if the forget could not be journaled.
    pub(super) async fn forget_old_peer_recaps(&self, id: &str) -> Result<(), changes::Error> {
        let chats = self.0.chats.write().await;
        let current = chats.get(id).ok_or_else(missing)?.snapshot();
        if current.kept.record.status != super::store::Status::Held
            || current.kept.record.restore_review
        {
            return Err(changes::Error {
                status: http::StatusCode::CONFLICT,
                message: "That chat is not held for its move.".into(),
            });
        }
        if let Some(network) = &self.0.network {
            for bot in &current.kept.record.group.members {
                if let Some(peer) = network.bot(bot) {
                    network
                        .forget_memory(peer.key, bot, id)
                        .map_err(unavailable)?;
                }
            }
        }
        Ok(())
    }

    pub async fn release(&self, id: &str, operation: Option<String>) -> Result<(), changes::Error> {
        let chat = self.get(id).await?;
        let members = chat.snapshot().kept.record.group.members.clone();
        chat.ask(Request::Release(operation)).await?;
        let mut chats = self.0.chats.write().await;
        chats.remove(id);
        let empty = chats.is_empty();
        drop(chats);
        self.changed();
        if empty {
            self.stop_follow();
        }
        // This group was moved, not deleted. Its bots' conversations and transcript
        // files stay where they live; only their local recap is refreshed.
        self.refresh_memory(&members).await;
        Ok(())
    }

    pub async fn request(&self, id: &str, request: Request) -> Result<Value, changes::Error> {
        if self
            .0
            .peers
            .view()
            .owner_of(RecordScope::Group, id, self.0.peers.now())
            .is_some_and(|owner| !owner.local)
        {
            return Err(changes::Error {
                status: http::StatusCode::CONFLICT,
                message: "This group belongs to another computer or is moving.".into(),
            });
        }
        if !matches!(request, Request::Viewed) {
            let fences = kuvo_peers::moves::BackupFences::read(&self.0.home.join("run"))
                .map_err(unavailable)?;
            let here = self
                .0
                .peers
                .view()
                .roster
                .here
                .map(|key| kuvo_wire::keys::encode(&key));
            if !fences.permits(id, |key| here.as_deref() == Some(key)) {
                return Err(changes::Error {
                    status: http::StatusCode::CONFLICT,
                    message: "That chat is moving.".into(),
                });
            }
        }
        let deleting = matches!(request, Request::Delete);
        let editing = matches!(request, Request::Edit { .. });
        let chat = match self.get(id).await {
            Ok(chat) => chat,
            Err(error) if deleting && error.status == http::StatusCode::NOT_FOUND => {
                return Ok(json!({}));
            }
            Err(error) => return Err(error),
        };
        let before = chat.snapshot().kept.record.group.members.clone();
        let answer = chat.ask(request).await?;
        let after = if deleting {
            Vec::new()
        } else {
            chat.snapshot().kept.record.group.members.clone()
        };
        let removed = before
            .iter()
            .filter(|bot| !after.contains(bot))
            .cloned()
            .collect::<Vec<_>>();
        for bot in &removed {
            if let Some(network) = &self.0.network
                && let Some(peer) = network.bot(bot)
            {
                if peer.takes_groups {
                    let _ = network.forget_memory(peer.key, bot, id);
                }
            } else {
                let _ = super::memory::forget(&self.0.home, bot, id);
            }
        }
        if deleting {
            let mut chats = self.0.chats.write().await;
            chats.remove(id);
            let empty = chats.is_empty();
            drop(chats);
            self.changed();
            if empty {
                self.stop_follow();
            }
        }
        if editing {
            self.refresh_memory(&before).await;
        } else if !removed.is_empty() {
            self.refresh_memory(&removed).await;
        }
        Ok(answer)
    }
}

fn settings_zone(home: &Path, bots: &Bots) -> TimeZone {
    let settings = Settings::read(home).unwrap_or_default();
    let own = bots.group_zone();
    settings.zone(own.as_deref())
}

fn missing() -> changes::Error {
    changes::Error {
        status: http::StatusCode::NOT_FOUND,
        message: "No such chat.".into(),
    }
}
fn unavailable(error: impl std::fmt::Display) -> changes::Error {
    changes::Error {
        status: http::StatusCode::SERVICE_UNAVAILABLE,
        message: error.to_string(),
    }
}

impl kuvo_engine::group_turn::GroupAnswers for Groups {
    fn answered(&self, answer: kuvo_engine::group_turn::GroupAnswer) {
        let groups = self.clone();
        tokio::spawn(async move { groups.note_answer(answer).await });
    }
}

/// What a group's line says of a bot's ask once it's answered: what was chosen, and an item by its
/// name, never a value or what was typed.
fn answered_line(bot: &str, answered: &kuvo_engine::group_turn::Answered) -> String {
    use kuvo_engine::group_turn::Answered;
    match answered {
        Answered::Given { item, always: false } => format!("{bot} got “{item}”, this once."),
        Answered::Given { item, always: true } => format!("{bot} got “{item}”, from now on."),
        Answered::Allowed { always: false } => format!("{bot} was allowed, this once."),
        Answered::Allowed { always: true } => format!("{bot} was allowed, from now on."),
        Answered::Instead => format!("{bot} was told what to do instead."),
        Answered::Refused => format!("{bot} went on without it."),
        Answered::Answered => format!("{bot}’s question was answered."),
    }
}
