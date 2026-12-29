//! Through a resident update: what the resident being replaced hands to the
//! next, and how the next takes up the turns its agents went on with.

use super::{Doing, Live, Service, State, line::with_yours};
use crate::{
    accounts::Provider,
    live_asks::{Ask, AskKey, Ended, PendingAsk},
    permissions::Allowance,
    runtime::AdoptedTurn,
    session::{Again, ModelRef, Prompt, TurnKind},
    session_store::SessionStore,
    turn_setup::turn_setup,
};
use kuvo_os::timer_fires::{self, Timer};
use kuvo_store::files;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::{
    sync::{broadcast, watch},
    time::Instant,
};

/// How long a client's read of a conversation's approvals waits for the
/// ones an earlier resident showed to come again.
pub(super) const ASK_REPLAY: Duration = Duration::from_secs(10);

const FORMAT: &str = "kuvo-agents-handover/1";

/// What a resident making way for the next says of each conversation whose
/// turn goes on in its held agent: the turn, the approvals and questions it
/// was waiting on, and the approvals you gave for the rest of it.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
pub struct Handover {
    pub sessions: BTreeMap<String, HandedTurn>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub children: BTreeMap<String, HandedChildren>,
    /// The turns whose process is gone, to be tried again by the next resident alone.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub retries: BTreeMap<String, HandedRetry>,
}

/// A turn that waited to start its agent again as the resident made way. Its process was confirmed
/// gone, and no other was started: the next resident starts it, once.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct HandedRetry {
    pub turn: String,
    /// The last row of the turn, written once its process was confirmed gone.
    pub after: String,
    /// The model it ran on, whatever was picked since.
    pub model: ModelRef,
    /// The approvals you gave for the rest of it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub always: Vec<Allowance>,
}

impl HandedRetry {
    /// Whether the turn, with these rows since its message, is still where it was left: anything
    /// it wrote after that means another attempt may have done work.
    fn still_waits(&self, rows: &[Value]) -> bool {
        let prefix = format!("msg_{}_", self.turn);
        let index = |id: &str| id.strip_prefix(&prefix)?.parse::<u64>().ok();
        let Some(last) = index(&self.after) else {
            return false;
        };
        rows.iter().any(|row| {
            row["id"] == self.after.as_str() && row["metadata"]["kuvo"]["nativeAttempt"] == true
        }) && rows
            .iter()
            .filter_map(|row| index(row["id"].as_str()?))
            .all(|index| index <= last)
    }
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
pub struct HandedChildren {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub asks: Vec<ChildAsk>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub always: Vec<Allowance>,
}
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct ChildAsk {
    turn: String,
    id: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct HandedTurn {
    pub turn: String,
    /// The agent's own IDs of what it was asking.
    #[serde(default)]
    pub asks: Vec<String>,
    #[serde(default)]
    pub always: Vec<Allowance>,
    /// The row numbering before this native replay begins (zero for ordinary turns).
    #[serde(default, rename = "replayFrom", skip_serializing_if = "is_zero")]
    pub replay_from: u64,
    /// Older checkpoints included the whole automatic model-selection state. Only its
    /// presence matters now; none of its contents are read or written.
    #[serde(default, rename = "auto", skip_serializing, deserialize_with = "legacy_checkpoint")]
    pub legacy_checkpoint: bool,
}

fn is_zero(value: &u64) -> bool {
    *value == 0
}

fn legacy_checkpoint<'de, D: serde::Deserializer<'de>>(reader: D) -> Result<bool, D::Error> {
    Ok(Option::<serde::de::IgnoredAny>::deserialize(reader)?.is_some())
}

#[derive(Deserialize, Serialize)]
struct Saved {
    format: String,
    #[serde(flatten)]
    handover: Handover,
}

impl Handover {
    pub fn is_empty(&self) -> bool {
        self.sessions.is_empty() && self.children.is_empty() && self.retries.is_empty()
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        let saved = Saved {
            format: FORMAT.into(),
            handover: self.clone(),
        };
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder)?;
        }
        files::write_atomic(path, &serde_json::to_vec(&saved)?)
    }

    /// The handover an earlier resident left, read once: it's removed.
    pub fn take(path: &Path) -> io::Result<Option<Self>> {
        let Some(bytes) = files::read(path)? else {
            return Ok(None);
        };
        files::remove_file_synced(path)?;
        Ok(serde_json::from_slice::<Saved>(&bytes)
            .ok()
            .filter(|saved| saved.format == FORMAT)
            .map(|saved| saved.handover))
    }
}

/// What a resident starts with after an update.
#[derive(Default)]
pub struct Update {
    /// The turns its agents went on with, attached to their adapters.
    pub adopted: Vec<AdoptedTurn>,
    pub handover: Option<Handover>,
}

impl Update {
    /// Set aside just this conversation without discarding its native replay or retry.
    pub(super) fn for_later(&mut self, session: &str) -> Self {
        let adopted = self.adopted.extract_if(.., |turn| turn.note.session == session).collect();
        let handover = self.handover.as_mut().map(|handover| Handover {
            sessions: handover.sessions.remove_entry(session).into_iter().collect(),
            retries: handover.retries.remove_entry(session).into_iter().collect(),
            children: handover.children.remove_entry(session).into_iter().collect(),
        });
        Self { adopted, handover }
    }
}

/// Asks a resumed turn is expected to show again, and until when a client's
/// read waits for them.
#[derive(Clone)]
pub(super) struct Restoring {
    asks: BTreeSet<AskKey>,
    until: Instant,
}

pub(super) type Restorings = watch::Sender<BTreeMap<String, Restoring>>;

/// The request IDs a notice may still be about, including ones expected to replay
/// from an adopted turn. Uses the existing replay watcher and its deadline.
#[derive(Clone)]
pub struct NoticeRequests {
    pending: watch::Receiver<Arc<BTreeMap<AskKey, PendingAsk>>>,
    restoring: watch::Receiver<BTreeMap<String, Restoring>>,
    /// The box's own asks beside the agents' (the Vault's), by conversation and request id.
    more: Option<watch::Receiver<Arc<Vec<(String, String)>>>>,
    /// Why the box's own asks from before this start couldn't be read, where they couldn't, and
    /// since when (ms since 1970).
    unreadable: Option<(String, i64)>,
}

impl NoticeRequests {
    pub(super) fn new(
        pending: watch::Receiver<Arc<BTreeMap<AskKey, PendingAsk>>>,
        restoring: &Restorings,
    ) -> Self {
        Self {
            pending,
            restoring: restoring.subscribe(),
            more: None,
            unreadable: None,
        }
    }

    /// With the box's own live asks (`(conversation, request)`), so their notices go as they do.
    pub fn with_more(mut self, more: watch::Receiver<Arc<Vec<(String, String)>>>) -> Self {
        self.more = Some(more);
        self
    }

    /// With why the box's own asks from before this start couldn't be read: which of them still
    /// wait isn't known, and the bell says so.
    pub fn with_unreadable(mut self, why: Option<String>) -> Self {
        self.unreadable = why.map(|why| (why, kuvo_store::now_ms()));
        self
    }

    pub fn unreadable(&self) -> Option<&(String, i64)> {
        self.unreadable.as_ref()
    }

    pub fn snapshot(&mut self) -> BTreeMap<String, BTreeSet<String>> {
        let mut ids = BTreeMap::<String, BTreeSet<String>>::new();
        // Read expected requests first. Removing one from restoring means it has
        // already appeared in pending (or the existing replay deadline has passed).
        for restoring in self.restoring.borrow_and_update().values() {
            for key in &restoring.asks {
                // The handover didn't keep the kind. Only the notice's exact ID can match.
                let requests = ids.entry(key.session.clone()).or_default();
                requests.insert(key.client_id(false));
                requests.insert(key.client_id(true));
            }
        }
        for (key, ask) in self.pending.borrow_and_update().iter() {
            ids.entry(key.session.clone())
                .or_default()
                .insert(key.client_id(matches!(&ask.ask, Ask::Question(_))));
        }
        if let Some(more) = &mut self.more {
            for (session, request) in more.borrow_and_update().iter() {
                ids.entry(session.clone()).or_default().insert(request.clone());
            }
        }
        ids
    }

    pub async fn changed(&mut self) -> Result<(), watch::error::RecvError> {
        let Self { pending, restoring, more, .. } = self;
        let theirs = async {
            match more.as_mut() {
                Some(more) => more.changed().await.is_err(),
                None => std::future::pending().await,
            }
        };
        let gone = tokio::select! {
            result = pending.changed() => return result,
            result = restoring.changed() => return result,
            gone = theirs => gone,
        };
        // (Its source gone, its asks are too: what's left still counts.)
        if gone {
            *more = None;
        }
        Ok(())
    }
}

/// What the handover says each adopted turn was asking: a client's read
/// waits for those from the start, before the turns are taken up.
pub(super) fn expected_asks(
    update: &Update,
    store: &crate::session_store::SessionStore,
) -> BTreeMap<String, Restoring> {
    let Some(handover) = &update.handover else {
        return BTreeMap::new();
    };
    let until = Instant::now() + ASK_REPLAY;
    let mut restoring: BTreeMap<_, _> = update
        .adopted
        .iter()
        .filter_map(|adopted| {
            let turn = adopted.note.turn.as_ref()?;
            let session = &adopted.note.session;
            let handed = handover
                .sessions
                .get(session)
                .filter(|handed| &handed.turn == turn && !handed.asks.is_empty())?;
            let asks = handed
                .asks
                .iter()
                .map(|id| AskKey {
                    session: session.clone(),
                    turn: turn.clone(),
                    id: id.clone(),
                })
                .collect();
            Some((session.clone(), Restoring { asks, until }))
        })
        .collect();
    for (parent, children) in &handover.children {
        if children.asks.is_empty() || store.background().children_of(parent).is_empty() {
            continue;
        }
        let entry = restoring
            .entry(parent.clone())
            .or_insert_with(|| Restoring {
                asks: BTreeSet::new(),
                until,
            });
        entry.asks.extend(children.asks.iter().map(|ask| AskKey {
            session: parent.clone(),
            turn: ask.turn.clone(),
            id: ask.id.clone(),
        }));
    }
    restoring
}

pub(super) fn restore_allowances(
    update: &Update,
    store: &crate::session_store::SessionStore,
    asks: &crate::live_asks::LiveAsks,
) {
    let Some(handover) = &update.handover else {
        return;
    };
    for adopted in &update.adopted {
        if let Some(saved) = handover
            .sessions
            .get(&adopted.note.session)
            .filter(|saved| Some(saved.turn.as_str()) == adopted.note.turn.as_deref())
        {
            asks.remembered(&adopted.note.session)
                .send_replace(saved.always.clone());
        }
    }
    for (parent, children) in &handover.children {
        if !children.always.is_empty() && !store.background().children_of(parent).is_empty() {
            asks.remembered(parent)
                .send_replace(children.always.clone());
        }
    }
}

impl Service {
    /// Take up the turns an earlier resident left under way in held agents:
    /// each in its conversation, as a turn of the message that began it,
    /// sending nothing new. One whose conversation is gone or has moved on
    /// is let go of. Then the turns it left to be tried again. The conversations taken up, and
    /// those tried again.
    pub(super) async fn take_up(
        &self,
        state: &mut State,
        mut update: Update,
        starting: bool,
    ) -> (BTreeSet<String>, BTreeSet<String>) {
        // Subscribe before any resumed turn can replay and answer an ask.
        let ended = self.asks.ended();
        let roster = self.agents.roster();
        let mut resumed = BTreeSet::new();
        for adopted in std::mem::take(&mut update.adopted) {
            let session = adopted.note.session.clone();
            if let Some(pending) = state.conversation(&session).recovering.as_mut() {
                pending.adopted.push(adopted);
                continue;
            }
            // (Its process was confirmed gone: what its holder still has of it is over.)
            let over = update
                .handover
                .as_ref()
                .and_then(|handover| handover.retries.get(&session))
                .is_some_and(|retry| adopted.note.turn.as_deref() == Some(retry.turn.as_str()));
            // Both the process record and the conversation must be readable
            // before we can give up a reservation on the holder's replay.
            let check = match roster.find(&adopted.provider) {
                Some(entry) => entry.agent.resume_turn(&adopted.note).await,
                None => Ok(true),
            };
            let resume = match check {
                Ok(false) => {
                    stopped_restoring(&self.restoring, &session);
                    continue;
                }
                Ok(true) if over || state.conversation(&session).retired => Ok(None),
                Ok(true) => {
                    let handed = update.handover.as_ref().and_then(|handover| handover.sessions.get(&session));
                    self.resumable(&session, &adopted.note, &adopted.provider, handed).await
                }
                Err(error) => Err(error),
            };
            let resumed_turn = match resume {
                Ok(turn) => turn,
                Err(error) => {
                    if starting {
                        eprintln!("Kuvo will retry recovering {session}: {error}");
                    }
                    let mut pending = update.for_later(&session);
                    pending.adopted.push(adopted);
                    state.conversation(&session).recovering = Some(Box::new(pending));
                    self.check_steers_soon(state, &session);
                    resumed.insert(session);
                    continue;
                }
            };
            let turn = resumed_turn
                .as_ref()
                .map(|(_, _, turn, _)| turn.clone())
                .unwrap_or_default();
            let replay_from = resumed_turn.as_ref().map_or(0, |(_, _, _, from)| *from);
            let setup = match resumed_turn {
                Some((folder, header, _, _)) if !resumed.contains(&session) => turn_setup(
                    &self.settings.home,
                    folder,
                    &header,
                    &turn,
                    TurnKind::Recover {
                        note: adopted.note.clone(),
                    },
                )
                .map_err(|error| {
                    eprintln!("Kuvo could not take up coding-agent turn {turn}: {error}");
                })
                .ok(),
                _ => None,
            };
            let Some((mut input, policy)) = setup else {
                stopped_restoring(&self.restoring, &session);
                if let Some(entry) = roster.find(&adopted.provider) {
                    let _ = entry.agent.let_go(&adopted.note).await;
                }
                continue;
            };
            // (One of OpenCode's models keeps its own provider: it runs on OpenCode's one account.)
            if adopted.provider.kind != crate::accounts::AgentKind::OpenCode
                || Provider::of_model(&input.model.provider).as_ref() != Some(&adopted.provider)
            {
                input.model.provider = adopted.provider.to_string();
            }
            let conversation = state.conversation(&session);
            conversation.recovered = Some(adopted);
            self.spawn_start(state, session.clone(), input, policy, None, None, replay_from);
            state.conversation(&session).goes_on = true;
            resumed.insert(session);
        }
        let mut retried = BTreeSet::new();
        for (session, retry) in update.handover.map(|handover| handover.retries).unwrap_or_default() {
            if resumed.contains(&session) {
                continue;
            }
            if self.take_up_retry(state, &session, &retry).await.is_some() {
                retried.insert(session);
            } else if matches!(self.store.open_turn_for(&session, &retry.turn).await, Ok(Some(_))) {
                // Closed as any turn a restart cut short, so what waited behind it goes.
                let header = self.store.read(&session).await.ok().flatten();
                let title = header.as_ref().and_then(|h| h.shared_fields().get("title"))
                    .and_then(Value::as_str).unwrap_or("Untitled");
                eprintln!("Kuvo skipped retrying turn {} in {title:?} ({session}) after the update. The turn will close as interrupted.", retry.turn);
                self.keep_line(&session, BTreeSet::new()).await;
            }
        }
        if starting && !self.restoring.borrow().is_empty() {
            tokio::spawn(follow_replays(
                self.restoring.clone(),
                self.asks.pending(),
                ended,
            ));
        }
        (resumed, retried)
    }

    /// The turn an earlier resident left to be tried again, started here as another attempt of the
    /// same turn. None if it was stopped, ended or went on since, or can't go on as it was.
    async fn take_up_retry(&self, state: &mut State, session: &str, retry: &HandedRetry) -> Option<()> {
        let _rental = self.admit_turn().ok()?;
        if state.conversation(session).retired {
            return None;
        }
        let header = self.store.read(session).await.ok()??;
        let folder = header.directory().map(PathBuf::from)?;
        let mut fields = header.into_fields();
        let set = |key: &str| fields.get(key).is_some_and(|value| !value.is_null());
        if set("parentID") || set("revert") {
            return None;
        }
        // (A turn that was stopped meanwhile has its end written: it isn't open.)
        let open = self.store.open_turn_for(session, &retry.turn).await.ok()??;
        if !matches!(open.start["type"].as_str(), Some("user" | "synthetic"))
            || !retry.still_waits(&open.rows)
        {
            return None;
        }
        // (Put on another model before that, it goes on there.)
        let switching = self.store.switching(session, &retry.turn).await.ok()?
            .filter(|model| *model != retry.model);
        let why = if switching.is_some() { Again::Switched } else { Again::Process };
        fields.insert("model".into(), serde_json::to_value(switching.as_ref().unwrap_or(&retry.model)).ok()?);
        // (`Service::make_attempt` adds the message and its files, for an agent that never saw it.)
        let carry_on = Prompt {
            id: SessionStore::make_id("msg").ok()?,
            text: why.asks(None),
            files: Vec::new(),
            synthetic: true,
            card_answer: None,
        };
        let (mut input, policy) = turn_setup(
            &self.settings.home,
            folder,
            &fields,
            &retry.turn,
            TurnKind::Prompt(carry_on),
        )
        .ok()?;
        self.bot_memory(session, &fields, &mut input).await;
        input.instructions = with_yours(
            &self.settings.home,
            self.store.instructions(session, &self.settings.home).await.unwrap_or_default(),
        );
        self.asks.remembered(session).send_replace(retry.always.clone());
        self.spawn_start(state, session.to_owned(), input, policy, None, None, 0);
        state.conversation(session).goes_on = true;
        Some(())
    }

    /// Whether `turn` can go on in `session`: it's the conversation's last,
    /// still open, began with a message, and runs on `provider`'s agent.
    async fn resumable(
        &self,
        session: &str,
        note: &crate::hold::TurnNote,
        provider: &Provider,
        handed: Option<&HandedTurn>,
    ) -> io::Result<Option<(PathBuf, Map<String, Value>, String, u64)>> {
        let Some(header) = self.store.read(session).await? else { return Ok(None) };
        let Some(folder) = header.directory().map(PathBuf::from) else { return Ok(None) };
        let mut fields = header.into_fields();
        let selected_legacy = fields.get("model").is_some_and(|model| model["providerID"] == "auto");
        if fields
            .get("parentID")
            .is_some_and(|parent| !parent.is_null())
        {
            return Ok(None);
        }
        let Some(saved) = note.turn.as_deref() else { return Ok(None) };
        let old_cursor = provider.kind == crate::accounts::AgentKind::Cursor && saved.parse::<u64>().is_ok();
        let open = if old_cursor {
            self.store.open_turn(session).await?
        } else {
            self.store.open_turn_for(session, saved).await?
        };
        let Some(open) = open else { return Ok(None) };
        let Some(turn) = open.start["id"].as_str().map(str::to_owned) else { return Ok(None) };
        if (!old_cursor && saved != turn)
            || !matches!(open.start["type"].as_str(), Some("user" | "synthetic"))
        {
            return Ok(None);
        }
        // COMPAT(2027-03-11): Its maker and model are the ones that accepted this prompt, not the selected model for
        // the next turn. Older holder records can use the actual step they already reported.
        // (One of OpenCode's models runs on its one account: `Provider::of_model`.)
        // Goes when no supported predecessor holder can remain running or be resumed.
        let fits = |model: &Value| {
            model["providerID"]
                .as_str()
                .and_then(Provider::of_model)
                .as_ref()
                == Some(provider)
                && model["id"].as_str().is_some_and(|id| !id.is_empty())
        };
        let Some(model) = note
            .state
            .as_ref()
            .and_then(|state| state.get("model"))
            .filter(|model| fits(model))
            .or_else(|| {
                open.rows
                    .iter()
                    .rev()
                    .filter(|row| row["type"] == "assistant")
                    .filter_map(|row| row.get("model"))
                    .find(|model| fits(model))
            })
            .or_else(|| fields.get("model").filter(|model| fits(model)))
            .cloned() else { return Ok(None) };
        fields.insert("model".into(), model);
        let handed = handed.filter(|handed| handed.turn == turn);
        let replay_from = if let Some(saved) = handed.filter(|handed| handed.replay_from != 0)
            && open.rows.iter().any(|row| row["id"] == format!("msg_{turn}_{}", saved.replay_from))
        {
            saved.replay_from
        } else if selected_legacy || handed.is_some_and(|handed| handed.legacy_checkpoint) {
            // COMPAT(2027-03-11): An unclean exit needn't have written a handover, but the old selected model
            // also identifies a legacy turn. Never infer this boundary on ordinary turns.
            // Goes when supported upgrades, restores and rollbacks no longer need the old records.
            legacy_replay_boundary(&turn, provider, &open.rows)
        } else { 0 };
        Ok(Some((folder, fields, turn, replay_from)))
    }

    /// A recovered turn that didn't go on after all: its agent is let go of.
    pub(super) fn let_go(&self, adopted: AdoptedTurn) {
        let roster = self.agents.roster();
        tokio::spawn(async move {
            if let Some(entry) = roster.find(&adopted.provider) {
                let _ = entry.agent.let_go(&adopted.note).await;
            }
        });
    }

    /// The resident making way for the next: no new turn starts here, what
    /// waits behind a turn its agent won't go on with is kept for the next
    /// resident (`held`, steered: it goes once, in order, as that one
    /// starts), and each turn that goes on is handed over with what it was
    /// asking and what you approved for it. `held`: the conversations whose
    /// turns go on in held agents.
    pub(super) async fn hand_over(&self, state: &mut State, held: &BTreeSet<String>) -> Handover {
        state.closing = true;
        // (With those its agents carry on themselves, outside a holder: OpenCode's on its server.)
        let mut held = held.clone();
        for entry in self.agents.roster().all() {
            if let Ok(turns) = entry.agent.carried_turns().await {
                held.extend(turns.into_iter().map(|turn| turn.session));
            }
        }
        let held = &held;
        // First, so that no process is started again here once the rest is read.
        // (Not one being stopped: its end is written here.)
        let turns = state
            .conversations
            .iter()
            .filter_map(|(session, conversation)| {
                let live = conversation.doing.live()?.clone();
                let goes_on = matches!(conversation.doing, Doing::Running(_))
                    && !conversation.retired
                    && !live.compacting;
                Some((session.clone(), live, goes_on))
            })
            .collect::<Vec<_>>();
        let retries = self.hand_over_retries(turns).await;
        if let Err(error) = self.asks.keep_unanswered().await {
            eprintln!("Kuvo could not keep the agents' asks for the next resident: {error}");
        }
        let pending = self.asks.pending().borrow().clone();
        let mut handover = Handover { retries, ..Default::default() };
        // A second update can arrive before startup recovery has read the
        // conversation. No live turn here has taken over these entries yet.
        for saved in state.conversations.values()
            .filter_map(|conversation| conversation.recovering.as_ref()?.handover.as_ref())
        {
            handover.sessions.extend(saved.sessions.clone());
            handover.retries.extend(saved.retries.clone());
            handover.children.extend(saved.children.clone());
        }
        let busy = state
            .conversations
            .iter()
            .filter(|(_, conversation)| !matches!(conversation.doing, Doing::Idle))
            .map(|(session, conversation)| {
                let handing = conversation
                    .handing
                    .keys()
                    .cloned()
                    .collect::<BTreeSet<_>>();
                (
                    session.clone(),
                    conversation.doing.live().map(|live| live.id.clone()),
                    conversation.doing.live().map_or(0, |live| live.turn.control().replay_from),
                    handing,
                )
            })
            .collect::<Vec<_>>();
        for (session, turn, replay_from, handing) in busy {
            if handover.retries.contains_key(&session) {
                continue;
            }
            if let Some(turn) = turn.filter(|_| held.contains(&session)) {
                let asks = pending
                    .keys()
                    .filter(|key| key.session == session && key.turn == turn)
                    .map(|key| key.id.clone())
                    .collect();
                let always = self.asks.saved_allowances(&session);
                handover.sessions.insert(
                    session,
                    HandedTurn {
                        turn,
                        asks,
                        always,
                        replay_from,
                        legacy_checkpoint: false,
                    },
                );
                continue;
            }
            self.keep_line(&session, handing).await;
        }
        for parent in self.store.background().child_parents() {
            if state.conversations.get(&parent).is_some_and(|c| c.recovering.is_some()) {
                continue;
            }
            let turn = handover
                .sessions
                .get(&parent)
                .map(|handed| handed.turn.as_str());
            let asks = pending
                .keys()
                .filter(|key| key.session == parent && Some(key.turn.as_str()) != turn)
                .map(|key| ChildAsk {
                    turn: key.turn.clone(),
                    id: key.id.clone(),
                })
                .collect::<Vec<_>>();
            let always = if turn.is_none() {
                self.asks.saved_allowances(&parent)
            } else {
                vec![]
            };
            if !asks.is_empty() || !always.is_empty() {
                handover
                    .children
                    .insert(parent, HandedChildren { asks, always });
            }
        }
        handover
    }

    /// The turns waiting to start their agent again, left to the next resident, and no other
    /// started again here. `turns`: every one under way, and whether it may go on there.
    async fn hand_over_retries(
        &self,
        turns: Vec<(String, Live, bool)>,
    ) -> BTreeMap<String, HandedRetry> {
        let waiting = turns.into_iter().map(|(session, live, goes_on)| async move {
            if !goes_on {
                live.turn.close_retries();
                return None;
            }
            let after = live.turn.hand_over_retry().await?;
            let retry = HandedRetry {
                turn: live.id,
                after,
                model: live.turn.control().model.clone(),
                always: self.asks.saved_allowances(&session),
            };
            Some((session, retry))
        });
        futures_util::future::join_all(waiting).await.into_iter().flatten().collect()
    }

    /// Only promote queued inputs when this line chooses what goes next. Where
    /// the resident owns selection, its startup scan drains the saved queue.
    async fn keep_line(&self, session: &str, handing: BTreeSet<String>) {
        // An unreadable decision cannot give the waiting line back to us.
        let moving = self.store.move_holds_line(session).await.unwrap_or(true);
        let kept = self
            .store
            .edit_line(session, move |line| {
                let (mut kept, in_turn) = (false, moving || line.in_turn());
                for input in &mut line.inputs {
                    if in_turn && input.delivery == crate::inbox::Delivery::Queue
                        || input.steer_receipt.is_some()
                        || handing.contains(&input.id)
                        || input.is_compaction()
                    {
                        continue;
                    }
                    kept |= input.keep_for_next();
                }
                ((), kept)
            })
            .await;
        if let Err(error) = kept {
            eprintln!("Kuvo could not keep what waits in {session}: {error}");
        }
    }
}

/// Asks a resumed turn showed again stop being waited for, as do all once
/// their time is up.
async fn follow_replays(
    restoring: std::sync::Arc<Restorings>,
    mut pending: watch::Receiver<Arc<BTreeMap<AskKey, PendingAsk>>>,
    mut ended: broadcast::Receiver<Ended>,
) {
    loop {
        let shown = pending.borrow_and_update().clone();
        let now = Instant::now();
        restoring.send_if_modified(|sessions| {
            let before = sessions.len();
            let mut shrank = false;
            sessions.retain(|_, restoring| {
                let count = restoring.asks.len();
                restoring.asks.retain(|key| !shown.contains_key(key));
                shrank |= restoring.asks.len() != count;
                !restoring.asks.is_empty() && restoring.until > now
            });
            shrank || sessions.len() != before
        });
        let Some(next) = restoring.borrow().values().map(|each| each.until).min() else {
            return;
        };
        tokio::select! {
            changed = pending.changed() => if changed.is_err() { return },
            gone = ended.recv() => match gone {
                Ok(gone) => {
                    // A replay can have been answered before the pending watch was read.
                    restoring.send_if_modified(|sessions| {
                        let Some(expected) = sessions.get_mut(&gone.key.session) else { return false; };
                        let changed = expected.asks.remove(&gone.key);
                        if expected.asks.is_empty() {
                            sessions.remove(&gone.key.session);
                        }
                        changed
                    });
                }
                Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => return,
            },
            () = timer_fires::sleep_until(Timer::AgentAskReplay, next) => {}
        }
    }
}

/// Wait until the asks a resumed turn in `session` showed before the update
/// are shown again, or have had their time.
pub(super) async fn restored(restoring: &Restorings, session: &str) {
    let mut watching = restoring.subscribe();
    let _ = watching
        .wait_for(|sessions| !sessions.contains_key(session))
        .await;
}

pub(super) fn stopped_restoring(restoring: &Restorings, session: &str) {
    restoring.send_if_modified(|sessions| sessions.remove(session).is_some());
}

#[cfg(test)]
mod notice_requests_tests {
    use super::*;
    use crate::{
        live_asks::{LiveAsks, Reply},
        session::{Answer, QuestionAsk},
    };

    #[tokio::test]
    async fn a_notice_request_stays_through_replay_and_leaves_after_answer() {
        let book = LiveAsks::start();
        let key = AskKey {
            session: "ses_child".into(),
            turn: "turn_1".into(),
            id: "question".into(),
        };
        let (restoring, mut expected) = watch::channel(BTreeMap::from([(
            key.session.clone(),
            Restoring {
                asks: BTreeSet::from([key.clone()]),
                until: Instant::now() + ASK_REPLAY,
            },
        )]));
        let restoring = Arc::new(restoring);
        let mut notices = NoticeRequests::new(book.pending(), &restoring);
        let id = key.client_id(true);
        assert!(notices.snapshot()[&key.session].contains(&id));

        let replays = tokio::spawn(follow_replays(
            restoring.clone(),
            book.pending(),
            book.ended(),
        ));
        let turn = book.for_turn(key.session.clone(), key.turn.clone());
        let ask = tokio::spawn(async move {
            turn.question(QuestionAsk {
                id: "question".into(),
                title: "Which one?".into(),
                fields: vec![],
                tool_call_id: None,
                metadata: Default::default(),
            })
            .await
            .unwrap()
        });
        tokio::time::timeout(
            Duration::from_secs(2),
            expected.wait_for(|keys| keys.is_empty()),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(notices.snapshot()[&key.session], BTreeSet::from([id]));
        book.reply(key, Reply::Question(Answer::Submitted(Map::new())))
            .await
            .unwrap();
        assert!(notices.snapshot().is_empty());
        assert!(matches!(ask.await.unwrap(), Answer::Submitted(_)));
        replays.await.unwrap();
    }

    #[tokio::test]
    async fn a_replayed_question_answered_before_the_watcher_reads_is_gone() {
        let book = LiveAsks::start();
        let key = AskKey {
            session: "ses_child".into(),
            turn: "turn_1".into(),
            id: "question".into(),
        };
        let (restoring, mut expected) = watch::channel(BTreeMap::from([(
            key.session.clone(),
            Restoring {
                asks: BTreeSet::from([key.clone()]),
                until: Instant::now() + ASK_REPLAY,
            },
        )]));
        let restoring = Arc::new(restoring);
        let ended = book.ended();
        let mut pending = book.pending();
        let turn = book.for_turn(key.session.clone(), key.turn.clone());
        let ask = tokio::spawn(async move {
            turn.question(QuestionAsk {
                id: "question".into(),
                title: "Which one?".into(),
                fields: vec![],
                tool_call_id: None,
                metadata: Default::default(),
            })
            .await
            .unwrap()
        });
        tokio::time::timeout(
            Duration::from_secs(2),
            pending.wait_for(|keys| keys.contains_key(&key)),
        )
        .await
        .unwrap()
        .unwrap();
        book.reply(key, Reply::Question(Answer::Submitted(Map::new())))
            .await
            .unwrap();
        assert!(matches!(ask.await.unwrap(), Answer::Submitted(_)));

        // The pending watch can coalesce creation and answer. The replay watcher
        // also hears the end, so it needn't wait for the full restore deadline.
        let replays = tokio::spawn(follow_replays(restoring.clone(), book.pending(), ended));
        tokio::time::timeout(
            Duration::from_secs(2),
            expected.wait_for(|keys| keys.is_empty()),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(
            NoticeRequests::new(book.pending(), &restoring)
                .snapshot()
                .is_empty()
        );
        replays.await.unwrap();
    }
}

/// COMPAT(2027-03-11): A legacy automatic turn may have had several native attempts. Its switch notice
/// and earlier makers' rows were written before the held attempt began. Only the held
/// attempt replays; the previous transcript is already complete.
/// Goes when supported upgrades, restores and rollbacks no longer need the old records.
fn legacy_replay_boundary(turn: &str, provider: &Provider, rows: &[Value]) -> u64 {
    let prefix = format!("msg_{turn}_");
    rows.iter().filter_map(|row| {
        let switch = row["type"] == "synthetic"
            && row["metadata"]["kuvo"]["notice"] == true
            && row["text"].as_str().is_some_and(|text| {
                (text.contains(". Going on with ") && text.ends_with('.'))
                    || (text.starts_with("Back on ") && text.ends_with(": its limit has reset."))
            });
        let earlier_maker = row["type"] == "assistant"
            && row["model"]["providerID"].as_str().is_some_and(|name| {
                Provider::of_model(name).as_ref() != Some(provider)
            });
        if !switch && !earlier_maker { return None; }
        row["id"].as_str()?.strip_prefix(&prefix)?.parse::<u64>().ok()
    }).max().unwrap_or(0)
}
